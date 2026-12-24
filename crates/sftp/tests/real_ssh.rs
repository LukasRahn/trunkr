//! The system's real ssh against a real sshd, as the app opens a host: `ssh … -s <host> sftp` with
//! [`SFTP_OPTIONS`], a throwaway key and a throwaway `known_hosts` (never the user's own). That the
//! host key check is ssh's and stays on: an unknown host under `StrictHostKeyChecking=yes` and a
//! CHANGED key are both refused, in ssh's own words.
//!
//! `#[ignore]`d: it needs Docker and the sshd image (`lscr.io/linuxserver/openssh-server`, pinned below):
//! `cargo test -p manifold_sftp --test real_ssh -- --ignored`.

use std::io::Read;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use manifold_sftp::connect::{SFTP_OPTIONS, start};
use manifold_sftp::engine::{Ask, ConflictAction, Endpoint, Engine, State};
use manifold_sftp::{ErrorKind, Fs, LocalFs, RemoteFs};

// Pinned by digest (#1004): CI pulls it, so a new push to the tag cannot change what runs there.
const IMAGE: &str = "lscr.io/linuxserver/openssh-server@sha256:ae9a29b4d2cc60991396f770ada9b63bff70dbbdc270975db8abf0d319109dcf";
const USER: &str = "tester";

