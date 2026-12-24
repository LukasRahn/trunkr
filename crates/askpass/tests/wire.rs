//! The broker over its pipe (Windows) or socket (elsewhere), as the helper reaches it: Electron's
//! "over its socket" tests, which there ran on POSIX only, here on both. The limits are small so a
//! deadline is seen within the test; every bound checked is generous against a loaded machine.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use manifold_askpass::net::{Server, listen};
use manifold_askpass::{Broker, Opts, Reveal};
use manifold_core::askpass::Target;
use serde_json::json;
use zeroize::Zeroizing;

const PW: &str = "alice@h.example's password: ";

fn target() -> Target {
    Target { user: "alice".into(), hosts: vec!["h.example".into()], key_files: vec![] }
}

fn secret() -> Reveal {
    Box::new(|| Some(Zeroizing::new("s3cret".into())))
}

fn opts() -> Opts {
    Opts {
        read_timeout: Duration::from_millis(300),
        target_wait: Duration::from_millis(600),
        linger: Duration::from_millis(200),
        ..Opts::default()
    }
}

struct Setup {
    broker: Arc<Broker>,
    server: Server,
    _dir: tempfile::TempDir,
}

fn start(opts: Opts) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let broker = Arc::new(Broker::new(opts));
    let server = listen(broker.clone(), &dir.path().join("askpass")).unwrap();
    Setup { broker, server, _dir: dir }
}

#[cfg(windows)]
type Client = std::fs::File;
#[cfg(unix)]
type Client = std::os::unix::net::UnixStream;

/// Waits for a free pipe instance as the helper does: the broker makes the next one right after a
/// client connected.
#[cfg(windows)]
fn connect(address: &str) -> Client {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(address) {
            Ok(pipe) => return pipe,
            // ERROR_PIPE_BUSY
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("connect: {e}"),
        }
    }
}

#[cfg(unix)]
fn connect(address: &str) -> Client {
    std::os::unix::net::UnixStream::connect(address).unwrap()
}

/// Everything the broker sends until it closes, and how long after `since` that was; `None`
/// when it is still open after `max`. Only once the client is done writing: on Windows a read
/// pending on a synchronous pipe handle holds up every write on it.
fn until_closed(client: &Client, since: Instant, max: Duration) -> Option<(String, Duration)> {
    let mut reader = client.try_clone().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut got = Vec::new();
        let _ = reader.read_to_end(&mut got);
        let _ = tx.send((String::from_utf8_lossy(&got).into_owned(), since.elapsed()));
    });
    rx.recv_timeout(max).ok()
}

/// A lease whose process is this test's: it connects itself.
fn lease(broker: &Broker, target: impl FnOnce() -> Option<Target> + Send + 'static) -> String {
    let token = broker.lease(target, secret()).unwrap();
    broker.bind(&token, std::process::id());
    token
}

fn talk(address: &str, payload: &str) -> String {
    let mut c = connect(address);
    c.write_all(payload.as_bytes()).unwrap();
    until_closed(&c, Instant::now(), Duration::from_secs(10)).expect("the broker closes").0
}

#[test]
fn one_line_in_one_json_line_out() {
    let s = start(opts());
    let token = lease(&s.broker, || Some(target()));
    let line = json!({"token": token, "prompt": PW}).to_string();
    let reply = talk(s.server.address(), &format!("{line}\n"));
    assert_eq!(reply, "{\"action\":\"answer\",\"secret\":\"s3cret\"}\n");
    assert_eq!(
        talk(s.server.address(), &format!("{line}\n")),
        "{\"action\":\"relay\",\"echo\":false}\n"
    );
}

#[test]
fn the_helpers_own_call_gets_the_reply_line() {
    let s = start(opts());
    let token = lease(&s.broker, || Some(target()));
    let line = json!({"token": token, "prompt": PW}).to_string();
    let reply = manifold_askpass::net::ask(s.server.address(), &line, Duration::from_secs(10));
    assert_eq!(reply.as_deref(), Some("{\"action\":\"answer\",\"secret\":\"s3cret\"}"));
    // A name that is no pipe (Windows) or no socket is never opened.
    assert_eq!(manifold_askpass::net::ask("C:\\nope.txt", &line, Duration::from_secs(1)), None);
}

/// A file put into `MANIFOLD_ASKPASS_SOCK` that reads like an answer is never opened: only a pipe
/// name is (Electron's helper checks the same prefix).
#[cfg(windows)]
#[test]
fn a_file_in_place_of_the_pipe_is_never_asked() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("broker");
    std::fs::write(&fake, "{\"action\":\"answer\",\"secret\":\"planted\"}\n").unwrap();
    let line = json!({"token": "a".repeat(64), "prompt": PW}).to_string();
    let reply = manifold_askpass::net::ask(fake.to_str().unwrap(), &line, Duration::from_secs(5));
    assert_eq!(reply, None);
    assert_eq!(
        std::fs::read_to_string(&fake).unwrap(),
        "{\"action\":\"answer\",\"secret\":\"planted\"}\n"
    );
}

