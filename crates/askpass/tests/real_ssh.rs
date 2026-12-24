//! The whole path end to end (Electron's `ssh-askpass.test.ts`): this platform's REAL ssh in a REAL
//! pty (ConPTY on Windows) against a real sshd, with the helper and the broker exactly as the app
//! runs them. The broker's lease env goes into the spawn, ssh does the rest, and the test types
//! into the pane only what a user would.
//!
//! `#[ignore]`d: it needs Docker and the sshd image (`lscr.io/linuxserver/openssh-server`, pinned below):
//! `cargo test -p manifold_askpass --test real_ssh -- --ignored`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use manifold_askpass::service::{Askpass, SpawnLease, probe_ssh_version};
use manifold_core::ssh_config::PathEnv;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use zeroize::Zeroizing;

// Pinned by digest (#1004): CI pulls it, so a new push to the tag cannot change what runs there.
const IMAGE: &str = "lscr.io/linuxserver/openssh-server@sha256:ae9a29b4d2cc60991396f770ada9b63bff70dbbdc270975db8abf0d319109dcf";
const USER: &str = "tester";
const PASSWORD: &str = "correct-horse-battery";

/// A throwaway sshd: password login for `tester`, on a free port of 127.0.0.1.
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

fn sshd() -> Sshd {
    let password = format!("USER_PASSWORD={PASSWORD}");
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
        "PASSWORD_ACCESS=true",
        "-e",
        &user,
        "-e",
        &password,
        IMAGE,
    ]);
    let port = docker(&["port", &id, "2222/tcp"]);
    let port = port.lines().next().and_then(|l| l.rsplit(':').next()).unwrap().parse().unwrap();
    let server = Sshd { id, port };
    // Ready once it speaks SSH and the account exists (the image sets it up after sshd starts).
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        assert!(Instant::now() < deadline, "sshd did not come up");
        let banner = TcpStream::connect(("127.0.0.1", server.port)).ok().and_then(|mut s| {
            s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
            let mut buf = [0u8; 8];
            s.read_exact(&mut buf).ok()?;
            Some(buf.starts_with(b"SSH-"))
        });
        if banner == Some(true) {
            thread::sleep(Duration::from_secs(3));
            return server;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn ssh_exe() -> PathBuf {
    if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        Path::new(&root).join(r"System32\OpenSSH\ssh.exe")
    } else {
        PathBuf::from("/usr/bin/ssh")
    }
}

fn path_env() -> PathEnv {
    PathEnv {
        windows: cfg!(windows),
        home: std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default(),
        program_data: std::env::var("ProgramData").ok(),
        username: std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok(),
    }
}

/// The pane's arguments: no user config, an empty known_hosts (so the host-key question comes),
/// password login only.
fn args(port: u16, known_hosts: &Path) -> Vec<String> {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    [
        "-F",
        null,
        "-p",
        &port.to_string(),
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        &format!("UserKnownHostsFile={}", known_hosts.display()),
        "-o",
        &format!("GlobalKnownHostsFile={null}"),
        "-o",
        "PreferredAuthentications=password,keyboard-interactive",
        "-o",
        "PubkeyAuthentication=no",
        "-o",
        "NumberOfPasswordPrompts=2",
        &format!("{USER}@127.0.0.1"),
        "echo LOGGED-IN-$((6*7))",
    ]
    .map(String::from)
    .to_vec()
}

/// The pane text without escape sequences: ConPTY repaints with cursor moves in between.
fn plain(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    chars.by_ref().find(|c| ('@'..='~').contains(c));
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

struct Run {
    pane: String,
    ok: bool,
}

/// ssh with `env` in a fresh pty; each `(text, typed)` is typed once, in the pane, when `text` has
/// appeared (searched after the previous one's). `spawned` gets ssh's process id, as the app binds
/// a pane's lease to it.
fn run(
    env: &[(&str, String)],
    args: &[String],
    reactions: &[(&str, &str)],
    spawned: impl FnOnce(u32),
) -> Run {
    let pty = native_pty_system()
        .openpty(PtySize { rows: 40, cols: 200, pixel_width: 0, pixel_height: 0 })
        .unwrap();
    let mut cmd = CommandBuilder::new(ssh_exe());
    cmd.args(args);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = pty.slave.spawn_command(cmd).unwrap();
    spawned(child.process_id().expect("ssh's process id"));
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader().unwrap();
    let mut writer = pty.master.take_writer().unwrap();
    let raw = Arc::new(Mutex::new(String::new()));
    let sink = raw.clone();
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            sink.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut next, mut from, mut answered) = (0, 0, 0);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            break None;
        }
        // ConPTY asks for the cursor position and waits for the answer, as the app's pty answers.
        let asked = raw.lock().unwrap().matches("\u{1b}[6n").count();
        for _ in answered..asked {
            writer.write_all(b"\x1b[1;1R").unwrap();
        }
        answered = asked;
        let pane = plain(&raw.lock().unwrap());
        if let Some((text, typed)) = reactions.get(next)
            && let Some(at) = pane[from.min(pane.len())..].find(text)
        {
            from += at + text.len();
            thread::sleep(Duration::from_millis(200));
            writer.write_all(format!("{typed}\r").as_bytes()).unwrap();
            next += 1;
        }
        thread::sleep(Duration::from_millis(50));
    };
    thread::sleep(Duration::from_millis(300));
    let pane = plain(&raw.lock().unwrap());
    // ConPTY reports ssh's own exit code; the remote command's output is the real proof.
    let ok = status.is_some_and(|s| s.success()) && pane.contains("LOGGED-IN-42");
    Run { pane, ok }
}

