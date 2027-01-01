//! The holder binary with a real shell in a real pty (#765): it answers only its token, paints
//! what ran before an app attached, passes keys, sizes and output, hands over to the newest app,
//! and ends on Kill, or once its program ended and an app was told the code. Every wait is
//! bounded: a test never hangs.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use trunkr_core::names;

use trunkr_core::palette::ThemeId;
use trunkr_holder::journal::Entry;
use trunkr_holder::transport::{self, Closer, Conn, Writer};
use trunkr_holder::wire::{self, AppHello, HolderHello, State};
use trunkr_holder::{Spec, client, launch};
use trunkr_term::{Remote, Terminal, WindowSize};

const WAIT: Duration = Duration::from_secs(30);

/// A line the shell answers with 37035, which neither the line nor a prompt shows.
const ASK: &str = if cfg!(windows) { "set /a 12345*3\r" } else { "echo $((12345*3))\r" };
const ANSWER: &str = "37035";
/// The shell's arguments for a program that says bye and ends with code 3.
const BYE_EXIT_3: &[&str] =
    if cfg!(windows) { &["/c", "echo bye& exit 3"] } else { &["-c", "echo bye; exit 3"] };
/// Another one, answered with 61725.
const ASK_AGAIN: &str = if cfg!(windows) { "set /a 12345*5\r" } else { "echo $((12345*5))\r" };

/// 32 hex digits, new at each call: not a secret here.
fn hex() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let count = u128::from(COUNT.fetch_add(1, Ordering::SeqCst));
    let mixed = now ^ (u128::from(std::process::id()) << 64) ^ (count << 96);
    format!("{mixed:032x}")
}

fn shell() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("COMSPEC")
            .map_or_else(|| r"C:\Windows\System32\cmd.exe".into(), PathBuf::from)
    } else {
        "/bin/sh".into()
    }
}

/// `work` on a thread of its own, for `limit` at most.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(limit).ok()
}

struct Holder {
    child: Child,
    address: String,
    token: String,
    _folder: tempfile::TempDir,
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Holder {
    fn start(program: PathBuf, args: &[&str]) -> Holder {
        Holder::start_with(program, args, None)
    }

    /// [`Holder::start`], waiting `first_attach_ms` for its first app instead of its own 30 s.
    fn start_with(program: PathBuf, args: &[&str], first_attach_ms: Option<u64>) -> Holder {
        Holder::start_as(program, args, first_attach_ms, None)
    }

    fn start_as(
        program: PathBuf,
        args: &[&str],
        first_attach_ms: Option<u64>,
        chat: Option<String>,
    ) -> Holder {
        let folder = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let address = if cfg!(windows) {
            format!(r"\\.\pipe\{}{}", names::HOLDER_PIPE, hex())
        } else {
            folder.path().join("h.sock").to_string_lossy().into_owned()
        };
        let token = format!("{}{}", hex(), hex());
        let spec = Spec {
            address: address.clone(),
            token: token.clone(),
            program,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: folder.path().to_owned(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
            theme: "graphite".into(),
            chat,
        };
        let mut command = Command::new(env!("CARGO_BIN_EXE_trunkr-holder"));
        if let Some(ms) = first_attach_ms {
            command.env("TRUNKR_HOLDER_FIRST_ATTACH_MS", ms.to_string());
        }
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let holder = Holder { child, address, token, _folder: folder };
        stdin.write_all(&serde_json::to_vec(&spec).unwrap()).unwrap();
        drop(stdin);
        let line = within(WAIT, move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).map(|_| line)
        });
        let line = line.expect("the holder answers").unwrap();
        assert!(line.starts_with("{\"pid\":"), "{line}");
        holder
    }

    fn attach(&self, token: &str) -> App {
        let connected = transport::connect(&self.address, self.child.id());
        let Conn { mut reader, mut writer, closer } = connected.unwrap();
        let hello = AppHello { version: wire::VERSION, token: token.to_owned() };
        writer.write_all(&wire::frame(wire::HELLO, &serde_json::to_vec(&hello).unwrap())).unwrap();
        let (tx, frames) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(frame) = wire::read_frame(&mut reader, wire::MAX_FRAME) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        App { frames, writer, closer }
    }

    /// Whether the holder process ended within the wait.
    fn ends(&mut self) -> bool {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }
}

struct App {
    frames: mpsc::Receiver<(u8, Vec<u8>)>,
    writer: Writer,
    closer: Closer,
}

impl Drop for App {
    fn drop(&mut self) {
        self.closer.close();
    }
}

impl App {
    fn next(&self) -> (u8, Vec<u8>) {
        self.frames.recv_timeout(WAIT).expect("a frame")
    }

