//! The agent's process: started with its stdio piped, one thread writing the client's lines, one
//! reading the agent's (bounded, so a line without end cannot fill the memory), one keeping the
//! last lines of stderr for the reason it ended. Dropping [`Running`] ends the agent and what it
//! started (an npm shim's node, the model's shell): its process group on Unix, its tree on
//! Windows. An agent seen to end by itself, its stdout closed, takes its process group along; one
//! that leaves too many of the client's lines unread is ended.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::agents::Launch;

/// A longer line from the agent is dropped.
pub const MAX_LINE: usize = 16 * 1024 * 1024;
/// The agent's lines that wait for the UI, at most: so its reader holds at most this many
/// [`MAX_LINE`]s before the agent waits too.
const QUEUE: usize = 16;
/// The client's lines that wait for the agent to read them, at most. Past that the agent is ended
/// and says why: a line dropped would break the protocol's order, and a wait would hold the UI.
const OUT_QUEUE: usize = 1024;
/// The most lines the UI takes in one go.
const BATCH: usize = 256;
/// The stderr lines kept.
const STDERR_TAIL: usize = 20;
/// The characters kept of each: the last one is the reason it ended, one line in the pane.
const STDERR_LINE: usize = 300;

/// What the agent's side says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Io {
    Line(String),
    /// It ended; why (its exit, and its last word on stderr).
    Exited(String),
}

pub struct Running {
    /// `None` for the demo, which runs on threads of this process.
    pid: Option<u32>,
    stdin: mpsc::SyncSender<String>,
    pub events: async_channel::Receiver<Io>,
    exited: Arc<AtomicBool>,
    /// The agent left [`OUT_QUEUE`] lines unread and was ended for it.
    unread: Arc<AtomicBool>,
}

impl Running {
    /// The agent's process id; `None` for the demo.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Writes `line` (one message, no newline) to the agent, never waiting for it.
    pub fn send(&self, line: String) {
        if let Err(mpsc::TrySendError::Full(_)) = self.stdin.try_send(line)
            && !self.unread.swap(true, Ordering::SeqCst)
            && let Some(pid) = self.pid
            && !self.exited.load(Ordering::SeqCst)
        {
            end_tree(pid, self.exited.clone());
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(pid) = self.pid
            && !self.exited.load(Ordering::SeqCst)
        {
            end_tree(pid, self.exited.clone());
        }
    }
}

/// Starts `launch` in folder `cwd`, with `env` on top of this process's environment (`None`
/// removes a variable).
pub fn spawn(launch: &Launch, cwd: &Path, env: &[(String, Option<String>)]) -> io::Result<Running> {
    let mut cmd = Command::new(&launch.program);
    cmd.args(&launch.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    // An npm shim is a `.cmd` that cmd.exe runs, and it calls a bare `node`: cmd looks in the
    // current folder first, the pane's folder, where a cloned repository's `node.cmd` would run.
    // As for a terminal pane (`manifold_core::shell::pane_env`).
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A group of its own, so the end reaches what it started.
        cmd.process_group(0);
    }
    // shortcut: on Windows what a dead agent left behind stays, `taskkill /T` starts at the agent;
    // a job object closes that, once a real agent is seen to leave something.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        return Err(io::Error::other("no pipes"));
    };
    let (tx, events) = async_channel::bounded(QUEUE);
    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<String>(OUT_QUEUE);
    let exited = Arc::new(AtomicBool::new(false));
    let unread = Arc::new(AtomicBool::new(false));
    let tail = Arc::new(Mutex::new(VecDeque::new()));

