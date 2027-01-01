//! A program the app talks to line by line over its stdio (an MCP server): one thread writes the
//! app's lines, one reads the program's (bounded, so a line without end cannot fill the memory),
//! one keeps the last lines of stderr for the reason it ended. Dropping [`Running`] ends the
//! program and what it started (an npm shim's node): its process group on Unix, its tree on
//! Windows. A program seen to end by itself, its stdout closed, takes its process group along; one
//! that leaves too many of the app's lines unread is ended.

pub mod folder_id;
pub mod holds;

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A longer line from the program is dropped.
pub const MAX_LINE: usize = 16 * 1024 * 1024;
/// The program's lines that wait to be read, at most: so its reader holds at most this many
/// [`MAX_LINE`]s before the program waits too.
const QUEUE: usize = 16;
/// The app's lines that wait for the program to read them, at most. Past that the program is ended
/// and says why: a line dropped would break the protocol's order, and a wait would hold the app.
const OUT_QUEUE: usize = 1024;
/// The stderr lines kept.
const STDERR_TAIL: usize = 20;
/// The characters kept of each: the last one is the reason it ended.
const STDERR_LINE: usize = 300;

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// What the program's side says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Io {
    Line(String),
    /// Why it ended: its exit, and its last word on stderr ("exited with code 1: …").
    Exited(String),
}

pub struct Running {
    pid: u32,
    stdin: mpsc::SyncSender<String>,
    pub events: async_channel::Receiver<Io>,
    exited: Arc<AtomicBool>,
    /// The program left [`OUT_QUEUE`] lines unread and was ended for it.
    unread: Arc<AtomicBool>,
}

/// Tells whoever starts the next program when one is gone.
#[derive(Clone)]
pub struct Gone(Arc<dyn Fn() -> bool + Send + Sync>);

impl Gone {
    /// For a program that another process started: `is` says whether it has ended.
    pub fn when(is: impl Fn() -> bool + Send + Sync + 'static) -> Gone {
        Gone(Arc::new(is))
    }