    /// The frames up to Live: the holder's hello, its state and the paint as text.
    fn painted(&self) -> (HolderHello, State, String) {
        let (kind, hello) = self.next();
        assert_eq!(kind, wire::HELLO);
        let (kind, state) = self.next();
        assert_eq!(kind, wire::STATE);
        let mut paint = Vec::new();
        loop {
            match self.next() {
                (wire::PAINT, piece) => paint.extend(piece),
                (wire::LIVE, _) => break,
                (kind, _) => panic!("kind {kind} before Live"),
            }
        }
        let text = String::from_utf8_lossy(&paint).into_owned();
        (serde_json::from_slice(&hello).unwrap(), serde_json::from_slice(&state).unwrap(), text)
    }

    /// Output frames until they hold `text`; the exit code if one comes.
    fn output_until(&self, text: &str) -> (String, Option<u32>) {
        let deadline = Instant::now() + WAIT;
        let (mut seen, mut code) = (Vec::new(), None);
        while !String::from_utf8_lossy(&seen).contains(text) {
            match self.frames.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok((wire::OUTPUT, bytes)) => seen.extend(bytes),
                Ok((wire::EXIT, bytes)) => {
                    code = Some(u32::from_le_bytes(bytes.try_into().unwrap()))
                }
                Ok(_) => {}
                Err(_) => panic!("no {text:?} in {:?}", String::from_utf8_lossy(&seen)),
            }
        }
        (String::from_utf8_lossy(&seen).into_owned(), code)
    }

    /// The exit code, skipping output.
    fn exit_code(&self) -> u32 {
        loop {
            if let (wire::EXIT, bytes) = self.next() {
                return u32::from_le_bytes(bytes.try_into().unwrap());
            }
        }
    }

    fn send(&mut self, kind: u8, payload: &[u8]) {
        self.writer.write_all(&wire::frame(kind, payload)).unwrap();
    }

    /// The kinds of the frames that came before the holder closed this connection; panics if it
    /// stays open.
    fn closed(&self) -> Vec<u8> {
        let deadline = Instant::now() + WAIT;
        let mut kinds = Vec::new();
        loop {
            match self.frames.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok((kind, _)) => kinds.push(kind),
                Err(RecvTimeoutError::Disconnected) => return kinds,
                Err(RecvTimeoutError::Timeout) => panic!("still open after {kinds:?}"),
            }
        }
    }
}

#[test]
fn a_holder_keeps_its_shell_for_the_next_app_and_answers_only_its_token() {
    let mut holder = Holder::start(shell(), &[]);
    let stranger = holder.attach(&"0".repeat(64));
    assert_eq!(stranger.closed(), Vec::<u8>::new(), "a wrong token gets nothing");
    // An app sends nothing to a process other than the holder it started, which could have taken
    // the address.
    let other = transport::connect(&holder.address, holder.child.id().wrapping_add(1));
    assert_eq!(other.err().map(|e| e.kind()), Some(std::io::ErrorKind::PermissionDenied));

    let mut first = holder.attach(&holder.token);
    let (hello, state, _) = first.painted();
    assert_eq!(hello.version, wire::VERSION);
    assert_ne!(hello.pid, 0);
    assert_eq!((state.cols, state.rows), (80, 24));
    first.send(wire::INPUT, ASK.as_bytes());
    first.output_until(ANSWER);

    // The next app takes over and sees what ran; the one before is closed.
    let mut second = holder.attach(&holder.token);
    let (_, _, paint) = second.painted();
    assert!(paint.contains(ANSWER), "{paint:?}");
    first.closed();
    let size = WindowSize { num_cols: 100, num_lines: 30, cell_width: 8, cell_height: 16 };
    second.send(wire::RESIZE, &wire::resize_payload(size));
    // Its frames are taken in order: once this is answered, the size is too.
    second.send(wire::INPUT, ASK_AGAIN.as_bytes());
    second.output_until("61725");
    drop(second);

    // An app gone is no end: the next one finds the shell as it was, in its new size.
    let mut third = holder.attach(&holder.token);
    let (_, state, paint) = third.painted();
    assert_eq!((state.cols, state.rows), (100, 30));
    assert!(paint.contains(ANSWER), "{paint:?}");
    third.send(wire::KILL, &[]);
    assert!(holder.ends(), "Kill ends the holder");
}

#[test]
fn a_program_that_ended_meanwhile_is_told_with_its_code_then_the_holder_ends() {
    let mut holder = Holder::start(shell(), BYE_EXIT_3);
    let app = holder.attach(&holder.token);
    let (_, _, paint) = app.painted();
    // It ended before the attach or after: its last words are in the paint or the output.
    let code = if paint.contains("bye") { None } else { app.output_until("bye").1 };
    assert_eq!(code.unwrap_or_else(|| app.exit_code()), 3);
    let mut app = app;
    app.send(wire::SEEN, &[]);
    drop(app);
    assert!(holder.ends(), "told, the holder's work is done");
}

