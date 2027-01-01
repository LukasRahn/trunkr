//! `trunkr-holder`: one pane's program in a pty of its own, running on while the app is closed,
//! crashed or updated (#765). The app starts it with a [`Spec`] as JSON on stdin and reads one line
//! back: `{"pid":…}` once it listens and the program runs, `{"error":…}` if not.
//!
//! It serves one app at a time on the spec's address: an app's hello must carry the spec's token
//! within [`HELLO_WAIT`], and the newest such app takes over from the one before (which may have
//! crashed without closing its end). That app gets the state, the first paint and the output as
//! it comes ([`wire`]); its keys and sizes go to the program. Its own terminal answers the
//! program's queries, so a program that asks while no app is there is answered too. It ends on
//! [`wire::KILL`], ending the program, or once the program ended and an app said it has its code
//! ([`wire::SEEN`]; or none came for [`KEEP_ENDED`]), or when no app proved the token within
//! [`FIRST_ATTACH`] of its start.
//!
//! A chat's agent runs without a pty ([`chat`]); the rest is the same for both.

mod chat;

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use trunkr_askpass::peer::ChildWatch;
use trunkr_core::palette::ThemeId;
use trunkr_core::shell::Clear;
use trunkr_holder::transport::{self, Closer, Conn, Listener, Reader, Writer};
use trunkr_holder::wire::{self, AppHello, HolderHello, MAX_FRAME, MAX_HELLO, State, Whole};
use trunkr_holder::{Spec, same, token_ok};
use trunkr_term::foreground::became_agent;
use trunkr_term::{SpawnSpec, Tap, Terminal, WindowSize};
use zeroize::Zeroizing;

use crate::chat::Chat;

/// How long a connection has to say hello.
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// How long a holder waits for the app that started it to prove the token (#899). That app names
/// it in its registry and attaches right after the start, or ends it: one no app reached was
/// started by an app that ended before its registry named it, so nothing would ever end it.
const FIRST_ATTACH: Duration = Duration::from_secs(30);
/// How long the last screen and exit code of a program that ended wait for an app.
const KEEP_ENDED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Output queued for an app that does not read, at most: then it is dropped, and the next attach
/// gets a fresh paint, which holds everything it missed. The paint itself does not count: the
/// grid bounds it.
const MAX_BACKLOG: usize = 16 << 20;
/// The same for what a chat's agent says, where one line alone may be as long as that.
const MAX_BEHIND: usize = 64 << 20;
/// A spec's bytes at most.
const MAX_SPEC: u64 = 1 << 20;
/// How long the program's terminal has to close once the holder ends.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// How often it looks whether a program whose working or blocked status a pane would show still
/// runs: as often as a pane looks.
const PROGRAM_LOOK: Duration = Duration::from_secs(2);

fn main() {
    if let Err(e) = run() {
        report(&serde_json::json!({ "error": e.to_string() }));
        std::process::exit(1);
    }
}

/// The one line the app reads.
fn report(line: &serde_json::Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_owned())
}

