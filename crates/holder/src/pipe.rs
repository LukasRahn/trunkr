//! A holder's address on Windows: a named pipe of this user and SYSTEM only, as the askpass
//! broker's (`trunkr_askpass::winsec`). Both ends are overlapped, so a connection's reader and
//! writer run at once: on a synchronous pipe handle a pending read holds every write back. A
//! connection is split into a reader, a writer and a [`Closer`] that ends both.

use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::IntoRawHandle;
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::{Duration, Instant};
use trunkr_core::names;

use trunkr_askpass::winsec::{Owned, Security, event, owner_sid, user_sid, wide};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_TYPE_PIPE, GetFileType,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

/// A new holder's pipe name: the prefix and 32 lowercase hex digits.
pub(crate) fn address(hex: &str) -> String {
    format!(r"\\.\pipe\{}{hex}", names::HOLDER_PIPE)
}

/// Whether `address` is exactly an [`address`], or one a holder from before the rename listens at:
/// nothing else is ever opened. `\\.\pipe\..\C:\x` would be a file to Win32,
/// `\\.\pipe\..\UNC\host\pipe\x` another machine.
pub fn is_address(address: &str) -> bool {
    [names::HOLDER_PIPE, names::FORMER_HOLDER_PIPE].iter().any(|prefix| is_named(address, prefix))
}

/// Whether `address` is a pipe of `prefix` and 32 lowercase hex digits.
fn is_named(address: &str, prefix: &str) -> bool {
    let name = address.strip_prefix(r"\\.\pipe\");
    name.and_then(|name| name.strip_prefix(prefix)).is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Half of a connection: its own event, so the other half's call runs beside it.
pub struct Half {
    pipe: Arc<Owned>,
    stop: Arc<Owned>,
    io: Owned,
}

pub type Reader = Half;
pub type Writer = Half;

/// Ends a connection both ways: a call waiting or starting on either half fails.
#[derive(Clone)]
pub struct Closer(Arc<Owned>);

impl Closer {
    pub fn close(&self) {
        // SAFETY: the event is open.
        unsafe { SetEvent(self.0.0) };
    }
}

pub struct Conn {
    pub reader: Reader,
    pub writer: Writer,
    pub closer: Closer,
}

impl Conn {
    fn new(pipe: Owned) -> io::Result<Conn> {
        let (pipe, stop) = (Arc::new(pipe), Arc::new(event()?));
        let half = |io| Half { pipe: pipe.clone(), stop: stop.clone(), io };
        Ok(Conn { reader: half(event()?), writer: half(event()?), closer: Closer(stop.clone()) })
    }
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "closed")
}

fn hung_up(e: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED]
        .iter()
        .any(|&code| e.raw_os_error() == Some(code as i32))
}

impl Half {
    /// Starts an overlapped call and waits for it, or for the [`Closer`].
    fn call(&mut self, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32) -> io::Result<u32> {
        // Checked before every call: one that completes at once would never see the stop.
        // SAFETY: the event is open; a zero wait only reads its state.
        if unsafe { WaitForSingleObject(self.stop.0, 0) } == WAIT_OBJECT_0 {
            return Err(closed());
        }
        let pipe = self.pipe.0;
        // SAFETY: an all-zero OVERLAPPED is valid; the event is ours.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.io.0;
        // SAFETY: the event is open.
        unsafe { ResetEvent(self.io.0) };
        if start(pipe, &mut ov) == 0 {
            // SAFETY: no call in between.
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let handles = [self.io.0, self.stop.0];
            // SAFETY: both handles are open events.
            let woke = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if woke != WAIT_OBJECT_0 {
                // Closed (or the wait failed): cancel and wait for the cancel, so `ov` outlives
                // the call.
                let mut n = 0;
                // SAFETY: `ov` is the pending call's, still alive.
                unsafe {
                    CancelIoEx(pipe, &ov);
                    GetOverlappedResult(pipe, &ov, &mut n, 1);
                }
                return Err(closed());
            }
        }
        let mut n = 0;
        // SAFETY: the call completed; `ov` is its.
        if unsafe { GetOverlappedResult(pipe, &ov, &mut n, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n)
    }
}

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (ptr, len) = (buf.as_mut_ptr(), buf.len().min(u32::MAX as usize) as u32);
        // SAFETY: `buf` outlives the call, which `call` sees through to its end.
        match self.call(|h, ov| unsafe { ReadFile(h, ptr, len, null_mut(), ov) }) {
            Ok(n) => Ok(n as usize),
            Err(e) if hung_up(&e) => Ok(0),
            Err(e) => Err(e),
        }
    }
}