    thread::Builder::new().name("acp-write".into()).spawn(move || {
        let mut stdin = stdin;
        for line in stdin_rx {
            let ok = stdin.write_all(line.as_bytes()).and_then(|_| stdin.write_all(b"\n"));
            if ok.and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    })?;
    let err_tail = tail.clone();
    let (err_done, err_finished) = mpsc::channel::<()>();
    thread::Builder::new().name("acp-stderr".into()).spawn(move || {
        let _done = err_done;
        // Read to its end whatever comes: a closed pipe would fail the agent's next write.
        read_lines(stderr, |line| {
            let mut tail = err_tail.lock().unwrap_or_else(|e| e.into_inner());
            if tail.len() == STDERR_TAIL {
                tail.pop_front();
            }
            tail.push_back(line.chars().take(STDERR_LINE).collect::<String>());
            true
        });
    })?;
    let done = exited.clone();
    let ended_unread = unread.clone();
    thread::Builder::new().name("acp-read".into()).spawn(move || {
        read_lines(stdout, |line| tx.send_blocking(Io::Line(line)).is_ok());
        let status = child.wait();
        // What it started ends with it. Here and not at the pane's close: by then the group's
        // number can be another program's.
        // shortcut: the agent is reaped by now, so a pid wrap in this very moment could hit another
        // group; `waitid` with WNOWAIT before the wait closes that, should it ever matter.
        #[cfg(unix)]
        term_group(pid);
        done.store(true, Ordering::SeqCst);
        // stderr's last lines may still be on their way; a child that keeps it open is not
        // waited for long.
        let _ = err_finished.recv_timeout(Duration::from_millis(500));
        let tail = tail.lock().unwrap_or_else(|e| e.into_inner());
        let last = tail.iter().rev().find(|l| !l.trim().is_empty()).cloned();
        drop(tail);
        let why = match status {
            _ if ended_unread.load(Ordering::SeqCst) => {
                "Agent stopped reading its input".to_owned()
            }
            Ok(s) => match s.code() {
                Some(0) => "Agent ended".to_owned(),
                Some(code) => format!("Agent exited with code {code}"),
                None => "Agent was stopped".to_owned(),
            },
            Err(e) => format!("Agent ended: {e}"),
        };
        let why = match last {
            Some(line) => format!("{why}: {}", line.trim()),
            None => why,
        };
        let _ = tx.send_blocking(Io::Exited(why));
    })?;
    Ok(Running { pid: Some(pid), stdin: stdin_tx, events, exited, unread })
}

/// The demo agent ([`crate::demo`]) on threads of this process, over pipes as a real agent's
/// stdio; `step` is its pause between steps. It ends when the [`Running`] is dropped: its input
/// closes.
pub fn demo(step: Duration) -> io::Result<Running> {
    let (agent_in, mut to_agent) = io::pipe()?;
    let (from_agent, agent_out) = io::pipe()?;
    let (tx, events) = async_channel::bounded(QUEUE);
    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<String>(OUT_QUEUE);
    let exited = Arc::new(AtomicBool::new(false));
    thread::Builder::new()
        .name("acp-demo".into())
        .spawn(move || crate::demo::run(agent_in, agent_out, step))?;
    thread::Builder::new().name("acp-write".into()).spawn(move || {
        for line in stdin_rx {
            if writeln!(to_agent, "{line}").and_then(|_| to_agent.flush()).is_err() {
                break;
            }
        }
    })?;
    let done = exited.clone();
    thread::Builder::new().name("acp-read".into()).spawn(move || {
        read_lines(from_agent, |line| tx.send_blocking(Io::Line(line)).is_ok());
        done.store(true, Ordering::SeqCst);
        let _ = tx.send_blocking(Io::Exited("Agent ended".into()));
    })?;
    let unread = Arc::new(AtomicBool::new(false));
    Ok(Running { pid: None, stdin: stdin_tx, events, exited, unread })
}

/// An agent on a thread of this process that answers each line it is sent with the lines
/// `answer` gives for it, and ends when the [`Running`] is dropped: for tests of what runs one.
pub fn scripted(
    mut answer: impl FnMut(&str) -> Vec<String> + Send + 'static,
) -> io::Result<Running> {
    let (tx, events) = async_channel::bounded(QUEUE);
    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<String>(OUT_QUEUE);
    let exited = Arc::new(AtomicBool::new(false));
    let done = exited.clone();
    thread::Builder::new().name("acp-scripted".into()).spawn(move || {
        for line in stdin_rx {
            for out in answer(&line) {
                if tx.send_blocking(Io::Line(out)).is_err() {
                    return;
                }
            }
        }
        done.store(true, Ordering::SeqCst);
        let _ = tx.send_blocking(Io::Exited("Agent ended".into()));
    })?;
    let unread = Arc::new(AtomicBool::new(false));
    Ok(Running { pid: None, stdin: stdin_tx, events, exited, unread })
}

/// `first` and what else waits, for one go of the UI: one redraw for a burst of chunks, but at
/// most [`BATCH`] lines and not much more than [`MAX_LINE`] bytes, so long lines do not hold it.
pub fn batch(first: Io, events: &async_channel::Receiver<Io>) -> Vec<Io> {
    let size = |io: &Io| match io {
        Io::Line(line) => line.len(),
        Io::Exited(_) => 0,
    };
    let mut bytes = size(&first);
    let mut batch = vec![first];
    while batch.len() < BATCH && bytes < MAX_LINE {
        match events.try_recv() {
            Ok(io) => {
                bytes += size(&io);
                batch.push(io);
            }
            Err(_) => break,
        }
    }
    batch
}

/// Hands each line of `from` to `each` (without its line end) until the end, an error, or `each`
/// says stop. A line longer than [`MAX_LINE`] is skipped whole.
pub fn read_lines(from: impl Read, mut each: impl FnMut(String) -> bool) {
    let mut reader = BufReader::new(from);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let read = (&mut reader).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf);
        match read {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.last() != Some(&b'\n') && buf.len() > MAX_LINE {
            // Too long: skip to its end.
            loop {
                buf.clear();
                match (&mut reader).take(64 * 1024).read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if buf.last() == Some(&b'\n') => break,
                    Ok(_) => {}
                }
            }
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        if !each(line.to_owned()) {
            return;
        }
    }
}