impl Run {
    /// The pane for a failure's message, the password masked: CI's log stays free of it (#1004).
    fn shown(&self) -> String {
        self.pane.replace(PASSWORD, "<password>")
    }
}

struct Setup {
    askpass: Askpass,
    helper: PathBuf,
    _dir: tempfile::TempDir,
}

/// Askpass as the app starts it: the real `ssh -V` probe, warmed up; the built helper for leases.
fn askpass() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_manifold-askpass"));
    let askpass =
        Askpass::start(&dir.path().join("askpass"), path_env(), Arc::new(probe_ssh_version));
    assert_eq!(askpass.wait_warm(&ssh_exe(), Duration::from_secs(10)), Some(true), "ssh -V");
    Setup { askpass, helper, _dir: dir }
}

/// A lease as the app makes one for a pane: its ssh arguments and the stored password (the
/// "ciphertext" here is `enc:<password>`).
fn lease(
    s: &Setup,
    args: &[String],
    stored: &'static str,
    reveals: &Arc<AtomicUsize>,
) -> SpawnLease {
    let counted = reveals.clone();
    let enc = format!("enc:{stored}");
    let decrypt = move |enc: &str| {
        counted.fetch_add(1, Ordering::SeqCst);
        enc.strip_prefix("enc:").map(|p| Zeroizing::new(p.to_owned()))
    };
    s.askpass.lease(&ssh_exe(), args, Some(&s.helper), Some(&enc), None, decrypt).expect("a lease")
}

#[test]
#[ignore = "needs Docker and the sshd image: cargo test -p manifold_askpass --test real_ssh -- --ignored"]
fn the_host_key_question_reaches_the_pane_whole_and_the_password_is_answered() {
    let server = sshd();
    let a = askpass();
    let kh = tempfile::tempdir().unwrap();
    let args = args(server.port, &kh.path().join("known_hosts"));
    let reveals = Arc::new(AtomicUsize::new(0));
    let l = lease(&a, &args, PASSWORD, &reveals);
    let bind = |pid| a.askpass.bind(&l.token, pid);
    let r = run(&l.env, &args, &[("(yes/no/[fingerprint])?", "yes")], bind);
    assert!(r.ok, "no login:\n{}", r.shown());
    // The whole multi-line question, fingerprint included: what a .cmd helper lost.
    assert!(r.pane.contains("SHA256:"), "no fingerprint in the pane:\n{}", r.shown());
    assert!(r.pane.contains("The authenticity of host"), "{}", r.shown());
    assert_eq!(reveals.load(Ordering::SeqCst), 1);
    assert!(!r.pane.contains(PASSWORD), "the password showed in the pane");
    assert!(a.askpass.broker().is_empty(), "the lease outlived its answer");
}

#[test]
#[ignore = "needs Docker and the sshd image: cargo test -p manifold_askpass --test real_ssh -- --ignored"]
fn a_wrong_stored_password_is_tried_once_and_the_next_prompt_is_the_users() {
    let server = sshd();
    let a = askpass();
    let kh = tempfile::tempdir().unwrap();
    let args = args(server.port, &kh.path().join("known_hosts"));
    let reveals = Arc::new(AtomicUsize::new(0));
    let l = lease(&a, &args, "wrong-password", &reveals);
    let password_prompt = format!("{USER}@127.0.0.1's password:");
    let reactions = [("(yes/no/[fingerprint])?", "yes"), (password_prompt.as_str(), PASSWORD)];
    let r = run(&l.env, &args, &reactions, |pid| a.askpass.bind(&l.token, pid));
    assert!(r.ok, "no login:\n{}", r.shown());
    assert_eq!(reveals.load(Ordering::SeqCst), 1, "the stored one was tried more than once");
    // Typed hidden: the relayed prompt switched echo off.
    assert!(!r.pane.contains(PASSWORD), "the typed password was echoed:\n{}", r.shown());
}

#[test]
#[ignore = "needs Docker and the sshd image: cargo test -p manifold_askpass --test real_ssh -- --ignored"]
fn control_without_a_lease_ssh_asks_in_the_pane_as_always() {
    let server = sshd();
    let kh = tempfile::tempdir().unwrap();
    let args = args(server.port, &kh.path().join("known_hosts"));
    let password_prompt = format!("{USER}@127.0.0.1's password:");
    let reactions = [("(yes/no/[fingerprint])?", "yes"), (password_prompt.as_str(), PASSWORD)];
    let r = run(&[], &args, &reactions, |_| ());
    assert!(r.ok, "the test server itself does not log in:\n{}", r.shown());
}