impl Write for Half {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (ptr, len) = (bytes.as_ptr(), bytes.len().min(u32::MAX as usize) as u32);
        // SAFETY: `bytes` outlives the call, which `call` sees through to its end.
        let n = self.call(|h, ov| unsafe { WriteFile(h, ptr, len, null_mut(), ov) })?;
        Ok(n as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn instance(name: &[u16], first: bool, security: &Security) -> io::Result<Owned> {
    // The first instance must be ours: a name someone took first fails here.
    let first = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let attributes = security.attributes();
    // SAFETY: `name` is NUL-terminated; `attributes` and its descriptor outlive the call.
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
            mode,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &attributes,
        )
    };
    if h == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(Owned(h)) }
}

pub struct Listener {
    name: Vec<u16>,
    security: Security,
    /// The instance the next client connects to: there is always one, so the name never goes
    /// free for someone else to take.
    next: Owned,
}

impl Listener {
    pub fn bind(address: &str) -> io::Result<Listener> {
        if !is_named(address, names::HOLDER_PIPE) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a holder's pipe name"));
        }
        let name = wide(address);
        let security = Security::new()?;
        let next = instance(&name, true, &security)?;
        Ok(Listener { name, security, next })
    }

    /// The next client. A failed connect (a client that left at once) leaves a fresh instance
    /// for the next one.
    pub fn accept(&mut self) -> io::Result<Conn> {
        let io = event()?;
        let pipe = self.next.0;
        // SAFETY: an all-zero OVERLAPPED is valid; the event is ours.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = io.0;
        // SAFETY: the instance is open; `ov` lives until the call is seen through below.
        if unsafe { ConnectNamedPipe(pipe, &mut ov) } == 0 {
            // SAFETY: no call in between.
            let failed = match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => None,
                ERROR_IO_PENDING => {
                    let mut n = 0;
                    // SAFETY: `ov` is the pending call's; waits until it completes.
                    let ok = unsafe { GetOverlappedResult(pipe, &ov, &mut n, 1) } != 0;
                    (!ok).then(io::Error::last_os_error)
                }
                err => Some(io::Error::from_raw_os_error(err as i32)),
            };
            if let Some(failed) = failed {
                self.next = instance(&self.name, false, &self.security)?;
                return Err(failed);
            }
        }
        // The next instance before this one is served.
        let made = instance(&self.name, false, &self.security)?;
        Conn::new(std::mem::replace(&mut self.next, made))
    }
}

/// Connects to the holder at `address` whose process is `holder`; anything else there is refused
/// before a byte is sent, so a process that took the name never sees the token.
pub fn connect(address: &str, holder: u32) -> io::Result<Conn> {
    if !is_address(address) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a holder's pipe name"));
    }
    let open = || {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            // The holder may learn who connected, but never act as this user.
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(address)
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let file = loop {
        match open() {
            Ok(file) => break file,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                if Instant::now() >= deadline {
                    return Err(e);
                }
                // SAFETY: NUL-terminated name; waits for a free instance, bounded.
                unsafe { WaitNamedPipeW(wide(address).as_ptr(), 1000) };
            }
            Err(e) => return Err(e),
        }
    };
    let pipe = Owned(file.into_raw_handle() as HANDLE);
    // A pipe, made by this same user, and served by the holder itself: a name the holder has left
    // could be another account's since, and a process of this user can make an instance of the
    // name too (this user may create them) and take the next client.
    // SAFETY: an open handle.
    if unsafe { GetFileType(pipe.0) } != FILE_TYPE_PIPE || owner_sid(pipe.0)? != user_sid()? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not this user's holder"));
    }
    let mut server = 0;
    // SAFETY: an open pipe handle and a valid out-pointer.
    if unsafe { GetNamedPipeServerProcessId(pipe.0, &mut server) } == 0 || server != holder {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not the holder's process"));
    }
    Conn::new(pipe)
}

/// A pipe leaves nothing behind.
pub fn remove(_address: &str) {}

#[cfg(test)]
mod tests {
    use super::{Listener, address, is_address};
    use trunkr_core::names;

    #[test]
    fn only_holder_names_pass() {
        let hex = "0123456789abcdef0123456789abcdef";
        assert!(is_address(&address(hex)));
        for bad in [
            address(&hex.to_uppercase()),
            address(&format!("{hex}0")),
            address(&format!(r"{hex}\..\..\C:\x")),
            format!(r"\\.\pipe\{}{hex}", names::ASKPASS_PIPE),
            r"\\.\pipe\..\C:\x".to_owned(),
            r"C:\nope.txt".to_owned(),
            String::new(),
        ] {
            assert!(!is_address(&bad), "{bad}");
        }
    }

    /// A holder from before the rename is attached to where it listens; none is made there.
    #[test]
    fn a_former_name_is_connected_to_and_never_made() {
        let former = |hex: &str| format!(r"\\.\pipe\{}{hex}", names::FORMER_HOLDER_PIPE);
        let hex = format!("{:032x}", std::process::id());
        assert!(is_address(&former(&hex)) && !is_address(&former(&hex[1..])));
        assert!(Listener::bind(&former(&hex)).is_err());
        assert!(Listener::bind(&address(&hex)).is_ok());
    }
}
