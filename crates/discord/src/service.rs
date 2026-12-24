//! The connection to the local Discord client (Electron's `src/main/discord-presence.ts`):
//! HANDSHAKE, Discord answers with a READY frame, and only then SET_ACTIVITY. A PING is answered
//! with a PONG carrying the same payload.
//!
//! [`Presence`] is the connection's logic without a clock or a thread: every call gets the time,
//! and [`Presence::next_wake`] says when it wants to be called again. [`spawn`] runs it on a thread
//! of its own. Nothing is logged: no Discord is the normal state for most users.
//!
//! The other end is not trusted: a pipe's name is first come, first served, so whatever answers
//! may be something else that took `discord-ipc-0` before Discord did. A frame's size is capped in
//! [`frame`], the number of frames here, and nothing the peer sends is used beyond "READY". What
//! it learns is what is sent: the counts, the pid and, if the user opted in, the workspace name.
//!
//! - Discord rate-limits SET_ACTIVITY (about 5 per 20 s), so sends are coalesced to one per
//!   [`THROTTLE`] carrying the latest counts, and an unchanged activity is not sent at all.
//! - The paths are tried in order. Before READY, any failure (nobody there, a close, garbage, no
//!   READY within [`HANDSHAKE_TIMEOUT`]) moves on to the next path at once; only the end of the
//!   walk waits out the backoff, [`RETRY_MIN`] doubling up to [`RETRY_MAX`]. A connection lost
//!   after READY starts over from the first path after the backoff.
//! - Discord drops the activity by itself when the connection closes, so quitting clears it.
//! - The user's switches ([`Options`]) apply live: off clears the activity and closes, and showing
//!   or hiding the workspace name or the tokens goes out at once, not after the throttle.
//! - The 30-day token total is read only while "Show tokens" is on and Discord is connected, on a
//!   thread of its own, at most every 15 minutes ([`crate::tokens`]).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::frame::{self, Decoder};
use crate::tokens::TokenPoller;
use crate::{Show, View, build_activity};

/// At most one SET_ACTIVITY per this long.
pub const THROTTLE: Duration = Duration::from_secs(15);
pub const RETRY_MIN: Duration = Duration::from_secs(30);
pub const RETRY_MAX: Duration = Duration::from_secs(5 * 60);
/// A connection that has not said READY this long after it was opened is given up for the next.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// More frames than [`MAX_FRAMES_PER_WINDOW`] inside this long and the peer is dropped. A real
/// Discord sends READY, one answer per SET_ACTIVITY and a rare PING: a handful.
pub const FRAME_WINDOW: Duration = Duration::from_secs(10);
pub const MAX_FRAMES_PER_WINDOW: u32 = 60;
/// [`Presence::poke`] cuts a backoff short at most once per this long.
pub const POKE_MIN: Duration = Duration::from_secs(5);
/// How often an open connection is looked at. Discord sends only answers and a rare PING, so
/// nothing waits on it.
const POLL: Duration = Duration::from_millis(250);
/// Most bytes taken from the connection per look; the rest waits for the next one.
const READ_CAP: usize = frame::MAX_FRAME_BYTES + 8;

/// One open pipe or socket.
pub trait Conn {
    /// What arrived since the last call, without waiting, at most about [`READ_CAP`] bytes. An
    /// error means the peer is gone.
    fn read_ready(&mut self) -> io::Result<Vec<u8>>;
    fn send(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// Opens one path; an error means "not this one".
pub type Dial = Box<dyn FnMut(&str) -> io::Result<Box<dyn Conn>>>;

/// What the activity shows and where Discord is looked for.
pub struct Setup {
    /// The Application ID ([`crate::resolve_client_id`]); empty opens nothing.
    pub client_id: String,
    /// The paths to try, in order ([`crate::ipc_paths`]).
    pub paths: Vec<String>,
    /// The app's start, ms since the epoch.
    pub started_at: u64,
    /// Whose activity it is: Discord ties it to the process.
    pub pid: u32,
    /// `settings.discordShowWorkspace` at the start; [`Presence::set_options`] changes it.
    pub show_workspace: bool,
    /// `settings.discordShowTokens` at the start; [`Presence::set_options`] changes it.
    pub show_tokens: bool,
}

/// The user's switches: `settings.discordPresence` ([`crate::presence_enabled`]),
/// `settings.discordShowWorkspace` ([`crate::show_workspace`]) and `settings.discordShowTokens`
/// ([`crate::show_tokens`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub enabled: bool,
    pub show_workspace: bool,
    pub show_tokens: bool,
}

/// Reads the 30-day token total, `None` when it cannot; it stops early once the flag is set.
/// Runs on a thread of its own.
pub type ReadTokens = Arc<dyn Fn(&AtomicBool) -> Option<f64> + Send + Sync>;

/// The connection state as Settings shows it (Electron's `DiscordStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    /// A build without a client id.
    Unconfigured,
    Waiting,
    Connected,
    /// Discord refused the handshake (an application id it does not know) or the activity.
    Rejected,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Off => "Off",
            Status::Unconfigured => "Not set up in this build",
            Status::Waiting => "Waiting for Discord",
            Status::Connected => "Connected",
            Status::Rejected => "Discord rejected the status",
        }
    }
}

pub struct Presence {
    setup: Setup,
    dial: Dial,
    /// The service only starts switched on; [`Presence::set_options`] may turn it off.
    enabled: bool,
    conn: Option<Box<dyn Conn>>,
    /// Counts the connections, so a frame loop notices that the one it reads from is gone.
    generation: u64,
    ready: bool,
    /// A peer said CLOSE before READY: Discord answered and said no. Cleared by the next READY.
    refused: bool,
    /// Discord answered the last activity with an error.
    rejected: bool,
    /// Index into `paths` of the connection held: where the walk goes on from.
    slot: usize,
    decoder: Decoder,
    handshake_until: Option<Instant>,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    /// The start of the frame-count window and the frames counted in it.
    window: Option<(Instant, u32)>,
    view: Option<View>,
    /// The 30-day token total, kept whether or not it is shown.
    tokens: Option<f64>,
    /// The activity Discord holds from THIS connection, as JSON.
    sent: Option<String>,
    last_sent: Option<Instant>,
    send_at: Option<Instant>,
    nonce: u64,
    /// The nonce of the last SET_ACTIVITY that carried an activity; Discord's answer echoes it.
    last_nonce: Option<String>,
    last_poke: Option<Instant>,
}

