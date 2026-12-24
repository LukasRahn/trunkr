//! One run of a forward's ssh: started without a window, the last lines of its stderr kept,
//! whether it got through the login, and how it ended. No retry here: the controller decides
//! ([`manifold_core::port_forward::next`]).

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use manifold_acp::process::read_lines;
use manifold_core::port_forward::connected;

/// The stderr lines kept, and the characters kept of each.
const TAIL_LINES: usize = 40;
const LINE_CHARS: usize = 300;
/// After ssh ended, the last of its stderr is waited for this long at most.
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// Where a run is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    Starting,
    /// ssh said the login went through.
    Connected,
    Ended {
        code: i64,
        stderr: String,
        ran_ms: u64,
    },
}

#[derive(Default)]
struct Shared {
    tail: Mutex<VecDeque<String>>,
    connected: AtomicBool,
    stderr_done: AtomicBool,
}

pub struct Run {
    child: Mutex<Child>,
    started: Instant,
    shared: Arc<Shared>,
    /// Its exit code and when it was seen, once it was.
    exited: Mutex<Option<(i64, Instant)>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Run {
    /// Its ssh's process id.
    pub fn pid(&self) -> u32 {
        lock(&self.child).id()
    }

    /// Starts `program` with `args` and `env` (`None`: removed), stdin and stdout closed. On
    /// Windows it gets no console window of its own.
    pub fn start(
        program: &Path,
        args: &[String],
        env: &[(String, Option<String>)],
    ) -> io::Result<Run> {
        let mut cmd = manifold_core::ssh::hidden_command(program, args, env);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        // It ends with the app, a crash included.
        let mut child = manifold_askpass::tether::spawn(&mut cmd)?;
        let shared = Arc::new(Shared::default());
        let reader = child.stderr.take().ok_or_else(|| io::Error::other("no stderr pipe"));
        let spawned = reader.and_then(|stderr| {
            let s = shared.clone();
            thread::Builder::new().name("forward-stderr".into()).spawn(move || {
                read_lines(stderr, |line| {
                    if connected(&line) {
                        s.connected.store(true, Ordering::SeqCst);
                    }
                    let mut tail = lock(&s.tail);
                    if tail.len() == TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line.chars().take(LINE_CHARS).collect());
                    true
                });
                s.stderr_done.store(true, Ordering::SeqCst);
            })
        });
        if let Err(e) = spawned {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let exited = Mutex::new(None);
        Ok(Run { child: Mutex::new(child), started: Instant::now(), shared, exited })
    }

    /// Where it is now. An ended run is reported once its stderr is read to the end, or
    /// [`STDERR_GRACE`] after its exit (something it started may keep the pipe open).
    pub fn poll(&self) -> RunState {
        let up = if self.shared.connected.load(Ordering::SeqCst) {
            RunState::Connected
        } else {
            RunState::Starting
        };
        let mut exited = lock(&self.exited);
        if exited.is_none() {
            let code = match lock(&self.child).try_wait() {
                Ok(None) => return up,
                Ok(Some(status)) => status.code().map_or(-1, i64::from),
                Err(_) => -1,
            };
            *exited = Some((code, Instant::now()));
        }
        let Some((code, at)) = *exited else { return up };
        if !self.shared.stderr_done.load(Ordering::SeqCst) && at.elapsed() < STDERR_GRACE {
            return up;
        }
        let stderr = lock(&self.shared.tail).iter().cloned().collect::<Vec<_>>().join("\n");
        let ran_ms = u64::try_from(at.duration_since(self.started).as_millis()).unwrap_or(u64::MAX);
        RunState::Ended { code, stderr, ran_ms }
    }

    /// Ends ssh. Safe to call again, and on one that ended by itself.
    pub fn stop(&self) {
        let _ = lock(&self.child).kill();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let child = self.child.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        // Killed, so this returns at once; it reaps the process.
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    #[cfg(any(windows, target_os = "linux"))]
    use std::process::Command;

    /// A shell running `script`, standing in for ssh.
    fn fake(script: &str) -> (PathBuf, Vec<String>) {
        if cfg!(windows) {
            ("cmd".into(), vec!["/C".into(), script.into()])
        } else {
            ("sh".into(), vec!["-c".into(), script.into()])
        }
    }

    /// A program that would run a minute, started directly, so `stop` kills it and nothing else.
    fn fake_sleep() -> (PathBuf, Vec<String>) {
        if cfg!(windows) {
            ("ping".into(), ["-n", "61", "127.0.0.1"].map(String::from).to_vec())
        } else {
            ("sleep".into(), vec!["60".into()])
        }
    }

    fn wait_for(run: &Run, done: impl Fn(&RunState) -> bool, limit: Duration) -> RunState {
        let deadline = Instant::now() + limit;
        loop {
            let state = run.poll();
            if done(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "gave up after {limit:?}, last state {state:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_run_reports_its_end_with_the_code_and_stderr() {
        let (program, args) = fake("echo Authenticated to h 1>&2 && echo bye 1>&2 && exit 3");
        let run = Run::start(&program, &args, &[]).unwrap();
        let end = wait_for(&run, |s| matches!(s, RunState::Ended { .. }), Duration::from_secs(20));
        let RunState::Ended { code, stderr, .. } = end else { unreachable!() };
        assert_eq!(code, 3);
        assert!(stderr.contains("Authenticated to h") && stderr.contains("bye"), "{stderr}");
        assert!(run.shared.connected.load(Ordering::SeqCst), "the login line was seen");
    }

    #[test]
    fn stop_ends_a_run_that_would_go_on() {
        let (program, args) = fake_sleep();
        let run = Run::start(&program, &args, &[]).unwrap();
        assert_eq!(run.poll(), RunState::Starting);
        run.stop();
        wait_for(&run, |s| matches!(s, RunState::Ended { .. }), Duration::from_secs(20));
        run.stop();
    }

    /// Whether process `pid` still runs (a zombie does not).
    #[cfg(any(windows, target_os = "linux"))]
    fn alive(pid: u32) -> bool {
        if cfg!(windows) {
            let filter = format!("PID eq {pid}");
            let out = Command::new("tasklist").args(["/FI", &filter, "/NH"]).output();
            out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
        } else {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let state = stat.rsplit_once(") ").and_then(|(_, rest)| rest.chars().next());
            state.is_some_and(|s| s != 'Z' && s != 'X')
        }
    }

    /// Run as a process of its own by the crash tests below: starts a sleeper the way a forward's
    /// ssh starts (`MANIFOLD_CRASH_HELPER=forward`) or an agent's `ssh_run` runs its ssh
    /// (`ssh_run`, #866), says its pid, and ends at once without any cleanup, as a crash.
    #[test]
    #[ignore = "a helper process of the crash tests"]
    fn crash_helper() {
        let Some(what) = std::env::var_os("MANIFOLD_CRASH_HELPER") else { return };
        let (program, args) = fake_sleep();
        let crash = |pid: u32| {
            println!("pid={pid}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        };
        if what == "ssh_run" {
            let never = AtomicBool::new(false);
            let limit = Duration::from_secs(60);
            let _ = crate::ssh_exec::run(&program, &args, &[], limit, &never, crash);
        } else {
            let run = Run::start(&program, &args, &[]).unwrap();
            crash(lock(&run.child).id());
        }
    }

    /// Starts the crash helper as `what` and waits until its sleeper ended with it.
    #[cfg(any(windows, target_os = "linux"))]
    fn a_crash_ends(what: &str) {
        use std::io::BufRead;
        // A check that never sees a process would pass this test without proving anything.
        assert!(alive(std::process::id()), "the liveness check sees a running process");
        let exe = std::env::current_exe().unwrap();
        let helper = "port_forward::run::tests::crash_helper";
        let mut app = Command::new(exe)
            .args([helper, "--exact", "--ignored", "--nocapture"])
            .env("MANIFOLD_CRASH_HELPER", what)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Only up to the pid: on Windows the sleeper may hold the pipe open, which is the point.
        let out = std::io::BufReader::new(app.stdout.take().unwrap());
        let said = |l: String| l.trim().strip_prefix("pid=")?.parse::<u32>().ok();
        let pid = out.lines().map_while(Result::ok).find_map(said);
        let pid = pid.expect("the helper said its sleeper's pid");
        app.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while alive(pid) {
            assert!(Instant::now() < deadline, "{what}: process {pid} outlived its app");
            thread::sleep(Duration::from_millis(100));
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_crash_takes_the_forward_along() {
        a_crash_ends("forward");
    }

    /// Acceptance (#866): an agent's `ssh_run` ends with the app, a crash included.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_crash_takes_an_ssh_run_along() {
        a_crash_ends("ssh_run");
    }

    /// Without a lease, ssh's prompts must not reach the terminal the app was started from.
    #[cfg(unix)]
    #[test]
    fn a_run_is_a_session_of_its_own() {
        let (program, args) = fake_sleep();
        let run = Run::start(&program, &args, &[]).unwrap();
        let pid = lock(&run.child).id() as libc::pid_t;
        // SAFETY: getsid only reads.
        let sid = unsafe { libc::getsid(pid) };
        run.stop();
        assert_eq!(sid, pid, "the run leads its own session, with no controlling terminal");
    }

    #[test]
    fn a_program_that_is_not_there_fails_to_start() {
        let missing = PathBuf::from("no-such-program-for-a-forward");
        assert!(Run::start(&missing, &[], &[]).is_err());
    }
}
