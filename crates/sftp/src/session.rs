//! One SFTP session over a process's pipes: `ssh -s <host> sftp` in the app, OpenSSH's
//! `sftp-server` itself in the tests. INIT and VERSION go first; after that a reader thread hands
//! every reply to whoever waits for its id, so any number of threads can have requests in flight
//! at once (SFTP pipelines: the wait is per round trip, not per request).
//!
//! The process ends with the last handle to the session. Why it ended is what it printed last on
//! stderr (`Host key verification failed.`, `Permission denied (publickey).`): ssh says it there.

use crate::lock;
use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::wire::{self, Attrs, NameEntry, Packet, Reply, fxp, status};
use manifold_core::sftp::visible_name;

/// Why an operation failed, as the browser tells it apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Permission,
    /// Something is already there.
    Exists,
    NotEmpty,
    /// The server does not do this (OP_UNSUPPORTED, or an extension it lacks).
    Unsupported,
    /// The connection is gone.
    Disconnected,
    /// A path or name that cannot be used.
    Invalid,
    Failed,
}

/// A failure with a message a person can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error { kind, message: message.into() }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// How much of stderr is kept for the reason the session ended.
const STDERR_KEEP: usize = 8 * 1024;
/// How long the process gets to exit (and say why) once its output ended.
const EXIT_WAIT: Duration = Duration::from_secs(3);
/// How long the server may say nothing while a request awaits its reply; then the session ends.
/// A server whose disk hangs (a stale network mount behind it) still answers ssh's keepalives, so
/// without this a request would wait for ever, and one that stopped reading leaves a writer
/// blocked on the full pipe, holding the pipe's lock. Silence, not one reply's time: on a slow
/// link a request queued behind many WRITEs gets its turn late, while the replies before it keep
/// coming.
const REPLY_TIMEOUT: Duration = Duration::from_secs(120);
/// The longest one reply may take however busy the session is: a request stuck alone (a listing on
/// a stale mount) must not wait for ever behind a transfer's replies. Far beyond a slow link's
/// queue of WRITEs.
const REPLY_CAP: Duration = Duration::from_secs(20 * 60);
/// Why a session ended that [`REPLY_TIMEOUT`] or [`REPLY_CAP`] ran out on.
const STALLED: &str = "The server stopped answering";

/// What the reader thread and the senders share.
#[derive(Default)]
struct Shared {
    waiters: Mutex<Waiters>,
    stderr: Mutex<Vec<u8>>,
    /// When the last packet came from the server.
    heard: Mutex<Option<Instant>>,
}

#[derive(Default)]
struct Waiters {
    /// Each request's waiter, and when it was sent.
    by_id: HashMap<u32, (Sender<Reply>, Instant)>,
    /// Set once the session is over: why.
    closed: Option<String>,
}