fn run() -> io::Result<()> {
    // A session of its own: the app's terminal or process group ending leaves it running.
    // SAFETY: no arguments; it only fails when this already leads a group, which is as good.
    #[cfg(unix)]
    let _ = unsafe { libc::setsid() };
    let mut text = Zeroizing::new(Vec::new());
    io::stdin().take(MAX_SPEC).read_to_end(&mut text)?;
    let spec: Spec = serde_json::from_slice(&text).map_err(|_| invalid("not a spec"))?;
    let Spec {
        address,
        token,
        program,
        args,
        cwd,
        env,
        cols,
        rows,
        cell_width,
        cell_height,
        theme,
        chat,
    } = spec;
    let token = Zeroizing::new(token);
    if !token_ok(&token) {
        return Err(invalid("not a token"));
    }
    if chat.is_none() && (cols == 0 || rows == 0) {
        return Err(invalid("a size without cells"));
    }
    let listener = Listener::bind(&address)?;
    let size = WindowSize { num_cols: cols, num_lines: rows, cell_width, cell_height };
    let theme = ThemeId::from_id(&theme).unwrap_or_default();
    let (wake, woken) = async_channel::bounded(1);
    // Before the agent runs: one whose holder went without a word would run on unseen.
    let asked = chat.is_some().then(Asked::listen).transpose()?;
    let program = match chat {
        Some(began) => {
            let launch = trunkr_process::Launch { program, args };
            Chat::start(began, &launch, &cwd, &env).map(|chat| (None, chat.pid(), Some(chat)))
        }
        None => {
            let spawn = SpawnSpec { program, args, cwd, env };
            let term = Terminal::spawn(size, &spawn, *theme.terminal(), wake, None);
            term.map(|term| {
                let pid = term.pid().unwrap_or(0);
                #[cfg(windows)]
                end_with_holder(pid);
                (Some(term), pid, None)
            })
            .map_err(|e| io::Error::other(e.to_string()))
        }
    };
    let (term, pid, chat) = program.inspect_err(|_| transport::remove(&address))?;
    let talks = chat.is_some();
    let holder = Arc::new(Holder {
        term: Mutex::new(term),
        chat,
        token,
        pid,
        current: Mutex::new(None),
        exit: Mutex::new(None),
        met: AtomicBool::new(false),
        done: Mutex::new(false),
        ended: Condvar::new(),
    });
    if let Some(asked) = asked {
        let holder = holder.clone();
        let _ = thread::Builder::new().name("holder-asked".into()).spawn(move || {
            if asked.wait() {
                holder.finish();
            }
        });
    }
    let started = [
        thread::Builder::new().name("holder-accept".into()).spawn({
            let holder = holder.clone();
            move || accept(&holder, listener)
        }),
        thread::Builder::new().name("holder-exit".into()).spawn({
            let holder = holder.clone();
            move || match &holder.chat {
                Some(chat) => chat.listen(&holder),
                None => watch_exit(&holder, &woken),
            }
        }),
    ];
    if started.iter().all(Result::is_ok) {
        // Best effort: without it, a status the program never cleared shows after an attach.
        if pid != 0 && !talks {
            let watched = holder.clone();
            let _ = thread::Builder::new()
                .name("holder-program".into())
                .spawn(move || watch_program(&watched));
        }
        let alone = holder.clone();
        let _ = thread::Builder::new().name("holder-first".into()).spawn(move || {
            thread::sleep(first_attach());
            if !alone.met.load(Ordering::SeqCst) {
                alone.finish();
            }
        });
        report(&serde_json::json!({ "pid": pid }));
        holder.wait_done();
    }
    transport::remove(&address);
    // The app's connection goes first: a write it never read would keep the holder's end waiting.
    if let Some(app) = lock(&holder.current).take() {
        app.queue.closer.close();
    }
    // The program ends with its terminal: its kill comes first, then the pty is closed. Closing a
    // pseudoconsole can wait on its host for ever (one whose program just started): the holder
    // ends anyway after CLOSE_WAIT, and the system closes what is left.
    let term = lock(&holder.term).take();
    let (closed, done) = mpsc::channel::<()>();
    let ends = holder.clone();
    let closing = thread::Builder::new().name("holder-close".into()).spawn(move || {
        drop(term);
        if let Some(chat) = &ends.chat {
            chat.end();
        }
        let _ = closed.send(());
    });
    if closing.is_ok() {
        let _ = done.recv_timeout(CLOSE_WAIT);
    }
    if let Some(e) = started.into_iter().find_map(Result::err) {
        return Err(e);
    }
    Ok(())
}

/// A chat's holder that is to end (`launch::end_chat`) ends its agent first: this hears that it is
/// asked to.
#[cfg(unix)]
struct Asked(io::PipeReader);