/// #809: an app cut off while it attaches, before it said the exit code arrived, was not told: the
/// holder keeps the code for the next one, and its work is done only once that one has it.
#[test]
fn an_app_cut_off_before_it_has_the_exit_code_leaves_it_for_the_next() {
    let mut holder = Holder::start(shell(), BYE_EXIT_3);
    let first = holder.attach(&holder.token);
    first.painted();
    assert_eq!(first.exit_code(), 3, "the program ended");
    drop(first);
    std::thread::sleep(Duration::from_millis(500));
    assert!(holder.child.try_wait().unwrap().is_none(), "it waits for an app that has the code");

    // One that closes before it reads anything.
    let cut = holder.attach(&holder.token);
    drop(cut);
    std::thread::sleep(Duration::from_millis(500));
    assert!(holder.child.try_wait().unwrap().is_none(), "still not told");

    let mut next = holder.attach(&holder.token);
    next.painted();
    assert_eq!(next.exit_code(), 3, "the later start still shows Exited (3)");
    next.send(wire::SEEN, &[]);
    drop(next);
    assert!(holder.ends(), "told, the holder's work is done");
}

/// The app's side: a terminal on a holder shows what ran before it attached, its keys go to the
/// program, and its end (a pane closed) ends the holder.
#[test]
fn a_terminal_on_a_holder_shows_what_ran_before_and_types_into_it() {
    let mut holder = Holder::start(shell(), &[]);
    let mut first = holder.attach(&holder.token);
    first.painted();
    first.send(wire::INPUT, ASK.as_bytes());
    first.output_until(ANSWER);
    drop(first);

    let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
    let (state, pid) = (attached.state, attached.hello.pid);
    let size =
        WindowSize { num_cols: state.cols, num_lines: state.rows, cell_width: 8, cell_height: 16 };
    let (wake, _woken) = async_channel::bounded(1);
    let term = Terminal::remote(attached.remote, size, *ThemeId::default().terminal(), wake, None)
        .unwrap();
    assert_eq!(term.pid(), Some(pid));
    let shows = |text: &str| {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if term.tail_text(50).contains(text) {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    };
    assert!(shows(ANSWER), "the paint: {:?}", term.tail_text(50));
    term.input(ASK_AGAIN.as_bytes());
    assert!(shows("61725"), "{:?}", term.tail_text(50));
    drop(term);
    assert!(holder.ends(), "the pane's end ends the holder");
}

/// Acceptance (#1153): the keys follow a program that turned the Kitty keyboard protocol on in every
/// app that attaches, and nobody's once it was ended by force, however that app came by it.
#[cfg(unix)]
#[test]
fn an_attach_keeps_the_keys_of_the_program_that_runs() {
    let holder = Holder::start("/bin/sh".into(), &["-i"]);
    let comes = |what: &dyn Fn() -> bool| {
        let deadline = Instant::now() + WAIT;
        while !what() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        what()
    };
    let attach = || {
        let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
        let state = attached.state;
        let size = WindowSize {
            num_cols: state.cols,
            num_lines: state.rows,
            cell_width: 8,
            cell_height: 16,
        };
        let (wake, _woken) = async_channel::bounded(1);
        let theme = *ThemeId::default().terminal();
        Terminal::remote(attached.remote, size, theme, wake, None).unwrap()
    };
    let first = attach();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("on"), "\x1b[>1uasked").unwrap();
    let cd = format!("cd '{}'\r", folder.path().display());
    first.input(cd.as_bytes());
    first.input(b"bash -c 'echo $$ > pid; exec cat on -'\r");
    assert!(comes(&|| first.keyboard_flags() == 1), "{:?}", first.tail_text(50));
    // The next app takes over while the program runs.
    let second = attach();
    assert!(comes(&|| second.keyboard_flags() == 1), "{:?}", second.tail_text(50));
    let pid = std::fs::read_to_string(folder.path().join("pid")).unwrap();
    let line = format!("kill -9 {pid}");
    assert!(Command::new("sh").args(["-c", &line]).status().unwrap().success());
    assert!(comes(&|| second.keyboard_flags() == 0));
    second.input(ASK.as_bytes());
    assert!(comes(&|| second.tail_text(50).contains(ANSWER)), "{:?}", second.tail_text(50));
    // The holder's own terminal has none left either to paint for the one after.
    let mut third = holder.attach(&holder.token);
    let (_, _, paint) = third.painted();
    assert!(!paint.contains("\x1b[>"), "{paint:?}");
    third.send(wire::KILL, &[]);
}