impl Presence {
    /// Starts the walk over the paths at once, unless the client id is empty.
    pub fn new(setup: Setup, dial: Dial, now: Instant) -> Presence {
        let mut p = Presence {
            setup,
            dial,
            enabled: true,
            conn: None,
            generation: 0,
            ready: false,
            refused: false,
            rejected: false,
            slot: 0,
            decoder: Decoder::default(),
            handshake_until: None,
            retry_at: None,
            retry_delay: RETRY_MIN,
            window: None,
            view: None,
            tokens: None,
            sent: None,
            last_sent: None,
            send_at: None,
            nonce: 0,
            last_nonce: None,
            last_poke: None,
        };
        if !p.setup.client_id.is_empty() {
            p.walk(0, now);
        }
        p
    }

    /// What Settings shows. Off wins over everything; a build without an id says so.
    pub fn status(&self) -> Status {
        if !self.enabled {
            Status::Off
        } else if self.setup.client_id.is_empty() {
            Status::Unconfigured
        } else if !self.ready {
            if self.refused { Status::Rejected } else { Status::Waiting }
        } else if self.rejected {
            Status::Rejected
        } else {
            Status::Connected
        }
    }

    /// The user's switches, live. Off clears the activity and closes the connection; on walks
    /// the paths at once. Showing or hiding the workspace name or the tokens is the user's own
    /// choice about what is shown, so it goes out at once instead of after the throttle.
    pub fn set_options(&mut self, options: Options, now: Instant) {
        let was = Options {
            enabled: self.enabled,
            show_workspace: self.setup.show_workspace,
            show_tokens: self.setup.show_tokens,
        };
        self.enabled = options.enabled;
        self.setup.show_workspace = options.show_workspace;
        self.setup.show_tokens = options.show_tokens;
        if options.enabled != was.enabled {
            if !options.enabled {
                self.shutdown(now);
            } else if !self.setup.client_id.is_empty() {
                self.retry_delay = RETRY_MIN;
                self.walk(0, now);
            }
        } else if options != was && self.ready {
            self.send_at = None;
            self.flush(now);
        }
    }

    /// The 30-day token total, or `None` for unknown. Sent like a view, after the throttle: a
    /// fresh number is not the user's choice. Kept whether or not it is shown, so switching "Show
    /// tokens" on shows it at once.
    pub fn set_tokens(&mut self, total: Option<f64>, now: Instant) {
        self.tokens = total;
        self.schedule_send(now);
    }

    /// Whether the token total is worth reading now (Electron's `wantsTokens`): the user asked for
    /// it, and a Discord is there to show it to. Off, waiting or rejected, nothing is read.
    pub fn wants_tokens(&self) -> bool {
        self.setup.show_tokens && self.status() == Status::Connected
    }

    /// Settings came up: if a backoff is being waited out, try once now. At most once per
    /// [`POKE_MIN`], so opening Settings over and over cannot hammer the pipes.
    pub fn poke(&mut self, now: Instant) {
        if !self.enabled || self.setup.client_id.is_empty() || self.conn.is_some() {
            return;
        }
        if self.last_poke.is_some_and(|t| now.duration_since(t) < POKE_MIN) {
            return;
        }
        self.last_poke = Some(now);
        self.retry_at = None;
        self.retry_delay = RETRY_MIN;
        self.walk(0, now);
    }

    /// Off: clear the activity (best effort), close, and drop every deadline.
    fn shutdown(&mut self, now: Instant) {
        if self.ready && self.sent.is_some() {
            self.nonce += 1;
            // Without an activity Discord shows none.
            let clear = json!({
                "cmd": "SET_ACTIVITY",
                "args": {"pid": self.setup.pid},
                "nonce": self.nonce.to_string(),
            });
            self.last_nonce = None;
            // Written whole before the connection is dropped below; a failed write changes nothing.
            self.write(frame::FRAME, &clear, now);
        }
        self.conn = None;
        self.generation += 1;
        self.ready = false;
        self.refused = false;
        self.rejected = false;
        self.handshake_until = None;
        self.retry_at = None;
        self.send_at = None;
        self.sent = None;
    }

    /// The latest counts: sent at once, or when the throttle window ends.
    pub fn set_view(&mut self, view: View, now: Instant) {
        self.view = Some(view);
        self.schedule_send(now);
    }

    /// Reads what the peer sent and runs every deadline that has passed.
    pub fn tick(&mut self, now: Instant) {
        self.read(now);
        if self.handshake_until.is_some_and(|t| now >= t) {
            self.lost(now);
        }
        if self.retry_at.is_some_and(|t| now >= t) {
            self.retry_at = None;
            self.walk(0, now);
        }
        if self.send_at.is_some_and(|t| now >= t) {
            self.send_at = None;
            self.flush(now);
        }
    }

