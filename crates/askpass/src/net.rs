//! The broker on the wire: one line in, `{"token", "prompt", "hint"}`, one JSON line out. A named
//! pipe with a random name on Windows, a Unix socket in a private 0700 folder elsewhere.
//!
//! Every connection is bounded, since any process of the user can open one: one line of at most
//! [`MAX_LINE_BYTES`], which must be COMPLETE within [`crate::Opts::read_timeout`] of connecting (an
//! absolute deadline, so a byte-drip does not extend it); the answer then waits at most
//! [`crate::Opts::target_wait`] for the lease's `ssh -G`; after the reply the connection is closed within
//! [`crate::Opts::linger`] whether the helper hung up or not; and at most [`crate::Opts::max_connections`] are open
//! at once. Malformed input is a relay. A silent or too slow client gets no reply at all.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use trunkr_core::askpass::{MAX_REQUEST_BYTES, relay_reply};

use crate::{Broker, Opts};

/// The longest request line read off the wire, in bytes: [`MAX_REQUEST_BYTES`] counts UTF-16 units,
/// and one of those is at most 3 bytes of UTF-8. The exact rule is `parse_request`'s.
pub const MAX_LINE_BYTES: usize = 3 * MAX_REQUEST_BYTES;

/// The longest reply the helper reads.
pub const MAX_REPLY_BYTES: usize = 64 * 1024;

/// What a listener answers, one line for one line: askpass's [`Broker`], or the agent tools'
/// broker (`crate::tools`). Called on the connection's own thread.
pub trait Respond: Send + Sync + 'static {
    /// The deadlines and the cap on connections.
    fn limits(&self) -> Opts;
    /// The reply line to `line` (no newline on either) from process `peer` (`None`: not known),
    /// and whether it waited for the user (it then gets its linger from the moment of the answer).
    fn answer(&self, line: &str, peer: Option<u32>) -> (String, bool);
    /// The reply to a line that is too long or not UTF-8.
    fn refuse(&self) -> String;
}

impl Respond for Broker {
    fn limits(&self) -> Opts {
        self.opts()
    }

    fn answer(&self, line: &str, peer: Option<u32>) -> (String, bool) {
        let (reply, asked) = self.respond_from(line, peer);
        (reply.line(), asked)
    }

    fn refuse(&self) -> String {
        relay_reply("", "").line()
    }
}

