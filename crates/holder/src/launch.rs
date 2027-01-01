//! An app starts a holder (#765): a new address and token, then `trunkr-holder` apart from the
//! app (a session of its own on Unix, which the holder makes; on Windows no console, its own
//! process group and out of the app's job), so closing, updating or killing the app leaves it
//! running.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

use crate::Spec;

/// How long a holder has to say it runs.
const START_WAIT: Duration = Duration::from_secs(10);

/// How long a chat's holder that is asked to end may take, on Windows: its agent has 5 s to end.
#[cfg(windows)]
const ENDS: Duration = Duration::from_secs(8);

/// How long a probed copy has to answer: a pane's start waits for it on the UI thread, and a copy
/// too slow for it only sends that pane to the app's helper (the next one asks again).
const PROBE_WAIT: Duration = Duration::from_secs(2);

/// A holder that runs: its process and its program's. The caller keeps it once attached
/// ([`Started::keep`]) or ends it ([`Started::end`]); either way it is reaped.
pub struct Started {
    pub holder: u32,
    pub program: u32,
    child: Child,
    /// It holds a chat.
    chat: bool,
}

impl Started {
    /// It runs on, apart from the app: reaped once it ends, or it would stay a zombie while the
    /// app runs.
    pub fn keep(self) {
        let mut child = self.child;
        // Without a thread it is not reaped: a zombie once it ends, until the app ends.
        let _ = thread::Builder::new().name("holder-reap".into()).spawn(move || {
            let _ = child.wait();
        });
    }

    /// Ends it (no app could attach): its program ends with it.
    pub fn end(self) {
        if self.chat {
            end_chat(self.holder);
            return self.keep();
        }
        end(self.child);
    }
}

fn end(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends process `pid`, a holder.
pub fn end_holder(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        // SAFETY: plain calls on a handle opened and closed here.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: a plain signal to one process.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// Ends the holder of a chat, and with it the agent and all that it started: it is asked, and ends
/// them first. Nothing else knows them all: no terminal closes with the holder, and on Windows the
/// job they share has lost what a shell there started, and holds what the agent opened for the user.
/// On Windows a holder that does not listen is ended from here, as long as this process runs.
pub fn end_chat(holder: u32) {
    #[cfg(windows)]
    if let Some(ends) = Ends::ask(holder) {
        let _ = thread::Builder::new().name("holder-ends".into()).spawn(move || {
            if !ends.by_itself() {
                if let Ok(mut kills) = trunkr_process::taskkill(holder) {
                    let _ = kills.wait();
                }
                ends.kill();
            }
        });
    }
    #[cfg(unix)]
    if let Ok(holder) = libc::pid_t::try_from(holder) {
        // SAFETY: a plain signal to one process.
        unsafe { libc::kill(holder, libc::SIGTERM) };
    }
}

/// The same, and waits until the holder has ended. One that does not listen is ended alone: whoever
/// calls this may have more rights than the user.
#[cfg(windows)]
pub fn end_chat_now(holder: u32) {
    if let Some(ends) = Ends::ask(holder).filter(|ends| !ends.by_itself()) {
        ends.kill();
    }
}

/// The name of the event by which the chat's holder `pid` is asked to end, as Windows takes it.
#[cfg(windows)]
pub fn end_event(pid: u32) -> Vec<u16> {
    format!("Local\\trunkr-holder-{pid}-ends\0").encode_utf16().collect()
}

/// A chat's holder on its way out: open, so its id stays its own.
#[cfg(windows)]
struct Ends {
    process: isize,
    asked: bool,
}

#[cfg(windows)]
impl Ends {
    fn ask(holder: u32) -> Option<Ends> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            SetEvent,
        };
        // SAFETY: plain calls; the name ends with a 0, the event's handle is closed here and the
        // process's by `Ends`.
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, holder);
            if process.is_null() {
                return None;
            }
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, end_event(holder).as_ptr());
            let asked = !event.is_null() && SetEvent(event) != 0;
            if !event.is_null() {
                CloseHandle(event);
            }
            Some(Ends { process: process as isize, asked })
        }
    }

    /// Whether it ended as it was asked to, within [`ENDS`].
    fn by_itself(&self) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        let most = ENDS.as_millis() as u32;
        // SAFETY: a plain wait for a handle open until `self` goes.
        self.asked && unsafe { WaitForSingleObject(self.process as _, most) == WAIT_OBJECT_0 }
    }

    fn kill(&self) {
        // SAFETY: as above; one that has ended already stays as it is.
        unsafe { windows_sys::Win32::System::Threading::TerminateProcess(self.process as _, 1) };
    }
}

#[cfg(windows)]
impl Drop for Ends {
    fn drop(&mut self) {
        // SAFETY: the handle is this one's own.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.process as _) };
    }
}