    /// When [`tick`](Self::tick) has something to do: a deadline, or a look at the connection.
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        let poll = self.conn.as_ref().map(|_| now + POLL);
        [self.handshake_until, self.retry_at, self.send_at, poll].into_iter().flatten().min()
    }

    /// Tries the paths from `from` on; the first that opens gets the handshake.
    fn walk(&mut self, from: usize, now: Instant) {
        for i in from..self.setup.paths.len() {
            let Ok(conn) = (self.dial)(&self.setup.paths[i]) else { continue };
            self.conn = Some(conn);
            self.generation += 1;
            self.slot = i;
            self.decoder = Decoder::default();
            self.window = None;
            // One deadline for the handshake: whatever took that name may never say READY.
            self.handshake_until = Some(now + HANDSHAKE_TIMEOUT);
            let handshake = json!({"v": 1, "client_id": self.setup.client_id});
            // A failed write walks on from the next path.
            self.write(frame::HANDSHAKE, &handshake, now);
            return;
        }
        self.schedule_retry(now);
    }

    /// The connection is no use any more. Before READY that means "no willing Discord at this
    /// path", whatever the reason, so the walk goes on to the next one. After READY a live
    /// connection broke: come back after the backoff, from the first path.
    fn lost(&mut self, now: Instant) {
        let was_ready = self.ready;
        self.conn = None;
        self.generation += 1;
        self.ready = false;
        self.rejected = false;
        self.handshake_until = None;
        self.send_at = None;
        if was_ready { self.schedule_retry(now) } else { self.walk(self.slot + 1, now) }
    }

    fn schedule_retry(&mut self, now: Instant) {
        if self.retry_at.is_none() {
            self.retry_at = Some(now + self.retry_delay);
            self.retry_delay = (self.retry_delay * 2).min(RETRY_MAX);
        }
    }

    fn read(&mut self, now: Instant) {
        let Some(conn) = self.conn.as_mut() else { return };
        let Ok(chunk) = conn.read_ready() else {
            self.lost(now);
            return;
        };
        // An oversized or unparseable frame ends the connection.
        let Ok(frames) = self.decoder.push(&chunk) else {
            self.lost(now);
            return;
        };
        let generation = self.generation;
        for f in frames {
            // A frame earlier in this chunk ended the connection: the rest must not be answered
            // into the next one, counted against it or allowed to end it.
            if self.generation != generation {
                return;
            }
            if self.flooded(now) {
                self.lost(now);
                return;
            }
            match f.op {
                frame::PING => self.write(frame::PONG, &f.data, now),
                frame::CLOSE => {
                    // Discord's own goodbye. Before READY it is a refusal.
                    self.refused |= !self.ready;
                    self.lost(now)
                }
                frame::FRAME => self.on_frame(&f.data, now),
                _ => {}
            }
        }
    }

    /// Counts a frame. True once the peer has sent more than a real Discord ever would.
    fn flooded(&mut self, now: Instant) -> bool {
        let (start, count) = match self.window {
            Some((start, n)) if now.duration_since(start) < FRAME_WINDOW => (start, n + 1),
            _ => (now, 1),
        };
        self.window = Some((start, count));
        count > MAX_FRAMES_PER_WINDOW
    }

    fn on_frame(&mut self, data: &Value, now: Instant) {
        let evt = data.get("evt").and_then(Value::as_str);
        if !self.ready && evt == Some("READY") {
            self.ready = true;
            self.handshake_until = None;
            self.retry_delay = RETRY_MIN;
            // A new connection holds no activity yet, whatever the last one had.
            self.sent = None;
            self.refused = false;
            self.rejected = false;
            self.schedule_send(now);
            return;
        }
        // Discord answers a command with a frame carrying the same nonce: evt null when it took
        // the activity, "ERROR" when it refused it (an unknown application, a field it does not
        // accept).
        let cmd = data.get("cmd").and_then(Value::as_str);
        let nonce = data.get("nonce").and_then(Value::as_str);
        if cmd == Some("SET_ACTIVITY") && nonce.is_some() && nonce == self.last_nonce.as_deref() {
            self.rejected = evt == Some("ERROR");
        }
    }

    fn schedule_send(&mut self, now: Instant) {
        if !self.ready || self.view.is_none() || self.send_at.is_some() {
            return;
        }
        match self.last_sent.map(|t| t + THROTTLE) {
            Some(at) if at > now => self.send_at = Some(at),
            _ => self.flush(now),
        }
    }

    fn flush(&mut self, now: Instant) {
        let Some(view) = &self.view else { return };
        let show = Show { workspace: self.setup.show_workspace, tokens: self.setup.show_tokens };
        let activity = build_activity(view, show, self.setup.started_at, self.tokens);
        let key = activity.to_string();
        if self.sent.as_ref() == Some(&key) {
            return;
        }
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        let set = json!({
            "cmd": "SET_ACTIVITY",
            "args": {"pid": self.setup.pid, "activity": activity},
            "nonce": nonce,
        });
        self.last_nonce = Some(nonce);
        self.sent = Some(key);
        self.last_sent = Some(now);
        self.write(frame::FRAME, &set, now);
    }

    /// Writes one frame; a failed write is a lost connection.
    fn write(&mut self, op: i32, data: &Value, now: Instant) {
        let Some(conn) = self.conn.as_mut() else { return };
        if conn.send(&frame::encode(op, data)).is_err() {
            self.lost(now);
        }
    }
}

/// What the app hands the service's thread.
enum Msg {
    View(View),
    Options(Options),
    Poke,
    /// A token read answered: its number and its total.
    Tokens(u64, Option<f64>),
    /// The [`Handle`] is gone. The thread's own sender for the reads keeps the channel open, so
    /// it cannot tell by a disconnect.
    Quit,
}

/// The app's end of [`spawn`].
pub struct Handle {
    tx: mpsc::Sender<Msg>,
    last: Option<View>,
    status: Arc<Mutex<Status>>,
}

impl Handle {
    /// Hands the counts over when they differ from the last ones.
    pub fn push(&mut self, view: View) {
        if self.last.as_ref() != Some(&view) {
            let _ = self.tx.send(Msg::View(view.clone()));
            self.last = Some(view);
        }
    }

    /// The user's switches changed ([`Presence::set_options`]).
    pub fn set_options(&self, options: Options) {
        let _ = self.tx.send(Msg::Options(options));
    }

    /// Settings shows the status: try now instead of after the backoff ([`Presence::poke`]).
    pub fn poke(&self) {
        let _ = self.tx.send(Msg::Poke);
    }

    /// The state after the service's last step.
    pub fn status(&self) -> Status {
        *self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The thread ends with its handle; Discord drops the activity as the connection closes.
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
    }
}

/// Starts token read `id` on a thread of its own; its answer comes back as [`Msg::Tokens`]. The
/// flag it gets stops it when it is given up. `None` when no thread starts.
fn start_read(id: u64, read: &ReadTokens, tx: &mpsc::Sender<Msg>) -> Option<Arc<AtomicBool>> {
    let abort = Arc::new(AtomicBool::new(false));
    let (read, tx, flag) = (read.clone(), tx.clone(), abort.clone());
    let thread = std::thread::Builder::new().name("discord-tokens".into());
    thread.spawn(move || tx.send(Msg::Tokens(id, read(&flag)))).ok()?;
    Some(abort)
}

/// Runs a [`Presence`] on a thread of its own, which ends with the app, and reads the token total
/// with `read_tokens` while it is wanted. `None` for an empty client id or a thread that did not
/// start: the app runs on without.
pub fn spawn(setup: Setup, read_tokens: ReadTokens) -> Option<Handle> {
    spawn_with(setup, || Box::new(dial), read_tokens)
}