struct Sshd {
    id: String,
    port: u16,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.id]).output();
    }
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A throwaway sshd that takes `public_key` for `tester`, on a free port of 127.0.0.1.
fn sshd(public_key: &str) -> Sshd {
    let key = format!("PUBLIC_KEY={public_key}");
    let user = format!("USER_NAME={USER}");
    let id = docker(&[
        "run",
        "-d",
        "--rm",
        "-p",
        "127.0.0.1::2222",
        "-e",
        "PUID=1000",
        "-e",
        "PGID=1000",
        "-e",
        &user,
        "-e",
        &key,
        IMAGE,
    ]);
    let port = docker(&["port", &id, "2222/tcp"]);
    let port = port.lines().next().and_then(|l| l.rsplit(':').next()).unwrap().parse().unwrap();
    let server = Sshd { id, port };
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        assert!(Instant::now() < deadline, "sshd did not come up");
        let banner = TcpStream::connect(("127.0.0.1", server.port)).ok().and_then(|mut s| {
            s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).ok()?;
            Some(&buf == b"SSH-")
        });
        if banner == Some(true) {
            thread::sleep(Duration::from_secs(3));
            return server;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn ssh() -> PathBuf {
    let windows = PathBuf::from(r"C:\Windows\System32\OpenSSH\ssh.exe");
    if cfg!(windows) && windows.is_file() { windows } else { PathBuf::from("ssh") }
}

fn keygen(dir: &Path) -> (PathBuf, String) {
    let key = dir.join("id_ed25519");
    let program =
        if cfg!(windows) { r"C:\Windows\System32\OpenSSH\ssh-keygen.exe" } else { "ssh-keygen" };
    let out = Command::new(program)
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output()
        .expect("ssh-keygen runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    (key, public.trim().to_string())
}

/// The app's argv for a host, with this test's key and `known_hosts` and `strict` as the user's
/// own setting would be.
fn args(server: &Sshd, key: &Path, known: &Path, strict: &str) -> Vec<String> {
    let mut args: Vec<String> = SFTP_OPTIONS.iter().map(|a| a.to_string()).collect();
    let opt = |s: String| ["-o".to_string(), s];
    args.extend(opt(format!("UserKnownHostsFile={}", known.display())));
    args.extend(opt(format!("StrictHostKeyChecking={strict}")));
    args.extend(opt("BatchMode=yes".into()));
    args.extend(opt("IdentitiesOnly=yes".into()));
    args.extend(["-i".into(), key.display().to_string(), "-p".into(), server.port.to_string()]);
    args.extend(["-s".into(), format!("{USER}@127.0.0.1"), "sftp".into()]);
    args
}

#[test]
#[ignore = "needs Docker and the openssh-server image"]
fn a_host_opens_over_the_system_ssh_and_its_host_key_check_stays_on() {
    let dir = tempfile::tempdir().unwrap();
    let (key, public) = keygen(dir.path());
    let server = sshd(&public);
    let known = dir.path().join("known_hosts");

    // An unknown host the user's setting does not take on trust: refused, in ssh's words.
    let refused = start(&ssh(), &args(&server, &key, &known, "yes"), &[]).err().unwrap();
    assert_eq!(refused.kind, ErrorKind::Disconnected);
    assert!(refused.message.contains("Host key verification failed"), "{}", refused.message);

    // Taken on first use, as `accept-new` says: the session runs, transfers go both ways.
    let session = start(&ssh(), &args(&server, &key, &known, "accept-new"), &[]).unwrap();
    let host = RemoteFs::new(session.clone());
    let home = host.home().unwrap();
    assert!(home.starts_with('/'));
    let local_dir = tempfile::tempdir().unwrap();
    let file = local_dir.path().join("hello.txt");
    std::fs::write(&file, "over ssh").unwrap();
    let ask: Ask = Arc::new(|_| (ConflictAction::Cancel, false));
    let engine = Engine::default();
    let up = Endpoint { fs: Arc::new(host.clone()), label: "host".into(), id: "c1".into() };
    let me =
        Endpoint { fs: Arc::new(LocalFs::default()), label: "Local".into(), id: "local".into() };
    let id = engine.start(
        me.clone(),
        vec![file.display().to_string()],
        up.clone(),
        home.clone(),
        ask.clone(),
    );
    assert_eq!(engine.wait(id).unwrap().state, State::Done);
    let back = tempfile::tempdir().unwrap();
    let id = engine.start(
        up,
        vec![format!("{home}/hello.txt")],
        me,
        back.path().display().to_string(),
        ask,
    );
    assert_eq!(engine.wait(id).unwrap().state, State::Done);
    assert_eq!(std::fs::read_to_string(back.path().join("hello.txt")).unwrap(), "over ssh");
    session.disconnect();

    // The key changed (another server answers on that address): refused, whatever is set.
    let recorded = std::fs::read_to_string(&known).unwrap();
    let (_, other) = keygen(&dir.path().join("other").tap_mkdir());
    let host_field = recorded.split_whitespace().next().unwrap();
    let lie = format!(
        "{host_field} {}\n",
        other.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
    );
    std::fs::write(&known, lie).unwrap();
    let changed = start(&ssh(), &args(&server, &key, &known, "accept-new"), &[]).err().unwrap();
    assert!(changed.message.contains("Host key verification failed"), "{}", changed.message);
}

trait TapMkdir {
    fn tap_mkdir(self) -> Self;
}

impl TapMkdir for PathBuf {
    fn tap_mkdir(self) -> Self {
        std::fs::create_dir_all(&self).unwrap();
        self
    }
}

/// One connection's worth of this device's own `sshd` (debug mode serves exactly one, as the
/// user who starts it, no admin needed): a throwaway host key, `authorized_keys` and config.
#[cfg(windows)]
struct LocalSshd {
    dir: PathBuf,
    port: u16,
}

#[cfg(windows)]
impl LocalSshd {
    fn new(dir: &Path, client_public: &str) -> LocalSshd {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let host = dir.join("host_key");
        let keygen = r"C:\Windows\System32\OpenSSH\ssh-keygen.exe";
        let out = Command::new(keygen)
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&host)
            .output()
            .unwrap();
        assert!(out.status.success());
        std::fs::write(dir.join("authorized_keys"), format!("{client_public}\n")).unwrap();
        let config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
             PasswordAuthentication no\nStrictModes no\nPidFile {}\nSubsystem sftp sftp-server.exe\n",
            host.display(),
            dir.join("authorized_keys").display(),
            dir.join("sshd.pid").display(),
        );
        std::fs::write(dir.join("sshd_config"), config).unwrap();
        LocalSshd { dir: dir.to_path_buf(), port }
    }

    /// Starts sshd for the next connection and waits until it says it listens (on stderr: its
    /// log file it keeps locked).
    fn serve_one(&self) -> Served {
        use std::io::BufRead;
        let mut child = Command::new(r"C:\Windows\System32\OpenSSH\sshd.exe")
            .args(["-d", "-f"])
            .arg(self.dir.join("sshd_config"))
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            // Read to the end, so sshd never blocks on a full pipe.
            for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.contains("Server listening") {
                    let _ = tx.send(());
                }
            }
        });
        rx.recv_timeout(Duration::from_secs(15)).expect("sshd did not come up");
        Served(child)
    }
}

/// One sshd run: killed and reaped when it goes, a failed assert included.
#[cfg(windows)]
struct Served(std::process::Child);