#[cfg(unix)]
impl Asked {
    /// The agent does not take the handler over: a new program starts with none of these.
    fn listen() -> io::Result<Asked> {
        use std::os::fd::IntoRawFd;
        use std::sync::atomic::AtomicI32;
        static TELL: AtomicI32 = AtomicI32::new(-1);
        extern "C" fn asked(_: libc::c_int) {
            // SAFETY: a plain write of one byte, which a signal's handler may do, to a pipe that
            // stays open for the holder's life.
            unsafe { libc::write(TELL.load(Ordering::SeqCst), [1u8].as_ptr().cast(), 1) };
        }
        let (heard, tell) = io::pipe()?;
        TELL.store(tell.into_raw_fd(), Ordering::SeqCst);
        let handler = asked as extern "C" fn(libc::c_int);
        // SAFETY: `asked` only writes that byte.
        if unsafe { libc::signal(libc::SIGTERM, handler as libc::sighandler_t) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
        Ok(Asked(heard))
    }

    fn wait(mut self) -> bool {
        self.0.read_exact(&mut [0]).is_ok()
    }
}

/// The same with an event of the holder's name, which only programs of this user's session can set.
#[cfg(windows)]
struct Asked(isize);

#[cfg(windows)]
impl Asked {
    fn listen() -> io::Result<Asked> {
        use windows_sys::Win32::System::Threading::CreateEventW;
        let name = trunkr_holder::launch::end_event(std::process::id());
        // SAFETY: a plain call; `name` ends with a 0. The handle stays open for the holder's life
        // and is not inheritable (no attributes).
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if event.is_null() { Err(io::Error::last_os_error()) } else { Ok(Asked(event as isize)) }
    }

    fn wait(self) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        // SAFETY: a plain wait for the handle made above.
        unsafe { WaitForSingleObject(self.0 as _, INFINITE) == WAIT_OBJECT_0 }
    }
}

/// Windows (#831): program `pid` joins a job that ends it once the holder ends, however it ends. A
/// pseudoconsole whose host ends as it starts (while it asks for the cursor) never notices, and
/// its program runs on with a console nobody shows; once the program is gone, it ends too. What
/// the program starts is not in the job: as in any terminal, that ends with the console. Best
/// effort: without it, as before.
#[cfg(windows)]
fn end_with_holder(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };
    if pid == 0 {
        return;
    }
    // SAFETY: plain calls on handles opened here. The job's stays open for the holder's life on
    // purpose, not inheritable (no attributes), so only the holder's end closes it; the
    // program's pid is not reused while its pty holds its handle. `limit` is valid for its size.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limit.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        let info = (&raw const limit).cast();
        let program = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if program.is_null() {
            CloseHandle(job);
            return;
        }
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, info, size) == 0
            || AssignProcessToJobObject(job, program) == 0
        {
            CloseHandle(job);
        }
        CloseHandle(program);
    }
}

