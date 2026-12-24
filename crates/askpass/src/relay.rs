//! The SSH exit relay (#850; Electron's `ssh-relay/relay.cjs` and
//! `src/main/ssh-relay.ts` at 1d9af70f): an SSH pane's pty runs the helper as
//! `manifold-askpass --ssh-relay <capture> <ssh> <args…>` ([`run`]). It starts the real ssh with
//! stdin and stdout inherited (the pty, so ssh still sees a terminal) and stderr piped. Every
//! stderr chunk goes on to the pane unchanged, and a bounded tail of it into the capture file.
//! At the pty exit the app reads the capture ([`SshRelay::finish`]) and keeps only what it maps
//! to (`manifold_core::ssh_reconnect::ExitReason`): the text names hosts, users, key paths and
//! fingerprints. Prompts never pass through here: ssh writes them to `/dev/tty` or the console.
//!
//! Why the askpass helper: the relay must be a console program (a GUI one gets no pseudoconsole,
//! and ssh.exe would open a console window of its own), and the helper is one that already ships
//! beside the app. ssh runs it as askpass with exactly ONE argument, its prompt, so the relay's
//! four or more never collide with that.
//!
//! Rules, all load-bearing:
//! - It prints nothing of its own, on any path: the pane is the user's terminal.
//! - A failure in the capture never touches the session. ssh keeps running; the capture is short
//!   or missing, and the pane decides from its screen as without the relay.
//! - The exit is ssh's: the same code, or on Unix the same signal raised again.
//! - ssh ends with the relay. A closed pane kills only the relay: on Windows that is
//!   TerminateProcess, so the relay sits in a job that kills ssh (and what ssh started) when the
//!   relay goes. Off Windows the hang-up is passed on (below).
//! - Ctrl+C reaches ssh by itself (the same process group, the same console). The relay only must
//!   not die of it first, so it keeps a handler, never an ignore: an ignored signal (or console
//!   Ctrl+C) stays ignored in the ssh it starts. SIGHUP and SIGTERM (the pty closing, a kill) are
//!   passed on to ssh, so it ends and its last words are still captured.
//!
//! Files: `<data folder>/ssh-relay/logs/<random>.log`, one per relayed spawn. Created EMPTY before
//! the spawn, so "ssh said nothing" and "the file is gone" stay apart; read and deleted at the
//! exit; and swept at the start, which removes what a crash or a kill at quit left behind.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use manifold_core::ssh_reconnect::{ExitReason, exit_reason_from_log};

/// The helper's first argument in relay mode.
pub const RELAY_ARG: &str = "--ssh-relay";
/// The capture keeps this much of ssh's stderr, from the END: ssh's reason is always the tail.
const MAX_CAPTURE: usize = 16 * 1024;
/// More than the relay ever writes; a bigger file is not ours to trust in full.
const MAX_READ: u64 = 64 * 1024;
/// After ssh exits, how long its stderr may stay open (a ProxyCommand may hold it).
const DRAIN: Duration = Duration::from_millis(500);

/// The app's half: where the captures are, and which pane has which.
pub struct SshRelay {
    logs: PathBuf,
    live: Mutex<HashMap<u64, PathBuf>>,
}

impl SshRelay {
    /// The relay with its captures under `data_dir`, swept of what an earlier run left; `None`
    /// when that folder is unusable (ssh then runs plainly). It asks nothing about the helper: the
    /// holders' copy of it may still be on its way (#844).
    ///
    /// The sweep also takes the captures of a scripted run beside this app on the same folder:
    /// those panes then decide from their screen.
    pub fn start(data_dir: &Path) -> Option<SshRelay> {
        let logs = data_dir.join("ssh-relay").join("logs");
        sweep(&logs).ok()?;
        Some(SshRelay { logs, live: Mutex::default() })
    }