struct Inner {
    shared: Arc<Shared>,
    stdin: Mutex<ChildStdin>,
    child: Arc<Mutex<Child>>,
    next_id: AtomicU32,
    extensions: Vec<(String, Vec<u8>)>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// An open session; clones share it.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

/// A request on the wire, its reply still to come.
pub struct Ticket {
    rx: Receiver<Reply>,
    shared: Arc<Shared>,
}

impl Ticket {
    /// The reply, or the session's end if it ends first: also the end [`watch`] makes once the
    /// server said nothing for [`REPLY_TIMEOUT`] or a reply took [`REPLY_CAP`].
    pub fn wait(self) -> Result<Reply> {
        self.rx.recv().map_err(|_| disconnected(&self.shared))
    }
}

/// How much longer, at `now`, a request sent at `sent` may wait: `timeout` of silence, counted
/// from the request or from the server's last packet, whichever came later, and never past
/// [`REPLY_CAP`] after it was sent.
fn patience(sent: Instant, heard: Option<Instant>, now: Instant, timeout: Duration) -> Duration {
    let since = heard.map_or(sent, |h| h.max(sent));
    let silence = timeout.saturating_sub(now.saturating_duration_since(since));
    silence.min(REPLY_CAP.saturating_sub(now.saturating_duration_since(sent)))
}

/// Ends the session once a request has waited past its [`patience`]: every waiter and every later
/// request learn it, and ssh's end breaks the pipe under a writer blocked on it. Polls, since a
/// stalled server leaves nobody else awake: every sender may be blocked on the pipe or its lock.
/// Returns once the session is over.
fn watch(shared: Arc<Shared>, child: Arc<Mutex<Child>>, timeout: Duration) {
    let every = timeout.min(Duration::from_secs(1));
    loop {
        thread::sleep(every);
        let heard = *lock(&shared.heard);
        let now = Instant::now();
        let stalled = {
            let w = lock(&shared.waiters);
            if w.closed.is_some() {
                return;
            }
            w.by_id.values().any(|(_, sent)| patience(*sent, heard, now, timeout).is_zero())
        };
        if stalled {
            close(&shared, STALLED.into());
            let _ = lock(&child).kill();
            return;
        }
    }
}

/// The session is over, for `why` unless it already was: every waiter, and every later request,
/// learns it.
fn close(shared: &Shared, why: String) {
    let mut w = lock(&shared.waiters);
    w.closed.get_or_insert(why);
    // Dropping the senders wakes every waiter with the session's end.
    w.by_id.clear();
}

fn disconnected(shared: &Shared) -> Error {
    let why = lock(&shared.waiters).closed.clone();
    Error::new(ErrorKind::Disconnected, why.unwrap_or_else(|| "The connection was lost".into()))
}

/// The last thing a process said on stderr: the line that names why it ended. ssh writes the
/// server's banner and stderr there too, so no control or bidi character gets through.
fn last_words(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.next_back().map(|l| visible_name(&l.chars().take(300).collect::<String>()))
}

impl Session {
    /// Speaks SFTP with `child`, whose stdin, stdout and stderr are pipes: INIT, then waits for
    /// VERSION. A process that ends first (ssh refused the host key, the login failed) is the
    /// error, in its own last words.
    pub fn start(child: Child) -> Result<Session> {
        Session::start_until(child, None)
    }

    /// [`Session::start`], ended at once (the process killed) when `stop` turns true before the
    /// server spoke: a connection the user cancelled, or one that hangs.
    pub fn start_until(child: Child, stop: Option<Arc<AtomicBool>>) -> Result<Session> {
        Session::start_with(child, stop, REPLY_TIMEOUT)
    }