/// One open connection, with deadlines.
trait Conn {
    /// Some bytes, waiting until `deadline` at most: `Ok(0)` once the peer hung up, `TimedOut` at
    /// the deadline.
    fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize>;
    fn write_until(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()>;
    /// The process at the other end, as the OS tells it.
    fn peer(&self) -> Option<u32>;
    /// No more writing from here.
    fn finish(&mut self) {}
}

/// Serves one connection. Besides the read deadline and the linger, the connection as a whole ends
/// at a hard deadline (read timeout + target wait + linger), and after the reply at most
/// [`MAX_LINE_BYTES`] more are read: a client that keeps sending never holds it open.
fn serve<R: Respond + ?Sized>(broker: &R, conn: &mut dyn Conn) {
    let opts = broker.limits();
    let start = Instant::now();
    let hard = start + opts.read_timeout + opts.target_wait + opts.linger;
    let read_deadline = start + opts.read_timeout;
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    let reply = loop {
        match conn.read_until(&mut chunk, read_deadline) {
            Ok(0) | Err(_) => return, // gone, or too slow: no reply
            Ok(n) => line.extend_from_slice(&chunk[..n]),
        }
        if let Some(nl) = line.iter().position(|&b| b == b'\n') {
            break match std::str::from_utf8(&line[..nl]) {
                Ok(text) => broker.answer(text, conn.peer()),
                Err(_) => (broker.refuse(), false),
            };
        }
        if line.len() > MAX_LINE_BYTES {
            break (broker.refuse(), false);
        }
    };
    let (reply, asked) = reply;
    // A reply that waited for the user (an asking lease) comes after the usual deadline: it still
    // gets its linger, from now.
    let hard = if asked { Instant::now() + opts.linger } else { hard };
    let linger = (Instant::now() + opts.linger).min(hard);
    let mut out = reply;
    out.push('\n');
    if conn.write_until(out.as_bytes(), linger).is_err() {
        return;
    }
    conn.finish();
    // Wait for the helper to hang up, which tells it got everything; then close regardless.
    let mut drained = 0;
    while drained <= MAX_LINE_BYTES {
        match conn.read_until(&mut chunk, linger) {
            Ok(n) if n > 0 => drained += n,
            _ => break,
        }
    }
}

/// The listening broker. Dropping it stops the listener; connections being served finish.
pub struct Server {
    address: String,
    open: Arc<AtomicUsize>,
    alive: Arc<AtomicBool>,
    stop: Option<sys::Stop>,
    accept: Option<JoinHandle<()>>,
}

impl Server {
    /// What `trunkr_core::names::ASKPASS_SOCK_VAR` says: the pipe's name, or the socket's path.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Connections being served right now.
    pub fn connections(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    /// Whether it still listens. A listener that could not go on (no new pipe instance even after
    /// [`ACCEPT_RETRIES`] tries) has left its name free for anyone to take: no lease may point a
    /// helper there any more.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

/// How often a new pipe instance is tried before the listener gives up, and the pause between.
pub const ACCEPT_RETRIES: u32 = 5;
#[cfg(windows)]
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// `make`, tried up to `attempts` times with `pause` between; `None` when every try failed.
#[cfg(windows)]
fn retry<T>(attempts: u32, pause: Duration, mut make: impl FnMut() -> io::Result<T>) -> Option<T> {
    for attempt in 0..attempts {
        if attempt > 0 {
            thread::sleep(pause);
        }
        if let Ok(made) = make() {
            return Some(made);
        }
    }
    None
}

/// One open connection counted in [`Server::connections`]; the count goes down however the
/// serving ends, a panic included.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The accept thread waits on what `stop` owns: it lives until that thread is gone.
        let stop = self.stop.take();
        if let Some(stop) = &stop {
            stop.stop();
        }
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        drop(stop);
    }
}

/// Puts `broker` on a fresh pipe (Windows) or a socket in the private folder `dir` (elsewhere;
/// created 0700, or a fresh one in the temp folder when the path would be too long for a socket).
pub fn listen<R: Respond>(broker: Arc<R>, dir: &std::path::Path) -> io::Result<Server> {
    serve_on(broker, sys::bind(dir, None)?)
}

/// [`listen`] at the address `name` (32 lowercase hex digits) makes, the same for every run that
/// asks for it (#765): a shell that outlived the app that started it finds the next one there. An
/// error where it is taken (an instance that runs, a process that took it first) or, off Windows,
/// its path would be too long for a socket.
pub fn listen_named<R: Respond>(
    broker: Arc<R>,
    dir: &std::path::Path,
    name: &str,
) -> io::Result<Server> {
    serve_on(broker, sys::bind(dir, Some(name))?)
}

/// [`listen_named`] where it put `name` while the app had its former name, for a shell that ran on
/// since: `address` is what that shell was told, and any other than the one `name` had is refused.
pub fn listen_former<R: Respond>(broker: Arc<R>, address: &str, name: &str) -> io::Result<Server> {
    serve_on(broker, sys::bind_former(address, name)?)
}

/// Whether `name` is one [`listen_named`] takes: 32 lowercase hex digits.
pub fn is_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The file name of the socket [`listen_named`] makes for `name` off Windows: its first 8 digits
/// (the private folder has one owner, and macOS's data folder leaves room for little more), so a
/// caller can pick a folder its path fits in (#1164). `None` for a name it does not take.
pub fn named_socket(name: &str) -> Option<String> {
    is_name(name).then(|| format!("broker-{}.sock", &name[..8]))
}

fn serve_on<R: Respond>(
    broker: Arc<R>,
    (address, stop, listener): (String, sys::Stop, sys::Listener),
) -> io::Result<Server> {
    let open = Arc::new(AtomicUsize::new(0));
    let alive = Arc::new(AtomicBool::new(true));
    let (counter, still) = (open.clone(), alive.clone());
    let accept = thread::Builder::new().name("askpass-accept".into()).spawn(move || {
        let stopped = sys::accept_loop(listener, |mut conn| {
            if counter.load(Ordering::SeqCst) >= broker.limits().max_connections {
                return; // dropped: closed at once
            }
            counter.fetch_add(1, Ordering::SeqCst);
            let (broker, slot) = (broker.clone(), Slot(counter.clone()));
            // A thread that does not start drops its closure, and the slot with it.
            let _ = thread::Builder::new().name("askpass-conn".into()).spawn(move || {
                let _slot = slot;
                serve(&*broker, &mut conn);
            });
        });
        if !stopped {
            still.store(false, Ordering::SeqCst);
        }
    })?;
    Ok(Server { address, open, alive, stop: Some(stop), accept: Some(accept) })
}

/// The helper's half: sends `line` (no newline) to the broker at `address` and returns its reply
/// line, or `None` on any failure or after `timeout`, which is a relay. On Windows only a pipe
/// name is ever opened, never a file someone put into the variable.
pub fn ask(address: &str, line: &str, timeout: Duration) -> Option<String> {
    let (address, mut request) = (address.to_owned(), line.as_bytes().to_vec());
    request.push(b'\n');
    let (tx, rx) = std::sync::mpsc::channel();
    // The read has no timeout of its own on a pipe: it runs on a thread that is left behind.
    thread::Builder::new()
        .spawn(move || {
            let _ = tx.send(sys::exchange(&address, &request));
        })
        .ok()?;
    rx.recv_timeout(timeout).ok().flatten()
}

/// Reads up to the first newline, at most [`MAX_REPLY_BYTES`].
fn read_reply(mut read: impl io::Read) -> Option<String> {
    let mut reply = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = read.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        reply.extend_from_slice(&chunk[..n]);
        if let Some(nl) = reply.iter().position(|&b| b == b'\n') {
            reply.truncate(nl);
            return String::from_utf8(reply).ok();
        }
        if reply.len() > MAX_REPLY_BYTES {
            return None;
        }
    }
}