#[cfg(windows)]
impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
#[test]
#[ignore = "starts this device's own sshd on a free port"]
fn a_host_opens_over_the_system_ssh_against_this_devices_sshd() {
    let dir = tempfile::tempdir().unwrap();
    let (key, public) = keygen(dir.path());
    let sshd = LocalSshd::new(dir.path(), &public);
    let server = Sshd { id: String::new(), port: sshd.port };
    let user = std::env::var("USERNAME").unwrap();
    let known = dir.path().join("known_hosts");
    let args = |strict: &str| -> Vec<String> {
        let mut a = args(&server, &key, &known, strict);
        let at = a.len() - 2;
        a[at] = format!("{user}@127.0.0.1");
        a
    };

    let run = sshd.serve_one();
    let refused = start(&ssh(), &args("yes"), &[]).err().unwrap();
    assert!(refused.message.contains("Host key verification failed"), "{}", refused.message);
    drop(run);

    let run = sshd.serve_one();
    let session = start(&ssh(), &args("accept-new"), &[]).unwrap();
    let home = session.realpath(".").unwrap();
    let host = RemoteFs::with_home(session.clone(), &home);
    assert!(manifold_sftp::fs::windows_home(&home), "{home}");
    let up = tempfile::tempdir().unwrap();
    let up_remote = format!("/{}", up.path().display().to_string().replace('\\', "/"));
    let local_dir = tempfile::tempdir().unwrap();
    let file = local_dir.path().join("hello.txt");
    std::fs::write(&file, "over ssh").unwrap();
    let ask: Ask = Arc::new(|_| (ConflictAction::Cancel, false));
    let engine = Engine::default();
    let to = Endpoint { fs: Arc::new(host), label: "host".into(), id: "c1".into() };
    let me =
        Endpoint { fs: Arc::new(LocalFs::default()), label: "Local".into(), id: "local".into() };
    let id = engine.start(
        me.clone(),
        vec![file.display().to_string()],
        to.clone(),
        up_remote.clone(),
        ask.clone(),
    );
    assert_eq!(engine.wait(id).unwrap().state, State::Done);
    assert_eq!(std::fs::read_to_string(up.path().join("hello.txt")).unwrap(), "over ssh");
    let back = tempfile::tempdir().unwrap();
    let id = engine.start(
        to,
        vec![format!("{up_remote}/hello.txt")],
        me,
        back.path().display().to_string(),
        ask,
    );
    assert_eq!(engine.wait(id).unwrap().state, State::Done);
    assert_eq!(std::fs::read_to_string(back.path().join("hello.txt")).unwrap(), "over ssh");
    session.disconnect();
    drop(run);

    // Another key on that address: refused, whatever is set.
    let recorded = std::fs::read_to_string(&known).unwrap();
    let other_dir = dir.path().join("other");
    std::fs::create_dir_all(&other_dir).unwrap();
    let (_, other) = keygen(&other_dir);
    let host_field = recorded.split_whitespace().next().unwrap();
    let pair: Vec<&str> = other.split_whitespace().take(2).collect();
    std::fs::write(&known, format!("{host_field} {}\n", pair.join(" "))).unwrap();
    let run = sshd.serve_one();
    let changed = start(&ssh(), &args("accept-new"), &[]).err().unwrap();
    assert!(changed.message.contains("Host key verification failed"), "{}", changed.message);
    drop(run);
}

/// What came of one ssh as the login test runs it: closed stdin, ended at `limit`.
fn run_for(program: &Path, args: &[String], limit: Duration) -> manifold_core::agent_tools::SshRan {
    use std::process::Stdio;
    let mut child = Command::new(program)
        .args(args)
        // As the app's run without a lease: no askpass, no display, ssh asks nobody.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("SSH_ASKPASS")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ssh runs");
    let read = |mut pipe: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            text
        })
    };
    let out = read(Box::new(child.stdout.take().unwrap()));
    let err = read(Box::new(child.stderr.take().unwrap()));
    let deadline = Instant::now() + limit;
    let (code, timed_out) = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break (status.code(), false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        thread::sleep(Duration::from_millis(50));
    };
    manifold_core::agent_tools::SshRan {
        code,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
        timed_out,
        asked: false,
    }
}

/// Settings' Test and the agents' `test_ssh_profile` (#706), as the app builds them
/// (`ssh_run_argv` with `exit 0`, `BatchMode` without a stored password, the 15 s limit), against
/// a real sshd (#1004). Only the `known_hosts` files are this test's own, put in front, where ssh
/// keeps the first value it reads.
fn login_test(
    profile: &serde_json::Value,
    known: &Path,
) -> (Result<(), String>, manifold_core::agent_tools::SshRan, Duration) {
    use manifold_core::agent_tools::{SSH_TEST_COMMAND, SSH_TEST_SECS, ssh_run_argv};
    let built = ssh_run_argv(profile, SSH_TEST_COMMAND, &|f| Path::new(f).exists()).unwrap();
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut args: Vec<String> = vec![
        "-F".into(),
        null.into(),
        "-o".into(),
        format!("UserKnownHostsFile={}", known.display()),
        "-o".into(),
        format!("GlobalKnownHostsFile={null}"),
    ];
    args.extend(manifold_core::port_forward::no_questions(built));
    let started = Instant::now();
    let ran = run_for(&ssh(), &args, Duration::from_secs(SSH_TEST_SECS));
    let result = manifold_core::agent_tools::ssh_test_result(&ran);
    (result, ran, started.elapsed())
}