    /// [`Session::start_until`], the server's silence ending the session after `timeout`.
    fn start_with(
        mut child: Child,
        stop: Option<Arc<AtomicBool>>,
        timeout: Duration,
    ) -> Result<Session> {
        let failed = |what: &str| Error::new(ErrorKind::Failed, what);
        let mut stdin = child.stdin.take().ok_or_else(|| failed("No pipe to the server"))?;
        let stdout = child.stdout.take().ok_or_else(|| failed("No pipe from the server"))?;
        let shared = Arc::new(Shared::default());
        let stderr_thread = child.stderr.take().map(|mut stderr| {
            let shared = shared.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 1024];
                while let Ok(n) = stderr.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut kept = lock(&shared.stderr);
                    kept.extend_from_slice(&buf[..n]);
                    let over = kept.len().saturating_sub(STDERR_KEEP);
                    kept.drain(..over);
                }
            })
        });
        let mut stdout = BufReader::new(stdout);
        let child = Arc::new(Mutex::new(child));
        let spoke = Arc::new(AtomicBool::new(false));
        if let Some(stop) = stop.clone() {
            let (child, spoke) = (child.clone(), spoke.clone());
            thread::spawn(move || {
                while !spoke.load(Ordering::Relaxed) {
                    if stop.load(Ordering::Relaxed) {
                        let _ = lock(&child).kill();
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            });
        }
        let init = Packet::new(fxp::INIT).u32(wire::VERSION).finish();
        let version =
            stdin.write_all(&init).and_then(|_| stdin.flush()).ok().and_then(
                |_| match read_packet(&mut stdout).ok()? {
                    Reply::Version { version, extensions } => Some((version, extensions)),
                    _ => None,
                },
            );
        spoke.store(true, Ordering::Relaxed);
        let Some((version, extensions)) = version else {
            if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
                let _ = lock(&child).kill();
                return Err(failed("Cancelled"));
            }
            let why = ended(&mut lock(&child), stderr_thread, &shared);
            return Err(Error::new(ErrorKind::Disconnected, why));
        };
        if version < wire::VERSION {
            let _ = lock(&child).kill();
            return Err(failed("The server speaks an SFTP version that is too old"));
        }
        let reader_shared = shared.clone();
        thread::Builder::new()
            .name("sftp-reader".into())
            .spawn(move || read_loop(stdout, reader_shared))
            .map_err(|_| failed("No thread for the connection"))?;
        let (watched, process) = (shared.clone(), child.clone());
        thread::Builder::new()
            .name("sftp-watch".into())
            .spawn(move || watch(watched, process, timeout))
            .map_err(|_| failed("No thread for the connection"))?;
        Ok(Session {
            inner: Arc::new(Inner {
                shared,
                stdin: Mutex::new(stdin),
                child,
                next_id: AtomicU32::new(1),
                extensions,
            }),
        })
    }

    /// Whether the server announced extension `name` (`posix-rename@openssh.com`).
    pub fn has_extension(&self, name: &str) -> bool {
        self.inner.extensions.iter().any(|(n, _)| n == name)
    }

    /// Ends the session: the process goes, every waiter and every later request learns it.
    pub fn disconnect(&self) {
        let mut child = lock(&self.inner.child);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Why the session is over, or `None` while it is open.
    pub fn closed(&self) -> Option<String> {
        lock(&self.inner.shared.waiters).closed.clone()
    }

    /// Puts a request on the wire; `build` gets its id.
    pub fn send(&self, build: impl FnOnce(u32) -> Vec<u8>) -> Result<Ticket> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut w = lock(&self.inner.shared.waiters);
            if w.closed.is_some() {
                drop(w);
                return Err(disconnected(&self.inner.shared));
            }
            // Sent from here on: a wait for the pipe or its lock counts too ([`watch`]).
            w.by_id.insert(id, (tx, Instant::now()));
        }
        let packet = build(id);
        let written = {
            let mut stdin = lock(&self.inner.stdin);
            stdin.write_all(&packet).and_then(|_| stdin.flush())
        };
        if written.is_err() {
            lock(&self.inner.shared.waiters).by_id.remove(&id);
            return Err(disconnected(&self.inner.shared));
        }
        Ok(Ticket { rx, shared: self.inner.shared.clone() })
    }

    /// A request and its reply.
    pub fn call(&self, build: impl FnOnce(u32) -> Vec<u8>) -> Result<Reply> {
        self.send(build)?.wait()
    }

    // ---- requests ------------------------------------------------------------------------------

    /// The server's absolute, canonical form of `path` (`.` is the login folder).
    pub fn realpath(&self, path: &str) -> Result<String> {
        let reply = self.call(|id| Packet::request(fxp::REALPATH, id).str(path).finish())?;
        match reply {
            Reply::Name { names, .. } if names.len() == 1 => {
                String::from_utf8(names[0].filename.clone()).map_err(|_| {
                    Error::new(ErrorKind::Invalid, "The server sent a path that is not UTF-8")
                })
            }
            other => Err(unexpected(other, path)),
        }
    }

    pub fn stat(&self, path: &str) -> Result<Attrs> {
        attrs(self.call(|id| Packet::request(fxp::STAT, id).str(path).finish())?, path)
    }

    pub fn lstat(&self, path: &str) -> Result<Attrs> {
        attrs(self.call(|id| Packet::request(fxp::LSTAT, id).str(path).finish())?, path)
    }

    pub fn fstat(&self, handle: &[u8]) -> Result<Attrs> {
        attrs(self.call(|id| Packet::request(fxp::FSTAT, id).bytes(handle).finish())?, "")
    }

    pub fn setstat(&self, path: &str, a: &Attrs) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::SETSTAT, id).str(path).attrs(a).finish())?, path)
    }

    pub fn fsetstat(&self, handle: &[u8], a: &Attrs) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::FSETSTAT, id).bytes(handle).attrs(a).finish())?, "")
    }

    /// Folder `path`'s entries, one at a time, until `each` says stop: the server chooses how many
    /// it sends, so nothing here holds more of them than the caller keeps.
    pub fn list_each(&self, path: &str, mut each: impl FnMut(NameEntry) -> bool) -> Result<()> {
        let reply = self.call(|id| Packet::request(fxp::OPENDIR, id).str(path).finish())?;
        let handle = handle(reply, path)?;
        let read = 'read: loop {
            let reply = self.call(|id| Packet::request(fxp::READDIR, id).bytes(&handle).finish());
            match readdir_names(reply, path) {
                Ok(Some(names)) => {
                    for n in names {
                        if !each(n) {
                            break 'read Ok(());
                        }
                    }
                }
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let _ = self.close(&handle);
        read
    }

    pub fn open(&self, path: &str, pflags: u32, a: &Attrs) -> Result<Vec<u8>> {
        let packet = |id| Packet::request(fxp::OPEN, id).str(path).u32(pflags).attrs(a).finish();
        handle(self.call(packet)?, path)
    }

    pub fn close(&self, handle: &[u8]) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::CLOSE, id).bytes(handle).finish())?, "")
    }

    /// A READ on the wire; [`read_reply`] reads its answer.
    pub fn send_read(&self, handle: &[u8], offset: u64, len: u32) -> Result<Ticket> {
        self.send(|id| Packet::request(fxp::READ, id).bytes(handle).u64(offset).u32(len).finish())
    }

    /// A WRITE on the wire; its reply is a status ([`expect_ok`]).
    pub fn send_write(&self, handle: &[u8], offset: u64, data: &[u8]) -> Result<Ticket> {
        self.send(|id| {
            Packet::request(fxp::WRITE, id).bytes(handle).u64(offset).bytes(data).finish()
        })
    }

    pub fn remove(&self, path: &str) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::REMOVE, id).str(path).finish())?, path)
    }

    pub fn mkdir(&self, path: &str) -> Result<()> {
        let packet =
            |id| Packet::request(fxp::MKDIR, id).str(path).attrs(&Attrs::default()).finish();
        ok(self.call(packet)?, path)
    }

    pub fn rmdir(&self, path: &str) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::RMDIR, id).str(path).finish())?, path)
    }

    /// SFTP v3's rename: refuses a name that is taken (OpenSSH says only "Failure").
    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        ok(self.call(|id| Packet::request(fxp::RENAME, id).str(from).str(to).finish())?, from)
    }

    /// OpenSSH's `posix-rename@openssh.com`: replaces a file at `to` atomically.
    pub fn posix_rename(&self, from: &str, to: &str) -> Result<()> {
        let packet = |id| {
            Packet::request(fxp::EXTENDED, id)
                .str("posix-rename@openssh.com")
                .str(from)
                .str(to)
                .finish()
        };
        ok(self.call(packet)?, from)
    }
}

