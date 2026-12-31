//! One process of git, or of GitHub's `gh`: what a call says and may take, how it is started,
//! watched and ended.
//!
//! Nothing here decides whether git may run in a folder: that is [`crate::service::Git`]'s, whose
//! guarded `run` is the only caller of a [`Run`] of git. gh never runs in a repository
//! ([`run_gh`]), and neither does what [`run_program`] runs.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use trunkr_core::git_names::REPO_ENV;
use trunkr_core::sftp::visible_name;

/// In front of every git call: switches off `core.fsmonitor`, a command `git status` would start.
/// It carries into submodules too.
pub const UNTRUSTED_REPO_ARGS: [&str; 2] = ["-c", "core.fsmonitor="];

/// One call of git or of gh.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub args: &'a [&'a str],
    pub cwd: &'a str,
    pub opts: &'a Opts,
    /// What git reads on its stdin. `None`: nothing, and no terminal either.
    pub stdin: Option<&'a [u8]>,
    /// The caller's hold on a call that takes long.
    pub watch: Option<&'a Watch>,
    /// Of a longer stdout than [`Opts::max_out`] its end is kept, not its start.
    pub tail: bool,
    /// The file git makes on this disk before all else and takes away at its end. One that has to be
    /// ended leaves it, and with it the word to every later git that this one still runs.
    pub lock: Option<&'a Path>,
    /// Takes stdout byte for byte, and the answer's text stays empty: a picture is no text. Only of
    /// a git on this disk; a server's leaves it empty.
    pub raw: Option<&'a Mutex<Vec<u8>>>,
}

impl<'a> Call<'a> {
    /// `git <args>` in `cwd`, with nothing on its stdin and nobody watching.
    pub fn new(args: &'a [&'a str], cwd: &'a str, opts: &'a Opts) -> Call<'a> {
        Call { args, cwd, opts, stdin: None, watch: None, tail: false, lock: None, raw: None }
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

/// One version of a picture.
pub const PICTURE: Opts = Opts { max_out: 40 * MIB, ..SCAN };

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

/// A question to GitHub.
pub const GH: Opts = Opts { timeout: Duration::from_secs(30), env: &[], max_out: 16 * MIB };

/// Something done at GitHub. Longer than [`GH`]: one that is given up half way may be done all the
/// same.
pub const GH_WRITE: Opts = Opts { timeout: Duration::from_secs(MINUTE), ..GH };

/// The log of a check, which gh fetches whole.
pub const GH_LOG: Opts = Opts { timeout: Duration::from_secs(2 * MINUTE), max_out: 8 * MIB, ..GH };

/// The caller's hold on a running call: it can end it, and read what git said last. One per job; a
/// job of several calls hands the same one to each.
#[derive(Clone, Default)]
pub struct Watch(Arc<Watched>);