    /// Waits until the program has ended, `most` at most. Never on the UI's thread.
    pub fn wait(&self, most: Duration) -> bool {
        let since = Instant::now();
        while !(self.0)() {
            if since.elapsed() >= most {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }
}

impl Running {
    pub fn gone(&self) -> Gone {
        let exited = self.exited.clone();
        Gone::when(move || exited.load(Ordering::SeqCst))
    }

    /// The program's process, for whoever has to know it again.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Writes `line` (one message, no newline) to the program, never waiting for it.
    pub fn send(&self, line: String) {
        if let Err(mpsc::TrySendError::Full(_)) = self.stdin.try_send(line)
            && !self.unread.swap(true, Ordering::SeqCst)
            && !self.exited.load(Ordering::SeqCst)
        {
            end_tree(self.pid, self.exited.clone());
        }
    }

    /// Ends the program and what it started, and waits for that, `most` at most. Whether the program
    /// has ended.
    pub fn end(self, most: Duration) -> bool {
        let (since, gone) = (Instant::now(), self.gone());
        #[cfg(windows)]
        if !self.exited.load(Ordering::SeqCst)
            && let Ok(mut kills) = taskkill(self.pid)
        {
            // The program goes before what it started does: whoever ends right after this would take
            // the kill along.
            while matches!(kills.try_wait(), Ok(None)) && since.elapsed() < most {
                thread::sleep(Duration::from_millis(20));
            }
            return gone.wait(most.saturating_sub(since.elapsed()));
        }
        drop(self);
        gone.wait(most.saturating_sub(since.elapsed()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.exited.load(Ordering::SeqCst) {
            end_tree(self.pid, self.exited.clone());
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
    // current folder first, where a cloned repository's `node.cmd` would run.
    // As for a terminal pane (`trunkr_core::shell::pane_env`).
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A group of its own, so the end reaches what it started.
        cmd.process_group(0);
    }
    // shortcut: on Windows what a dead program left behind stays, `taskkill /T` starts at the
    // program; a job object closes that, once a real one is seen to leave something.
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

    thread::Builder::new().name("process-write".into()).spawn(move || {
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
    thread::Builder::new().name("process-stderr".into()).spawn(move || {
        let _done = err_done;
        // Read to its end whatever comes: a closed pipe would fail the program's next write.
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
    thread::Builder::new().name("process-read".into()).spawn(move || {
        read_lines(stdout, |line| tx.send_blocking(Io::Line(line)).is_ok());
        let status = child.wait();
        // What it started ends with it. Here and not at the drop: by then the group's number can be
        // another program's.
        // shortcut: the program is reaped by now, so a pid wrap in this very moment could hit another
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
            _ if ended_unread.load(Ordering::SeqCst) => "stopped reading its input".to_owned(),
            Ok(s) => match s.code() {
                Some(0) => "ended".to_owned(),
                Some(code) => format!("exited with code {code}"),
                None => "was stopped".to_owned(),
            },
            Err(e) => format!("ended: {e}"),
        };
        let why = match last {
            Some(line) => format!("{why}: {}", line.trim()),
            None => why,
        };
        let _ = tx.send_blocking(Io::Exited(why));
    })?;
    Ok(Running { pid, stdin: stdin_tx, events, exited, unread })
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
    // SAFETY: a plain signal to the program's own process group.
    unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
}

/// Ends process `pid` and what it started. `exited`, set once it is reaped, keeps the late kill on
/// Unix from reaching a group of the same id.
fn end_tree(pid: u32, exited: Arc<AtomicBool>) {
    #[cfg(unix)]
    {
        term_group(pid);
        // What does not end by itself in a moment is killed.
        let _ = thread::Builder::new().name("process-kill".into()).spawn(move || {
            thread::sleep(Duration::from_secs(3));
            if !exited.load(Ordering::SeqCst) {
                // SAFETY: a plain signal to the program's own process group.
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            }
        });
    }
    #[cfg(windows)]
    {
        let _ = exited;
        let _ = taskkill(pid);
    }
}

/// Ends process `pid` and what it started, whatever job or group that is in. It takes a moment.
#[cfg(windows)]
pub fn taskkill(pid: u32) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    // By its place, never by a name a search could find elsewhere first.
    let root = std::env::var("SystemRoot").ok().filter(|r| !r.trim().is_empty());
    let taskkill =
        trunkr_core::shell::system32(root.as_deref().unwrap_or(r"C:\Windows"), "taskkill.exe");
    Command::new(taskkill)
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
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
    fn a_line_past_the_limit_is_skipped_whole() {
        let mut input = vec![b'x'; MAX_LINE + 10];
        input.extend_from_slice(b"\nnext\n");
        assert_eq!(lines(&input), ["next"]);
    }

    /// The next thing the program's side says.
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
        assert_eq!(next(&run), Io::Exited("exited with code 3: bye".into()));
    }

    #[cfg(unix)]
    #[test]
    fn the_environment_given_reaches_the_program() {
        let script = "echo \"[$PROCESS_GIVEN][$HOME][$NoDefaultCurrentDirectoryInExePath]\"";
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] };
        let env = [("PROCESS_GIVEN".to_owned(), Some("7".to_owned())), ("HOME".to_owned(), None)];
        let run = spawn(&launch, Path::new("/"), &env).unwrap();
        assert_eq!(next(&run), Io::Line("[7][][1]".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_leaves_its_input_unread_is_ended_and_says_why() {
        let launch =
            Launch { program: "/bin/sh".into(), args: vec!["-c".into(), "sleep 60".into()] };
        let run = spawn(&launch, Path::new("/"), &[]).unwrap();
        // Past the pipe and the queue; never a wait here, whatever the program does.
        for _ in 0..OUT_QUEUE * 3 {
            run.send("x".repeat(1024));
        }
        assert_eq!(next(&run), Io::Exited("stopped reading its input".into()));
    }

    /// An npm shim (a `.cmd`) calls a bare `node`: never one in the folder it runs in. A name on no
    /// `PATH` stands in for `node` here.
    #[cfg(windows)]
    #[test]
    fn an_npm_shim_never_runs_a_program_from_its_folder() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("zzprocessprobe.cmd"), "@echo PLANTED\r\n").unwrap();
        let bin = tempfile::tempdir().unwrap();
        let shim = bin.path().join("server.cmd");
        // A batch that calls another without `call` never comes back: no SHIM-DONE after it.
        std::fs::write(&shim, "@zzprocessprobe --version\r\n@echo SHIM-DONE\r\n").unwrap();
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
            assert_ne!(line.trim(), "PLANTED", "cmd ran node from its folder");
            done |= line.trim() == "SHIM-DONE";
        }
        assert!(done, "the shim did not run to its end");
    }

    #[cfg(windows)]
    #[test]
    fn dropping_it_ends_the_whole_tree() {
        // cmd waits for its ping: the pipes close in time only when both end.
        let root = std::env::var("SystemRoot").unwrap();
        let cmd = trunkr_core::shell::system32(&root, "cmd.exe");
        let args = vec!["/d".into(), "/c".into(), "ping -n 60 127.0.0.1 >nul".into()];
        let run = spawn(&Launch { program: cmd, args }, &std::env::temp_dir(), &[]).unwrap();
        let (events, gone) = (run.events.clone(), run.gone());
        assert!(!gone.wait(Duration::ZERO), "it runs still");
        drop(run);
        assert!(gone.wait(Duration::from_secs(10)), "nobody hears that it is gone");
        while let Io::Line(_) = next_of(events.clone()) {}
    }

    #[cfg(unix)]
    #[test]
    fn stderr_is_read_past_a_line_that_is_no_utf8_and_its_last_line_is_cut() {
        let script = "printf '\\377\\n' >&2; head -c 400 /dev/zero | tr '\\0' x >&2; exit 3";
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script.into()] };
        let run = spawn(&launch, Path::new("/"), &[]).unwrap();
        let why = format!("exited with code 3: {}", "x".repeat(STDERR_LINE));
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
        assert!(ends(pid), "the program's child outlived it");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_ends_by_itself_takes_its_group_along() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-pid");
        // Its own output, so the program's pipes close with the program.
        let script = format!("sleep 60 >/dev/null 2>&1 & echo $! > {}", marker.display());
        let launch = Launch { program: "/bin/sh".into(), args: vec!["-c".into(), script] };
        let run = spawn(&launch, dir.path(), &[]).unwrap();
        assert_eq!(next(&run), Io::Exited("ended".into()));
        assert!(ends(child_of(&marker)), "the program's child outlived it");
    }
}