#[test]
fn an_oversized_line_without_a_newline_is_cut_off_with_a_relay() {
    let s = start(opts());
    let mut c = connect(s.server.address());
    // All of it is read: the broker reads until it holds more than the limit.
    c.write_all(&vec![b'x'; manifold_askpass::net::MAX_LINE_BYTES + 10]).unwrap();
    let (reply, _) = until_closed(&c, Instant::now(), Duration::from_secs(10)).expect("closed");
    assert_eq!(reply, "{\"action\":\"relay\",\"echo\":false}\n");
}

#[test]
fn a_request_waiting_for_its_target_outlives_the_read_timeout_and_is_answered() {
    let s = start(opts());
    let token = lease(&s.broker, || {
        thread::sleep(Duration::from_millis(450)); // past read_timeout, inside target_wait
        Some(target())
    });
    let line = json!({"token": token, "prompt": PW}).to_string();
    assert_eq!(
        talk(s.server.address(), &format!("{line}\n")),
        "{\"action\":\"answer\",\"secret\":\"s3cret\"}\n"
    );
}

#[test]
fn a_byte_drip_does_not_extend_the_read_deadline() {
    let s = start(opts());
    let mut c = connect(s.server.address());
    let since = Instant::now();
    // A byte every 50 ms for 2 s: the first write that fails is the broker having closed.
    let refused = (0..40).find_map(|_| {
        thread::sleep(Duration::from_millis(50));
        c.write_all(b"x").and_then(|()| c.flush()).is_err().then(|| since.elapsed())
    });
    let after = refused.expect("the drip kept the connection open for 2 s");
    assert!(after >= Duration::from_millis(250), "closed before its deadline: {after:?}");
    assert!(after < Duration::from_millis(1500), "closed only after {after:?}");
}

#[test]
fn a_client_that_never_hangs_up_is_dropped_shortly_after_the_reply() {
    let s = start(opts());
    let mut c = connect(s.server.address());
    c.write_all(b"{}\n").unwrap();
    let since = Instant::now();
    let (reply, after) = until_closed(&c, since, Duration::from_secs(10)).expect("closed");
    assert_eq!(reply, "{\"action\":\"relay\",\"echo\":false}\n");
    assert!(after < Duration::from_millis(1500), "closed only after {after:?}");
}

#[test]
fn a_target_never_found_is_relayed_and_closed_within_the_wait_and_linger() {
    let s = start(opts());
    let (_keep, never) = mpsc::channel::<()>();
    let token = lease(&s.broker, move || {
        never.recv().ok();
        Some(target())
    });
    let mut c = connect(s.server.address());
    let since = Instant::now();
    c.write_all(format!("{}\n", json!({"token": token, "prompt": PW})).as_bytes()).unwrap();
    let (reply, after) = until_closed(&c, since, Duration::from_secs(10)).expect("closed");
    assert_eq!(reply, "{\"action\":\"relay\",\"echo\":false}\n");
    assert!(after >= Duration::from_millis(550), "relayed before the wait was over: {after:?}");
    assert!(after < Duration::from_millis(2500), "closed only after {after:?}");
}

#[test]
fn connections_beyond_the_limit_are_refused() {
    let s = start(Opts { max_connections: 2, read_timeout: Duration::from_secs(5), ..opts() });
    let held: Vec<Client> = (0..2).map(|_| connect(s.server.address())).collect();
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.server.connections() < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(s.server.connections(), 2);
    let third = connect(s.server.address());
    let closed = until_closed(&third, Instant::now(), Duration::from_secs(3));
    assert_eq!(
        closed.map(|(reply, _)| reply),
        Some(String::new()),
        "the third was not closed at once"
    );
    drop(held);
}

#[test]
fn a_silent_client_is_disconnected_after_the_read_timeout() {
    let s = start(opts());
    let c = connect(s.server.address());
    let since = Instant::now();
    let (reply, after) = until_closed(&c, since, Duration::from_secs(10)).expect("closed");
    assert_eq!(reply, "");
    assert!(after >= Duration::from_millis(250), "closed before its deadline: {after:?}");
    assert!(after < Duration::from_millis(1500), "closed only after {after:?}");
}

#[test]
fn a_stopped_broker_takes_no_more_connections() {
    let s = start(opts());
    let address = s.server.address().to_owned();
    drop(s.server);
    #[cfg(windows)]
    assert!(std::fs::OpenOptions::new().read(true).write(true).open(&address).is_err());
    #[cfg(unix)]
    assert!(std::os::unix::net::UnixStream::connect(&address).is_err());
}