#[derive(Default)]
struct Watched {
    cancel: AtomicBool,
    line: Mutex<String>,
    began: Mutex<Option<Instant>>,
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
    /// ([`one_line`]). Empty before the first, and for a call on a server.
    pub fn line(&self) -> String {
        self.0.line.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A call on a server, which waited for its turn, runs from now on.
    pub fn begins(&self) {
        *self.0.began.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }

    /// When the last call that had to wait for its turn began.
    pub(crate) fn began(&self) -> Option<Instant> {
        *self.0.began.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// More came on stdout than [`Opts::max_out`]: it is the start of the answer, or its end
    /// ([`Call::tail`]), not all of it.
    pub cut: bool,
}

/// The program did not run to an exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// There is no such program.
    Spawn,
    /// It is there and could not start, or ended without an exit code.
    Broken,
    /// Killed at its timeout. That says nothing about git being there: a cold disk or a virus scan
    /// can take one call past it.
    TimedOut,
    /// Killed because its [`Watch`] was cancelled.
    Cancelled,
    /// The folder to run in is not there. Only a server's git says so: here it is [`Self::Broken`].
    NoFolder,
    /// The connection to the server is gone, or was not there. What ran may have done its work.
    Lost,
    /// It was not started: the folder is being renamed ([`crate::folder_move`]).
    Held,
}

/// Runs one call of git ([`run_git`], or a server's) or of gh ([`run_gh`]), or a fake in tests.
pub type Run = Box<dyn Fn(&Call) -> Result<Output, Failed> + Send + Sync>;

/// The real [`Run`] of git: `git` by its absolute path ([`git_program`]). It repeats
/// [`UNTRUSTED_REPO_ARGS`] at the spawn: the service puts them in front already, but twice costs git
/// nothing and survives a caller that forgot.
pub fn run_git(call: &Call) -> Result<Output, Failed> {
    finish(git_command(call), call)
}

/// The real [`Run`] of gh, by the path [`gh_program`] found. `call.cwd` is a folder of the app's own,
/// never a repository, and a git that gh starts finds none either ([`GH_ENV`]).
pub fn run_gh(program: &Path, call: &Call) -> Result<Output, Failed> {
    finish(Some(gh_command(program, call)), call)
}

/// Runs another program of the user's once, as git is run: in the call's folder, watched, and ended
/// with all it started. `prepare` gives it its arguments and its environment.
pub fn run_program(
    program: &Path,
    call: &Call,
    prepare: impl FnOnce(&mut Command),
) -> Result<Output, Failed> {
    let mut cmd = command(program, call);
    prepare(&mut cmd);
    finish(Some(cmd), call)
}

/// Runs `command`, no shell, no console window. `None`: there is no such program.
/// `opts.timeout` covers the whole call, the pipes included: a hook or filter that leaves a
/// process behind holding them must not hold the caller. At the timeout, and when the call's
/// [`Watch`] is cancelled, git ends with all it started ([`Tree`]), and with them the threads that
/// drain the pipes.
fn finish(command: Option<Command>, call: &Call) -> Result<Output, Failed> {
    let cancelled = || call.watch.is_some_and(Watch::cancelled);
    if cancelled() {
        return Err(Failed::Cancelled);
    }
    let deadline = Instant::now() + call.opts.timeout;
    // One that stands by now is another git's, and this one gives up at once.
    let lock = call.lock.filter(|lock| is_missing(lock));
    let mut command = command.ok_or(Failed::Spawn)?;
    let mut child = command.spawn().map_err(|e| {
        // Unix says the same of a folder that is not there. Windows does not, and here it gets the
        // program's name alone.
        let program = || cfg!(windows) || is_missing(command.get_program().as_ref());
        match e.kind() == io::ErrorKind::NotFound && program() {
            true => Failed::Spawn,
            false => Failed::Broken,
        }
    })?;
    let tree = Tree::of(&child);
    // Every pipe has a thread of its own: git may print before it has read all, and a full pipe
    // must not stall it.
    if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), call.stdin) {
        let bytes = bytes.to_vec();
        // Closed at the end, which is git's end of input. A git that wants no more fails the write.
        thread::spawn(move || pipe.write_all(&bytes));
    }
    let max = call.opts.max_out;
    let stdout = drain(child.stdout.take(), Keep { max, tail: call.tail }, None);
    let stderr = drain(child.stderr.take(), Keep { max, tail: false }, call.watch.cloned());
    let status = loop {
        let failed = match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if cancelled() => Failed::Cancelled,
            Ok(None) if Instant::now() >= deadline => Failed::TimedOut,
            Ok(None) => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(_) => return Err(Failed::Broken),
        };
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        lock.inspect(|lock| drop_lock(lock));
        return Err(failed);
    };
    let code = status.code().ok_or(Failed::Broken)?;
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
    let cut = stdout.cut;
    let stdout = match call.raw {
        Some(raw) => {
            *raw.lock().unwrap_or_else(PoisonError::into_inner) = stdout.bytes;
            String::new()
        }
        None => text(&stdout.bytes),
    };
    Ok(Output { code, stdout, stderr: text(&stderr.bytes), cut })
}