/// The one line a holder answers its spec with.
#[derive(Deserialize)]
struct Report {
    pid: Option<u32>,
    error: Option<String>,
}

/// Starts `binary` (a `trunkr-holder`), then waits for `spec` while it comes up (`None`: it is not
/// wanted any more). Returns once it listens and its program runs, or an error (it ended, said
/// why, or did not answer in time and was ended).
pub fn start(binary: &Path, spec: impl FnOnce() -> Option<Spec>) -> io::Result<Started> {
    let mut child = spawn(binary)?;
    let holder = child.id();
    let mut chat = false;
    let text = match spec() {
        Some(mut spec) => {
            chat = spec.chat.is_some();
            let text = serde_json::to_vec(&spec).map(Zeroizing::new).map_err(io::Error::other);
            spec.token.zeroize();
            text
        }
        None => Err(io::Error::new(io::ErrorKind::Interrupted, "not wanted any more")),
    };
    let line = match text.and_then(|text| answer(&mut child, text, START_WAIT)) {
        Ok(line) => line,
        Err(e) => {
            end(child);
            return Err(e);
        }
    };
    match serde_json::from_str::<Report>(&line) {
        Ok(Report { pid: Some(program), .. }) => Ok(Started { holder, program, child, chat }),
        Ok(Report { error: Some(error), .. }) => {
            end(child);
            Err(io::Error::other(error))
        }
        _ => {
            end(child);
            Err(io::Error::new(io::ErrorKind::InvalidData, "not a holder's answer"))
        }
    }
}

/// Whether `binary` runs here as a holder (#806): started as [`start`] starts one, it answers an
/// empty spec as a holder does, that it is none, within `PROBE_WAIT`. It ends at once and is
/// waited for. A spawn alone does not tell (#1138): macOS runs a file it cannot run as a script of
/// `/bin/sh` instead (`posix_spawnp`), and a policy may end a program as it starts.
pub fn probe(binary: &Path) -> io::Result<()> {
    let mut child = spawn(binary)?;
    let line = answer(&mut child, Zeroizing::new(Vec::new()), PROBE_WAIT);
    end(child);
    match serde_json::from_str::<Report>(&line?) {
        Ok(Report { pid: None, error: Some(_) }) => Ok(()),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "not a holder's answer")),
    }
}

/// The one line `child` answers `text` with, within `wait`. On a thread: a holder that reads
/// nothing would block the write, one that says nothing the read; the wait for it bounds both.
fn answer(child: &mut Child, text: Zeroizing<Vec<u8>>, wait: Duration) -> io::Result<String> {
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("no pipes to the holder"));
    };
    let (said, heard) = mpsc::channel();
    let started = thread::Builder::new().name("holder-start".into()).spawn(move || {
        let line = stdin.write_all(&text).and_then(|()| {
            drop(stdin);
            let mut line = String::new();
            BufReader::new(stdout.take(4096)).read_line(&mut line).map(|_| line)
        });
        let _ = said.send(line);
    });
    match started.map(|_| heard.recv_timeout(wait)) {
        Ok(Ok(line)) => line,
        Err(e) => Err(e),
        Ok(Err(_)) => Err(io::Error::new(io::ErrorKind::TimedOut, "the holder did not answer")),
    }
}

#[cfg(unix)]
fn spawn(binary: &Path) -> io::Result<Child> {
    // The holder calls setsid itself, before it reads its spec.
    piped(binary).spawn()
}

/// Without a console (the holder is a console program, the app none), in a process group of its
/// own (the app's Ctrl+Break never reaches it), and out of the app's job, which may end its
/// processes with it. A job that forbids that keeps it: then it may end with the app, as before.
#[cfg(windows)]
fn spawn(binary: &Path) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    keep_own_output();
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match piped(binary).creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB).spawn() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            piped(binary).creation_flags(flags).spawn()
        }
        spawned => spawned,
    }
}

/// This process's own input and output stay its own. The holder gets others, but Windows also hands
/// a new process every handle marked as inheritable, as these are where a script started the app:
/// what reads the app's output would wait until the last kept terminal has ended. A program that is
/// given them on purpose gets copies.
#[cfg(windows)]
fn keep_own_output() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for own in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain calls on a handle of this process; where there is none, nothing changes.
        unsafe { SetHandleInformation(GetStdHandle(own), HANDLE_FLAG_INHERIT, 0) };
    }
}

fn piped(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // Not in the app's folder, which Windows would keep from being deleted while it runs.
    if let Some(folder) = binary.parent() {
        command.current_dir(folder);
    }
    command
}

