//! An app's side of a holder: attach to it and run a `trunkr_term::Terminal` on what it sends.
//! The first paint and the output are the terminal's reader, its keys and sizes go back as
//! frames, and its child is the holder's program: `wait` is the exit code the holder tells, and
//! `kill` ends the program and the holder (a pane closed or started again). Everything an app
//! sends goes through a thread of its own, so a holder that does not read never blocks the app.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use portable_pty::{Child, ChildKiller, ExitStatus};
use serde::Serialize;
use serde::de::DeserializeOwned;
use trunkr_core::shell::Clear;
use trunkr_term::{Before, Remote, WindowSize};
use zeroize::Zeroizing;

use crate::journal::Entry;
use crate::transport::{self, Closer, Conn, Reader, Writer};
use crate::wire::{self, Began, Done, HolderHello, MAX_FRAME, State, Whole};

/// How long a holder has to answer an attach.
const ATTACH_WAIT: Duration = Duration::from_secs(5);
/// How long a chat's has to tell all that was said, once it answered.
const TELL_WAIT: Duration = Duration::from_secs(10);
/// What a chat's agent says that waits for the app, at most: then the holder waits, and keeps it.
const WAITING: usize = 64;

/// A holder an app is attached to: its hello and state, and the end a terminal starts on
/// (`trunkr_term::Terminal::remote`, sized as `state` says, then to the pane).
pub struct Attached {
    pub hello: HolderHello,
    pub state: State,
    pub remote: Remote,
}

/// `wire::AppHello`, with the token borrowed: no copy of it is left behind.
#[derive(Serialize)]
struct Hello<'a> {
    version: u32,
    token: &'a str,
}

/// A holder that answered: what it says next, and what the app sends it.
struct Met {
    reader: Reader,
    writer: Writer,
    closer: Closer,
    hello: HolderHello,
    /// It answered in time, and has as long again for what is sent here next.
    in_time: mpsc::Sender<Duration>,
}