fn is_missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// Takes away the lock of a git that was ended. On Windows it cannot go before all of that git has:
/// what was started may be a program that starts the real one.
fn drop_lock(lock: &Path) {
    for wait in [10, 20, 50, 100, 200] {
        match fs::remove_file(lock) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                thread::sleep(Duration::from_millis(wait));
            }
            _ => return,
        }
    }
}

/// git's messages are matched here and shown in an English app. Its letters are UTF-8, by which a
/// search finds "Über" for "über": Linux has the plain locale of that kind everywhere, but the
/// American one only where somebody made it.
const LOCALE: &str = if cfg!(target_os = "linux") { "C.UTF-8" } else { "en_US.UTF-8" };
pub(crate) const ENGLISH: [(&str, &str); 3] =
    [("LANGUAGE", "en"), ("LC_ALL", LOCALE), ("LANG", LOCALE)];

/// What gh gets of its environment besides its own (its sign-in, a proxy). A git it starts finds no
/// repository, so neither one's settings nor its hooks: `GIT_DIR` names a folder that is not there.
/// It asks nothing, looks for no new version, colours nothing and tells nobody that it was used.
pub const GH_ENV: [(&str, &str); 10] = [
    ("GIT_DIR", "trunkr-none"),
    ("GH_PROMPT_DISABLED", "1"),
    ("GH_NO_UPDATE_NOTIFIER", "1"),
    ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"),
    ("GH_SPINNER_DISABLED", "1"),
    ("GH_TELEMETRY", "false"),
    ("GH_PAGER", ""),
    ("GH_DEBUG", ""),
    ("GH_FORCE_TTY", ""),
    ("NO_COLOR", "1"),
];

/// What gh does not get. A repository or a host named here would be taken for the one a call names. And
/// a token without a host would go to whatever host a remote names: a sign-in made with gh itself goes
/// to its own alone.
const GH_WITHOUT: [&str; 5] =
    ["GH_REPO", "GH_HOST", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN", "CLICOLOR_FORCE"];

/// What [`run_git`] starts. `None`: no git on PATH.
fn git_command(call: &Call) -> Option<Command> {
    let mut cmd = command(&git_program()?, call);
    cmd.args(UNTRUSTED_REPO_ARGS);
    // Without it git takes a file past 260 characters for a deleted one, and a commit of
    // everything would delete it from the repository.
    if cfg!(windows) {
        cmd.args(["-c", "core.longpaths=true"]);
    }
    cmd.args(call.args);
    Some(cmd)
}

/// What [`run_gh`] starts.
fn gh_command(program: &Path, call: &Call) -> Command {
    let mut cmd = command(program, call);
    for var in GH_WITHOUT {
        cmd.env_remove(var);
    }
    cmd.envs(GH_ENV).args(call.args);
    cmd
}

/// `program` in the call's folder and environment, without its arguments.
fn command(program: &Path, call: &Call) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(call.cwd);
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
    cmd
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
    let path = std::env::var_os("PATH")?;
    let dirs = std::env::split_paths(&path).filter(|dir| dir.is_absolute());
    dirs.map(|dir| dir.join("git")).find(|git| is_program(git) && !stands_in(git))
}

/// Whether `git` only stands in for one: without Apple's developer tools `/usr/bin/git` opens the
/// system's dialog that offers them, at every call. Asked until they are there.
#[cfg(unix)]
fn stands_in(git: &Path) -> bool {
    static THERE: AtomicBool = AtomicBool::new(!cfg!(target_os = "macos"));
    if git != Path::new("/usr/bin/git") || THERE.load(Ordering::Relaxed) {
        return false;
    }
    // It opens no dialog.
    let there = has_tools(Path::new("/usr/bin/xcode-select"), &["-p"], "/");
    THERE.store(there, Ordering::Relaxed);
    !there
}

/// Whether Apple's developer tools are there, by the word of `program`. Where it says nothing, git
/// says itself what is wrong.
#[cfg(any(unix, test))]
fn has_tools(program: &Path, args: &[&str], cwd: &str) -> bool {
    let said = run_program(program, &Call::new(args, cwd, &LOCAL), |cmd| {
        cmd.args(args);
    });
    said.map_or(true, |out| out.code == 0)
}

