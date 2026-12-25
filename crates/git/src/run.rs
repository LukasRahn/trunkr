//! One git process: what a call says and may take, how it is started, watched and ended.
//!
//! Nothing here decides whether git may run in a folder: that is [`crate::service::Git`]'s, whose
//! guarded `run` is the only caller of a [`Run`].

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::sftp::visible_name;

/// In front of every git call: switches off `core.fsmonitor`, a command `git status` would start.
/// It carries into submodules too.
pub const UNTRUSTED_REPO_ARGS: [&str; 2] = ["-c", "core.fsmonitor="];

/// One call of git.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub args: &'a [&'a str],
    pub cwd: &'a str,
    pub opts: &'a Opts,
    /// What git reads on its stdin. `None`: nothing, and no terminal either.
    pub stdin: Option<&'a [u8]>,
    /// The caller's hold on a call that takes long.
    pub watch: Option<&'a Watch>,
}

impl<'a> Call<'a> {
    /// `git <args>` in `cwd`, with nothing on its stdin and nobody watching.
    pub fn new(args: &'a [&'a str], cwd: &'a str, opts: &'a Opts) -> Call<'a> {
        Call { args, cwd, opts, stdin: None, watch: None }
    }
}

/// How long one call may take, what it adds to the environment, and how much of each output it
/// keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
    pub timeout: Duration,
    pub env: &'static [(&'static str, &'static str)],
    /// Past this many bytes the rest is read and dropped ([`Output::cut`]).
    pub max_out: usize,
}

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// More than any answer of these calls needs, and the memory stays bounded.
const MAX_OUT: usize = 64 * MIB;

const MINUTE: u64 = 60;

/// Refs and ids: they finish in milliseconds.
pub const LOCAL: Opts = Opts { timeout: Duration::from_secs(4), env: &[], max_out: MAX_OUT };

/// A status, a diff or a log over the whole repository: a status re-hashes a worktree, which takes
/// longer than [`LOCAL`] in a large one.
pub const SCAN: Opts = Opts { timeout: Duration::from_secs(20), env: &[], max_out: 16 * MIB };

/// One file's diff: past this it is not shown anyway.
pub const FILE: Opts = Opts { max_out: MIB, ..SCAN };

/// Calls that write the index, refs or the working tree. In a large repository with a virus scan
/// they outlast [`LOCAL`], and a kill half way leaves a half-filled worktree or a stale
/// `index.lock`. No prompt: a password nobody can type fails at once instead of waiting.
pub const WRITE: Opts = Opts {
    timeout: Duration::from_secs(MINUTE),
    env: &[("GIT_TERMINAL_PROMPT", "0")],
    max_out: MAX_OUT,
};

/// Calls that run the repository's hooks, which may build and test: longer than [`WRITE`]. Nobody
/// sees an editor git would open, so each one takes the text as it is.
pub const HOOKS: Opts = Opts {
    timeout: Duration::from_secs(10 * MINUTE),
    env: &[("GIT_TERMINAL_PROMPT", "0"), ("GIT_EDITOR", "true"), ("GIT_SEQUENCE_EDITOR", "true")],
    max_out: MAX_OUT,
};

/// Over the network. Long, as a credential helper may open its sign-in window. Which of this and
/// [`NET_BATCH`] a call takes is [`crate::service::Git::net`]'s.
pub const NET: Opts = HOOKS;