    /// What pane `pty`'s pty runs in place of `ssh args`: `helper` (the one its spawn looked up
    /// for all it runs, #852) and its arguments, with an empty capture made. `None`: run ssh
    /// plainly (no capture could be made, or a path that is no string).
    pub fn wrap(
        &self,
        pty: u64,
        helper: &Path,
        ssh: &Path,
        args: &[String],
    ) -> Option<(PathBuf, Vec<String>)> {
        let name = crate::random_hex(8).ok()?;
        let capture = self.logs.join(format!("{name}.log"));
        let mut wrapped = vec![RELAY_ARG.to_owned(), capture.to_str()?.to_owned()];
        wrapped.push(ssh.to_str()?.to_owned());
        wrapped.extend(args.iter().cloned());
        private_file(&capture, true).ok()?;
        // A restart of the pane: its last capture goes.
        if let Some(old) = self.live().insert(pty, capture) {
            let _ = fs::remove_file(old);
        }
        Some((helper.to_path_buf(), wrapped))
    }

    /// Pane `pty`'s ssh ended, or never started: what its capture says, and the file is deleted.
    /// `None`: it ran without the relay, or its capture is empty or unreadable, so the screen
    /// decides. `Some(None)`: the capture holds nothing ssh-shaped.
    pub fn finish(&self, pty: u64) -> Option<Option<ExitReason>> {
        let capture = self.live().remove(&pty)?;
        let text = read_tail(&capture);
        let _ = fs::remove_file(&capture);
        let text = text.ok().filter(|t| !t.trim().is_empty())?;
        Some(exit_reason_from_log(&text))
    }

    fn live(&self) -> MutexGuard<'_, HashMap<u64, PathBuf>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `logs` made private (0700 off Windows) and emptied.
fn sweep(logs: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        dir.mode(0o700);
        dir.create(logs)?;
        // The mode above is ignored for a folder that is already there.
        fs::set_permissions(logs, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    dir.create(logs)?;
    for entry in fs::read_dir(logs)? {
        let path = entry?.path();
        let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
    }
    Ok(())
}

/// `path` opened for writing, 0600 off Windows. `new`: it must not exist yet.
fn private_file(path: &Path, new: bool) -> io::Result<File> {
    let mut open = OpenOptions::new();
    open.write(true);
    if new {
        open.create_new(true);
    } else {
        open.create(true).truncate(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(path)
}

/// The last [`MAX_READ`] bytes of `path`, as text.
fn read_tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(MAX_READ)))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The relay process: `ssh args` with its stderr copied into the pane and `capture`, then the
/// same exit as ssh's. Never returns.
pub fn run(capture: PathBuf, ssh: OsString, args: Vec<OsString>) -> ! {
    signals::outlive_ctrl_c();
    #[cfg(windows)]
    signals::die_together();
    let spawned = Command::new(ssh)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn();
    // 255 is what ssh itself answers for "could not even start".
    let Ok(mut child) = spawned else { process::exit(255) };
    signals::pass_on_to(child.id());
    let stderr = child.stderr.take();
    let (done, drained) = mpsc::channel();
    thread::spawn(move || {
        if let Some(stderr) = stderr {
            copy(stderr, &mut io::stderr(), &capture);
        }
        let _ = done.send(());
    });
    let status = child.wait();
    // The pipe usually closes with ssh; a program ssh started that still holds it must not keep
    // the pane alive.
    let _ = drained.recv_timeout(DRAIN);
    exit_as(status)
}

/// Everything `from` says goes, as a [`MAX_CAPTURE`] tail rewritten whole each time, into
/// `capture`, and then unchanged to `pane`. The capture first: a pane that falls behind (its write
/// waits) or the end of the drain must never cost the capture ssh's last line, and it is current
/// even if the relay is killed outright. A pane that is gone stops the copy to it, never the
/// capture; a capture that fails stops for good.
fn copy(mut from: impl Read, pane: &mut impl Write, capture: &Path) {
    let mut buf = [0u8; 8192];
    let mut tail = Vec::new();
    let (mut pane_ok, mut capture_ok) = (true, true);
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let chunk = &buf[..n];
        if capture_ok {
            tail.extend_from_slice(chunk);
            tail.drain(..tail.len().saturating_sub(MAX_CAPTURE));
            capture_ok = private_file(capture, false).and_then(|mut f| f.write_all(&tail)).is_ok();
        }
        pane_ok = pane_ok && to_pane(pane, chunk).is_ok();
    }
}

/// `chunk` written whole. A Windows console takes UTF-8 only: from a byte that is not, the rest
/// goes through with replacement characters.
fn to_pane(pane: &mut impl Write, mut chunk: &[u8]) -> io::Result<()> {
    while !chunk.is_empty() {
        match pane.write(chunk) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => chunk = &chunk[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return pane.write_all(String::from_utf8_lossy(chunk).as_bytes());
            }
            Err(e) => return Err(e),
        }
    }
    pane.flush()
}