/// Windows never looks in the current folder for a program, so the name is enough.
#[cfg(not(unix))]
fn git_program() -> Option<PathBuf> {
    Some(PathBuf::from("git"))
}

/// Where gh is: in an absolute folder of `path`, the PATH, else where its installers put it (an app
/// started from the desktop may have a shorter PATH than a shell). On Windows only a program counts,
/// no script of that name. `programs`: Windows' `%ProgramFiles%`.
pub fn gh_program(path: Option<OsString>, programs: Option<OsString>) -> Option<PathBuf> {
    let path = path.unwrap_or_default();
    let dirs = std::env::split_paths(&path).filter(|dir| dir.is_absolute());
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let mut there: Vec<PathBuf> = dirs.map(|dir| dir.join(name)).collect();
    if cfg!(windows) {
        there.extend(programs.map(|dir| PathBuf::from(dir).join("GitHub CLI").join(name)));
    } else {
        there.extend(["/opt/homebrew/bin/gh", "/usr/local/bin/gh"].map(PathBuf::from));
    }
    there.into_iter().find(|gh| is_program(gh))
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.is_file()
}

/// What came through one pipe.
#[derive(Debug, Default, PartialEq, Eq)]
struct Drained {
    bytes: Vec<u8>,
    /// More came than `bytes` holds.
    cut: bool,
}

/// What is kept of a pipe: so many bytes of its start, or of its end.
#[derive(Clone, Copy)]
struct Keep {
    max: usize,
    tail: bool,
}

impl Drained {
    fn take(&mut self, read: &[u8], keep: Keep) {
        if keep.tail {
            self.bytes.extend_from_slice(read);
            // Not at each read: the rest moves up every time.
            if self.bytes.len() > keep.max.saturating_mul(2) {
                self.trim(keep.max);
            }
            return;
        }
        let room = keep.max - self.bytes.len();
        self.bytes.extend_from_slice(&read[..read.len().min(room)]);
        self.cut |= read.len() > room;
    }

    /// Drops all but the last `max` bytes.
    fn trim(&mut self, max: usize) {
        let over = self.bytes.len().saturating_sub(max);
        self.bytes.drain(..over);
        self.cut |= over > 0;
    }
}