/// [`NET`] for the ssh git starts by itself: without a terminal it would ask for a password on a
/// console nobody sees, so it fails instead.
pub const NET_BATCH: Opts = Opts {
    env: &[
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_EDITOR", "true"),
        ("GIT_SEQUENCE_EDITOR", "true"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
    ],
    ..NET
};

/// A whole repository over the network, from an address the user typed: only the two protocols such
/// an address may name.
pub const CLONE: Opts = Opts {
    timeout: Duration::from_secs(60 * MINUTE),
    env: &[
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ALLOW_PROTOCOL", "https:ssh"),
        ("SSH_ASKPASS_REQUIRE", "never"),
    ],
    max_out: MAX_OUT,
};

/// [`CLONE`] for the ssh git starts by itself, as [`NET_BATCH`].
pub const CLONE_BATCH: Opts = Opts {
    env: &[
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ALLOW_PROTOCOL", "https:ssh"),
        ("SSH_ASKPASS_REQUIRE", "never"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
    ],
    ..CLONE
};

/// The caller's hold on a running call: it can end it, and read what git said last. One per job; a
/// job of several calls hands the same one to each.
#[derive(Clone, Default)]
pub struct Watch(Arc<Watched>);

#[derive(Default)]
struct Watched {
    cancel: AtomicBool,
    line: Mutex<String>,
}

impl Watch {
    /// Ends the call that runs, with all it started, and every later one before it starts.
    pub fn cancel(&self) {
        self.0.cancel.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::Relaxed)
    }

    /// The last line git wrote to its stderr ("Receiving objects:  43% (3/7)"), fit to be shown
    /// ([`one_line`]). Empty before the first.
    pub fn line(&self) -> String {
        self.0.line.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn said(&self, line: &[u8]) {
        let line = one_line(String::from_utf8_lossy(line).trim());
        *self.0.line.lock().unwrap_or_else(PoisonError::into_inner) = line;
    }
}

/// What one git run printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// More came on stdout than [`Opts::max_out`]: it is the start of the answer, not all of it.
    pub cut: bool,
}

/// git did not run to an exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// git could not start (not installed), or ended without an exit code.
    Spawn,
    /// Killed at its timeout. That says nothing about git being there: a cold disk or a virus scan
    /// can take one call past it.
    TimedOut,
    /// Killed because its [`Watch`] was cancelled.
    Cancelled,
}

/// Runs one call of git ([`run_git`], or a fake in tests).
pub type Run = Box<dyn Fn(&Call) -> Result<Output, Failed> + Send + Sync>;

/// The real [`Run`]: `git` by its absolute path ([`git_program`]), no shell, no console window.
/// `opts.timeout` covers the whole call, the pipes included: a hook or filter that leaves a
/// process behind holding them must not hold the caller. At the timeout, and when the call's
/// [`Watch`] is cancelled, git ends with all it started ([`Tree`]), and with them the threads that
/// drain the pipes. It repeats [`UNTRUSTED_REPO_ARGS`] at the spawn: the service puts them in front
/// already, but twice costs git nothing and survives a caller that forgot.
pub fn run_git(call: &Call) -> Result<Output, Failed> {
    let cancelled = || call.watch.is_some_and(Watch::cancelled);
    if cancelled() {
        return Err(Failed::Cancelled);
    }
    let deadline = Instant::now() + call.opts.timeout;
    let mut child = command(call).ok_or(Failed::Spawn)?.spawn().map_err(|_| Failed::Spawn)?;
    let tree = Tree::of(&child);
    // Every pipe has a thread of its own: git may print before it has read all, and a full pipe
    // must not stall it.
    if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), call.stdin) {
        let bytes = bytes.to_vec();
        // Closed at the end, which is git's end of input. A git that wants no more fails the write.
        thread::spawn(move || pipe.write_all(&bytes));
    }
    let stdout = drain(child.stdout.take(), call.opts.max_out, None);
    let stderr = drain(child.stderr.take(), call.opts.max_out, call.watch.cloned());
    let status = loop {
        let failed = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if cancelled() => Failed::Cancelled,
            Ok(None) if Instant::now() >= deadline => Failed::TimedOut,
            Ok(None) => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(_) => return Err(Failed::Spawn),
        };
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed);
    };
    let code = status.code().ok_or(Failed::Spawn)?;
    // git is done, but something it started may still hold its output.
    let rest = |pipe: mpsc::Receiver<Drained>| loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match pipe.recv_timeout(left.min(Duration::from_millis(20))) {
            Ok(drained) => return Ok(drained),
            Err(_) if cancelled() => return Err(Failed::Cancelled),
            Err(mpsc::RecvTimeoutError::Timeout) if !left.is_zero() => {}
            Err(_) => return Err(Failed::TimedOut),
        }
    };
    let drained = rest(stdout).and_then(|stdout| Ok((stdout, rest(stderr)?)));
    let (stdout, stderr) = drained.inspect_err(|_| tree.kill())?;
    Ok(Output { code, stdout: text(&stdout.bytes), stderr: text(&stderr.bytes), cut: stdout.cut })
}