/// Acceptance (#1185): an app that attaches hears the folder the shell reported and when the state
/// its pane shows began, as the holder knows them.
#[test]
fn an_attach_hears_the_folder_and_when_the_state_began() {
    let folder = tempfile::tempdir().unwrap();
    let said = folder.path().join("said.txt");
    // An address without a host is this computer's on every system.
    let at = folder.path().to_string_lossy().replace('\\', "/");
    let at = format!("file:///{}", at.trim_start_matches('/'));
    let asks = format!(r#"{}{{"k":"input","label":"Needs input"}}"#, names::PULSE_OSC);
    let line = format!("\x1b]7;{at}\x07\x1b]777;{asks}\x07told\r\n");
    std::fs::write(&said, line).unwrap();
    let print = if cfg!(windows) { "type" } else { "cat" };
    let holder = Holder::start(shell(), &[]);
    let mut first = holder.attach(&holder.token);
    first.painted();
    let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let began = now();
    first.send(wire::INPUT, format!("{print} \"{}\"\r", said.display()).as_bytes());
    first.output_until("told");
    let told = now();
    drop(first);

    let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
    let before = &attached.remote.before;
    assert_eq!(before.cwd.as_deref(), Some(folder.path()));
    let since = before.since.expect("the state's start");
    assert!((began..=told).contains(&since), "{since} is not in {began}..={told}");
}

/// The app's scrollback setting reaches the holder, so an app that attaches later has as
/// much of what ran as the one before had, and a smaller setting gives the holder's memory back.
#[test]
fn a_later_attach_has_all_the_history_the_setting_keeps() {
    let mut holder = Holder::start(shell(), &[]);
    let (wake, _woken) = async_channel::bounded(1);
    let attach = || {
        let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
        let keeps = attached.state.scrollback;
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 16 };
        let theme = *ThemeId::default().terminal();
        (Terminal::remote(attached.remote, size, theme, wake.clone(), None).unwrap(), keeps)
    };
    // `row` in the text, and how many of the lines are. A busy PC prints that many slowly: the wait
    // ends once nothing more comes.
    let lines = |term: &Terminal, row: &str| {
        let (mut tail, mut deadline) = (term.tail_text(30), Instant::now() + WAIT);
        while !tail.lines().any(|line| line.trim_end() == row) {
            assert!(Instant::now() < deadline, "no {row:?} in {tail:?}");
            thread::sleep(Duration::from_millis(50));
            let now = term.tail_text(30);
            if now != tail {
                (tail, deadline) = (now, Instant::now() + WAIT);
            }
        }
        term.tail_text(30_000).lines().filter(|line| line.starts_with("row ")).count()
    };
    let (first, _) = attach();
    first.set_scrollback(25_000);
    let print = if cfg!(windows) {
        "for /l %i in (1,1,12000) do @echo row %i\r"
    } else {
        "i=0; while [ $i -lt 12000 ]; do i=$((i+1)); echo row $i; done\r"
    };
    first.input(print.as_bytes());
    assert_eq!(lines(&first, "row 12000"), 12_000);

    let (second, keeps) = attach();
    assert_eq!(keeps, Some(25_000));
    assert_eq!(lines(&second, "row 12000"), 12_000, "cut at the attach");
    second.set_scrollback(1_000);
    // Its frames are taken in order: once this is answered, the new size is too.
    second.input(ASK.as_bytes());
    let deadline = Instant::now() + WAIT;
    while !second.tail_text(30).contains(ANSWER) {
        assert!(Instant::now() < deadline, "{:?}", second.tail_text(30));
        thread::sleep(Duration::from_millis(50));
    }

    let (third, keeps) = attach();
    assert_eq!(keeps, Some(1_000));
    assert!(lines(&third, "row 12000") <= 1_024, "the holder still keeps it all");
    drop((first, second, third));
    assert!(holder.ends());
}

/// A program that ends: the terminal on its holder ends with the program's own exit code.
#[test]
fn a_terminal_on_a_holder_ends_with_the_programs_code() {
    let mut holder = Holder::start(shell(), BYE_EXIT_3);
    let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
    let size = WindowSize {
        num_cols: attached.state.cols,
        num_lines: attached.state.rows,
        cell_width: 8,
        cell_height: 16,
    };
    let (wake, woken) = async_channel::bounded(1);
    let term = Terminal::remote(attached.remote, size, *ThemeId::default().terminal(), wake, None)
        .unwrap();
    let ended = within(WAIT, move || while woken.recv_blocking().is_ok() {});
    assert!(ended.is_some(), "the terminal ends with its program");
    assert_eq!(term.exit_code(), Some(3));
    drop(term);
    assert!(holder.ends(), "told, the holder's work is done");
}