fn exit_as(status: io::Result<ExitStatus>) -> ! {
    let Ok(status) = status else { process::exit(255) };
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        signals::die_of(signal);
    }
    process::exit(status.code().unwrap_or(255))
}

#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicI32, Ordering};

    static CHILD: AtomicI32 = AtomicI32::new(0);

    extern "C" fn outlive(_: libc::c_int) {}

    extern "C" fn pass_on(signal: libc::c_int) {
        let pid = CHILD.load(Ordering::SeqCst);
        // Never 0: that would signal the whole process group.
        if pid > 0 {
            // SAFETY: async-signal-safe.
            unsafe { libc::kill(pid, signal) };
        }
    }

    /// The tty's Ctrl+C and Ctrl+\ reach ssh by themselves: here they only must not end the relay.
    /// The pty closing and a kill are passed on to ssh.
    pub fn outlive_ctrl_c() {
        let outlive: extern "C" fn(libc::c_int) = outlive;
        let pass_on: extern "C" fn(libc::c_int) = pass_on;
        // SAFETY: both handlers only make async-signal-safe calls.
        unsafe {
            libc::signal(libc::SIGINT, outlive as libc::sighandler_t);
            libc::signal(libc::SIGQUIT, outlive as libc::sighandler_t);
            libc::signal(libc::SIGHUP, pass_on as libc::sighandler_t);
            libc::signal(libc::SIGTERM, pass_on as libc::sighandler_t);
        }
    }

    pub fn pass_on_to(pid: u32) {
        CHILD.store(pid as i32, Ordering::SeqCst);
    }

    /// Ends the relay by `signal`, as ssh ended; the shell's `128 + n` if it is not fatal.
    pub fn die_of(signal: i32) -> ! {
        // SAFETY: plain libc calls on this process.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        std::process::exit(128 + signal)
    }
}

#[cfg(windows)]
mod signals {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe extern "system" fn outlive(ctrl: u32) -> i32 {
        i32::from(ctrl == CTRL_C_EVENT || ctrl == CTRL_BREAK_EVENT)
    }

    /// Ctrl+C at a prompt goes to every process of the console: ssh takes it, the relay outlives
    /// it to end as ssh did. A handler, never `SetConsoleCtrlHandler(None, TRUE)`: that is
    /// inherited, and ssh would ignore Ctrl+C too. The console closing ends both.
    pub fn outlive_ctrl_c() {
        // SAFETY: `outlive` is valid for the whole life of the process.
        unsafe { SetConsoleCtrlHandler(Some(outlive), 1) };
    }

    pub fn pass_on_to(_: u32) {}

    /// The relay joins a job that kills every process in it when its last handle closes, which
    /// is the relay's own on any end, TerminateProcess included. ssh, started after, is in it from
    /// its first instruction, and so is what ssh starts (Windows' OpenSSH has no ControlPersist
    /// master meant to outlive it). Best effort: without the job, closing the pseudoconsole still
    /// ends ssh.
    pub fn die_together() {
        // Not inheritable, so ssh never holds it open.
        let job = crate::tether::windows::job();
        if job.is_null() {
            return;
        }
        // SAFETY: the job's handle stays open for the life of the process; the pseudo handle of
        // the current process is always valid.
        unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> &'static Path {
        Path::new("helper")
    }