/// What git itself drops when it moves into another repository (`git rev-parse
/// --local-env-vars`), and `GIT_NAMESPACE`, which picks the refs git reads. Started from a hook or
/// a shell with `GIT_DIR` set, the root probe would answer for that, not the folder
/// [`crate::preflight`] read. Without `GIT_CONFIG_COUNT` git reads no `GIT_CONFIG_KEY_<n>`. Kept:
/// the user's own settings that name no repository (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`,
/// `GIT_CEILING_DIRECTORIES`), which the git they type in a pane goes by too.
const REPO_ENV: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// git's messages are matched here and shown in an English app. A system without that locale falls
/// back to its plain one, which is English too.
const ENGLISH: [(&str, &str); 3] =
    [("LANGUAGE", "en"), ("LC_ALL", "en_US.UTF-8"), ("LANG", "en_US.UTF-8")];

/// What [`run_git`] starts. `None`: no git on PATH.
fn command(call: &Call) -> Option<Command> {
    let mut cmd = Command::new(git_program()?);
    cmd.args(UNTRUSTED_REPO_ARGS);
    // Without it git takes a file past 260 characters for a deleted one, and a commit of
    // everything would delete it from the repository.
    if cfg!(windows) {
        cmd.args(["-c", "core.longpaths=true"]);
    }
    cmd.args(call.args).current_dir(call.cwd);
    for var in REPO_ENV {
        cmd.env_remove(var);
    }
    cmd.envs(ENGLISH).envs(call.opts.env.iter().copied());
    cmd.stdin(if call.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // A session of its own: no terminal for a prompt to wait on, and one process group to end.
    #[cfg(unix)]
    trunkr_core::ssh::own_session(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: git is a console program, and the app has no console to lend it.
        cmd.creation_flags(0x0800_0000);
    }
    Some(cmd)
}

/// git and everything it started, to end together at a timeout: a killed `git fetch` would leave
/// its `ssh`, a hook or a filter running, holding the pipes and maybe a prompt. On Unix git leads
/// a session of its own ([`command`]), so its process group is the tree.
#[cfg(unix)]
struct Tree(libc::pid_t);

#[cfg(unix)]
impl Tree {
    fn of(child: &Child) -> Tree {
        Tree(child.id() as libc::pid_t)
    }

    /// shortcut: once git itself is reaped, a pid wrap in this very moment could hit another
    /// group (as in `trunkr_process`); `waitid` with WNOWAIT closes that, should it ever matter.
    fn kill(&self) {
        // SAFETY: a plain signal to git's own process group.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

/// On Windows, a job: what git starts joins it too. Not kill-on-close, so what git leaves running
/// on purpose after a normal end (a credential cache) stays.
///
/// shortcut: git joins right after the spawn, so a child it starts before that stays outside (the
/// Git for Windows launcher starts the real git within milliseconds). Should that ever show:
/// spawn with CREATE_SUSPENDED, join, then resume git's thread (a Toolhelp32 thread snapshot,
/// `OpenThread` with THREAD_SUSPEND_RESUME, `ResumeThread`).
#[cfg(windows)]
struct Tree(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Tree {
    fn of(child: &Child) -> Tree {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: a fresh job, closed below or in `drop`; the child's handle is open while `child`
        // is.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() && AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0
            {
                CloseHandle(job);
                return Tree(std::ptr::null_mut());
            }
            Tree(job)
        }
    }

    fn kill(&self) {
        if !self.0.is_null() {
            // SAFETY: the job's handle is open until `drop`.
            unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: opened in `of`, closed only here.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

/// `git` on PATH, by its absolute path. On Unix a bare name is looked up AFTER the change into
/// the opened folder, so a relative PATH entry (`.`, an empty one) would run that folder's own
/// `git` before any trust decision: only absolute entries count.
#[cfg(unix)]
fn git_program() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    let dirs = std::env::split_paths(&path).filter(|dir| dir.is_absolute());
    let executable = |git: &PathBuf| {
        git.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    dirs.map(|dir| dir.join("git")).find(executable)
}

/// Windows never looks in the current folder for a program, so the name is enough.
#[cfg(not(unix))]
fn git_program() -> Option<PathBuf> {
    Some(PathBuf::from("git"))
}

/// What came through one pipe.
#[derive(Debug, Default, PartialEq, Eq)]
struct Drained {
    bytes: Vec<u8>,
    /// More came than `bytes` holds.
    cut: bool,
}

/// Reads a pipe to its end on a thread of its own, hands over its first `max` bytes and tells
/// `watch` each line as it comes. The rest is read and dropped: git must not stall on a full pipe.
fn drain(
    pipe: Option<impl Read + Send + 'static>,
    max: usize,
    watch: Option<Watch>,
) -> mpsc::Receiver<Drained> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Drained::default();
        let mut open = Vec::new();
        let mut buf = vec![0; 64 * KIB];
        if let Some(mut pipe) = pipe {
            loop {
                let read = match pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => &buf[..n],
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let room = max - kept.bytes.len();
                kept.bytes.extend_from_slice(&read[..read.len().min(room)]);
                kept.cut |= read.len() > room;
                if let Some(watch) = &watch
                    && let Some(line) = last_line(&mut open, read)
                {
                    watch.said(&line);
                }
            }
        }
        if let Some(watch) = watch.filter(|_| !open.trim_ascii().is_empty()) {
            watch.said(&open);
        }
        let _ = tx.send(kept);
    });
    rx
}

/// The last line `read` ends, blank ones aside; what comes after it stays in `open` for the next
/// read. git ends a line of progress with `\r`.
fn last_line(open: &mut Vec<u8>, read: &[u8]) -> Option<Vec<u8>> {
    let mut last = None;
    for &b in read {
        if !matches!(b, b'\r' | b'\n') {
            // A line without an end keeps its start.
            if open.len() < 4 * KIB {
                open.push(b);
            }
            continue;
        }
        let line = std::mem::take(open);
        if !line.trim_ascii().is_empty() {
            last = Some(line);
        }
    }
    last
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The most of a line of git's that is shown: any message of git's own fits.
const MAX_LINE: usize = 300;

/// A line of git's as it may be shown. A hook or a server may have written it: no control or bidi
/// character is in force ([`visible_name`]), and it is cut at [`MAX_LINE`] characters. An address
/// in it loses its sign-in ([`strip_credentials`]).
pub(crate) fn one_line(line: &str) -> String {
    let line = visible_name(&strip_credentials(line));
    match line.char_indices().nth(MAX_LINE) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// `line` without the sign-in of any address in it: a remote may be written as
/// `https://name:password@host/x` or `https://token@host/x`, and git's messages quote it. A user
/// alone (`ssh://git@host/x`) is no secret and stays.
pub fn strip_credentials(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let scheme = before[..at].rsplit(|c: char| !c.is_ascii_alphanumeric()).next();
        let http =
            scheme.is_some_and(|s| ["http", "https"].iter().any(|h| s.eq_ignore_ascii_case(h)));
        let word = after.split(char::is_whitespace).next().unwrap_or_default();
        let host = word.split(['/', '?', '#']).next().unwrap_or_default();
        // A password written with its own `/` or `#` ends the host early: up to the last `@` then.
        let end = host.rfind('@').or_else(|| word.rfind('@').filter(|_| host.contains(':')));
        rest = match end {
            Some(end) if http || after[..end].contains(':') => &after[end + 1..],
            _ => after,
        };
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn git_gets_none_of_the_repository_variables_of_the_app_s_own_environment() {
        let cmd = command(&Call::new(&["pull"], ".", &NET)).expect("git on PATH");
        let envs: Vec<_> = cmd.get_envs().collect();
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_CONFIG_COUNT"] {
            assert!(REPO_ENV.contains(&var), "{var}");
        }
        for var in REPO_ENV {
            assert!(envs.contains(&(OsStr::new(var), None)), "{var} reaches git");
        }
        for (var, value) in [("GIT_TERMINAL_PROMPT", "0"), ("LC_ALL", "en_US.UTF-8")] {
            assert!(envs.contains(&(OsStr::new(var), Some(OsStr::new(value)))), "{var}");
        }
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args[..2], UNTRUSTED_REPO_ARGS.map(OsStr::new));
        assert_eq!(args.last(), Some(&OsStr::new("pull")));
        assert_eq!(args.contains(&OsStr::new("core.longpaths=true")), cfg!(windows));
    }

    #[test]
    fn an_output_past_its_limit_is_cut_and_says_so() {
        let drained = |bytes: &'static [u8]| {
            drain(Some(bytes), 3, None).recv_timeout(Duration::from_secs(5)).unwrap()
        };
        assert_eq!(drained(b"abc"), Drained { bytes: b"abc".into(), cut: false });
        assert_eq!(drained(b"abcdef"), Drained { bytes: b"abc".into(), cut: true });
        assert_eq!(drained(b""), Drained::default());
    }

    #[test]
    fn the_watch_has_the_last_line_whatever_pieces_it_came_in() {
        let mut open = Vec::new();
        assert_eq!(
            last_line(&mut open, b"Cloning into 'x'...\nReceiving:  4"),
            Some(b"Cloning into 'x'...".into())
        );
        assert_eq!(last_line(&mut open, b"3% (3/7)"), None);
        assert_eq!(last_line(&mut open, b"   \r"), Some(b"Receiving:  43% (3/7)   ".into()));
        assert_eq!(last_line(&mut open, b"\r\n  \n"), None, "a blank line says nothing");
        let watch = Watch::default();
        assert_eq!(watch.line(), "");
        let said: &[u8] = b"Receiving:  43% (3/7)   \rfatal: https://me:pw@host/x \x1b[2J";
        drain(Some(said), 5, Some(watch.clone())).recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(watch.line(), "fatal: https://host/x \u{241b}[2J", "past the limit, and no end");
    }

    #[test]
    fn an_address_loses_its_sign_in() {
        for (line, shown) in [
            (
                "unable to access 'https://me:pw@host/x.git/': no",
                "unable to access 'https://host/x.git/': no",
            ),
            ("https://ghp_token@github.com/o/r", "https://github.com/o/r"),
            ("HTTPS://a:b@h/x and http://t@h/y", "HTTPS://h/x and http://h/y"),
            ("ssh://me:pw@host:22/x", "ssh://host:22/x"),
            ("https://me:p@ss@host/x", "https://host/x"),
            ("https://me:pa/s#s@host/x", "https://host/x"),
            // No secret in these.
            ("ssh://git@host/x", "ssh://git@host/x"),
            ("git@host:x and https://host/@scope/x", "git@host:x and https://host/@scope/x"),
            ("a plain line, a@b", "a plain line, a@b"),
        ] {
            assert_eq!(strip_credentials(line), shown);
        }
    }
}
