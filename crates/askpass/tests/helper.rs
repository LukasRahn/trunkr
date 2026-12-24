//! The helper binary as ssh runs it, against a broker of the test's own: what lands on stdout (the
//! one thing ssh reads) and the exit code. It runs WITHOUT a console or controlling terminal
//! (DETACHED_PROCESS, setsid): a relay must never reach the terminal this test runs in. The relay
//! into a real pane is `real_ssh.rs`.

use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use trunkr_core::names;

use trunkr_askpass::net::listen;
use trunkr_askpass::{Broker, Opts};
use trunkr_core::askpass::Target;
use zeroize::Zeroizing;

const PW: &str = "alice@h.example's password: ";

fn helper(prompt: &str, env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trunkr-askpass"));
    cmd.arg(prompt).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for var in [
        names::ASKPASS_SOCK_VAR,
        names::ASKPASS_TOKEN_VAR,
        names::FORMER_ASKPASS_SOCK_VAR,
        names::FORMER_ASKPASS_TOKEN_VAR,
        "SSH_ASKPASS_PROMPT",
    ] {
        cmd.env_remove(var);
    }
    cmd.envs(env.iter().copied());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008); // DETACHED_PROCESS: no console at all
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe; it only drops the controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                (libc::setsid() != -1).then_some(()).ok_or_else(std::io::Error::last_os_error)
            })
        };
    }
    cmd.output().unwrap()
}

/// A process this test started, which ends by itself after 30 s at the latest.
fn sleeper() -> std::process::Child {
    let mut cmd = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
    cmd.args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] });
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

#[test]
fn the_answer_is_the_one_line_on_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let broker = Arc::new(Broker::new(Opts::default()));
    let server = listen(broker.clone(), &dir.path().join("askpass")).unwrap();
    let target =
        Target { user: "alice".into(), hosts: vec!["h.example".into()], key_files: vec![] };
    let token = broker
        .lease(move || Some(target), Box::new(|| Some(Zeroizing::new("s3 cr\"et".into()))))
        .unwrap();
    let env = [(names::ASKPASS_SOCK_VAR, server.address()), (names::ASKPASS_TOKEN_VAR, &token)];
    // A process the lease is not bound to (#503): the helper, with the right token, is no child
    // of it. It gets the relay, and the lease stays for its own process.
    let mut other = sleeper();
    broker.bind(&token, other.id());
    let stranger = helper(PW, &env);
    let _ = other.kill();
    let _ = other.wait();
    assert!(stranger.stdout.is_empty(), "answered a process the lease is not bound to");
    assert!(!stranger.status.success());
    // Bound to this test's process: the helper it starts gets the answer.
    broker.bind(&token, std::process::id());
    let out = helper(PW, &env);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "s3 cr\"et\n");
    assert!(out.status.success());
    assert!(out.stderr.is_empty(), "the helper wrote to stderr");
    // Spent: the same prompt again is a relay, which without a terminal fails, printing nothing.
    let again = helper(PW, &env);
    assert!(again.stdout.is_empty() && !again.status.success());
}

/// The former names' lease is read where today's names are not set.
#[test]
fn a_lease_under_the_former_names_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let broker = Arc::new(Broker::new(Opts::default()));
    let server = listen(broker.clone(), &dir.path().join("askpass")).unwrap();
    let target =
        Target { user: "alice".into(), hosts: vec!["h.example".into()], key_files: vec![] };
    let secret = Box::new(|| Some(Zeroizing::new("s3cret".into())));
    let token = broker.lease(move || Some(target), secret).unwrap();
    broker.bind(&token, std::process::id());
    let (sock, key) = (names::FORMER_ASKPASS_SOCK_VAR, names::FORMER_ASKPASS_TOKEN_VAR);
    let out = helper(PW, &[(sock, server.address()), (key, &token)]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "s3cret\n");
}

#[test]
fn without_a_broker_or_a_terminal_nothing_is_answered() {
    // No broker to ask: the helper's own rule relays, and with no terminal that fails closed.
    let gone = format!(r"\\.\pipe\{}none", names::ASKPASS_PIPE);
    for env in
        [vec![], vec![(names::ASKPASS_SOCK_VAR, gone.as_str()), (names::ASKPASS_TOKEN_VAR, "x")]]
    {
        let out = helper(PW, &env);
        assert!(out.stdout.is_empty(), "{env:?}: printed {:?}", out.stdout);
        assert!(!out.status.success());
    }
}