/// [`spawn`], opening the paths with what `make_dial` makes on the service's thread.
fn spawn_with(
    setup: Setup,
    make_dial: impl FnOnce() -> Dial + Send + 'static,
    read_tokens: ReadTokens,
) -> Option<Handle> {
    if setup.client_id.is_empty() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let reads = tx.clone();
    let status = Arc::new(Mutex::new(Status::Waiting));
    let shared = status.clone();
    let thread = std::thread::Builder::new().name("discord".into());
    let run = move || {
        let mut presence = Presence::new(setup, make_dial(), Instant::now());
        let mut tokens = TokenPoller::default();
        // The read running and the flag that stops it.
        let mut running: Option<(u64, Arc<AtomicBool>)> = None;
        loop {
            *shared.lock().unwrap_or_else(PoisonError::into_inner) = presence.status();
            let now = Instant::now();
            // Wanted or not follows the switches and the connection, after every step.
            let step = tokens.step(presence.wants_tokens(), now);
            if let (Some(id), Some((run, flag))) = (step.abandon, &running)
                && id == *run
            {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(id) = step.start {
                match start_read(id, &read_tokens, &reads) {
                    Some(flag) => running = Some((id, flag)),
                    None => _ = tokens.finished(id, now),
                }
            }
            let next = [presence.next_wake(now), tokens.next_wake()].into_iter().flatten().min();
            let next = match next {
                Some(at) => rx.recv_timeout(at.saturating_duration_since(now)),
                None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            let now = Instant::now();
            match next {
                Ok(Msg::View(view)) => presence.set_view(view, now),
                Ok(Msg::Options(options)) => presence.set_options(options, now),
                Ok(Msg::Poke) => presence.poke(now),
                // A failed read keeps the number there is.
                Ok(Msg::Tokens(id, total)) => {
                    if tokens.finished(id, now) && total.is_some() {
                        presence.set_tokens(total, now);
                    }
                }
                Ok(Msg::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            presence.tick(Instant::now());
        }
    };
    thread.spawn(run).ok()?;
    Some(Handle { tx, last: None, status })
}

/// Opens a named pipe. Nothing can tell who created it (anyone may take the name first); what
/// such a squatter gets is bounded in [`Presence`]. It may learn who connected, but not act as
/// this user: by default a pipe's owner can impersonate its client.
#[cfg(windows)]
pub fn dial(path: &str) -> io::Result<Box<dyn Conn>> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null;
    use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
    use windows_sys::Win32::System::Pipes::{
        PIPE_NOWAIT, PIPE_READMODE_BYTE, SetNamedPipeHandleState,
    };
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION);
    let pipe = options.open(path)?;
    // Writes that never wait: a peer that does not read (a squatter, a frozen Discord) would
    // otherwise hold this thread in a write for good, deaf to the app's switches.
    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    // SAFETY: the handle is the pipe just opened; only `mode` is read.
    if unsafe { SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Box::new(pipe))
}

#[cfg(windows)]
impl Conn for std::fs::File {
    fn read_ready(&mut self) -> io::Result<Vec<u8>> {
        use std::io::Read;
        use std::os::windows::io::AsRawHandle;
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        // Windows runs the I/O on a synchronous handle one call at a time, so a read that waits
        // would hold up every write. Ask how much is there and read only that.
        let mut ready = 0u32;
        let handle = self.as_raw_handle();
        let (buffer, read, left) = (null_mut(), null_mut(), null_mut());
        // SAFETY: the handle is this open pipe's; no buffer is passed, only `ready` is written.
        let ok = unsafe { PeekNamedPipe(handle, buffer, 0, read, &mut ready, left) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0; (ready as usize).min(READ_CAP)];
        self.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// Non-blocking ([`dial`]): a peer that does not read fills the pipe, and the failed write
    /// drops it.
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(self, bytes)
    }
}

/// Opens a Unix socket, if it may be Discord's: see [`may_dial`].
#[cfg(unix)]
pub fn dial(path: &str) -> io::Result<Box<dyn Conn>> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let meta = std::fs::symlink_metadata(path)?;
    // SAFETY: getuid always succeeds and touches no memory.
    let uid = unsafe { libc::getuid() };
    if !may_dial(meta.file_type().is_socket(), meta.uid(), uid) {
        return Err(io::Error::other("not a Discord socket of this user"));
    }
    let socket = std::os::unix::net::UnixStream::connect(path)?;
    socket.set_nonblocking(true)?;
    Ok(Box::new(socket))
}

/// Who may be on the other end. The candidate directories include /tmp, where any local account
/// can take `discord-ipc-0` first, so a path is dialled only if it IS a socket (`lstat`: a symlink
/// is not) and belongs to this user, which is what a Discord this user started creates. Only the
/// last path component is checked, which is why the nested Flatpak and Snap names are only tried
/// under XDG_RUNTIME_DIR ([`crate::ipc_paths`]). A sticky /tmp keeps anyone else from swapping
/// the socket between the look and the connect.
#[cfg(unix)]
fn may_dial(is_socket: bool, owner: u32, uid: u32) -> bool {
    is_socket && owner == uid
}

#[cfg(unix)]
impl Conn for std::os::unix::net::UnixStream {
    fn read_ready(&mut self) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let mut out = Vec::new();
        let mut buf = [0; 4096];
        while out.len() < READ_CAP {
            match self.read(&mut buf) {
                Ok(0) if out.is_empty() => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Non-blocking: a peer that does not read fills the buffer, and the failed write drops it.
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        io::Write::write_all(self, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{CLOSE, FRAME, Frame, HANDSHAKE, MAX_FRAME_BYTES, PING, PONG, encode};
    use std::cell::RefCell;
    use std::rc::Rc;

    const ID: &str = "123456789012345678";
    const PATHS: [&str; 3] = ["p0", "p1", "p2"];
    const START: u64 = 1_700_000_000_000;
    const MS: Duration = Duration::from_millis(1);

    /// The far end of one fake connection: what the service wrote, and what it will read next.
    #[derive(Default)]
    struct Peer {
        written: Vec<u8>,
        inbox: Vec<u8>,
        gone: bool,
    }

    type Shared = Rc<RefCell<Peer>>;

    struct Fake(Shared);

    impl Conn for Fake {
        fn read_ready(&mut self) -> io::Result<Vec<u8>> {
            let mut peer = self.0.borrow_mut();
            if peer.gone {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(std::mem::take(&mut peer.inbox))
        }

        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut peer = self.0.borrow_mut();
            if peer.gone {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            peer.written.extend_from_slice(bytes);
            Ok(())
        }
    }

    /// A service on fake connections and a clock of its own.
    struct Rig {
        p: Presence,
        now: Instant,
        /// Every path dialled, in order.
        tries: Rc<RefCell<Vec<String>>>,
        /// Every connection opened, in order.
        peers: Rc<RefCell<Vec<Shared>>>,
    }

    fn rig(listening: &[&str], show_workspace: bool) -> Rig {
        rig_as(ID, listening, show_workspace)
    }

    fn rig_as(client_id: &str, listening: &[&str], show_workspace: bool) -> Rig {
        let tries: Rc<RefCell<Vec<String>>> = Rc::default();
        let peers: Rc<RefCell<Vec<Shared>>> = Rc::default();
        let listening: Vec<String> = listening.iter().map(|p| p.to_string()).collect();
        let (t, c) = (tries.clone(), peers.clone());
        let dial: Dial = Box::new(move |path: &str| -> io::Result<Box<dyn Conn>> {
            t.borrow_mut().push(path.into());
            if !listening.iter().any(|p| p == path) {
                return Err(io::ErrorKind::NotFound.into());
            }
            let peer = Shared::default();
            c.borrow_mut().push(peer.clone());
            Ok(Box::new(Fake(peer)))
        });
        let setup = Setup {
            client_id: client_id.into(),
            paths: PATHS.map(String::from).into(),
            started_at: START,
            pid: 4242,
            show_workspace,
            show_tokens: false,
        };
        let now = Instant::now();
        Rig { p: Presence::new(setup, dial, now), now, tries, peers }
    }

    impl Rig {
        fn wait(&mut self, d: Duration) {
            self.now += d;
            self.p.tick(self.now);
        }

        fn view(&mut self, tabs: usize, panes: usize) {
            self.view_in(tabs, panes, None);
        }

        fn view_in(&mut self, tabs: usize, panes: usize, workspace: Option<&str>) {
            let workspace = workspace.map(Into::into);
            self.p.set_view(View { tabs, panes, working: 0, workspace }, self.now);
        }

        fn tries(&self) -> Vec<String> {
            self.tries.borrow().clone()
        }

        fn peer(&self, i: usize) -> Shared {
            self.peers.borrow()[i].clone()
        }

        fn last(&self) -> Shared {
            self.peers.borrow().last().unwrap().clone()
        }

        /// Hands the newest connection these bytes and lets the service read them.
        fn recv_bytes(&mut self, bytes: &[u8]) {
            self.last().borrow_mut().inbox.extend_from_slice(bytes);
            self.p.tick(self.now);
        }

        fn recv(&mut self, op: i32, data: Value) {
            self.recv_bytes(&encode(op, &data));
        }

        fn ready(&mut self) {
            self.recv(FRAME, json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}}));
        }

        fn gone(&mut self) {
            self.last().borrow_mut().gone = true;
            self.p.tick(self.now);
        }

        fn pings(&mut self, n: usize) {
            for i in 0..n {
                self.recv(PING, json!({ "i": i }));
            }
        }
    }

    /// Everything the service wrote to one connection, decoded.
    fn frames(peer: &Shared) -> Vec<Frame> {
        Decoder::default().push(&peer.borrow().written).unwrap()
    }

    fn sets(peer: &Shared) -> Vec<Value> {
        let sets = frames(peer).into_iter().filter(|f| f.data["cmd"] == "SET_ACTIVITY");
        sets.map(|f| f.data).collect()
    }

    fn details(peer: &Shared) -> Vec<String> {
        let all = sets(peer).into_iter();
        all.map(|s| s["args"]["activity"]["details"].as_str().unwrap().into()).collect()
    }

    fn pongs(peer: &Shared) -> usize {
        frames(peer).iter().filter(|f| f.op == PONG).count()
    }

    fn handshake() -> Frame {
        Frame { op: HANDSHAKE, data: json!({"v": 1, "client_id": ID}) }
    }

    #[test]
    fn an_empty_client_id_opens_nothing() {
        let mut r = rig_as("", &PATHS, false);
        r.view(1, 1);
        r.wait(RETRY_MAX * 3);
        assert!(r.tries().is_empty());
        assert_eq!(r.p.next_wake(r.now), None);
    }

    #[test]
    fn tries_each_path_in_order_and_handshakes_on_the_first_that_opens() {
        let r = rig(&["p1"], false);
        assert_eq!(r.tries(), ["p0", "p1"]);
        assert_eq!(frames(&r.peer(0)), [handshake()]);
    }

    #[test]
    fn without_discord_it_waits_out_a_slow_retry() {
        let mut r = rig(&[], false);
        assert_eq!(r.tries().len(), 3);
        r.wait(RETRY_MIN - MS);
        assert_eq!(r.tries().len(), 3);
        r.wait(MS);
        assert_eq!(r.tries().len(), 6);
        // The second retry waits twice as long.
        r.wait(RETRY_MIN * 2 - MS);
        assert_eq!(r.tries().len(), 6);
        r.wait(MS);
        assert_eq!(r.tries().len(), 9);
    }

    #[test]
    fn the_backoff_is_capped() {
        let mut r = rig(&[], false);
        let mut gap = Duration::ZERO;
        for _ in 0..12 {
            let at = r.p.next_wake(r.now).unwrap();
            gap = at - r.now;
            assert!(gap <= RETRY_MAX);
            r.wait(gap);
        }
        assert_eq!(gap, RETRY_MAX);
    }

    #[test]
    fn sends_only_after_ready_with_the_pid_and_a_nonce() {
        let mut r = rig(&["p0"], false);
        r.view(1, 2);
        assert!(sets(&r.peer(0)).is_empty());
        r.ready();
        let sent = sets(&r.peer(0));
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["args"]["pid"], 4242);
        assert_eq!(sent[0]["args"]["activity"]["details"], "1 Tab · 2 Panes");
        assert!(sent[0]["nonce"].as_str().is_some_and(|n| !n.is_empty()));
    }

    #[test]
    fn answers_a_ping_with_a_pong_of_the_same_payload() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.recv(PING, json!({"x": 1}));
        let last = frames(&r.peer(0)).pop().unwrap();
        assert_eq!(last, Frame { op: PONG, data: json!({"x": 1}) });
    }

    #[test]
    fn a_burst_becomes_one_send_per_window_carrying_the_latest_counts() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.wait(Duration::from_secs(1));
        r.view(1, 2);
        r.view(1, 3);
        r.view(2, 3);
        assert_eq!(details(&r.peer(0)), ["1 Tab · 1 Pane"]);
        r.wait(THROTTLE - Duration::from_secs(1));
        assert_eq!(details(&r.peer(0)), ["1 Tab · 1 Pane", "2 Tabs · 3 Panes"]);
    }

    #[test]
    fn an_unchanged_activity_is_not_sent_again() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.wait(THROTTLE * 2);
        r.view(1, 1);
        assert_eq!(details(&r.peer(0)).len(), 1);
    }

    #[test]
    fn a_change_back_to_the_sent_state_inside_the_window_sends_nothing() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.wait(Duration::from_secs(1));
        r.view(1, 2);
        r.view(1, 1);
        r.wait(THROTTLE);
        assert_eq!(details(&r.peer(0)).len(), 1);
    }

    #[test]
    fn a_change_after_a_quiet_window_goes_out_at_once() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.wait(THROTTLE);
        r.view(1, 2);
        assert_eq!(details(&r.peer(0)), ["1 Tab · 1 Pane", "1 Tab · 2 Panes"]);
    }

    #[test]
    fn after_a_lost_connection_the_same_activity_is_sent_again() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.gone();
        // Lost after READY: no walk at once, the backoff first.
        assert_eq!(r.tries(), ["p0"]);
        r.wait(RETRY_MIN);
        assert_eq!(r.tries(), ["p0", "p0"]);
        r.ready();
        assert_eq!(details(&r.peer(1)), ["1 Tab · 1 Pane"]);
    }

    #[test]
    fn a_close_after_ready_waits_out_the_backoff() {
        let mut r = rig(&["p0", "p1"], false);
        r.ready();
        r.recv(CLOSE, json!({"code": 1000}));
        assert_eq!(r.tries(), ["p0"]);
        r.wait(RETRY_MIN);
        assert_eq!(r.tries(), ["p0", "p0"]);
    }

    #[test]
    fn an_oversized_frame_drops_the_connection() {
        let mut r = rig(&["p0"], false);
        r.ready();
        let over = (MAX_FRAME_BYTES as i32 + 1).to_le_bytes();
        r.recv_bytes(&[FRAME.to_le_bytes(), over].concat());
        assert!(r.p.conn.is_none());
        r.wait(RETRY_MIN);
        assert_eq!(r.tries(), ["p0", "p0"]);
    }

    #[test]
    fn a_connection_without_ready_is_given_up_for_the_next_path() {
        let mut r = rig(&["p0", "p1"], false);
        r.wait(HANDSHAKE_TIMEOUT - MS);
        assert_eq!(r.tries(), ["p0"]);
        r.wait(MS);
        assert_eq!(r.tries(), ["p0", "p1"]);
        assert_eq!(frames(&r.peer(1)), [handshake()]);
    }

    #[test]
    fn ready_in_time_cancels_the_handshake_deadline() {
        let mut r = rig(&["p0", "p1"], false);
        r.wait(Duration::from_secs(1));
        r.ready();
        r.wait(HANDSHAKE_TIMEOUT * 2);
        assert_eq!(r.tries(), ["p0"]);
    }

    #[test]
    fn every_path_silent_falls_back_to_the_slow_retry() {
        let mut r = rig(&PATHS, false);
        r.wait(HANDSHAKE_TIMEOUT);
        r.wait(HANDSHAKE_TIMEOUT);
        r.wait(HANDSHAKE_TIMEOUT);
        assert_eq!(r.tries().len(), 3);
        r.wait(RETRY_MIN - MS);
        assert_eq!(r.tries().len(), 3);
        r.wait(MS);
        assert_eq!(r.tries().len(), 4);
    }

    #[test]
    fn the_workspace_name_goes_out_only_with_the_option() {
        let mut off = rig(&["p0"], false);
        off.ready();
        off.view_in(1, 1, Some("Kundenprojekt"));
        assert!(sets(&off.peer(0))[0]["args"]["activity"].get("state").is_none());
        let wire = off.peer(0).borrow().written.clone();
        assert!(!String::from_utf8_lossy(&wire).contains("Kundenprojekt"));
        let mut on = rig(&["p0"], true);
        on.ready();
        on.view_in(1, 1, Some("Kundenprojekt"));
        assert_eq!(sets(&on.peer(0))[0]["args"]["activity"]["state"], "Kundenprojekt");
    }

    #[test]
    fn a_peer_that_floods_frames_is_dropped() {
        let mut r = rig(&["p0"], false);
        r.ready(); // frame 1 of the window
        r.pings(MAX_FRAMES_PER_WINDOW as usize - 1);
        assert!(r.p.ready);
        r.pings(1);
        assert!(r.p.conn.is_none());
        r.wait(RETRY_MIN);
        r.ready();
        assert!(r.p.ready);
    }

    #[test]
    fn the_next_path_starts_with_a_fresh_frame_count() {
        let mut r = rig(&["p0", "p1"], false);
        r.pings(MAX_FRAMES_PER_WINDOW as usize - 1);
        // Frame 60 of the window ends p0, and p1 opens at the same instant.
        r.recv(CLOSE, json!({"code": 4000}));
        assert_eq!(r.tries(), ["p0", "p1"]);
        r.ready();
        assert!(r.p.ready);
    }

    #[test]
    fn nothing_after_the_cap_is_answered_even_inside_one_chunk() {
        let mut r = rig(&["p0"], false);
        r.ready();
        let n = MAX_FRAMES_PER_WINDOW as usize * 3;
        let chunk: Vec<u8> = (0..n).flat_map(|i| encode(PING, &json!({ "i": i }))).collect();
        r.recv_bytes(&chunk);
        assert!(r.p.conn.is_none());
        assert_eq!(pongs(&r.peer(0)), MAX_FRAMES_PER_WINDOW as usize - 1);
    }

    #[test]
    fn a_quiet_peer_is_never_dropped() {
        let mut r = rig(&["p0"], false);
        r.ready();
        for _ in 0..5 {
            r.pings(MAX_FRAMES_PER_WINDOW as usize - 1);
            r.wait(FRAME_WINDOW);
        }
        assert!(r.p.ready);
    }

    #[test]
    fn a_peer_that_goes_away_before_ready_moves_the_walk_on_at_once() {
        let mut r = rig(&["p0", "p1"], false);
        r.gone();
        assert_eq!(r.tries(), ["p0", "p1"]);
    }

    #[test]
    fn garbage_before_ready_moves_the_walk_on() {
        let mut r = rig(&["p0", "p1"], false);
        let mut garbage = [FRAME.to_le_bytes(), 3i32.to_le_bytes()].concat();
        garbage.extend(b"{{{");
        r.recv_bytes(&garbage);
        assert_eq!(r.tries(), ["p0", "p1"]);
    }

    #[test]
    fn a_real_discord_one_path_further_is_found_in_the_same_round() {
        let mut r = rig(&["p0", "p1"], false);
        r.view(1, 1);
        r.recv(CLOSE, json!({"code": 4000, "message": "no"}));
        assert_eq!(r.tries(), ["p0", "p1"]);
        r.ready();
        assert_eq!(details(&r.peer(1)), ["1 Tab · 1 Pane"]);
    }

    #[test]
    fn every_path_refusing_backs_off_instead_of_spinning() {
        let mut r = rig(&PATHS, false);
        for _ in PATHS {
            r.recv(CLOSE, json!({"code": 4000}));
        }
        assert_eq!(r.tries().len(), 3);
        assert!(r.p.conn.is_none());
        r.wait(RETRY_MIN);
        assert_eq!(r.tries().len(), 4);
    }

    #[test]
    fn a_chunk_full_of_close_frames_costs_one_path_not_the_walk() {
        let mut r = rig(&PATHS, false);
        let close = encode(CLOSE, &json!({"code": 4000}));
        r.recv_bytes(&close.repeat(5));
        assert_eq!(r.tries(), ["p0", "p1"]);
        assert!(r.p.conn.is_some());
    }

    #[test]
    fn frames_behind_a_close_never_reach_the_next_connection() {
        let mut r = rig(&PATHS, false);
        r.view(1, 1);
        let mut chunk = encode(CLOSE, &json!({"code": 4000}));
        chunk.extend(encode(PING, &json!({"smuggled": true})));
        chunk.extend(encode(FRAME, &json!({"cmd": "DISPATCH", "evt": "READY"})));
        r.recv_bytes(&chunk);
        // No PONG into the next connection, and no activity on the strength of a smuggled READY.
        assert_eq!(frames(&r.peer(1)), [handshake()]);
        assert!(!r.p.ready);
        r.ready();
        assert_eq!(details(&r.peer(1)), ["1 Tab · 1 Pane"]);
    }

    #[test]
    fn the_handle_passes_on_only_a_change() {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::Connected));
        let mut h = Handle { tx, last: None, status };
        let one = View { tabs: 1, panes: 1, ..View::default() };
        h.push(one.clone());
        h.push(one.clone());
        h.push(View { panes: 2, ..one.clone() });
        h.push(one);
        h.poke();
        let panes = rx.try_iter().map(|m| match m {
            Msg::View(v) => v.panes,
            _ => 0,
        });
        assert_eq!(panes.collect::<Vec<_>>(), [1, 2, 1, 0]);
        assert_eq!(h.status(), Status::Connected);
    }

    fn on(show_workspace: bool) -> Options {
        Options { enabled: true, show_workspace, show_tokens: false }
    }

    const OFF: Options = Options { enabled: false, show_workspace: false, show_tokens: false };
    const TOKENS: Options = Options { enabled: true, show_workspace: false, show_tokens: true };

    fn states(peer: &Shared) -> Vec<Option<String>> {
        let all = sets(peer).into_iter();
        all.map(|s| s["args"]["activity"]["state"].as_str().map(String::from)).collect()
    }

    #[test]
    fn tokens_are_read_only_while_shown_and_connected() {
        let mut r = rig(&["p0"], false);
        r.p.set_options(TOKENS, r.now);
        assert!(!r.p.wants_tokens(), "no Discord yet: nothing to show them to");
        r.ready();
        r.view(1, 1);
        assert!(r.p.wants_tokens());
        r.p.set_options(on(false), r.now);
        assert!(!r.p.wants_tokens());
        r.p.set_options(TOKENS, r.now);
        answer(&mut r, json!("ERROR"));
        assert!(!r.p.wants_tokens(), "rejected");
        r.p.set_options(OFF, r.now);
        assert!(!r.p.wants_tokens());
    }

    #[test]
    fn the_total_is_kept_hidden_until_shown_and_switching_shows_it_at_once() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.p.set_tokens(Some(1250.0), r.now);
        r.wait(THROTTLE);
        // Known but not asked for: nothing about it goes out.
        assert_eq!(states(&r.last()), [None]);
        r.wait(MS);
        r.p.set_options(TOKENS, r.now);
        assert_eq!(states(&r.last()), [None, Some("1.3K tokens in 30 days".into())]);
    }

    #[test]
    fn a_new_total_waits_for_the_throttle_like_new_counts() {
        let mut r = rig(&["p0"], false);
        r.p.set_options(TOKENS, r.now);
        r.ready();
        r.view(1, 1);
        r.p.set_tokens(Some(2_000_000.0), r.now);
        assert_eq!(states(&r.last()), [None]);
        r.wait(THROTTLE);
        assert_eq!(states(&r.last()), [None, Some("2.0M tokens in 30 days".into())]);
    }

    /// Discord's answer to the last SET_ACTIVITY on the newest connection.
    fn answer(r: &mut Rig, evt: Value) {
        let nonce = sets(&r.last()).last().unwrap()["nonce"].clone();
        r.recv(FRAME, json!({"cmd": "SET_ACTIVITY", "evt": evt, "nonce": nonce, "data": {}}));
    }

    #[test]
    fn switching_off_clears_the_activity_closes_and_stays_quiet() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.p.set_options(OFF, r.now);
        let sent = sets(&r.peer(0));
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["args"], json!({"pid": 4242}));
        assert!(r.p.conn.is_none());
        assert_eq!(r.p.status(), Status::Off);
        r.view(2, 2);
        r.wait(RETRY_MAX * 3);
        assert_eq!(r.tries(), ["p0"]);
        assert_eq!(r.p.next_wake(r.now), None);
    }

    #[test]
    fn switching_on_again_connects_at_once_and_sends_the_counts() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view(1, 1);
        r.p.set_options(OFF, r.now);
        r.p.set_options(on(false), r.now);
        assert_eq!(r.tries(), ["p0", "p0"]);
        assert_eq!(r.p.status(), Status::Waiting);
        r.ready();
        // The new connection holds nothing, so the counts go out again, after the throttle.
        r.wait(THROTTLE);
        assert_eq!(details(&r.peer(1)), ["1 Tab · 1 Pane"]);
        assert_eq!(r.p.status(), Status::Connected);
    }

    #[test]
    fn showing_or_hiding_the_name_goes_out_at_once_inside_the_throttle() {
        let mut r = rig(&["p0"], false);
        r.ready();
        r.view_in(1, 1, Some("Kundenprojekt"));
        r.p.set_options(on(true), r.now);
        r.p.set_options(on(false), r.now);
        let states: Vec<Value> =
            sets(&r.peer(0)).iter().map(|s| s["args"]["activity"]["state"].clone()).collect();
        assert_eq!(states, [Value::Null, json!("Kundenprojekt"), Value::Null]);
    }

    #[test]
    fn the_status_follows_discords_answers() {
        let mut r = rig(&["p0"], false);
        assert_eq!(r.p.status(), Status::Waiting);
        r.ready();
        r.view(1, 1);
        assert_eq!(r.p.status(), Status::Connected);
        answer(&mut r, json!("ERROR"));
        assert_eq!(r.p.status(), Status::Rejected);
        // An answer to some other nonce is not ours.
        r.recv(FRAME, json!({"cmd": "SET_ACTIVITY", "evt": null, "nonce": "other"}));
        assert_eq!(r.p.status(), Status::Rejected);
        answer(&mut r, Value::Null);
        assert_eq!(r.p.status(), Status::Connected);
    }

    #[test]
    fn a_close_before_ready_reads_as_rejected_until_a_discord_says_ready() {
        let mut r = rig(&PATHS, false);
        for _ in PATHS {
            r.recv(CLOSE, json!({"code": 4000}));
        }
        assert_eq!(r.p.status(), Status::Rejected);
        r.wait(RETRY_MIN);
        r.ready();
        assert_eq!(r.p.status(), Status::Connected);
    }

    #[test]
    fn a_build_without_an_id_is_unconfigured_and_off_wins() {
        let mut r = rig_as("", &PATHS, false);
        assert_eq!(r.p.status(), Status::Unconfigured);
        r.p.set_options(OFF, r.now);
        assert_eq!(r.p.status(), Status::Off);
        r.p.set_options(on(false), r.now);
        assert!(r.tries().is_empty());
    }

    #[test]
    fn a_poke_cuts_the_backoff_short_at_most_every_five_seconds() {
        let mut r = rig(&[], false);
        assert_eq!(r.tries().len(), 3);
        r.p.poke(r.now);
        assert_eq!(r.tries().len(), 6);
        r.p.poke(r.now);
        assert_eq!(r.tries().len(), 6);
        r.wait(POKE_MIN);
        r.p.poke(r.now);
        assert_eq!(r.tries().len(), 9);
        // Nothing to cut short while a connection is open.
        let mut held = rig(&["p0"], false);
        held.p.poke(held.now);
        assert_eq!(held.tries(), ["p0"]);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_socket_of_this_user_is_dialled() {
        assert!(may_dial(true, 1000, 1000));
        assert!(!may_dial(true, 0, 1000));
        assert!(!may_dial(false, 1000, 1000));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("discord-ipc-0");
        std::fs::write(&file, b"").unwrap();
        assert!(dial(file.to_str().unwrap()).is_err());
        let socket = dir.path().join("discord-ipc-1");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let link = dir.path().join("discord-ipc-2");
        std::os::unix::fs::symlink(&socket, &link).unwrap();
        assert!(dial(link.to_str().unwrap()).is_err());
        assert!(dial(socket.to_str().unwrap()).is_ok());
    }

    /// A pipe whose owner never reads: once it is full, a write fails instead of waiting.
    #[cfg(windows)]
    #[test]
    fn a_pipe_nobody_reads_fails_the_write() {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows_sys::Win32::System::Pipes::PIPE_TYPE_BYTE;
        // Declared here: windows-sys has it only with its `Win32_Security` feature.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateNamedPipeW(
                name: *const u16,
                open_mode: u32,
                pipe_mode: u32,
                max_instances: u32,
                out_size: u32,
                in_size: u32,
                timeout_ms: u32,
                security: *const std::ffi::c_void,
            ) -> HANDLE;
        }
        let name = format!(r"\\.\pipe\manifold-discord-test-{}", std::process::id());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let (open, mode, null) = (PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, std::ptr::null());
        // SAFETY: a NUL-terminated name and no security attributes.
        let server = unsafe { CreateNamedPipeW(wide.as_ptr(), open, mode, 1, 4096, 4096, 0, null) };
        assert_ne!(server, INVALID_HANDLE_VALUE);
        let (tx, rx) = mpsc::channel();
        // On a thread: a write that waits fails the test instead of hanging it.
        std::thread::spawn(move || {
            let Ok(mut conn) = dial(&name) else { return };
            let chunk = [0u8; 4096];
            let _ = tx.send((0..1024).any(|_| conn.send(&chunk).is_err()));
        });
        let failed = rx.recv_timeout(Duration::from_secs(10));
        // SAFETY: the pipe made above; closing it also ends a write still waiting.
        unsafe { CloseHandle(server) };
        assert_eq!(failed, Ok(true));
    }

    /// A Discord on the service's own thread: says READY to the handshake and keeps what it
    /// is sent.
    struct Answering(Written, bool);

    impl Conn for Answering {
        fn read_ready(&mut self) -> io::Result<Vec<u8>> {
            if std::mem::take(&mut self.1) {
                return Ok(encode(FRAME, &json!({"cmd": "DISPATCH", "evt": "READY"})));
            }
            Ok(Vec::new())
        }

        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
    }

    type Written = Arc<Mutex<Vec<u8>>>;

    /// The service's thread with an answering Discord and a reader that counts its calls.
    fn spawned(show_tokens: bool) -> (Handle, Written, Arc<Mutex<u32>>) {
        let (written, reads) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(0)));
        let w = written.clone();
        let make_dial = move || -> Dial {
            Box::new(move |_: &str| -> io::Result<Box<dyn Conn>> {
                Ok(Box::new(Answering(w.clone(), true)))
            })
        };
        let r = reads.clone();
        let read: ReadTokens = Arc::new(move |_: &AtomicBool| {
            *r.lock().unwrap() += 1;
            Some(1250.0)
        });
        let setup = Setup {
            client_id: ID.into(),
            paths: vec!["p0".into()],
            started_at: START,
            pid: 4242,
            show_workspace: false,
            show_tokens,
        };
        (spawn_with(setup, make_dial, read).unwrap(), written, reads)
    }

    fn until(what: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !what() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        what()
    }

    #[test]
    fn the_service_thread_reads_the_total_once_connected_and_shows_it() {
        let (mut handle, written, reads) = spawned(true);
        assert!(until(|| handle.status() == Status::Connected));
        assert!(until(|| *reads.lock().unwrap() == 1));
        // The number arrived before the counts: the first activity carries it.
        std::thread::sleep(Duration::from_millis(50));
        handle.push(View { tabs: 1, panes: 1, ..View::default() });
        let shown = || {
            let bytes = written.lock().unwrap().clone();
            let frames = Decoder::default().push(&bytes).unwrap();
            frames.iter().any(|f| f.data["args"]["activity"]["state"] == "1.3K tokens in 30 days")
        };
        assert!(until(shown));
        // Once read, not again before the interval.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*reads.lock().unwrap(), 1);
    }

    #[test]
    fn the_service_thread_ends_with_its_handle() {
        let (handle, written, _) = spawned(false);
        assert!(until(|| handle.status() == Status::Connected));
        // The thread holds the only other clone of the written log through its connection.
        drop(handle);
        assert!(until(|| Arc::strong_count(&written) == 1));
    }

    #[test]
    fn without_the_switch_the_service_thread_reads_nothing() {
        let (handle, _, reads) = spawned(false);
        assert!(until(|| handle.status() == Status::Connected));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*reads.lock().unwrap(), 0);
        handle.set_options(Options { enabled: true, show_workspace: false, show_tokens: true });
        assert!(until(|| *reads.lock().unwrap() == 1));
    }

    /// The whole way over a real socket: handshake, READY, SET_ACTIVITY.
    #[cfg(unix)]
    #[test]
    fn talks_to_a_discord_on_a_real_socket() {
        use std::io::{Read, Write};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("discord-ipc-0");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let discord = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let (mut decoder, mut got, mut buf) = (Decoder::default(), Vec::new(), [0; 4096]);
            while got.len() < 2 {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "closed early");
                got.extend(decoder.push(&buf[..n]).unwrap());
                if got.len() == 1 {
                    let ready = json!({"cmd": "DISPATCH", "evt": "READY"});
                    s.write_all(&encode(FRAME, &ready)).unwrap();
                }
            }
            got
        });
        let setup = Setup {
            client_id: ID.into(),
            paths: vec![path.to_str().unwrap().into()],
            started_at: START,
            pid: 4242,
            show_workspace: false,
            show_tokens: false,
        };
        let mut p = Presence::new(setup, Box::new(dial), Instant::now());
        p.set_view(View { tabs: 1, panes: 1, ..View::default() }, Instant::now());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !discord.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            p.tick(Instant::now());
        }
        let got = discord.join().unwrap();
        assert_eq!(got[0], handshake());
        assert_eq!(got[1].data["args"]["activity"]["details"], "1 Tab · 1 Pane");
    }
}