/// #809: the app says the exit code arrived as soon as it reads it, so an app that then goes
/// without a kill (it quit, or crashed) leaves the holder nothing to wait for.
#[test]
fn an_app_that_read_the_exit_code_says_so_and_the_holder_ends() {
    let mut holder = Holder::start(shell(), BYE_EXIT_3);
    let attached = client::attach(&holder.address, holder.child.id(), &holder.token).unwrap();
    let Remote { mut reader, writer, resize, scrollback, clear, mut child, .. } = attached.remote;
    let read = within(WAIT, move || reader.read_to_end(&mut Vec::new()).is_ok());
    assert_eq!(read, Some(true), "the output ends");
    assert_eq!(child.try_wait().unwrap().map(|status| status.exit_code()), Some(3));
    // No kill: the rest of the app's end goes as a quit leaves it.
    drop((writer, resize, scrollback, clear, child));
    assert!(holder.ends(), "told, the holder's work is done");
}

/// A wrong token: the attach fails, nothing is shown.
#[test]
fn an_attach_with_a_wrong_token_fails() {
    let holder = Holder::start(shell(), &[]);
    let attach = client::attach(&holder.address, holder.child.id(), &"0".repeat(64));
    assert!(attach.is_err());
}

/// #899: a holder no app proved the token to (its app ended between the start and the registry
/// naming it) ends on its own; one an app attached to runs on after the app goes.
#[test]
fn a_holder_no_app_attached_to_ends_on_its_own() {
    let mut alone = Holder::start_with(shell(), &[], Some(1000));
    let mut met = Holder::start_with(shell(), &[], Some(4000));
    let since = Instant::now();
    {
        let app = met.attach(&met.token);
        app.painted();
    }
    assert!(alone.ends(), "it ran on, named nowhere");
    // Past its own wait: an app came, so it runs on, and still serves the next one.
    thread::sleep(Duration::from_secs(5).saturating_sub(since.elapsed()));
    assert!(met.child.try_wait().unwrap().is_none(), "it ended though an app came");
    met.attach(&met.token).painted();
}

/// A process of this user that puts a socket of its own at the holder's address gets nothing from
/// an app: it is not the holder's process.
#[cfg(unix)]
#[test]
fn a_process_that_takes_the_address_is_refused_before_the_token_goes_out() {
    let holder = Holder::start(shell(), &[]);
    std::fs::remove_file(&holder.address).unwrap();
    let _taken = std::os::unix::net::UnixListener::bind(&holder.address).unwrap();
    let refused = transport::connect(&holder.address, holder.child.id());
    assert_eq!(refused.err().map(|e| e.kind()), Some(std::io::ErrorKind::PermissionDenied));
}

#[test]
fn a_holder_refuses_a_spec_it_cannot_serve() {
    let folder = tempfile::tempdir().unwrap();
    let spec = Spec {
        address: if cfg!(windows) { r"\\.\pipe\..\C:\x".into() } else { "/nope/h.sock".into() },
        token: "0".repeat(64),
        program: shell(),
        args: Vec::new(),
        cwd: folder.path().to_owned(),
        env: Vec::new(),
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
        theme: "graphite".into(),
        chat: None,
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_trunkr-holder"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&serde_json::to_vec(&spec).unwrap()).unwrap();
    drop(stdin);
    let stdout = child.stdout.take().unwrap();
    let line = within(WAIT, move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).map(|_| line)
    });
    let _ = child.kill();
    let line = line.expect("an answer").unwrap();
    assert!(line.starts_with("{\"error\":"), "{line}");
    let _ = child.wait();
}

/// Process `pid` as it runs now (or ended and is not reaped yet): with its start on Windows,
/// where an ended process's pid is soon another one's.
fn process(pid: u32) -> Option<(u32, u64)> {
    #[cfg(windows)]
    {
        trunkr_askpass::peer::root(pid)
    }
    // SAFETY: signal 0 only asks whether the process is there.
    #[cfg(unix)]
    unsafe {
        (libc::kill(pid as libc::pid_t, 0) == 0).then_some((pid, 0))
    }
}

/// Ends a holder that runs apart from the test, while it is still that process.
struct Reap(Option<(u32, u64)>);

impl Drop for Reap {
    fn drop(&mut self) {
        let Some((pid, _)) = self.0.filter(|&(pid, _)| process(pid) == self.0) else { return };
        let pid = pid.to_string();
        let _ = if cfg!(windows) {
            Command::new("taskkill").args(["/F", "/T", "/PID", &pid]).output()
        } else {
            Command::new("kill").args(["-9", &pid]).output()
        };
    }
}