/// The data of a READ reply; `None` at the end of the file.
pub fn read_reply(reply: Reply) -> Result<Option<Vec<u8>>> {
    match reply {
        Reply::Data { data, .. } => Ok(Some(data)),
        Reply::Status { code: status::EOF, .. } => Ok(None),
        other => Err(unexpected(other, "")),
    }
}

/// A reply that must be a STATUS OK.
pub fn expect_ok(reply: Reply) -> Result<()> {
    ok(reply, "")
}

fn ok(reply: Reply, path: &str) -> Result<()> {
    match reply {
        Reply::Status { code: status::OK, .. } => Ok(()),
        other => Err(unexpected(other, path)),
    }
}

fn attrs(reply: Reply, path: &str) -> Result<Attrs> {
    match reply {
        Reply::Attrs { attrs, .. } => Ok(attrs),
        other => Err(unexpected(other, path)),
    }
}

fn handle(reply: Reply, path: &str) -> Result<Vec<u8>> {
    match reply {
        Reply::Handle { handle, .. } => Ok(handle),
        other => Err(unexpected(other, path)),
    }
}

/// A reply that is not the one asked for: a failure status says which, anything else is the
/// server breaking the protocol.
/// One READDIR reply: its names, or `None` at the end of the folder. A NAME with no entries is
/// the end too (OpenSSH's client reads it so): asking again would loop for as long as such a
/// server answers, and the reply timeout never fires while it does.
fn readdir_names(reply: Result<Reply>, path: &str) -> Result<Option<Vec<NameEntry>>> {
    match reply? {
        Reply::Name { names, .. } if names.is_empty() => Ok(None),
        Reply::Name { names, .. } => Ok(Some(names)),
        Reply::Status { code: status::EOF, .. } => Ok(None),
        other => Err(unexpected(other, path)),
    }
}