#[cfg(windows)]
mod sys {
    use super::{ACCEPT_PAUSE, ACCEPT_RETRIES, Conn, read_reply, retry};
    use crate::winsec::{Owned, Security, event, labelled_medium, owner_sid, user_sid, wide};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};
    use trunkr_core::names;
    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_TYPE_PIPE, GetFileType,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{
        INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
    };

    /// One pipe instance, waiting for or talking to one client.
    pub struct Pipe {
        pipe: Owned,
        io: Owned,
    }

    fn instance(name: &[u16], first: bool, security: &Security) -> io::Result<Pipe> {
        // The first instance must be ours: a squatter who took the name first makes this fail
        // instead of serving its clients.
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
                4096,
                4096,
                0,
                &attributes,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Pipe { pipe: Owned(h), io: event()? })
    }

    impl Pipe {
        /// Starts an overlapped call and waits for it until `deadline` (`None`: or `stop`).
        fn wait(
            &mut self,
            start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
            deadline: Option<Instant>,
            stop: Option<HANDLE>,
        ) -> io::Result<u32> {
            // Checked before every call, not only while one is pending: a call that completes at
            // once (a client that keeps sending) would otherwise never see the deadline.
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // SAFETY: an all-zero OVERLAPPED is valid; the event is ours.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.io.0;
            // SAFETY: the event handle is open.
            unsafe { ResetEvent(self.io.0) };
            if start(self.pipe.0, &mut ov) == 0 {
                // SAFETY: no call in between.
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
                let ms = deadline.map_or(INFINITE, |d| {
                    let left = d.saturating_duration_since(Instant::now()).as_millis();
                    left.min(u128::from(INFINITE - 1)) as u32
                });
                let handles = [self.io.0, stop.unwrap_or(self.io.0)];
                let count = if stop.is_some() { 2 } else { 1 };
                // SAFETY: both handles are open events.
                let woke = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, ms) };
                if woke != WAIT_OBJECT_0 {
                    let failed = io::Error::last_os_error();
                    // Timed out, stopped or failed: cancel and wait for the cancel, so `ov`
                    // outlives the call.
                    let mut n = 0;
                    // SAFETY: `ov` is the pending call's, still alive.
                    unsafe {
                        CancelIoEx(self.pipe.0, &ov);
                        GetOverlappedResult(self.pipe.0, &ov, &mut n, 1);
                    }
                    // Only the stop event itself is a stop: a failed wait must not pass for one.
                    return Err(match woke {
                        WAIT_TIMEOUT => io::ErrorKind::TimedOut.into(),
                        w if stop.is_some() && w == WAIT_OBJECT_0 + 1 => {
                            io::ErrorKind::Interrupted.into()
                        }
                        _ => failed,
                    });
                }
            }
            let mut n = 0;
            // SAFETY: the call completed; `ov` is its.
            if unsafe { GetOverlappedResult(self.pipe.0, &ov, &mut n, 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(n)
        }
    }

    fn hung_up(e: &io::Error) -> bool {
        [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED]
            .iter()
            .any(|&code| e.raw_os_error() == Some(code as i32))
    }

    impl Conn for Pipe {
        fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
            let len = buf.len().min(u32::MAX as usize) as u32;
            let ptr = buf.as_mut_ptr();
            // SAFETY: `buf` outlives the call, which `wait` sees through to its end.
            let read = |h, ov| unsafe { ReadFile(h, ptr, len, null_mut(), ov) };
            match self.wait(read, Some(deadline), None) {
                Ok(n) => Ok(n as usize),
                Err(e) if hung_up(&e) => Ok(0),
                Err(e) => Err(e),
            }
        }

        fn write_until(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
            let mut done = 0;
            while done < bytes.len() {
                let rest = &bytes[done..];
                let len = rest.len().min(u32::MAX as usize) as u32;
                let ptr = rest.as_ptr();
                // SAFETY: `bytes` outlives the call, which `wait` sees through to its end.
                let write = |h, ov| unsafe { WriteFile(h, ptr, len, null_mut(), ov) };
                done += self.wait(write, Some(deadline), None)? as usize;
            }
            Ok(())
        }

        fn peer(&self) -> Option<u32> {
            let mut pid = 0;
            // SAFETY: a connected pipe instance and a valid out-pointer.
            (unsafe { GetNamedPipeClientProcessId(self.pipe.0, &mut pid) } != 0).then_some(pid)
        }
    }

    pub struct Stop(Owned);

    // SAFETY: `&Stop` only reaches `SetEvent`, which any thread may call on an open event.
    unsafe impl Sync for Stop {}

    impl Stop {
        pub fn stop(&self) {
            // SAFETY: the event is open.
            unsafe { SetEvent(self.0.0) };
        }
    }

    pub struct Listener {
        name: Vec<u16>,
        first: Pipe,
        security: Security,
        /// The [`Stop`]'s event, which outlives the accept thread ([`super::Server`]'s drop).
        stop: HANDLE,
    }

    // SAFETY: the handles are used by the accept thread alone after this moves there.
    unsafe impl Send for Listener {}

    /// A broker's pipe name: the prefix and 32 lowercase hex digits.
    fn pipe_name(hex: &str) -> String {
        format!(r"\\.\pipe\{}{hex}", names::ASKPASS_PIPE)
    }

    /// The name [`pipe_name`] gave before the rename.
    fn former_pipe_name(hex: &str) -> String {
        format!(r"\\.\pipe\{}{hex}", names::FORMER_ASKPASS_PIPE)
    }

    /// Whether `address` is exactly a [`pipe_name`] or a former one: nothing else is ever opened
    /// by the helper. `\\.\pipe\..\C:\x` would be a file to Win32, `\\.\pipe\..\UNC\host\pipe\x`
    /// another machine.
    fn is_broker_name(address: &str) -> bool {
        let name = address.strip_prefix(r"\\.\pipe\").unwrap_or_default();
        [names::ASKPASS_PIPE, names::FORMER_ASKPASS_PIPE]
            .iter()
            .any(|prefix| name.strip_prefix(prefix).is_some_and(super::is_name))
    }

    pub fn bind(_dir: &Path, name: Option<&str>) -> io::Result<(String, Stop, Listener)> {
        match name {
            Some(name) if super::is_name(name) => bind_at(pipe_name(name)),
            Some(_) => Err(io::Error::from(io::ErrorKind::InvalidInput)),
            None => bind_at(pipe_name(&crate::random_hex(16)?)),
        }
    }

    pub fn bind_former(address: &str, name: &str) -> io::Result<(String, Stop, Listener)> {
        if !super::is_name(name) || address != former_pipe_name(name) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        bind_at(address.to_owned())
    }

    fn bind_at(address: String) -> io::Result<(String, Stop, Listener)> {
        let name = wide(&address);
        let security = Security::new()?;
        let first = instance(&name, true, &security)?;
        let stop = event()?;
        let raw = stop.0;
        Ok((address, Stop(stop), Listener { name, first, security, stop: raw }))
    }

    /// Serves until stopped (`true`), or until no new pipe instance can be made even after
    /// retrying, or the wait for a client keeps failing (`false`): then the name is free, and the
    /// server must say so.
    pub fn accept_loop(listener: Listener, mut serve: impl FnMut(Pipe)) -> bool {
        let Listener { name, first, security, stop } = listener;
        let fresh = || retry(ACCEPT_RETRIES, ACCEPT_PAUSE, || instance(&name, false, &security));
        let mut next = first;
        let mut failures = 0;
        loop {
            // SAFETY: the pipe handle is open; `ov` is managed by `wait`.
            let connect = |h, ov| unsafe { ConnectNamedPipe(h, ov) };
            match next.wait(connect, None, Some(stop)) {
                Ok(_) => {}
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return true, // stopped
                Err(_) => {
                    // A client that left before the connect finished: try the next one. Failing
                    // over and over is no client but a broken listener, and never a spin.
                    failures += 1;
                    if failures >= ACCEPT_RETRIES {
                        return false;
                    }
                    std::thread::sleep(ACCEPT_PAUSE);
                    match fresh() {
                        Some(made) => next = made,
                        None => return false,
                    }
                    continue;
                }
            }
            failures = 0;
            // The next instance before this one is served: the name is never without one.
            let Some(made) = fresh() else { return false };
            serve(std::mem::replace(&mut next, made));
        }
    }

    pub fn exchange(address: &str, request: &[u8]) -> Option<String> {
        use std::io::Write;
        use std::os::windows::io::AsRawHandle;
        if !is_broker_name(address) {
            return None;
        }
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                // The broker may learn who connected, but never act as this user.
                .security_qos_flags(SECURITY_IDENTIFICATION)
                .open(address)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pipe = loop {
            match open() {
                Ok(pipe) => break pipe,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    // SAFETY: NUL-terminated name; waits for a free instance, bounded.
                    unsafe { WaitNamedPipeW(wide(address).as_ptr(), 1000) };
                }
                Err(_) => return None,
            }
        };
        // And it is a pipe, whatever the name led to, made by this same user: a name the broker
        // has left could have been taken by another account since.
        let handle = pipe.as_raw_handle() as HANDLE;
        // SAFETY: an open handle.
        if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
            return None;
        }
        if owner_sid(handle).ok()? != user_sid().ok()? {
            return None;
        }
        // A sandboxed process of this user owns what it makes too, but cannot label it medium
        // (#898): with the panes' fixed tools name it could answer them, a spawn included.
        if !labelled_medium(handle).ok()? {
            return None;
        }
        pipe.write_all(request).ok()?;
        read_reply(pipe)
    }

    #[cfg(test)]
    mod tests {
        use super::{Conn, Security, former_pipe_name, instance, is_broker_name, pipe_name, wide};
        use std::io::Write;
        use std::time::Instant;

        /// Data waiting makes a read complete at once; a deadline that has passed still wins.
        #[test]
        fn a_read_that_would_complete_at_once_still_sees_the_deadline() {
            let address = pipe_name(&format!("test-{}", std::process::id()));
            let mut pipe = instance(&wide(&address), true, &Security::new().unwrap()).unwrap();
            let mut client =
                std::fs::OpenOptions::new().read(true).write(true).open(&address).unwrap();
            client.write_all(b"data\n").unwrap();
            let mut buf = [0u8; 16];
            let later = Instant::now() + std::time::Duration::from_secs(5);
            assert_eq!(pipe.read_until(&mut buf, later).unwrap(), 5);
            client.write_all(b"more\n").unwrap();
            let err = pipe.read_until(&mut buf, Instant::now()).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        }

        /// #898: a pipe of this user labelled below medium, as a sandboxed process of the user
        /// makes one, or not labelled at all, is no broker: the helper sends it nothing and takes
        /// nothing from it.
        #[test]
        fn a_pipe_labelled_below_medium_is_sent_nothing() {
            use super::{ConnectNamedPipe, exchange};
            let cases = [("S:(ML;;NWNR;;;LW)", false), ("", false), ("S:(ML;;NWNR;;;ME)", true)];
            for (level, broker) in cases {
                let address = pipe_name(&crate::random_hex(16).unwrap());
                let security = Security::labelled(level).unwrap();
                let mut pipe = instance(&wide(&address), true, &security).unwrap();
                let asking = std::thread::spawn({
                    let address = address.clone();
                    move || exchange(&address, b"ask\n")
                });
                let later = Instant::now() + std::time::Duration::from_secs(10);
                // Connected, or the client came (and maybe went) first: the read tells.
                // SAFETY: the pipe handle is open; `ov` is managed by `wait`.
                let connect = |h, ov| unsafe { ConnectNamedPipe(h, ov) };
                let _ = pipe.wait(connect, Some(later), None);
                let mut buf = [0u8; 16];
                let read = pipe.read_until(&mut buf, later).unwrap();
                if broker {
                    assert_eq!(&buf[..read], b"ask\n");
                    pipe.write_until(b"yes\n", later).unwrap();
                } else {
                    assert_eq!(read, 0, "{level}: the request went to it");
                }
                assert_eq!(asking.join().unwrap().as_deref(), broker.then_some("yes"), "{level}");
            }
        }

        #[test]
        fn only_the_brokers_own_names_pass() {
            let hex = "0123456789abcdef0123456789abcdef";
            assert!(is_broker_name(&pipe_name(hex)) && is_broker_name(&former_pipe_name(hex)));
            for bad in [
                pipe_name(&hex.to_uppercase()),
                pipe_name(hex).replace("pipe", "PIPE"),
                pipe_name(&format!("{hex}0")),
                pipe_name(&hex[1..]),
                former_pipe_name(&hex[1..]),
                pipe_name(&format!(r"{hex}\..\..\C:\x")),
                r"\\.\pipe\..\C:\x".to_owned(),
                r"\\.\pipe\..\UNC\host\pipe\x".to_owned(),
                pipe_name(hex).replace(r"\\.\", r"\\?\"),
                r"C:\nope.txt".to_owned(),
                String::new(),
            ] {
                assert!(!is_broker_name(&bad), "{bad}");
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    use super::{Conn, read_reply};
    use crate::random_hex;
    use std::io::{self, PipeReader, PipeWriter, Read, Write};
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use trunkr_core::names;

    /// `sockaddr_un.sun_path` is 104 bytes on macOS, 108 on Linux.
    const MAX_SOCKET_PATH: usize = 100;
    /// How long a failed accept (out of descriptors, for one) waits before the next try.
    const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

    impl Conn for UnixStream {
        fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.set_read_timeout(Some(left))?;
            match self.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    Err(io::ErrorKind::TimedOut.into())
                }
                other => other,
            }
        }

        fn write_until(&mut self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
            let left =
                deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            self.set_write_timeout(Some(left))?;
            self.write_all(bytes)
        }

        fn peer(&self) -> Option<u32> {
            peer_pid(self)
        }

        fn finish(&mut self) {
            let _ = self.shutdown(Shutdown::Write);
        }
    }

    pub type Pipe = UnixStream;

    /// Wakes the accept loop through a pipe it polls beside the socket. Connecting to the socket
    /// would not do: when its path is gone, nothing wakes the loop and the server's drop hangs.
    /// Only a wake that `requested` backs is a stop: a stray byte is read and passed over.
    pub struct Stop {
        wake: PipeWriter,
        requested: Arc<AtomicBool>,
    }

    impl Stop {
        pub fn stop(&self) {
            self.requested.store(true, Ordering::SeqCst);
            let _ = (&self.wake).write(&[1]);
        }
    }

    pub struct Listener {
        listener: UnixListener,
        woken: PipeReader,
        requested: Arc<AtomicBool>,
        path: PathBuf,
        /// A folder of our own in the temp folder, removed with the socket.
        temp: Option<PathBuf>,
    }

    /// `dir`, private (0700): created so, never with a moment of wider rights, and narrowed when
    /// it was there already. A link is refused, never followed.
    fn private(dir: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        if !std::fs::symlink_metadata(dir)?.is_dir() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not a folder"));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }

    /// The broker sockets a crash left in `dir`: nobody accepts on them. A live one (another
    /// instance of the app on this folder) accepts the probe and stays.
    fn sweep(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for path in entries.flatten().map(|e| e.path()) {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let ours = name.starts_with("broker-") && name.ends_with(".sock");
            let dead = |e: io::Error| e.kind() == io::ErrorKind::ConnectionRefused;
            if ours && UnixStream::connect(&path).err().is_some_and(dead) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    pub fn bind(dir: &Path, given: Option<&str>) -> io::Result<(String, Stop, Listener)> {
        // A name of its own: a second instance of the app never takes or removes this one's. A
        // given one is the folder's (`named_socket`), with no temp folder.
        let name = match given {
            Some(given) => super::named_socket(given).ok_or(io::ErrorKind::InvalidInput)?,
            None => format!("broker-{}.sock", random_hex(8)?),
        };
        let inside = dir.join(&name);
        let (path, temp) = if inside.as_os_str().len() <= MAX_SOCKET_PATH {
            private(dir)?;
            sweep(dir);
            (inside, None)
        } else if given.is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "too long for a socket"));
        } else {
            let temp =
                std::env::temp_dir().join(format!("{}{}", names::ASKPASS_PIPE, random_hex(8)?));
            std::fs::DirBuilder::new().mode(0o700).create(&temp)?;
            (temp.join(name), Some(temp))
        };
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        // std makes both ends close-on-exec at creation: no shell spawned meanwhile inherits them.
        let (woken, wake) = std::io::pipe()?;
        let requested = Arc::new(AtomicBool::new(false));
        let address = path.to_string_lossy().into_owned();
        let stop = Stop { wake, requested: requested.clone() };
        Ok((address, stop, Listener { listener, woken, requested, path, temp }))
    }

    /// The socket's name never changed, so only the short folder it is in where the data folder's
    /// path is too long for one (#1164) had another name.
    pub fn bind_former(address: &str, name: &str) -> io::Result<(String, Stop, Listener)> {
        let path = Path::new(address);
        let former = |dir: &&Path| {
            let folder = dir.file_name().and_then(|n| n.to_str());
            folder.is_some_and(|f| f.starts_with(names::FORMER_SOCKET_DIR))
        };
        let file = path.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let dir = path.parent().filter(former).filter(|dir| dir.is_absolute());
        match dir {
            Some(dir) if file.is_some() && file == super::named_socket(name) => {
                bind(dir, Some(name))
            }
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    /// Serves until stopped (`true`); only a poll that fails for good ends it early (`false`). A
    /// failed accept is tried again after a pause, so running out of descriptors never spins.
    pub fn accept_loop(listener: Listener, mut serve: impl FnMut(Pipe)) -> bool {
        let Listener { listener, mut woken, requested, path, temp } = listener;
        let stopped = loop {
            let mut fds = [
                libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: woken.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            // SAFETY: two valid pollfds.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break false;
            }
            if fds[1].revents != 0 {
                let mut byte = [0u8; 1];
                // A closed write end (0) is the server gone; a byte is a stop only if asked for.
                if matches!(woken.read(&mut byte), Ok(0)) || requested.load(Ordering::SeqCst) {
                    break true;
                }
                continue;
            }
            match listener.accept() {
                // Served blocking: an accepted socket may inherit the listener's O_NONBLOCK (BSD).
                Ok((conn, _)) => {
                    if conn.set_nonblocking(false).is_ok() {
                        serve(conn);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => std::thread::sleep(ACCEPT_BACKOFF),
            }
        };
        let _ = std::fs::remove_file(&path);
        if let Some(temp) = &temp {
            let _ = std::fs::remove_dir(temp);
        }
        stopped
    }

    pub fn exchange(address: &str, request: &[u8]) -> Option<String> {
        let mut sock = UnixStream::connect(address).ok()?;
        // Only a broker of this same user: a socket path the broker has left (a temp cleaner
        // removed its folder) could have been taken by another account since.
        // SAFETY: plain getter.
        if peer_uid(&sock).ok()? != unsafe { libc::geteuid() } {
            return None;
        }
        sock.write_all(request).ok()?;
        read_reply(sock)
    }

    /// The user id of the process at the other end of `sock`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn peer_uid(sock: &UnixStream) -> io::Result<libc::uid_t> {
        peer_cred(sock).map(|cred| cred.uid)
    }

    /// The process at the other end of `sock`, as it connected.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn peer_pid(sock: &UnixStream) -> Option<u32> {
        u32::try_from(peer_cred(sock).ok()?.pid).ok()
    }

    /// The process at the other end of `sock`, as it connected.
    #[cfg(target_os = "macos")]
    fn peer_pid(sock: &UnixStream) -> Option<u32> {
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: a connected socket; `pid` and `len` describe valid storage.
        let ok = unsafe {
            libc::getsockopt(
                sock.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            )
        };
        if ok == 0 { u32::try_from(pid).ok() } else { None }
    }

    /// Not known here: no token is answered.
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    fn peer_pid(_: &UnixStream) -> Option<u32> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn peer_cred(sock: &UnixStream) -> io::Result<libc::ucred> {
        // SAFETY: an all-zero ucred is valid storage.
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: a connected socket; `cred` and `len` describe valid storage.
        let ok = unsafe {
            libc::getsockopt(
                sock.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        };
        if ok == 0 { Ok(cred) } else { Err(io::Error::last_os_error()) }
    }

    /// The user id of the process at the other end of `sock`.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn peer_uid(sock: &UnixStream) -> io::Result<libc::uid_t> {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: a connected socket; both out-pointers are valid.
        if unsafe { libc::getpeereid(sock.as_raw_fd(), &mut uid, &mut gid) } == 0 {
            Ok(uid)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::retry;
    use std::cell::Cell;
    use std::io;
    use std::time::Duration;

    #[test]
    fn retry_tries_again_and_gives_up_after_its_attempts() {
        let tries = Cell::new(0);
        let flaky = || {
            tries.set(tries.get() + 1);
            if tries.get() < 3 { Err(io::Error::other("busy")) } else { Ok(tries.get()) }
        };
        assert_eq!(retry(5, Duration::ZERO, flaky), Some(3));
        tries.set(0);
        let never = || -> io::Result<()> {
            tries.set(tries.get() + 1);
            Err(io::Error::other("gone"))
        };
        assert_eq!(retry(5, Duration::ZERO, never), None);
        assert_eq!(tries.get(), 5);
    }
}