/// Connects to the holder at `address` whose process is `holder`, and both say hello.
fn meet(address: &str, holder: u32, token: &str) -> io::Result<Met> {
    let Conn { mut reader, mut writer, closer } = transport::connect(address, holder)?;
    // A holder that does not answer in time is left: the attach fails instead of waiting.
    let (in_time, wait) = mpsc::channel::<Duration>();
    let closing = closer.clone();
    thread::Builder::new().name("holder-attach".into()).spawn(move || {
        let mut most = ATTACH_WAIT;
        loop {
            match wait.recv_timeout(most) {
                Ok(more) => most = more,
                Err(mpsc::RecvTimeoutError::Timeout) => return closing.close(),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    })?;
    let hello = Hello { version: wire::VERSION, token };
    let hello = Zeroizing::new(serde_json::to_vec(&hello).map_err(io::Error::other)?);
    writer.write_all(&Zeroizing::new(wire::frame(wire::HELLO, &hello)))?;
    let hello: HolderHello = expect(&mut reader, wire::HELLO)?;
    Ok(Met { reader, writer, closer, hello, in_time })
}

/// A chat's holder an app is attached to.
pub struct Chat {
    /// The agent's process.
    pub pid: u32,
    pub began: Began,
    /// What happened before, in order.
    pub before: Vec<Entry>,
    /// What the agent says from now on. It closes when the holder goes, which says nothing of the
    /// agent: how that ended is an entry.
    pub says: async_channel::Receiver<Entry>,
    /// The journal is gone: the next app cannot go on with this agent.
    pub full: Arc<AtomicBool>,
    pub act: Act,
}

/// The app's way to a chat's holder. Dropped, all that was sent still goes out, and then the
/// connection closes; the agent runs on.
pub struct Act {
    out: Arc<mpsc::Sender<Vec<u8>>>,
    /// Closed once all is out.
    written: mpsc::Receiver<()>,
}

impl Act {
    pub fn does(&self, done: &Done) {
        wire::pieces(wire::DO, &done.bytes()).for_each(|frame| _ = self.out.send(frame));
    }

    /// Ends the agent and its holder.
    pub fn kill(&self) {
        let _ = send(&self.out, wire::KILL, &[]);
    }

    /// Lets go, and waits until all that was sent is out, `most` at most.
    pub fn finish(self, most: Duration) {
        let Act { out, written } = self;
        drop(out);
        let _ = written.recv_timeout(most);
    }
}

/// Attaches to the holder of a chat at `address` whose process is `holder`.
pub fn attach_chat(address: &str, holder: u32, token: &str) -> io::Result<Chat> {
    let Met { mut reader, mut writer, closer, hello, in_time } = meet(address, holder, token)?;
    let began: Began = expect(&mut reader, wire::BEGAN)?;
    let _ = in_time.send(TELL_WAIT);
    let (mut before, mut whole) = (Vec::new(), Whole::default());
    loop {
        match wire::read_frame(&mut reader, MAX_FRAME)? {
            (wire::SAID, piece) => {
                // One of a kind only a newer holder knows is passed over, as its frames are.
                before.extend(whole.take(&piece)?.and_then(Entry::read));
            }
            (wire::LIVE, _) => break,
            _ => {}
        }
    }
    drop(in_time);
    let (out, queued) = mpsc::channel::<Vec<u8>>();
    let out = Arc::new(out);
    let (writes, written) = mpsc::channel::<()>();
    thread::Builder::new().name("holder-send".into()).spawn(move || {
        let _writes = writes;
        for frame in queued {
            if writer.write_all(&frame).is_err() {
                break;
            }
        }
        closer.close();
    })?;
    if matches!(before.last(), Some(Entry::Ended { .. })) {
        let _ = send(&out, wire::SEEN, &[]);
    }
    let (tell, says) = async_channel::bounded(WAITING);
    // It holds the way back only while the app does, or the connection would never close.
    let back = Arc::downgrade(&out);
    let full = Arc::new(AtomicBool::new(!began.whole));
    let fills = full.clone();
    thread::Builder::new().name("holder-read".into()).spawn(move || {
        let mut whole = Whole::default();
        while let Ok((kind, piece)) = wire::read_frame(&mut reader, MAX_FRAME) {
            if kind == wire::BEGAN {
                let whole = serde_json::from_slice::<Began>(&piece).is_ok_and(|began| began.whole);
                fills.store(!whole, Ordering::SeqCst);
            }
            if kind != wire::SAYS {
                continue;
            }
            let Ok(entry) = whole.take(&piece) else { return };
            let Some(entry) = entry.and_then(Entry::read) else { continue };
            let over = matches!(entry, Entry::Ended { .. });
            if tell.send_blocking(entry).is_err() {
                return;
            }
            if over && let Some(out) = back.upgrade() {
                let _ = send(&out, wire::SEEN, &[]);
            }
        }
    })?;
    Ok(Chat { pid: hello.pid, began, before, says, full, act: Act { out, written } })
}

/// Attaches to the holder at `address` whose process is `holder`, with its spec's `token`.
pub fn attach(address: &str, holder: u32, token: &str) -> io::Result<Attached> {
    let met = meet(address, holder, token)?;
    let Met { mut reader, mut writer, closer, hello: theirs, in_time } = met;
    let state: State = expect(&mut reader, wire::STATE)?;
    drop(in_time);
    let (out, queued) = mpsc::channel::<Vec<u8>>();
    thread::Builder::new().name("holder-send".into()).spawn(move || {
        for frame in queued {
            if writer.write_all(&frame).is_err() {
                break;
            }
            // The last frame: the holder ends, and this connection with it even if it hangs.
            if frame[0] == wire::KILL {
                closer.close();
                break;
            }
        }
    })?;
    let ended = Arc::new(Ended::default());
    let (sizes, lines, clears) = (out.clone(), out.clone(), out.clone());
    let clear = theirs.clears.then(|| {
        Box::new(move |how| {
            let _ = clears.send(wire::frame(wire::CLEAR, &[u8::from(how == Clear::Cls)]));
        }) as Box<dyn Fn(Clear) + Send>
    });
    let remote = Remote {
        reader: Box::new(Frames {
            reader,
            pending: Vec::new(),
            at: 0,
            ended: ended.clone(),
            out: out.clone(),
        }),
        writer: Box::new(Input(out.clone())),
        resize: Box::new(move |size: WindowSize| {
            let _ = sizes.send(wire::frame(wire::RESIZE, &wire::resize_payload(size)));
        }),
        scrollback: Box::new(move |keep: usize| {
            let keep = u32::try_from(keep).unwrap_or(u32::MAX);
            let _ = lines.send(wire::frame(wire::SCROLLBACK, &keep.to_le_bytes()));
        }),
        clear,
        child: Box::new(Program { pid: theirs.pid, ended, killer: Killer(out) }),
        before: Before {
            cwd: state.cwd.as_ref().map(Into::into),
            since: state.since,
            scrollback: state.scrollback,
        },
    };
    Ok(Attached { hello: theirs, state, remote })
}

/// The next frame, which must be of `kind`, as JSON.
fn expect<T: DeserializeOwned>(reader: &mut Reader, kind: u8) -> io::Result<T> {
    let (got, payload) = wire::read_frame(reader, MAX_FRAME)?;
    if got != kind {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a holder's answer"));
    }
    serde_json::from_slice(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Queues a frame for the sending thread; an error once it is gone.
fn send(out: &mpsc::Sender<Vec<u8>>, kind: u8, payload: &[u8]) -> io::Result<()> {
    out.send(wire::frame(kind, payload)).map_err(|_| lost())
}

/// How the program ended, once known: its code, or `None` when the holder went without saying.
#[derive(Default)]
struct Ended {
    end: Mutex<Option<Option<u32>>>,
    told: Condvar,
}

impl Ended {
    /// The first end counts.
    fn set(&self, code: Option<u32>) {
        let mut end = lock(&self.end);
        if end.is_none() {
            *end = Some(code);
            self.told.notify_all();
        }
    }

    fn wait(&self) -> Option<u32> {
        let mut end = lock(&self.end);
        loop {
            if let Some(code) = *end {
                return code;
            }
            end = self.told.wait(end).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn lost() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the holder went")
}

/// The paint's and the output's bytes, in order; the end of them at the exit code, or when the
/// holder goes.
struct Frames {
    reader: Reader,
    pending: Vec<u8>,
    at: usize,
    ended: Arc<Ended>,
    /// The sending thread's queue: the holder hears that its exit code arrived.
    out: mpsc::Sender<Vec<u8>>,
}

impl Read for Frames {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.pending.len() {
            match wire::read_frame(&mut self.reader, MAX_FRAME) {
                Ok((wire::PAINT | wire::OUTPUT, bytes)) => (self.pending, self.at) = (bytes, 0),
                Ok((wire::EXIT, code)) => {
                    let code = <[u8; 4]>::try_from(code.as_slice()).ok().map(u32::from_le_bytes);
                    self.ended.set(code);
                    let _ = send(&self.out, wire::SEEN, &[]);
                    return Ok(0);
                }
                // `LIVE`, and what a newer holder sends.
                Ok(_) => {}
                Err(_) => {
                    self.ended.set(None);
                    return Ok(0);
                }
            }
        }
        let n = buf.len().min(self.pending.len() - self.at);
        buf[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.ended.set(None);
    }
}

/// Keys and pastes for the program.
struct Input(mpsc::Sender<Vec<u8>>);

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(MAX_FRAME);
        send(&self.0, wire::INPUT, &bytes[..n])?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Ends the program and the holder, then this connection.
#[derive(Clone)]
struct Killer(mpsc::Sender<Vec<u8>>);

impl fmt::Debug for Killer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Killer")
    }
}

impl ChildKiller for Killer {
    fn kill(&mut self) -> io::Result<()> {
        send(&self.0, wire::KILL, &[])
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

/// The holder's program, as the terminal's child.
struct Program {
    pid: u32,
    ended: Arc<Ended>,
    killer: Killer,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program").field("pid", &self.pid).finish()
    }
}

impl ChildKiller for Program {
    fn kill(&mut self) -> io::Result<()> {
        self.killer.kill()
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(self.killer.clone())
    }
}

impl Child for Program {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match *lock(&self.ended.end) {
            None => Ok(None),
            Some(Some(code)) => Ok(Some(ExitStatus::with_exit_code(code))),
            Some(None) => Err(lost()),
        }
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        self.ended.wait().map(ExitStatus::with_exit_code).ok_or_else(lost)
    }

    fn process_id(&self) -> Option<u32> {
        (self.pid != 0).then_some(self.pid)
    }

    #[cfg(windows)]
    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        None
    }
}