/// A shell in `folder`, on an address and a token of its own.
fn spec_in(folder: &Path) -> Spec {
    Spec {
        address: launch::new_address(&[folder.join("holders")]).unwrap(),
        token: launch::new_token().unwrap(),
        program: shell(),
        args: Vec::new(),
        cwd: folder.to_owned(),
        env: Vec::new(),
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
        theme: "graphite".into(),
        chat: None,
    }
}

/// Names the folder of [`an_app_that_ends`]'s shell.
const APP_FOLDER: &str = "TRUNKR_TEST_APP_FOLDER";

/// Not a test: the app of the next one, in a process of its own. It starts a holder, says its pid
/// and ends.
#[test]
fn an_app_that_ends() {
    let Some(folder) = std::env::var_os(APP_FOLDER) else { return };
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-holder"));
    let started = launch::start(&binary, || Some(spec_in(Path::new(&folder)))).expect("it starts");
    println!("\nholder {}", started.holder);
    started.keep();
}

/// Who reads what the app prints hears its end when the app ends, not when the last terminal it
/// keeps running does.
#[test]
fn the_apps_output_ends_with_the_app_and_not_with_its_holder() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["an_app_that_ends", "--exact", "--nocapture"])
        .env(APP_FOLDER, folder.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(app.stdout.take().unwrap());
    let (tell, lines) = mpsc::channel();
    thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|line| tell.send(line)));
    let holder = loop {
        let line = lines.recv_timeout(WAIT).expect("no holder started");
        if let Some(pid) = line.strip_prefix("holder ") {
            break pid.parse().unwrap();
        }
    };
    let alive = process(holder);
    let _reap = Reap(alive);
    assert!(app.wait().unwrap().success());
    let until = Instant::now() + Duration::from_secs(10);
    let ended = loop {
        match lines.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(_) => {}
            Err(e) => break e == RecvTimeoutError::Disconnected,
        }
    };
    assert!(alive.is_some() && process(holder) == alive, "the holder ended first");
    assert!(ended, "the holder has the app's output");
}

/// #765: `launch::start` starts a holder apart from the app and says its pid and its program's;
/// an app attaches with the token, and its kill ends the holder: through a terminal on it once
/// the shell answered (`settle`), at once, or before anything read what the holder sent. A spec
/// it refuses is an error.
fn launch_and_kill(read: bool, settle: bool) {
    let folder = tempfile::tempdir().unwrap();
    let mut spec = spec_in(folder.path());
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-holder"));
    let unwanted = launch::start(&binary, || None).err().expect("not wanted");
    assert_eq!(unwanted.kind(), std::io::ErrorKind::Interrupted);
    let started = launch::start(&binary, || Some(spec.clone())).expect("it starts");
    let (holder, program) = (started.holder, started.program);
    let (alive, running) = (process(holder), process(program));
    let _reap = Reap(alive);
    // Reaped from here on, so an ended holder is gone, not a zombie.
    started.keep();
    assert!(alive.is_some() && running.is_some());
    assert_ne!(holder, program);
    let (address, token) = (spec.address.clone(), spec.token.clone());
    let attached = within(WAIT, move || client::attach(&address, holder, &token));
    let attached = attached.expect("the holder answers").unwrap();
    assert_eq!(attached.hello.pid, program);
    if read {
        let size = WindowSize { num_cols: 80, num_lines: 24, cell_width: 8, cell_height: 16 };
        let (wake, _woken) = async_channel::bounded(1);
        let term =
            Terminal::remote(attached.remote, size, *ThemeId::default().terminal(), wake, None)
                .unwrap();
        if settle {
            term.input(ASK.as_bytes());
            let until = Instant::now() + WAIT;
            while !term.tail_text(50).contains(ANSWER) && Instant::now() < until {
                thread::sleep(Duration::from_millis(50));
            }
            assert!(term.tail_text(50).contains(ANSWER), "{:?}", term.tail_text(50));
        }
        drop(term);
    } else {
        let mut child = attached.remote.child;
        child.kill().unwrap();
        // As an app's terminal does once the kill went: its end of the connection goes.
        drop(attached.remote.reader);
    }
    let until = Instant::now() + WAIT;
    while process(holder) == alive && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
    if process(holder) == alive {
        let shell = if process(program) == running { "runs" } else { "ended" };
        let address = spec.address.clone();
        let takes =
            within(Duration::from_secs(5), move || transport::connect(&address, holder).is_ok());
        panic!(
            "the kill did not end the holder: its shell {shell}, it takes a connection {takes:?}"
        );
    }

    spec.token = "not a token".into();
    spec.address = launch::new_address(&[folder.path().join("holders")]).unwrap();
    let refused = launch::start(&binary, || Some(spec)).err().expect("refused");
    assert!(refused.to_string().contains("token"), "{refused}");
}