    #[test]
    fn a_capture_is_made_read_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let relay = SshRelay::start(dir.path()).unwrap();
        let args = ["-tt".to_owned(), "root@web.lan".to_owned()];
        let (program, wrapped) = relay.wrap(7, helper(), Path::new("/usr/bin/ssh"), &args).unwrap();
        assert_eq!(program, PathBuf::from("helper"));
        assert_eq!(wrapped[0], RELAY_ARG);
        assert_eq!(wrapped[2..], ["/usr/bin/ssh", "-tt", "root@web.lan"]);
        let capture = PathBuf::from(&wrapped[1]);
        assert_eq!(fs::read(&capture).unwrap(), b"", "made empty before the spawn");
        fs::write(&capture, "u@h: Permission denied (publickey).\r\n").unwrap();
        assert_eq!(relay.finish(7), Some(Some(ExitReason::Auth)));
        assert!(!capture.exists());
        assert_eq!(relay.finish(7), None, "read once");
    }

    #[test]
    fn an_empty_or_missing_capture_leaves_it_to_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let relay = SshRelay::start(dir.path()).unwrap();
        let ssh = Path::new("ssh");
        relay.wrap(1, helper(), ssh, &[]).unwrap();
        assert_eq!(relay.finish(1), None, "empty");
        let (_, wrapped) = relay.wrap(2, helper(), ssh, &[]).unwrap();
        fs::remove_file(&wrapped[1]).unwrap();
        assert_eq!(relay.finish(2), None, "gone");
        let (_, wrapped) = relay.wrap(3, helper(), ssh, &[]).unwrap();
        fs::write(&wrapped[1], "Warning: Permanently added 'h' (ED25519).\r\n").unwrap();
        assert_eq!(relay.finish(3), Some(None), "read, nothing ssh-shaped");
        assert_eq!(relay.finish(4), None, "never relayed");
    }

    #[test]
    fn the_start_sweeps_and_a_restart_drops_the_old_capture() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("ssh-relay").join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("left.log"), "x").unwrap();
        let relay = SshRelay::start(dir.path()).unwrap();
        assert_eq!(fs::read_dir(&logs).unwrap().count(), 0);
        let (_, first) = relay.wrap(5, helper(), Path::new("ssh"), &[]).unwrap();
        let (_, second) = relay.wrap(5, helper(), Path::new("ssh"), &[]).unwrap();
        assert!(!Path::new(&first[1]).exists() && Path::new(&second[1]).exists());
        assert_eq!(fs::read_dir(&logs).unwrap().count(), 1);
    }

    #[test]
    fn the_pane_gets_every_byte_and_the_capture_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("c.log");
        let said: Vec<u8> = (0..MAX_CAPTURE + 5000).map(|i| b'a' + (i % 26) as u8).collect();
        let mut pane = Vec::new();
        copy(&said[..], &mut pane, &capture);
        assert_eq!(pane, said);
        assert_eq!(fs::read(&capture).unwrap(), said[said.len() - MAX_CAPTURE..]);
    }

    /// A pane that takes nothing more: the capture goes on.
    struct Gone;

    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_gone_pane_never_stops_the_capture() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("c.log");
        copy(&b"Connection to h closed by remote host.\r\n"[..], &mut Gone, &capture);
        let text = fs::read_to_string(&capture).unwrap();
        assert_eq!(exit_reason_from_log(&text), Some(ExitReason::ClosedByRemote));
    }

    /// A pane that, when a chunk reaches it, finds that chunk in the capture already.
    struct After<'a>(&'a Path);

    impl Write for After<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            assert!(fs::read(self.0).unwrap().ends_with(buf), "the pane got it first");
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_capture_has_each_chunk_before_the_pane() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("c.log");
        copy(&b"Connection to h closed.\r\n"[..], &mut After(&capture), &capture);
    }

    /// A console that refuses what is not UTF-8.
    #[derive(Default)]
    struct Console(Vec<u8>);

    impl Write for Console {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match std::str::from_utf8(buf) {
                Ok(_) => self.0.extend_from_slice(buf),
                Err(e) if e.valid_up_to() > 0 => {
                    self.0.extend_from_slice(&buf[..e.valid_up_to()]);
                    return Ok(e.valid_up_to());
                }
                Err(_) => return Err(io::ErrorKind::InvalidData.into()),
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn bytes_a_console_refuses_still_reach_it() {
        let mut console = Console::default();
        to_pane(&mut console, b"ok \xff end").unwrap();
        assert_eq!(String::from_utf8(console.0).unwrap(), "ok \u{fffd} end");
    }
}