/// `bytes` random bytes as lowercase hex, written straight into one string: no copy of a token
/// is left behind.
fn random_hex(bytes: usize) -> io::Result<String> {
    use std::fmt::Write as _;
    let mut random = Zeroizing::new(vec![0u8; bytes]);
    getrandom::getrandom(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let mut hex = String::with_capacity(bytes * 2);
    for byte in random.iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// A new holder's token: 32 random bytes ([`crate::token_ok`]).
pub fn new_token() -> io::Result<String> {
    random_hex(32)
}

/// A new holder's address: a pipe name nobody else picks.
#[cfg(windows)]
pub fn new_address(_folders: &[PathBuf]) -> io::Result<String> {
    Ok(crate::transport::address(&random_hex(16)?))
}

/// `sockaddr_un.sun_path` is 104 bytes on macOS, 108 on Linux.
const MAX_SOCKET_PATH: usize = 100;

/// Socket `name` in the first of `folders` its path fits in (#1164); where it fits in none, an
/// error that says why: each path, with its length.
pub fn socket_path(folders: &[PathBuf], name: &str) -> io::Result<PathBuf> {
    let mut tried = Vec::new();
    for path in folders.iter().map(|folder| folder.join(name)) {
        match path.to_str().map(str::len) {
            Some(len) if len <= MAX_SOCKET_PATH => return Ok(path),
            Some(len) => tried.push(format!("{} has {len} bytes", path.display())),
            None => tried.push(format!("{} is not UTF-8", path.display())),
        }
    }
    let tried = if tried.is_empty() { "no folder".to_owned() } else { tried.join("; ") };
    let why = format!("the socket's path is too long, {MAX_SOCKET_PATH} bytes at most: {tried}");
    Err(io::Error::new(io::ErrorKind::InvalidInput, why))
}

/// A new holder's address: a socket in the first of `folders` its path fits in
/// ([`socket_path`]), that folder made this user's alone. An error that says why where it fits
/// in none or the folder cannot be made so.
// shortcut: a killed holder's socket file stays; add a sweep if seen.
#[cfg(unix)]
pub fn new_address(folders: &[PathBuf]) -> io::Result<String> {
    let path = socket_path(folders, &format!("{}.sock", random_hex(8)?))?;
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private(folder).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", folder.display())))?;
    path.into_os_string().into_string().map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// `folder`, made this user's alone (0700): created so, never with a moment of wider rights, and
/// narrowed when it was there already. A link is refused, never followed.
#[cfg(unix)]
fn private(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    if !std::fs::symlink_metadata(folder)?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a folder"));
    }
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
}

/// This user's own folder of the system, for a socket whose path is too long in the data folder
/// (#1164): macOS's per-user cache folder (`/var/folders/…/C/`), which the system makes 0700 for
/// this user and does not clean while it runs (a safe boot does, which no holder outlives; the
/// temp folder beside it loses what was not read for 3 days, a kept socket too). None where it
/// is not this user's alone (`own_folder`).
#[cfg(target_os = "macos")]
pub fn short_root() -> Option<PathBuf> {
    confstr_path(libc::_CS_DARWIN_USER_CACHE_DIR).filter(|root| own_folder(root))
}

/// None but on macOS ([`short_root`]): elsewhere the data folder's path is short enough.
#[cfg(not(target_os = "macos"))]
pub fn short_root() -> Option<PathBuf> {
    None
}

/// Whether `folder` is this user's and nobody else may write in it: a system folder someone
/// opened to all is no place for a socket's folder, which another user could put a link in.
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn own_folder(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: a plain getter.
    let me = unsafe { libc::geteuid() };
    std::fs::metadata(folder).is_ok_and(|m| m.is_dir() && m.uid() == me && m.mode() & 0o022 == 0)
}

/// What `confstr` says for `name`, where that is an absolute path.
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn confstr_path(name: libc::c_int) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: no buffer, so it only says how long the value is with its NUL (0: none).
    let len = unsafe { libc::confstr(name, std::ptr::null_mut(), 0) };
    if len == 0 {
        return None;
    }
    let mut value = vec![0u8; len];
    // SAFETY: `value` has `len` bytes, and `confstr` writes at most that many, its NUL included.
    let full = unsafe { libc::confstr(name, value.as_mut_ptr().cast(), len) };
    // A value that grew in between was cut: none.
    if full == 0 || full > len {
        return None;
    }
    let value = std::ffi::CStr::from_bytes_until_nul(&value).ok()?;
    let path = Path::new(std::ffi::OsStr::from_bytes(value.to_bytes()));
    path.is_absolute().then(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{MAX_SOCKET_PATH, new_address, new_token, socket_path};
    use crate::token_ok;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_new_token_is_a_token_and_new() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert!(token_ok(&a) && token_ok(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn a_new_address_is_one_a_holder_takes() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("holders");
        let address = new_address(std::slice::from_ref(&folder)).unwrap();
        #[cfg(windows)]
        assert!(crate::transport::is_address(&address), "{address}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            assert!(address.starts_with(folder.to_str().unwrap()) && address.ends_with(".sock"));
            let long = Path::new("/tmp").join("x".repeat(100));
            assert!(new_address(std::slice::from_ref(&long)).is_err(), "too long for a socket");
        }
        assert_ne!(address, new_address(&[folder]).unwrap());
    }

    /// #1164: a socket goes in the first folder its path fits in; the next one only where it
    /// does not.
    #[test]
    fn a_socket_goes_in_the_first_folder_it_fits_in() {
        let name = "0123456789abcdef.sock";
        let short = PathBuf::from("/var/folders/7k/c8hx7qrj6wl5bqqx_hgsrdk00000gn/C/trunkr-x");
        let fits = PathBuf::from("/Users/alex/Library/Application Support/trunkr/holders");
        let path = socket_path(&[fits.clone(), short.clone()], name).unwrap();
        assert_eq!(path, fits.join(name));
        let deep = Path::new("/Users").join("a".repeat(32)).join("Library/Application Support");
        let deep = deep.join("trunkr/holders");
        let path = socket_path(&[deep, short.clone()], name).unwrap();
        assert_eq!(path, short.join(name));
        assert!(path.to_str().unwrap().len() <= MAX_SOCKET_PATH);
    }

    /// #1164: where a socket fits in no folder, the error says why: each path with its length,
    /// and how long one may be.
    #[test]
    fn a_socket_that_fits_nowhere_says_why() {
        let deep = Path::new("/Users").join("a".repeat(32)).join("Library/Application Support");
        let deep = deep.join("trunkr/holders");
        let short = Path::new("/var/folders").join("b".repeat(80));
        let why = socket_path(&[deep.clone(), short.clone()], "0123456789abcdef.sock")
            .expect_err("too long")
            .to_string();
        let deep = deep.join("0123456789abcdef.sock").display().to_string();
        let short = short.join("0123456789abcdef.sock").display().to_string();
        for said in [
            format!("{MAX_SOCKET_PATH} bytes at most"),
            format!("{deep} has {} bytes", deep.len()),
            format!("{short} has {} bytes", short.len()),
        ] {
            assert!(why.contains(&said), "{said} is not in: {why}");
        }
        assert!(socket_path(&[], "x.sock").expect_err("none").to_string().contains("no folder"));
    }

    /// #1164: the folder a socket goes in is made this user's alone, and a link there is refused.
    #[cfg(unix)]
    #[test]
    fn a_socket_folder_is_made_private_and_never_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let deep = root.path().join("d".repeat(MAX_SOCKET_PATH));
        let short = root.path().join("s");
        std::fs::create_dir(&short).unwrap();
        std::fs::set_permissions(&short, std::fs::Permissions::from_mode(0o755)).unwrap();
        let address = new_address(&[deep.clone(), short.clone()]).unwrap();
        assert_eq!(Path::new(&address).parent(), Some(short.as_path()));
        assert!(!deep.exists(), "nothing made where it did not fit");
        let mode = std::fs::metadata(&short).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "narrowed");
        let link = root.path().join("l");
        std::os::unix::fs::symlink(&short, &link).unwrap();
        assert!(new_address(&[link]).is_err(), "a link is not a folder of ours");
    }

    /// #1164: the system's folder is taken only where it is this user's and nobody else may
    /// write in it.
    #[cfg(unix)]
    #[test]
    fn only_a_folder_of_this_users_alone_is_taken() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("C");
        std::fs::create_dir(&folder).unwrap();
        let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m));
        mode(0o700).unwrap();
        assert!(super::own_folder(&folder));
        mode(0o755).unwrap();
        assert!(super::own_folder(&folder));
        mode(0o777).unwrap();
        assert!(!super::own_folder(&folder));
        mode(0o770).unwrap();
        assert!(!super::own_folder(&folder));
        let file = tmp.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(!super::own_folder(&file));
        assert!(!super::own_folder(&tmp.path().join("none")));
    }

    /// The call behind `short_root` reads the system's value as a path, and none for a name it
    /// does not know. Linux has no folder of macOS's: its `_CS_PATH` (0 in glibc and musl).
    #[cfg(target_os = "linux")]
    #[test]
    fn confstr_reads_a_path() {
        let path = super::confstr_path(0).expect("_CS_PATH");
        assert!(path.to_str().unwrap().contains("/bin"), "{}", path.display());
        assert_eq!(super::confstr_path(-1), None);
    }
}