/// Asks the process group of `pid` to end. A group that is gone answers ESRCH, which is fine.
#[cfg(unix)]
fn term_group(pid: u32) {
    // SAFETY: a plain signal to the agent's own process group.
    unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
}

/// Ends process `pid` and what it started (a mod's command too, `manifold_mods::io`). `exited`, set
/// once it is reaped, keeps the late kill on Unix from reaching a group of the same id.
pub fn end_tree(pid: u32, exited: Arc<AtomicBool>) {
    #[cfg(unix)]
    {
        term_group(pid);
        // What does not end by itself in a moment is killed.
        let _ = thread::Builder::new().name("acp-kill".into()).spawn(move || {
            thread::sleep(Duration::from_secs(3));
            if !exited.load(Ordering::SeqCst) {
                // SAFETY: a plain signal to the agent's own process group.
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            }
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = exited;
        // By its place, never by a name a search could find elsewhere first.
        let root = std::env::var("SystemRoot").ok().filter(|r| !r.trim().is_empty());
        let taskkill = manifold_core::shell::system32(
            root.as_deref().unwrap_or(r"C:\Windows"),
            "taskkill.exe",
        );
        let _ = Command::new(taskkill)
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(input: &[u8]) -> Vec<String> {
        let mut got = Vec::new();
        read_lines(input, |l| {
            got.push(l);
            true
        });
        got
    }

    #[test]
    fn lines_come_without_their_ends_and_a_last_one_without_newline_counts() {
        assert_eq!(lines(b"a\r\nb\n\nc"), ["a", "b", "", "c"]);
        assert_eq!(lines(b""), Vec::<String>::new());
    }

    #[test]
    fn a_batch_ends_at_its_count_or_its_bytes() {
        let (tx, rx) = async_channel::unbounded();
        for _ in 0..BATCH + 10 {
            tx.send_blocking(Io::Line("x".into())).unwrap();
        }
        assert_eq!(batch(Io::Line("x".into()), &rx).len(), BATCH);
        let (tx, rx) = async_channel::unbounded();
        let half = "x".repeat(MAX_LINE / 2 + 1);
        for _ in 0..3 {
            tx.send_blocking(Io::Line(half.clone())).unwrap();
        }
        assert_eq!(batch(Io::Line(half), &rx).len(), 2);
        // What waits is taken whole, its end too.
        let (tx, rx) = async_channel::unbounded();
        tx.send_blocking(Io::Exited("Agent ended".into())).unwrap();
        assert_eq!(batch(Io::Line("x".into()), &rx).len(), 2);
    }

    #[test]
    fn a_line_past_the_limit_is_skipped_whole() {
        let mut input = vec![b'x'; MAX_LINE + 10];
        input.extend_from_slice(b"\nnext\n");
        assert_eq!(lines(&input), ["next"]);
    }

    /// The next thing the agent's side says.
    fn next(run: &Running) -> Io {
        next_of(run.events.clone())
    }

    fn next_of(events: async_channel::Receiver<Io>) -> Io {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(events.recv_blocking()));
        rx.recv_timeout(Duration::from_secs(10)).expect("the process answers").unwrap()
    }

    /// The pid in `marker`, once the script wrote it.
    #[cfg(unix)]
    fn child_of(marker: &Path) -> i32 {
        for _ in 0..200 {
            if let Some(pid) =
                std::fs::read_to_string(marker).ok().and_then(|s| s.trim().parse::<i32>().ok())
            {
                return pid;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("the child did not start");
    }

    /// Whether `pid` goes within 5 s: gone, or a zombie no init has reaped yet.
    #[cfg(unix)]
    fn ends(pid: i32) -> bool {
        for _ in 0..250 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let zombie =
                stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z'));
            // SAFETY: signal 0 only asks whether the process is there.
            if zombie || unsafe { libc::kill(pid, 0) } != 0 {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[cfg(unix)]
    #[test]
    fn a_process_talks_line_by_line_and_says_why_it_ended() {
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "read l; echo \"got $l\"; echo bye >&2; exit 3".into()],
        };
        let run = spawn(&launch, Path::new("/"), &[]).unwrap();
        run.send("hello".into());
        assert_eq!(next(&run), Io::Line("got hello".into()));
        assert_eq!(next(&run), Io::Exited("Agent exited with code 3: bye".into()));
    }

    #[cfg(unix)]
    #[test]
    fn the_environment_given_reaches_the_agent() {
        let script = "echo \"[$ACP_GIVEN][$HOME][$NoDefaultCurrentDirectoryInExePath]\"";
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] };
        let env = [("ACP_GIVEN".to_owned(), Some("7".to_owned())), ("HOME".to_owned(), None)];
        let run = spawn(&launch, Path::new("/"), &env).unwrap();
        assert_eq!(next(&run), Io::Line("[7][][1]".into()));
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_that_leaves_its_input_unread_is_ended_and_says_why() {
        let launch =
            Launch { program: "/bin/sh".into(), args: vec!["-c".into(), "sleep 60".into()] };
        let run = spawn(&launch, Path::new("/"), &[]).unwrap();
        // Past the pipe and the queue; never a wait here, whatever the agent does.
        for _ in 0..OUT_QUEUE * 3 {
            run.send("x".repeat(1024));
        }
        assert_eq!(next(&run), Io::Exited("Agent stopped reading its input".into()));
    }

    /// An npm shim (a `.cmd`) calls a bare `node`: never one in the agent's folder. A name on no
    /// `PATH` stands in for `node` here.
    #[cfg(windows)]
    #[test]
    fn an_npm_shim_never_runs_a_program_from_the_agents_folder() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("zzacpprobe.cmd"), "@echo PLANTED\r\n").unwrap();
        let bin = tempfile::tempdir().unwrap();
        let shim = bin.path().join("agent.cmd");
        // A batch that calls another without `call` never comes back: no SHIM-DONE after it.
        std::fs::write(&shim, "@zzacpprobe --version\r\n@echo SHIM-DONE\r\n").unwrap();
        // The counter-check: without the variable (the test may run in a pane that has it), cmd
        // runs the planted one.
        let open = Command::new(&shim)
            .current_dir(folder.path())
            .env_remove("NoDefaultCurrentDirectoryInExePath")
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&open.stdout).contains("PLANTED"), "{open:?}");
        let run = spawn(&Launch { program: shim, args: vec![] }, folder.path(), &[]).unwrap();
        let mut done = false;
        while let Io::Line(line) = next(&run) {
            assert_ne!(line.trim(), "PLANTED", "cmd ran node from the agent's folder");
            done |= line.trim() == "SHIM-DONE";
        }
        assert!(done, "the shim did not run to its end");
    }

    #[cfg(windows)]
    #[test]
    fn dropping_it_ends_the_whole_tree() {
        // cmd waits for its ping: the pipes close in time only when both end.
        let root = std::env::var("SystemRoot").unwrap();
        let cmd = manifold_core::shell::system32(&root, "cmd.exe");
        let args = vec!["/d".into(), "/c".into(), "ping -n 60 127.0.0.1 >nul".into()];
        let run = spawn(&Launch { program: cmd, args }, &std::env::temp_dir(), &[]).unwrap();
        let events = run.events.clone();
        drop(run);
        while let Io::Line(_) = next_of(events.clone()) {}
    }

    #[cfg(unix)]
    #[test]
    fn stderr_is_read_past_a_line_that_is_no_utf8_and_its_last_line_is_cut() {
        let script = "printf '\\377\\n' >&2; head -c 400 /dev/zero | tr '\\0' x >&2; exit 3";
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] };
        let run = spawn(&launch, Path::new("/"), &[]).unwrap();
        let why = format!("Agent exited with code 3: {}", "x".repeat(STDERR_LINE));
        assert_eq!(next(&run), Io::Exited(why));
    }

    #[cfg(unix)]
    #[test]
    fn dropping_it_ends_the_whole_group() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-pid");
        let script = format!("sleep 60 & echo $! > {}; wait", marker.display());
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script] };
        let run = spawn(&launch, dir.path(), &[]).unwrap();
        let pid = child_of(&marker);
        drop(run);
        assert!(ends(pid), "the agent's child outlived it");
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_that_ends_by_itself_takes_its_group_along() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-pid");
        // Its own output, so the agent's pipes close with the agent.
        let script = format!("sleep 60 >/dev/null 2>&1 & echo $! > {}", marker.display());
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script] };
        let run = spawn(&launch, dir.path(), &[]).unwrap();
        assert_eq!(next(&run), Io::Exited("Agent ended".into()));
        assert!(ends(child_of(&marker)), "the agent's child outlived it");
    }
}
