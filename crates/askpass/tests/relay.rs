//! The helper in its SSH exit relay mode (`trunkr_askpass::relay`), with a fake ssh: a shell
//! that writes to stdout and stderr and exits with a code of its own. What the pane sees (the
//! relay's stdout and stderr), what the capture holds, and the exit code. Without a terminal
//! (setsid) or a visible console (CREATE_NO_WINDOW): nothing may reach the one this test runs in.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use trunkr_core::names;

use trunkr_askpass::relay::RELAY_ARG;
use trunkr_core::ssh_reconnect::{ExitReason, exit_reason_from_log};

fn relay(capture: &Path, ssh: &str, args: &[&str]) -> Output {
    relay_command(capture, ssh, args).output().unwrap()
}

fn relay_command(capture: &Path, ssh: &str, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trunkr-askpass"));
    cmd.arg(RELAY_ARG).arg(capture).arg(ssh).args(args);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: a console nobody sees, for the child too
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
    cmd
}

/// A fake ssh: `out` on stdout, ssh's auth failure on stderr, exit code 7.
fn fake_ssh() -> (&'static str, Vec<&'static str>) {
    if cfg!(windows) {
        let script = "echo out& echo u@h: Permission denied (publickey).>&2& exit /b 7";
        ("cmd.exe", vec!["/d", "/c", script])
    } else {
        let script = "printf out; echo 'u@h: Permission denied (publickey).' >&2; exit 7";
        ("sh", vec!["-c", script])
    }
}

#[test]
fn ssh_stderr_reaches_the_pane_unchanged_and_the_capture_too() {
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("c.log");
    let (ssh, args) = fake_ssh();
    let out = relay(&capture, ssh, &args);
    assert_eq!(out.status.code(), Some(7), "ssh's own exit code");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("out"), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("u@h: Permission denied (publickey)."), "{out:?}");
    let captured = std::fs::read(&capture).unwrap();
    assert_eq!(
        captured, out.stderr,
        "the capture is what the pane got, and nothing of the relay's"
    );
    let text = String::from_utf8_lossy(&captured);
    assert_eq!(exit_reason_from_log(&text), Some(ExitReason::Auth));
}

#[test]
fn an_ssh_that_does_not_start_ends_with_255_and_says_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-ssh");
    let out = relay(&dir.path().join("c.log"), missing.to_str().unwrap(), &["host"]);
    assert_eq!(out.status.code(), Some(255));
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
}

#[test]
fn a_single_argument_is_still_a_prompt() {
    // ssh runs the helper with its prompt alone: even `--ssh-relay` as the prompt is relayed as
    // one, never taken for the relay. Without a broker or a console it answers nothing.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trunkr-askpass"));
    cmd.arg(RELAY_ARG).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for var in [
        names::ASKPASS_SOCK_VAR,
        names::ASKPASS_TOKEN_VAR,
        names::FORMER_ASKPASS_SOCK_VAR,
        names::FORMER_ASKPASS_TOKEN_VAR,
        "SSH_ASKPASS_PROMPT",
    ] {
        cmd.env_remove(var);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008); // DETACHED_PROCESS: no console at all
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: as above.
        unsafe {
            cmd.pre_exec(|| {
                (libc::setsid() != -1).then_some(()).ok_or_else(std::io::Error::last_os_error)
            })
        };
    }
    let out = cmd.output().unwrap();
    // The prompt path exactly: no broker, no terminal to relay to, so nothing is answered.
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
}

#[test]
fn a_killed_relay_takes_ssh_with_it() {
    // A closed pane kills only the relay, as `Terminal`'s drop does: TerminateProcess on Windows
    // (the job ends ssh), SIGHUP off it (passed on to ssh).
    let dir = tempfile::tempdir().unwrap();
    let (ssh, args) = if cfg!(windows) {
        ("cmd.exe", vec!["/d", "/c", "echo up& ping -n 30 127.0.0.1 >NUL"])
    } else {
        ("sh", vec!["-c", "echo up; exec sleep 30"])
    };
    let mut cmd = relay_command(&dir.path().join("c.log"), ssh, &args);
    let mut child = cmd.stderr(Stdio::null()).spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.starts_with("up"), "{line:?}");
    // ssh runs; the relay has its pid a moment after the spawn.
    std::thread::sleep(Duration::from_millis(300));
    #[cfg(windows)]
    child.kill().unwrap();
    // SAFETY: a signal to the relay this test started.
    #[cfg(unix)]
    unsafe {
        libc::kill(child.id() as i32, libc::SIGHUP)
    };
    let _ = child.wait();
    // ssh holds the relay's stdout while it lives: the pipe ends long before its 30 s.
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        let _ = done.send(());
    });
    assert!(ended.recv_timeout(Duration::from_secs(10)).is_ok(), "ssh outlived the relay");
}