/// [`FIRST_ATTACH`], or in a debug build a test's shorter wait (milliseconds).
fn first_attach() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) =
        std::env::var("TRUNKR_HOLDER_FIRST_ATTACH_MS").ok().and_then(|ms| ms.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    FIRST_ATTACH
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Holder {
    /// `None` once it ended the program, and for a chat.
    term: Mutex<Option<Terminal>>,
    chat: Option<Chat>,
    token: Zeroizing<String>,
    pid: u32,
    /// The app being served.
    current: Mutex<Option<Attached>>,
    /// The program's exit code, once it ended.
    exit: Mutex<Option<u32>>,
    /// Whether an app ever proved the token ([`FIRST_ATTACH`]).
    met: AtomicBool,
    /// Whether the holder may end now.
    done: Mutex<bool>,
    ended: Condvar,
}

impl Holder {
    fn finish(&self) {
        *lock(&self.done) = true;
        self.ended.notify_all();
    }

    fn wait_done(&self) {
        let mut done = lock(&self.done);
        while !*done {
            done = self.ended.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Attached {
    id: u64,
    queue: Queue,
    /// Whether it said the exit code arrived ([`wire::SEEN`]): once it goes, the holder's work
    /// is done.
    told_exit: bool,
}

/// Frames for one app, written by a thread of its own: the program's output never waits for an
/// app that reads slowly.
#[derive(Clone)]
struct Queue {
    frames: mpsc::Sender<Vec<u8>>,
    /// Bytes of output frames not written yet.
    backlog: Arc<AtomicUsize>,
    closer: Closer,
}

impl Queue {
    fn new(mut writer: Writer, closer: Closer) -> io::Result<Queue> {
        let (frames, queued) = mpsc::channel::<Vec<u8>>();
        let backlog = Arc::new(AtomicUsize::new(0));
        let left = backlog.clone();
        // A failed write ends this thread only: the connection's reader still gets what the app
        // sent before it went (a KILL), then the end.
        thread::Builder::new().name("holder-writer".into()).spawn(move || {
            for frame in queued {
                if matches!(frame[0], wire::OUTPUT | wire::SAYS) {
                    left.fetch_sub(frame.len(), Ordering::SeqCst);
                }
                if writer.write_all(&frame).is_err() {
                    break;
                }
            }
        })?;
        Ok(Queue { frames, backlog, closer })
    }

    /// Queues a frame; `false` once the app is gone or too far behind, which closes it.
    fn push(&self, kind: u8, payload: &[u8]) -> bool {
        self.send(wire::frame(kind, payload))
    }

    /// The same for what may be longer than a frame.
    fn pieces(&self, kind: u8, bytes: &[u8]) -> bool {
        wire::pieces(kind, bytes).all(|frame| self.send(frame))
    }

    fn send(&self, frame: Vec<u8>) -> bool {
        let (len, most) = match frame[0] {
            wire::OUTPUT => (frame.len(), MAX_BACKLOG),
            wire::SAYS => (frame.len(), MAX_BEHIND),
            _ => (0, MAX_BACKLOG),
        };
        if self.backlog.fetch_add(len, Ordering::SeqCst) + len > most {
            self.closer.close();
            return false;
        }
        self.frames.send(frame).is_ok()
    }
}

/// Serves every connection on a thread of its own.
fn accept(holder: &Arc<Holder>, mut listener: Listener) {
    let mut id = 0u64;
    loop {
        match listener.accept() {
            Ok(conn) => {
                id += 1;
                let holder = holder.clone();
                // A thread that does not start drops the connection, which closes it.
                let _ = thread::Builder::new()
                    .name("holder-conn".into())
                    .spawn(move || serve(&holder, conn, id));
            }
            // Out of handles, or a client that left at once: never a spin.
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn serve(holder: &Holder, conn: Conn, id: u64) {
    let Conn { mut reader, writer, closer } = conn;
    if !hello(holder, &mut reader, &closer) {
        closer.close();
        return;
    }
    let Ok(queue) = Queue::new(writer, closer.clone()) else {
        closer.close();
        return;
    };
    let clears = lock(&holder.term).as_ref().is_some_and(Terminal::clears_rows);
    let hello = HolderHello { version: wire::VERSION, pid: holder.pid, clears };
    queue.push(wire::HELLO, &serde_json::to_vec(&hello).unwrap_or_default());
    attach(holder, id, queue);
    let mut does = Whole::default();
    loop {
        match wire::read_frame(&mut reader, MAX_FRAME) {
            Ok((wire::INPUT, bytes)) => {
                if let Some(term) = lock(&holder.term).as_ref() {
                    term.input(&bytes);
                }
            }
            Ok((wire::RESIZE, payload)) => {
                if let (Some(size), Some(term)) =
                    (wire::read_resize(&payload), lock(&holder.term).as_ref())
                {
                    term.resize(size);
                }
            }
            Ok((wire::SCROLLBACK, lines)) => {
                if let (Ok(lines), Some(term)) =
                    (<[u8; 4]>::try_from(lines.as_slice()), lock(&holder.term).as_ref())
                {
                    term.set_scrollback(u32::from_le_bytes(lines) as usize);
                }
            }
            Ok((wire::CLEAR, how)) => {
                if let Some(term) = lock(&holder.term).as_ref() {
                    term.clears(if how == [1] { Clear::Cls } else { Clear::Rows });
                }
            }
            Ok((wire::KILL, _)) => {
                holder.finish();
                return;
            }
            Ok((wire::DO, piece)) => match (does.take(&piece), &holder.chat) {
                (Ok(Some(done)), Some(chat)) => {
                    // Only the app that is served: one before it may still have been writing.
                    let current = lock(&holder.current);
                    if current.as_ref().is_some_and(|app| app.id == id) {
                        chat.does(&done);
                    }
                }
                (Ok(_), _) => {}
                (Err(_), _) => break,
            },
            Ok((wire::SEEN, _)) => {
                if let Some(app) = lock(&holder.current).as_mut().filter(|app| app.id == id) {
                    app.told_exit = true;
                }
            }
            // A kind of a newer app.
            Ok(_) => {}
            Err(_) => break,
        }
    }
    detach(holder, id);
}

/// Whether the connection's first frame is a hello with the token, within [`HELLO_WAIT`]. The
/// app's version is its to check: it reads this holder's from the answer.
fn hello(holder: &Holder, reader: &mut Reader, closer: &Closer) -> bool {
    // Closes a connection that is silent too long, so its thread does not wait for ever. Dropping
    // `_said` (any return) tells it the wait is over.
    let (_said, heard) = mpsc::channel::<()>();
    let closing = closer.clone();
    let watch = thread::Builder::new().name("holder-hello".into()).spawn(move || {
        if heard.recv_timeout(HELLO_WAIT) == Err(mpsc::RecvTimeoutError::Timeout) {
            closing.close();
        }
    });
    if watch.is_err() {
        return false;
    }
    let Ok((kind, payload)) = wire::read_frame(reader, MAX_HELLO) else { return false };
    let payload = Zeroizing::new(payload);
    let Ok(app) = serde_json::from_slice::<AppHello>(&payload) else { return false };
    let token = Zeroizing::new(app.token);
    kind == wire::HELLO && same(token.as_bytes(), holder.token.as_bytes())
}

/// Makes the app with `id` the one served: the state, the first paint, then the output.
fn attach(holder: &Holder, id: u64, queue: Queue) {
    holder.met.store(true, Ordering::SeqCst);
    let mut current = lock(&holder.current);
    if let Some(before) = current.take() {
        before.queue.closer.close();
    }
    if let Some(chat) = &holder.chat {
        chat.attach(queue.clone());
        *current = Some(Attached { id, queue, told_exit: false });
        return;
    }
    let term = lock(&holder.term);
    let Some(term) = term.as_ref() else {
        queue.closer.close();
        return;
    };
    let output = queue.clone();
    term.attach(|paint| -> Tap {
        // Read under the terminal's lock, as the paint is: a title set meanwhile is in either.
        let size = term.size();
        let state = State {
            cols: size.num_cols,
            rows: size.num_lines,
            title: term.title(),
            cwd: term.reported_cwd().and_then(|dir| dir.into_os_string().into_string().ok()),
            since: term.state_since().map(|(_, since)| since),
            scrollback: Some(term.scrollback()),
        };
        queue.push(wire::STATE, &serde_json::to_vec(&state).unwrap_or_default());
        for piece in paint.chunks(MAX_FRAME) {
            queue.push(wire::PAINT, piece);
        }
        queue.push(wire::LIVE, &[]);
        Box::new(move |bytes: &[u8]| output.push(wire::OUTPUT, bytes))
    });
    // Told only once the app says so (#809): one cut off before it read the code was not.
    if let Some(code) = *lock(&holder.exit) {
        queue.push(wire::EXIT, &code.to_le_bytes());
    }
    *current = Some(Attached { id, queue, told_exit: false });
}

/// The app with `id` went: if it is still the one served, nobody is now.
fn detach(holder: &Holder, id: u64) {
    let mut current = lock(&holder.current);
    if current.as_ref().is_none_or(|app| app.id != id) {
        return;
    }
    let Some(gone) = current.take() else { return };
    gone.queue.closer.close();
    if let Some(term) = lock(&holder.term).as_ref() {
        term.detach();
    }
    if let Some(chat) = &holder.chat {
        chat.detach();
    }
    if gone.told_exit {
        holder.finish();
    }
}

/// A pane's rule for a program's own status (#759, `TerminalView::watch_program`) and an agent's
/// (`Workspace::watch_end`), kept here while no app may be there to apply it (#857): a working or
/// blocked status the terminal would replay goes once the program's shell has no child process left,
/// after one was seen, unless the shell became the agent. Until the shell's program ends.
// shortcut: it looks every 2 s and a pane at once, so a program that reports working and ends
// sooner without clearing it is never seen here, and a pane attached later shows it working until
// another program ran there; look at each new report too if that is seen.
fn watch_program(holder: &Holder) {
    let (mut seen, mut children) = (false, ChildWatch::default());
    while lock(&holder.exit).is_none() {
        let Some(running) = lock(&holder.term).as_ref().map(Terminal::program_running) else {
            return;
        };
        // Unlocked: a list of the processes takes a while.
        let busy =
            running.is_some() && (became_agent(holder.pid) || children.has_children(holder.pid));
        match lock(&holder.term).as_ref() {
            Some(term) => look(term, running, busy, &mut seen),
            None => return,
        }
        thread::sleep(PROGRAM_LOOK);
    }
}

/// One look of [`watch_program`]: `running` is the word `term` showed as a working or blocked
/// status when the look began, `busy` whether its shell then ran a program, `seen` whether one ran
/// since that status began. A word that came during the look counts at the next one.
fn look(term: &Terminal, running: Option<u64>, busy: bool, seen: &mut bool) {
    let Some(report) = running else {
        *seen = false;
        return;
    };
    if *seen && !busy {
        term.program_ended(report);
    }
    *seen |= busy;
}

/// Waits for the program's end, tells the app (if one is there) its code, and ends the holder
/// after [`KEEP_ENDED`] if no app came for it.
fn watch_exit(holder: &Holder, woken: &async_channel::Receiver<()>) {
    while woken.recv_blocking().is_ok() {}
    let code = lock(&holder.term).as_ref().and_then(|term| term.exit_code()).unwrap_or(1);
    {
        let current = lock(&holder.current);
        *lock(&holder.exit) = Some(code);
        if let Some(app) = current.as_ref() {
            app.queue.push(wire::EXIT, &code.to_le_bytes());
        }
    }
    thread::sleep(KEEP_ENDED);
    holder.finish();
}

#[cfg(test)]
mod tests {
    use trunkr_core::names::PULSE_OSC;
    use trunkr_core::palette::ThemeId;
    use trunkr_term::Terminal;

    use super::look;

    /// A terminal that read `said`.
    fn after(said: &str) -> Terminal {
        let (wake, woken) = async_channel::bounded(1);
        let said = said.as_bytes().to_vec();
        let term = Terminal::printed(said, *ThemeId::Graphite.terminal(), wake).unwrap();
        // Closed once its output was read.
        while woken.recv_blocking().is_ok() {}
        term
    }

    /// #857: as a pane does (#759), the holder drops a program's working status once a program
    /// ran in its shell and none runs any more: never while none was seen (the shell's own
    /// report), nor when a report came during the look. An agent's goes the same way: one that was
    /// ended by force says no more.
    #[test]
    fn a_programs_status_goes_once_its_program_ran_and_ended() {
        let asks = r#"{"k":"input","label":"Needs input"}"#;
        for said in ["7501;state=working".to_owned(), format!("777;{PULSE_OSC}{asks}")] {
            goes_once_its_program_ran_and_ended(&after(&format!("\x1b]{said}\x1b\\")));
        }
    }

    fn goes_once_its_program_ran_and_ended(term: &Terminal) {
        let mut seen = false;
        look(term, term.program_running(), false, &mut seen);
        assert!(term.program_running().is_some(), "no program ran: the shell's own report");
        look(term, term.program_running(), true, &mut seen);
        assert!(term.program_running().is_some(), "its program runs");
        let began = term.program_running().map(|report| report.wrapping_sub(1));
        look(term, began, false, &mut seen);
        assert!(term.program_running().is_some(), "a report came during the look");
        look(term, term.program_running(), false, &mut seen);
        assert_eq!(term.program_running(), None, "its program ended");
        look(term, None, true, &mut seen);
        assert!(!seen, "a new status starts unseen");
    }
}