#[test]
fn a_holder_launched_ends_with_its_kill_once_its_shell_answered() {
    launch_and_kill(true, true);
}

#[test]
fn a_holder_launched_ends_with_a_kill_at_its_start() {
    launch_and_kill(true, false);
}

#[test]
fn a_holder_launched_ends_with_a_kill_before_anything_was_read() {
    launch_and_kill(false, false);
}

/// #1138: only a holder answers the probe, not a file that is no program, not even one that may
/// run: macOS runs that as a script of `/bin/sh` instead.
#[test]
fn only_a_holder_answers_the_probe() {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-holder"));
    launch::probe(&binary).expect("a holder answers");
    let folder = tempfile::tempdir().unwrap();
    let none = folder.path().join(if cfg!(windows) { "none.exe" } else { "none" });
    std::fs::write(&none, b"echo not a holder\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&none, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(launch::probe(&none).is_err(), "a file that is no holder answered");
    // A program that runs but is no holder: a spawn alone would count it, as macOS' `/bin/sh`
    // fallback made the file above count there (#1138).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = |name: &str, text: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        };
        let talks = script("talks", "#!/bin/sh\necho not a holder\n");
        assert!(launch::probe(&talks).is_err(), "a program that is no holder answered");
        // One that says nothing is given up on soon: a pane's start waits for the probe.
        let silent = script("silent", "#!/bin/sh\nexec sleep 30\n");
        let asked = Instant::now();
        assert!(launch::probe(&silent).is_err(), "a silent program answered");
        assert!(asked.elapsed() < Duration::from_secs(5), "the probe waited {:?}", asked.elapsed());
    }
}

// ---- a chat's agent ---------------------------------------------------------------------------

/// A made-up agent: it says each line it hears back, in the background too, and keeps a child.
fn talker() -> (PathBuf, Vec<String>) {
    let script = "const r = require('readline').createInterface({ input: process.stdin });\n\
        const say = (o) => process.stdout.write(JSON.stringify(o) + '\\n');\n\
        const child = require('child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)']);\n\
        say({ up: true, child: child.pid });\n\
        r.on('line', (l) => {\n\
          if (l === 'bye') { child.kill(); process.exit(3); }\n\
          if (l.startsWith('later ')) setTimeout(() => say({ later: l.slice(6) }), 300);\n\
          else say({ got: l.length > 99 ? l.length : l });\n\
        });";
    (node(), vec!["-e".into(), script.into()])
}

fn node() -> PathBuf {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).map(|dir| dir.join(name)).find(|p| p.is_file());
    found.expect("node is on the PATH")
}

/// The holder of a [`talker`], and what an app attached to it hears.
fn talking() -> Holder {
    let (program, args) = talker();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    Holder::start_as(program, &args, None, Some("{\"v\":1}".into()))
}

impl Holder {
    fn chat(&self) -> client::Chat {
        client::attach_chat(&self.address, self.child.id(), &self.token).unwrap()
    }
}

/// The next entry, bounded.
fn says(chat: &client::Chat) -> Option<Entry> {
    let says = chat.says.clone();
    within(WAIT, move || says.recv_blocking().ok()).expect("in time")
}

fn text(entry: &Entry) -> String {
    match entry {
        Entry::Line { text, .. } | Entry::Did(text) | Entry::Ended { why: text, .. } => {
            text.clone()
        }
    }
}

fn tells(chat: &client::Chat, note: &str, line: &str) {
    chat.act.does(&wire::Done {
        note: note.into(),
        lines: vec![line.to_owned()],
        ..wire::Done::default()
    });
}

/// What a chat of a new holder says first, whether it came before the app did or after.
fn first(chat: &client::Chat) -> Entry {
    chat.before.first().cloned().or_else(|| says(chat)).expect("it is up")
}

fn child_of(entry: &Entry) -> u32 {
    let line: serde_json::Value = serde_json::from_str(&text(entry)).unwrap();
    line["child"].as_u64().unwrap() as u32
}

fn runs(pid: u32) -> bool {
    // In a container nobody may take in what ended and has no parent left: it stays as a dead entry.
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        && stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z'))
    {
        return false;
    }
    trunkr_askpass::peer::root(pid).is_some()
}

fn ends(pid: u32) -> bool {
    let until = Instant::now() + WAIT;
    while runs(pid) && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
    !runs(pid)
}