fn unexpected(reply: Reply, path: &str) -> Error {
    let at =
        |what: &str| if path.is_empty() { what.to_string() } else { format!("{what}: {path}") };
    match reply {
        Reply::Status { code: status::NO_SUCH_FILE, .. } => {
            Error::new(ErrorKind::NotFound, at("No such file or folder"))
        }
        Reply::Status { code: status::PERMISSION_DENIED, .. } => {
            Error::new(ErrorKind::Permission, at("Permission denied"))
        }
        Reply::Status { code: status::OP_UNSUPPORTED, .. } => {
            Error::new(ErrorKind::Unsupported, at("The server does not support this"))
        }
        Reply::Status { code, message, .. } => {
            let text = if message.is_empty() || message == "Failure" || code == status::FAILURE {
                at("The server refused")
            } else {
                // The server's words, marked as such: never the app's own explanation.
                let said = visible_name(&message.chars().take(200).collect::<String>());
                at(&format!("The server says: {said}"))
            };
            Error::new(ErrorKind::Failed, text)
        }
        _ => Error::new(ErrorKind::Failed, "The server sent an unexpected reply"),
    }
}

fn read_packet(r: &mut impl Read) -> std::io::Result<Reply> {
    let mut header = [0u8; 4];
    r.read_exact(&mut header)?;
    let len = wire::packet_len(header).map_err(|e| std::io::Error::other(e.0))?;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    wire::parse(&body).map_err(|e| std::io::Error::other(e.0))
}

