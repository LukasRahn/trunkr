//! One ssh call that answers and ends, without a terminal: its output read on threads of its own,
//! bounded in time and in size. Settings' remote tmux sessions (#562) and an agent's `ssh_run`
//! (#402).

use std::io::{self, Read};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use trunkr_core::agent_tools::SshRan;
use trunkr_core::port_forward::no_questions;
use trunkr_core::ssh_tmux::EXEC_ENV;

/// How long its pipes may stay open once it ended: a ControlPersist master it started (the user's
/// `ssh_config`) holds them for as long as it lives.
const PIPE_GRACE: Duration = Duration::from_secs(1);
/// The most of each stream that is kept.
const MAX_OUTPUT: usize = 1024 * 1024;

/// Runs `program` with `args` and `env` (`None`: removed), stdin closed, for at most `limit`, and
/// ends it early once `stop` is set (then [`SshRan::asked`]). No console window on Windows, a
/// session of its own elsewhere: nothing it asks reaches a terminal. On Windows and Linux it ends
/// with the app, a crash included (#866): a command that never ends would else run on, logged in,
/// with nothing on screen. `spawned` gets its process id once it started (its askpass lease is
/// bound to it).
pub fn run(
    program: &Path,
    args: &[String],
    env: &[(String, Option<String>)],
    limit: Duration,
    stop: &AtomicBool,
    spawned: impl FnOnce(u32),
) -> io::Result<SshRan> {
    let mut cmd = trunkr_core::ssh::hidden_command(program, args, env);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Spawned on the thread that waits for it: on Linux the tether holds as long as the run.
    let mut child = trunkr_askpass::tether::spawn(&mut cmd)?;
    spawned(child.id());
    let (stdout, out_done) = drain(child.stdout.take());
    let (stderr, err_done) = drain(child.stderr.take());
    let deadline = Instant::now() + limit;
    let mut timed_out = false;
    let status = loop {
        let go_on = Instant::now() < deadline && !stop.load(Ordering::SeqCst);
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if go_on => thread::sleep(Duration::from_millis(20)),
            _ => {
                timed_out = Instant::now() >= deadline;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let grace = Instant::now() + PIPE_GRACE;
    while !(out_done.is_finished() && err_done.is_finished()) && Instant::now() < grace {
        thread::sleep(Duration::from_millis(10));
    }
    Ok(SshRan {
        code: status.and_then(|s| s.code()),
        stdout: text(&stdout),
        stderr: text(&stderr),
        timed_out,
        asked: stop.load(Ordering::SeqCst),
    })
}

/// Runs `ssh` as an agent's `ssh_run` and Settings' login test (#706) do: the stored password
/// through its askpass lease, bound to the process; without a lease asking nothing at all, so it
/// fails instead. Until `deadline`, ended once `asked` is set. Off the UI thread: the lease may
/// wait for the `ssh -V` verdict.
pub fn run_asking(
    mut ssh: crate::launch::SftpStart,
    deadline: Instant,
    asked: &AtomicBool,
) -> io::Result<SshRan> {
    let lease = lease_or_no_questions(&mut ssh);
    let left = deadline.saturating_duration_since(Instant::now());
    let bind = |pid| {
        if let Some(lease) = &lease {
            lease.bind(pid);
        }
    };
    let ran = run(&ssh.program, &ssh.args, &ssh.env, left, asked, bind);
    drop(lease);
    ran
}

/// `ssh`'s askpass lease, for the stored password; without one ssh asks nothing at all, neither
/// itself nor through the user's own askpass program, so it fails instead.
pub fn lease_or_no_questions(
    ssh: &mut crate::launch::SftpStart,
) -> Option<crate::launch::SftpLease> {
    let lease = ssh.lease();
    if lease.is_none() {
        ssh.args = no_questions(std::mem::take(&mut ssh.args));
        let scrub = EXEC_ENV.iter().map(|(k, v)| ((*k).to_owned(), v.map(str::to_owned)));
        ssh.env.extend(scrub);
    }
    lease
}

/// The prompter of an ssh nobody answers for: the stored password goes through its lease, any
/// other question sets `asked`, which ends the run (a notice needs no answer).
pub fn ask_nothing(asked: &Arc<AtomicBool>) -> trunkr_askpass::Prompter {
    let asked = asked.clone();
    Arc::new(move |_: &str, hint: &str| {
        if hint != "none" {
            asked.store(true, Ordering::SeqCst);
        }
        None
    })
}

fn text(buf: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&buf.lock().unwrap()).into_owned()
}

/// Reads `pipe` to its end on a thread of its own, keeping the first [`MAX_OUTPUT`] bytes: a full
/// pipe never stalls ssh, and a host that floods costs no more than that.
fn drain(pipe: Option<impl Read + Send + 'static>) -> (Arc<Mutex<Vec<u8>>>, JoinHandle<()>) {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let keep = buf.clone();
    let reader = thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            let mut kept = keep.lock().unwrap();
            let room = MAX_OUTPUT.saturating_sub(kept.len());
            kept.extend_from_slice(&chunk[..n.min(room)]);
        }
    });
    (buf, reader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// #706: an ssh nobody answers for answers nothing; a question ends it, a notice does not.
    #[test]
    fn ask_nothing_answers_nothing_and_a_question_ends_the_run() {
        let asked = Arc::new(AtomicBool::new(false));
        let prompter = ask_nothing(&asked);
        assert_eq!(prompter("Warning: Permanently added", "none"), None);
        assert!(!asked.load(Ordering::SeqCst), "a notice asks nothing");
        assert_eq!(prompter("Enter passphrase for key:", ""), None);
        assert!(asked.load(Ordering::SeqCst));
    }

    /// Without a lease ssh asks nowhere, neither on a console nobody sees nor through a program of the
    /// user's, and says why it failed. No ssh of the app is started past that.
    #[test]
    fn an_ssh_nobody_can_answer_for_asks_nothing() {
        let mut ssh = crate::launch::SftpStart::unanswered(&["-N", "h"]);
        assert!(lease_or_no_questions(&mut ssh).is_none());
        assert_eq!(ssh.args, ["-o", "BatchMode=yes", "-N", "h"]);
        for (key, value) in EXEC_ENV {
            assert!(ssh.env.contains(&(key.to_owned(), value.map(str::to_owned))), "{key}");
        }
        let (mut folders, mut past) =
            (vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")], Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if std::fs::read_to_string(&path).unwrap_or_default().contains(".lease()") {
                    past.push(path.file_name().unwrap().to_owned());
                }
            }
        }
        assert_eq!(past, ["ssh_exec.rs"], "a lease is taken without the way out");
    }

    /// A shell running `script`, standing in for ssh.
    fn fake(script: &str) -> (PathBuf, Vec<String>) {
        if cfg!(windows) {
            ("cmd".into(), vec!["/C".into(), script.into()])
        } else {
            ("sh".into(), vec!["-c".into(), script.into()])
        }
    }

    /// A program that would run a minute.
    fn fake_sleep() -> (PathBuf, Vec<String>) {
        if cfg!(windows) {
            ("ping".into(), ["-n", "61", "127.0.0.1"].map(String::from).to_vec())
        } else {
            ("sleep".into(), vec!["60".into()])
        }
    }

    #[test]
    fn a_run_answers_its_exit_code_and_both_streams() {
        let (program, args) = fake("echo out && echo err 1>&2 && exit 3");
        let mut pid = None;
        let never = AtomicBool::new(false);
        let ran = run(&program, &args, &[], Duration::from_secs(20), &never, |p| pid = Some(p));
        let ran = ran.unwrap();
        assert!(pid.is_some(), "its process id was not told");
        assert_eq!(ran.code, Some(3));
        assert_eq!((ran.stdout.trim(), ran.stderr.trim()), ("out", "err"));
        assert!(!ran.timed_out && !ran.asked);
    }

    #[test]
    fn a_run_is_ended_at_its_limit_or_once_it_is_stopped() {
        let (program, args) = fake_sleep();
        let started = Instant::now();
        let never = AtomicBool::new(false);
        let ran = run(&program, &args, &[], Duration::from_millis(300), &never, |_| ()).unwrap();
        assert!(ran.timed_out && ran.code.is_none() && !ran.asked, "{ran:?}");
        let stopped = AtomicBool::new(true);
        let ran = run(&program, &args, &[], Duration::from_secs(50), &stopped, |_| ()).unwrap();
        assert!(ran.asked && !ran.timed_out && ran.code.is_none(), "{ran:?}");
        assert!(started.elapsed() < Duration::from_secs(20), "neither ran its minute");
    }

    #[test]
    fn a_program_that_is_not_there_fails_to_start() {
        let missing = PathBuf::from("no-such-program-for-ssh-exec");
        let never = AtomicBool::new(false);
        assert!(run(&missing, &[], &[], Duration::from_secs(1), &never, |_| ()).is_err());
    }
}