#[test]
fn a_chats_agent_works_on_without_an_app_and_the_next_one_hears_all_of_it() {
    let holder = talking();
    let one = holder.chat();
    assert_eq!((one.began.chat.as_str(), one.began.whole), ("{\"v\":1}", true));
    first(&one);
    tells(&one, "asked", "one");
    assert_eq!(says(&one).map(|e| text(&e)).as_deref(), Some("{\"got\":\"one\"}"));
    // The app goes in the middle of it.
    tells(&one, "asked again", "later two");
    drop(one);
    thread::sleep(Duration::from_millis(900));
    let next = holder.chat();
    let before: Vec<String> = next.before.iter().skip(1).map(text).collect();
    assert_eq!(before, ["asked", "{\"got\":\"one\"}", "asked again", "{\"later\":\"two\"}"]);
    let numbers: Vec<u64> = next
        .before
        .iter()
        .filter_map(|e| match e {
            Entry::Line { n, at, .. } if *at > 0 => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    tells(&next, "on", "three");
    let Some(Entry::Line { n: 4, text, .. }) = says(&next) else { panic!("the fourth line") };
    assert_eq!(text, "{\"got\":\"three\"}");
}

#[test]
fn a_message_longer_than_a_frame_arrives_whole() {
    let holder = talking();
    let one = holder.chat();
    first(&one);
    tells(&one, "big", &"x".repeat(5 << 20));
    assert_eq!(says(&one).map(|e| text(&e)), Some(format!("{{\"got\":{}}}", 5 << 20)));
}

#[test]
fn an_agent_that_ended_alone_says_so_once_and_its_holder_goes() {
    let mut holder = talking();
    let one = holder.chat();
    first(&one);
    tells(&one, "", "bye");
    drop(one);
    thread::sleep(Duration::from_millis(600));
    assert!(holder.child.try_wait().unwrap().is_none(), "it waits for an app");
    let next = holder.chat();
    let Some(Entry::Ended { why, .. }) = next.before.last() else { panic!("no end") };
    assert!(why.contains("code 3"), "{why}");
    drop(next);
    let until = Instant::now() + WAIT;
    while holder.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the holder stays");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_agent_ends_with_its_holder_and_so_does_what_it_started() {
    // Told to.
    let holder = talking();
    let one = holder.chat();
    let child = child_of(&first(&one));
    assert!(runs(one.pid) && runs(child));
    one.act.kill();
    assert!(ends(one.pid) && ends(child), "told to end");
    // Ended from outside, as the app does it.
    let mut holder = talking();
    let one = holder.chat();
    let child = child_of(&first(&one));
    launch::end_chat(holder.child.id());
    let _ = holder.child.wait();
    assert!(ends(one.pid) && ends(child), "the holder was ended");
}

/// A command the agent runs through Git's shell leaves every job, and what it opens for the user
/// stays in the agent's: the first ends with the chat, the second does not.
#[cfg(windows)]
#[test]
fn a_chats_end_reaches_a_shells_command_and_leaves_what_was_opened_for_the_user() {
    let bash = Path::new(r"C:\Program Files\Git\bin\bash.exe");
    if !bash.is_file() {
        return;
    }
    let script = "const { spawn, execFileSync } = require('child_process');\n\
        const stays = 'setInterval(() => {}, 1000)';\n\
        const node = process.execPath.replaceAll('\\\\', '/');\n\
        const inner = `console.log(process.pid); ${stays}`;\n\
        const run = spawn(process.argv[1], ['-c', `'${node}' -e '${inner}'; true`]);\n\
        const open = `(Start-Process -WindowStyle Hidden -PassThru '${node}' '-e \"${stays}\"').Id`;\n\
        const opened = Number(execFileSync('powershell.exe', ['-NoProfile', '-Command', open]));\n\
        run.stdout.once('data', (d) => console.log(JSON.stringify({ ran: Number(d), opened })));";
    let holder = Holder::start_as(
        node(),
        &["-e", script, &bash.to_string_lossy()],
        None,
        Some("{\"v\":1}".into()),
    );
    let one = holder.chat();
    let line: serde_json::Value = serde_json::from_str(&text(&first(&one))).unwrap();
    let pid = |of: &str| line[of].as_u64().unwrap() as u32;
    let (ran, opened) = (pid("ran"), pid("opened"));
    assert!(runs(ran) && runs(opened));
    launch::end_chat(holder.child.id());
    let ended = (ends(one.pid), ends(ran));
    let stays = runs(opened);
    launch::end_holder(opened);
    assert_eq!((ended, stays), ((true, true), true));
}

#[test]
fn a_terminals_app_gets_no_chat_and_a_chats_no_terminal() {
    let holder = talking();
    assert!(client::attach(&holder.address, holder.child.id(), &holder.token).is_err());
    let holder = Holder::start(shell(), &[]);
    assert!(client::attach_chat(&holder.address, holder.child.id(), &holder.token).is_err());
}