/// A client that keeps sending after its line, faster than the broker reads: every read then
/// completes at once, and no deadline may be skipped for that. Its writes fail once the broker has
/// closed, which must come within Electron's hard deadline (read timeout + target wait + linger).
#[test]
fn a_client_flooding_after_its_line_is_still_dropped() {
    let s = start(opts());
    let mut c = connect(s.server.address());
    c.write_all(b"{}\n").unwrap();
    let since = Instant::now();
    let (tx, rx) = mpsc::channel();
    let mut flood = c.try_clone().unwrap();
    thread::spawn(move || {
        let chunk = vec![b'x'; 1 << 20];
        while flood.write_all(&chunk).is_ok() {}
        let _ = tx.send(since.elapsed());
    });
    let after = rx.recv_timeout(Duration::from_secs(5));
    drop(c);
    let after = after.expect("the flood kept the connection open for 5 s");
    assert!(after < Duration::from_secs(3), "closed only after {after:?}");
}

/// The helper opens nothing but the broker's own kind of pipe. `\\.\pipe\..\C:\x` is the file
/// `C:\x` to Win32, and `\\.\pipe\..\UNC\host\pipe\x` a pipe on another machine.
#[cfg(windows)]
#[test]
fn a_pipe_name_that_climbs_out_of_the_pipe_folder_is_never_opened() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("broker");
    let planted = "{\"action\":\"answer\",\"secret\":\"planted\"}\n";
    std::fs::write(&fake, planted).unwrap();
    let line = json!({"token": "a".repeat(64), "prompt": PW}).to_string();
    let climbing = format!(r"\\.\pipe\..\{}", fake.display());
    // The danger is real: opened as a plain path, the climbing name is the file.
    assert_eq!(std::fs::read_to_string(&climbing).ok().as_deref(), Some(planted), "{climbing}");
    for address in [
        climbing.clone(),
        format!(r"\\.\PIPE\..\{}", fake.display()),
        format!(r"\\.\pipe\manifold-askpass-{}\..\..\{}", "0".repeat(32), fake.display()),
    ] {
        let reply = manifold_askpass::net::ask(&address, &line, Duration::from_secs(5));
        assert_eq!(reply, None, "{address}");
        assert_eq!(std::fs::read_to_string(&fake).unwrap(), planted, "{address} was opened");
    }
    // Only the broker's exact name: its prefix and 32 lowercase hex digits.
    let s = start(opts());
    let token = s.broker.lease(|| Some(target()), secret()).unwrap();
    let line = json!({"token": token, "prompt": PW}).to_string();
    let upper = s.server.address().to_uppercase();
    assert_eq!(manifold_askpass::net::ask(&upper, &line, Duration::from_secs(5)), None);
    assert!(
        manifold_askpass::net::ask(s.server.address(), &line, Duration::from_secs(5)).is_some()
    );
}

/// Two brokers in one folder (two instances of the app): each has its own socket, and the one that
/// stops leaves the other's alone.
#[cfg(unix)]
#[test]
fn two_brokers_in_one_folder_keep_their_own_sockets() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("askpass");
    let first = listen(Arc::new(Broker::new(opts())), &folder).unwrap();
    let second_broker = Arc::new(Broker::new(opts()));
    let second = listen(second_broker.clone(), &folder).unwrap();
    assert_ne!(first.address(), second.address());
    drop(first);
    let token = lease(&second_broker, || Some(target()));
    let line = json!({"token": token, "prompt": PW}).to_string();
    assert_eq!(
        talk(second.address(), &format!("{line}\n")),
        "{\"action\":\"answer\",\"secret\":\"s3cret\"}\n"
    );
    let mode = std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

/// A socket a crash left behind goes at the next start; a live broker's stays.
#[cfg(unix)]
#[test]
fn a_dead_brokers_socket_is_swept_and_a_live_one_kept() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("askpass");
    let live = listen(Arc::new(Broker::new(opts())), &folder).unwrap();
    let dead = folder.join("broker-0000000000000000.sock");
    drop(std::os::unix::net::UnixListener::bind(&dead).unwrap());
    let _next = listen(Arc::new(Broker::new(opts())), &folder).unwrap();
    assert!(!dead.exists(), "the dead socket stayed");
    assert!(std::path::Path::new(live.address()).exists());
}

/// A socket whose path someone removed still lets its broker stop at once.
#[cfg(unix)]
#[test]
fn a_broker_whose_socket_is_gone_still_stops() {
    let s = start(opts());
    std::fs::remove_file(s.server.address()).unwrap();
    let (tx, rx) = mpsc::channel();
    let server = s.server;
    thread::spawn(move || {
        drop(server);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "the drop hung");
}
