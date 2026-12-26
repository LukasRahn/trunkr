//! The helper as Claude Code runs it at an event: the process around the hook's rules, which have
//! their own tests (`trunkr_pulse::hook`). It ends with 0 and says nothing on stderr, whatever comes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use trunkr_askpass::pulse::runs;
use trunkr_core::names;
use trunkr_pulse::hook::SILENT;
use trunkr_pulse::hooks::{self, Program, hook_path};

const HELPER: &str = env!("CARGO_BIN_EXE_trunkr-askpass");

/// `program` at an event of a Claude Code whose folder is `claude`, in a pane.
fn start(program: impl AsRef<Path>, args: &[&str], claude: &Path, vars: &[(&str, &str)]) -> Child {
    let mut cmd = Command::new(program.as_ref());
    let foreign = |name: &str| name.starts_with("TRUNKR") || name.starts_with(names::OLD_PANE_VAR);
    for (name, _) in std::env::vars().filter(|(name, _)| foreign(name)) {
        cmd.env_remove(name);
    }
    cmd.args(args).env_remove("ANTHROPIC_API_KEY").env("CLAUDE_CONFIG_DIR", claude);
    cmd.env(names::PANE_ID_VAR, "1").envs(vars.iter().copied());
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

/// What it says to `payload`.
fn said(mut hook: Child, payload: &str) -> String {
    let _ = hook.stdin.take().unwrap().write_all(payload.as_bytes());
    let out = hook.wait_with_output().unwrap();
    assert_eq!((out.status.code(), out.stderr.len()), (Some(0), 0));
    String::from_utf8(out.stdout).unwrap()
}

/// The hook in place in `claude`, as the app puts it there.
fn place(claude: &Path) -> PathBuf {
    let program = Program { helper: Path::new(HELPER), runs: &runs };
    hooks::refresh(claude, &[], &program).unwrap();
    hook_path(claude)
}

#[test]
fn an_event_gets_one_object_whatever_its_payload() {
    let dir = tempfile::tempdir().unwrap();
    let pre = |payload: &str| said(start(HELPER, &["--pulse", "pre"], dir.path(), &[]), payload);
    let bash = pre(r#"{"session_id":"s","tool_name":"Bash","tool_input":{"command":"ls ä"}}"#);
    let line = r#"{\"k\":\"shell\",\"label\":\"Shell\",\"detail\":\"ls ä\",\"sid\":\"s\"}"#;
    let head = r#"{"suppressOutput":true,"terminalSequence":"\u001b]777;trunkr;"#;
    assert_eq!(bash, format!(r#"{head}{line}\u0007"}}"#));
    for broken in ["", "{", "\u{feff}{}", "[1]"] {
        assert!(pre(broken).contains("Working"), "{broken}");
    }
    let nested = format!("{}{}", "[".repeat(200_000), "]".repeat(200_000));
    let nested = format!(r#"{{"tool_name":"Read","tool_input":{nested}}}"#);
    assert!(pre(&nested).contains("Reading"));
    let args = ["--pulse", "pre"];
    let outside = start(HELPER, &args, dir.path(), &[(names::PANE_ID_VAR, "")]);
    assert_eq!(said(outside, "{}"), SILENT);
}

/// The copy in Claude Code's folder is nothing but the hook: an older Claude Code calls it without
/// arguments, where the helper would ask a user for a password.
#[test]
fn the_copy_is_the_hook_without_its_arguments_too() {
    let dir = tempfile::tempdir().unwrap();
    let copy = place(dir.path());
    let stop = r#"{"hook_event_name":"Stop"}"#;
    assert!(said(start(&copy, &[], dir.path(), &[]), stop).contains("Done"));
    assert!(said(start(&copy, &["--mcp", "stdio"], dir.path(), &[]), stop).contains("Done"));
    assert_eq!(said(start(&copy, &[], dir.path(), &[]), ""), SILENT);
}

/// Whatever the Claude folder is called, the command in settings.json starts the hook in the shells
/// Claude Code may give it to.
#[test]
fn a_shell_finds_the_program_in_any_folder() {
    let dir = tempfile::tempdir().unwrap();
    let bash = r"C:\Program Files\Git\bin\bash.exe";
    let (folder, mut shells) = if cfg!(windows) {
        let shells = vec![vec!["powershell", "-NoProfile", "-Command"], vec![bash, "-c"]];
        ("Ca$h 100% `M\u{fc}ller` & O'Neil (x)", shells)
    } else {
        ("Ca$h \"100%\" `M\u{fc}ller` & O'Neil (x) \\", vec![vec!["sh", "-c"]])
    };
    shells.retain(|shell| shell[0] != bash || Path::new(bash).exists());
    let claude = dir.path().join(folder);
    place(&claude);
    let stop = &hooks::read_settings(&claude).unwrap()["hooks"]["Stop"][0]["hooks"][0];
    for mut shell in shells {
        shell.push(stop["command"].as_str().unwrap());
        let said = said(start(shell[0], &shell[1..], &claude, &[]), "{}");
        assert!(said.contains("Done"), "{shell:?}: {said}");
    }
}

/// Claude Code reads the hook's output to its end: the worker, which may wait for the network for
/// seconds, has no part of it. Nor of a shell's in between.
#[test]
fn nobody_waits_for_the_worker() {
    worker_goes_on_alone(HELPER, &["--pulse", "stop"]);
    if cfg!(windows) {
        let command = format!("& '{HELPER}' --pulse stop");
        worker_goes_on_alone("powershell", &["-NoProfile", "-Command", &command]);
    }
}

fn worker_goes_on_alone(program: &str, args: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let login = r#"{"claudeAiOauth":{"accessToken":"a-login","expiresAt":99999999999999}}"#;
    fs::write(dir.path().join(".credentials.json"), login).unwrap();
    // The way out is a proxy that never answers, so nothing leaves this computer.
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let vars = [(names::USAGE_VAR, "1"), ("HTTPS_PROXY", &address), ("ALL_PROXY", &address)];
    let vars = [&vars[..], &[("NO_PROXY", ""), ("no_proxy", "")]].concat();
    let worker = thread::spawn(move || {
        let (stream, _) = proxy.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut lines = BufReader::new(stream);
        let mut asked = String::new();
        lines.read_line(&mut asked).unwrap();
        let connected = Instant::now();
        let mut rest = String::new();
        let ended = lines.read_to_string(&mut rest);
        (asked, rest, ended.map_err(|e| e.kind()), connected.elapsed())
    });
    let before = Instant::now();
    let stop = start(program, args, dir.path(), &vars);
    assert!(said(stop, r#"{"session_id":"s"}"#).contains("Done"));
    let took = before.elapsed();
    let (asked, rest, ended, lived) = worker.join().unwrap();
    assert!(asked.starts_with("CONNECT api.anthropic.com:443 "), "{asked}");
    assert!(!rest.contains("a-login"));
    assert!(took < lived, "the hook took {took:?}, its worker lived {lived:?}");
    assert_ne!(ended.err(), Some(std::io::ErrorKind::WouldBlock), "it outlives its 8 seconds");
}

/// An update meets a hook that is just running: the new program takes its place, the old one says
/// what it had to say, and its file goes the next time.
#[test]
fn a_running_hook_holds_up_no_update() {
    let dir = tempfile::tempdir().unwrap();
    let copy = place(dir.path());
    let running = start(&copy, &["--pulse", "stop"], dir.path(), &[]);
    let newer = dir.path().join("newer");
    fs::write(&newer, "a newer program").unwrap();
    let update = || {
        let program = Program { helper: &newer, runs: &|_| Ok(()) };
        hooks::refresh(dir.path(), &[], &program).unwrap();
    };
    update();
    assert_eq!(fs::read_to_string(&copy).unwrap(), "a newer program");
    assert!(said(running, "{}").contains("Done"));
    update();
    let programs = fs::read_dir(copy.parent().unwrap()).unwrap().flatten();
    let programs = programs.filter(|e| e.file_name().to_string_lossy().starts_with("trunkr-pulse"));
    assert_eq!(programs.count(), 1);
}

#[test]
fn only_a_program_that_answers_as_the_hook_counts() {
    let dir = tempfile::tempdir().unwrap();
    runs(Path::new(HELPER)).unwrap();
    let none = dir.path().join(if cfg!(windows) { "none.exe" } else { "none" });
    fs::write(&none, "not a program").unwrap();
    assert!(runs(&none).is_err());
    assert!(runs(&dir.path().join("missing")).is_err());
}