/// Hands every reply to its waiter until the output ends or breaks; then every waiter, and every
/// later request, learns the session is over.
fn read_loop(mut stdout: impl Read, shared: Arc<Shared>) {
    let why = loop {
        match read_packet(&mut stdout) {
            Ok(reply) => {
                *lock(&shared.heard) = Some(Instant::now());
                let Some(id) = reply.id() else { continue };
                let waiter = lock(&shared.waiters).by_id.remove(&id);
                if let Some((tx, _)) = waiter {
                    let _ = tx.send(reply);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break None,
            Err(_) => break Some("The server sent something that is not SFTP".to_string()),
        }
    };
    // stderr is still being read: give ssh a moment to say why.
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline && lock(&shared.stderr).is_empty() {
        thread::sleep(Duration::from_millis(20));
    }
    let said = last_words(&lock(&shared.stderr));
    close(&shared, why.or(said).unwrap_or_else(|| "The connection was closed".into()));
}

/// Why `child` ended before the session began: its last words on stderr once it has exited.
fn ended(child: &mut Child, stderr: Option<thread::JoinHandle<()>>, shared: &Shared) -> String {
    let deadline = Instant::now() + EXIT_WAIT;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    if let Some(t) = stderr {
        let _ = t.join();
    }
    last_words(&lock(&shared.stderr)).unwrap_or_else(|| "The connection could not be opened".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_is_the_last_line_said() {
        let err = b"debug1: x\r\nHost key verification failed.\r\n\r\n";
        assert_eq!(last_words(err).as_deref(), Some("Host key verification failed."));
        assert_eq!(last_words(b"  \n"), None);
        // ssh relays the server's stderr: what it says cannot hide or reorder text.
        let relayed = "debug1: x\r\nbad\x1b[31m\u{202e} end\r\n";
        assert_eq!(last_words(relayed.as_bytes()).as_deref(), Some("bad\u{241b}[31m\\u{202E} end"));
    }

    #[test]
    fn a_failure_in_the_servers_own_words_is_marked_as_theirs() {
        let status = |message: &str| Reply::Status { id: 1, code: 5, message: message.into() };
        let err = unexpected(status("Host key changed\u{202e}, run x\x1b[2J"), "/f");
        assert_eq!(err.message, "The server says: Host key changed\\u{202E}, run x\u{241b}[2J: /f");
        assert_eq!(unexpected(status("Failure"), "/f").message, "The server refused: /f");
    }

    #[test]
    fn silence_times_a_reply_out_and_a_cap_ends_any_wait() {
        let sent = Instant::now();
        let at = |d: Duration| sent + d;
        let long = REPLY_TIMEOUT * 2;
        let left = |sent, heard, now| patience(sent, heard, now, REPLY_TIMEOUT);
        // Sent long ago, but the server spoke just now (the replies queued before it): it waits.
        assert_eq!(left(sent, Some(at(long)), at(long)), REPLY_TIMEOUT);
        // Silence since it was sent, or since the server's last word: over.
        assert_eq!(left(sent, None, at(long)), Duration::ZERO);
        assert_eq!(left(sent, Some(sent), at(long)), Duration::ZERO);
        // A word from before the request does not shorten its wait.
        assert_eq!(left(at(long), Some(sent), at(long)), REPLY_TIMEOUT);
        // Replies to others keep coming, but this one is stuck: the cap ends it.
        let near = REPLY_CAP - Duration::from_secs(60);
        assert_eq!(left(sent, Some(at(near)), at(near)), Duration::from_secs(60));
        assert_eq!(left(sent, Some(at(REPLY_CAP)), at(REPLY_CAP)), Duration::ZERO);
    }

    /// Says VERSION, then neither reads nor answers: a server stuck on a hung disk.
    fn mute_server() -> Child {
        use std::process::{Command, Stdio};
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            let script = "$o = [Console]::OpenStandardOutput(); \
                $o.Write([byte[]](0,0,0,5,2,0,0,0,3), 0, 9); $o.Flush(); Start-Sleep 30";
            c.args(["-NoProfile", "-NonInteractive", "-Command", script]);
            c
        } else {
            let mut c = Command::new("sh");
            // `exec`: the process that is killed is the one holding the pipe.
            c.args(["-c", r"printf '\000\000\000\005\002\000\000\000\003'; exec sleep 30"]);
            c
        };
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.spawn().expect("a shell for the mute server")
    }

    #[test]
    fn a_server_that_stops_reading_ends_the_session_and_every_wait() {
        let session = Session::start_with(mute_server(), None, Duration::from_millis(300)).unwrap();
        let started = Instant::now();
        // More than the pipe holds, from several threads: one blocks writing, the rest on the
        // pipe's lock or on a reply. Without the end, every one waits until the server exits.
        let calls: Vec<_> = (0..4)
            .map(|_| {
                let session = session.clone();
                thread::spawn(move || {
                    let data = vec![0u8; wire::CHUNK];
                    (0..8)
                        .try_for_each(|_| session.send_write(b"h", 0, &data).map(drop))
                        .and_then(|_| session.realpath("."))
                })
            })
            .collect();
        for call in calls {
            let err = call.join().unwrap().unwrap_err();
            assert_eq!(err.kind, ErrorKind::Disconnected, "{err}");
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
        assert_eq!(session.closed().as_deref(), Some(STALLED));
        assert_eq!(session.lstat("/").unwrap_err().kind, ErrorKind::Disconnected);
    }

    #[test]
    fn an_empty_name_reply_ends_a_folder_listing() {
        let name = |n: usize| Reply::Name {
            id: 3,
            names: vec![NameEntry { filename: b"a".to_vec(), attrs: Attrs::default() }; n],
        };
        assert_eq!(readdir_names(Ok(name(0)), "/x").unwrap(), None);
        assert_eq!(readdir_names(Ok(name(2)), "/x").unwrap().map(|n| n.len()), Some(2));
        let eof = Reply::Status { id: 3, code: status::EOF, message: String::new() };
        assert_eq!(readdir_names(Ok(eof), "/x").unwrap(), None);
        let denied = Reply::Status { id: 3, code: status::PERMISSION_DENIED, message: "".into() };
        assert_eq!(readdir_names(Ok(denied), "/x").unwrap_err().kind, ErrorKind::Permission);
    }
}