/// Reads a pipe to its end on a thread of its own, hands over what `keep` says and tells `watch` each
/// line as it comes. The rest is read and dropped: git must not stall on a full pipe.
fn drain(
    pipe: Option<impl Read + Send + 'static>,
    keep: Keep,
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
                kept.take(read, keep);
                if let Some(watch) = &watch
                    && let Some(line) = last_line(&mut open, read)
                {
                    watch.said(&line);
                }
            }
        }
        kept.trim(keep.max);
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
pub fn one_line(line: &str) -> String {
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
        let cmd = git_command(&Call::new(&["pull"], ".", &NET)).expect("git on PATH");
        let envs: Vec<_> = cmd.get_envs().collect();
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_CONFIG_COUNT"] {
            assert!(REPO_ENV.contains(&var), "{var}");
        }
        for var in REPO_ENV {
            assert!(envs.contains(&(OsStr::new(var), None)), "{var} reaches git");
        }
        for (var, value) in [("GIT_TERMINAL_PROMPT", "0"), ("LC_ALL", LOCALE)] {
            assert!(envs.contains(&(OsStr::new(var), Some(OsStr::new(value)))), "{var}");
        }
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args[..2], UNTRUSTED_REPO_ARGS.map(OsStr::new));
        assert_eq!(args.last(), Some(&OsStr::new("pull")));
        assert_eq!(args.contains(&OsStr::new("core.longpaths=true")), cfg!(windows));
    }

    /// "git not found" only where there is none: a program that is there and does not start says
    /// something else.
    #[test]
    fn a_program_that_cannot_start_is_not_one_that_is_not_there() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("no-program.exe");
        let start = || finish(Some(Command::new(&file)), &Call::new(&[], ".", &NET));
        assert_eq!(start().unwrap_err(), Failed::Spawn);
        fs::write(&file, "text").unwrap();
        assert_eq!(start().unwrap_err(), Failed::Broken);
        assert_eq!(finish(None, &Call::new(&[], ".", &NET)).unwrap_err(), Failed::Spawn);
    }

    /// Apple's git is left alone only where its tools are said to be missing.
    #[test]
    fn apples_tools_are_missing_only_where_they_are_said_to_be() {
        let says = |code: &str| {
            let (shell, run) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
            has_tools(Path::new(shell), &[run, &format!("exit {code}")], ".")
        };
        assert!(says("0") && !says("2"));
        assert!(has_tools(Path::new("trunkr-no-such-program"), &[], "."));
    }

    /// gh knows no repository but the one a call names: not one of the app's own environment, and a
    /// git it starts finds none.
    #[test]
    fn gh_runs_in_no_repository_and_asks_nothing() {
        let cmd = gh_command(Path::new("gh"), &Call::new(&["pr", "list"], ".", &GH));
        let envs: Vec<_> = cmd.get_envs().collect();
        let has = |var: &str, value: Option<&str>| {
            let value = value.map(OsStr::new);
            assert!(envs.contains(&(OsStr::new(var), value)), "{var}: {value:?}");
        };
        for var in ["GH_REPO", "GH_HOST", "GH_ENTERPRISE_TOKEN", "GIT_WORK_TREE"] {
            has(var, None);
        }
        has("GIT_DIR", Some("trunkr-none"));
        has("GH_PROMPT_DISABLED", Some("1"));
        // Its sign-in is its own: none of ours.
        let given = |(var, value): &(&OsStr, Option<&OsStr>)| {
            var.to_string_lossy().contains("TOKEN") && value.is_some()
        };
        assert!(!envs.iter().any(given));
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["pr", "list"]);
    }

    #[test]
    fn gh_is_looked_for_in_whole_folders_only() {
        let tmp = tempfile::tempdir().unwrap();
        let put = |folder: &str, name: &str| {
            let file = tmp.path().join(folder).join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            file
        };
        let path = |dirs: &[&Path]| Some(std::env::join_paths(dirs).unwrap());
        let dir = |name: &str| tmp.path().join(name);
        let name = if cfg!(windows) { "gh.exe" } else { "gh" };
        let own = put("bin", name);
        let found = gh_program(path(&[Path::new("bin"), &dir("none"), &dir("bin")]), None);
        assert_eq!(found, Some(own));
        if cfg!(windows) {
            put("scripts", "gh.cmd");
            assert_eq!(gh_program(path(&[&dir("scripts")]), None), None);
            let there = put("Programs/GitHub CLI", "gh.exe");
            let programs = Some(dir("Programs").into_os_string());
            assert_eq!(gh_program(path(&[&dir("scripts")]), programs), Some(there));
        }
    }

    #[test]
    fn an_output_past_its_limit_is_cut_and_says_so() {
        let kept = |bytes: &'static [u8], tail| {
            let pipe = drain(Some(bytes), Keep { max: 3, tail }, None);
            pipe.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        for tail in [false, true] {
            assert_eq!(kept(b"abc", tail), Drained { bytes: b"abc".into(), cut: false });
            assert_eq!(kept(b"", tail), Drained::default());
        }
        assert_eq!(kept(b"abcdef", false), Drained { bytes: b"abc".into(), cut: true });
        assert_eq!(kept(b"abcdef", true), Drained { bytes: b"def".into(), cut: true });
        // In pieces, as a pipe brings them.
        let mut end = Drained::default();
        let keep = Keep { max: 3, tail: true };
        [&b"ab"[..], b"cde", b"fgh"].iter().for_each(|read| end.take(read, keep));
        end.trim(keep.max);
        assert_eq!(end, Drained { bytes: b"fgh".into(), cut: true });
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
        let keep = Keep { max: 5, tail: false };
        drain(Some(said), keep, Some(watch.clone())).recv_timeout(Duration::from_secs(5)).unwrap();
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