#[test]
#[ignore = "needs Docker and the openssh-server image"]
fn the_login_test_connects_and_names_an_unknown_or_changed_host_key() {
    use manifold_core::agent_tools::host_key_unknown;
    use manifold_core::ssh_tmux::{HOST_KEY_CHANGED, HOST_KEY_HINT};
    let dir = tempfile::tempdir().unwrap();
    let (key, public) = keygen(dir.path());
    let server = sshd(&public);
    let known = dir.path().join("known_hosts");
    std::fs::write(&known, "").unwrap();
    let profile = serde_json::json!({
        "id": "p1", "name": "box", "host": "127.0.0.1", "user": USER,
        "port": server.port, "identityFile": key.display().to_string(),
    });

    // Never logged in from here: "Unknown host key", which the form offers to open in a pane.
    let (result, ran, _) = login_test(&profile, &known);
    assert_eq!(result, Err(HOST_KEY_HINT.to_owned()), "{}", ran.stderr);
    assert!(host_key_unknown(&ran));

    // The key accepted (as a pane does once the user said yes): connected.
    let keyscan =
        if cfg!(windows) { r"C:\Windows\System32\OpenSSH\ssh-keyscan.exe" } else { "ssh-keyscan" };
    let scanned = Command::new(keyscan)
        .args(["-t", "ed25519", "-p", &server.port.to_string(), "127.0.0.1"])
        .output()
        .expect("ssh-keyscan runs");
    // Only the key's line: some ssh-keyscan builds print a `# host SSH-2.0-…` comment first.
    let out = String::from_utf8_lossy(&scanned.stdout).to_string();
    let line = out.lines().find(|l| !l.starts_with('#') && l.contains(" ssh-ed25519 "));
    let line = format!("{}\n", line.unwrap_or_else(|| panic!("no ed25519 key: {out}")));
    std::fs::write(&known, &line).unwrap();
    let (result, ran, _) = login_test(&profile, &known);
    assert_eq!(result, Ok(()), "{}", ran.stderr);

    // Another server answers on that address now: "Host key changed", never offered for a pane.
    let (_, other) = keygen(&dir.path().join("other").tap_mkdir());
    let host_field = line.split_whitespace().next().unwrap();
    let lie: Vec<&str> = other.split_whitespace().take(2).collect();
    std::fs::write(&known, format!("{host_field} {}\n", lie.join(" "))).unwrap();
    let (result, ran, _) = login_test(&profile, &known);
    assert_eq!(result, Err(HOST_KEY_CHANGED.to_owned()), "{}", ran.stderr);
    assert!(!host_key_unknown(&ran));

    // The wrong user: one line, ssh's refusal, not connected.
    let mut stranger = profile.clone();
    stranger["user"] = "nobody-here".into();
    std::fs::write(&known, &line).unwrap();
    let (result, ran, _) = login_test(&stranger, &known);
    let why = result.unwrap_err();
    assert!(why.contains("Permission denied") && !why.contains('\n'), "{why} / {}", ran.stderr);
}

#[test]
#[ignore = "needs a network that drops packets to TEST-NET-1 (a CI runner)"]
fn the_login_test_of_an_address_that_never_answers_ends_within_its_limit() {
    use manifold_core::agent_tools::SSH_TEST_SECS;
    let dir = tempfile::tempdir().unwrap();
    let known = dir.path().join("known_hosts");
    std::fs::write(&known, "").unwrap();
    // 192.0.2.1 is TEST-NET-1 (RFC 5737): no host ever answers there.
    let profile =
        serde_json::json!({"id": "p1", "name": "dead", "host": "192.0.2.1", "user": USER});
    let (result, ran, took) = login_test(&profile, &known);
    let why = result.unwrap_err();
    assert!(took < Duration::from_secs(SSH_TEST_SECS + 2), "took {took:?}");
    assert!(!why.contains('\n'), "{why}");
    // A network without a route refuses at once instead; one that drops the packets times out,
    // as GitHub's runner does (real-ssh.yml).
    if took >= Duration::from_secs(5) || std::env::var_os("GITHUB_ACTIONS").is_some() {
        assert!(why.contains("timed out"), "{why} / {}", ran.stderr);
    }
}
