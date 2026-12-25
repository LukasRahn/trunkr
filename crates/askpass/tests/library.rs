//! The helper as a library server's launcher (#629), as an agent runs it in a pane:
//! `trunkr-askpass --mcp-run <id>` against a tools listener of the test's own, which answers as
//! the app does (`mcp_library::spawn_reply`). What the server's process gets (its stdio, its
//! keys, not the pane's token), and that nothing starts for a server that is gone, switched off,
//! or asked for from outside the pane.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use trunkr_core::names;

use trunkr_askpass::tools::{Handler, ToolServer};
use trunkr_core::agent_tools::{OUTSIDE_PANE, Outcome, TOOL_VARS, UNREACHABLE};
use trunkr_core::mcp_library::{
    FAILED, RUN_ARG, Run, SEAL_TAG, SPAWN, Server, failed_start, spawn_reply,
};

/// A server whose program is the system shell running `script`, with one stored key.
fn shell(id: &str, script: &str, on: bool) -> Server {
    let (command, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
    Server {
        id: id.into(),
        name: id.into(),
        run: Run::Program {
            command: command.into(),
            args: vec![flag.into(), script.into()],
            env: vec![("PLAIN".into(), "plain".into())],
            secrets: vec![("KEY".into(), "sealed:sk-test".into())],
        },
        on,
        catalog: None,
        at: None,
        scope: Default::default(),
    }
}

/// The app's end: the tools' listener, answering a helper as the app does and refusing the rest.
fn app(dir: &std::path::Path, servers: Vec<Server>) -> ToolServer {
    app_hearing(dir, servers, |_| {})
}

/// [`app`], with what a helper says of a server that did not start.
fn app_hearing(
    dir: &std::path::Path,
    servers: Vec<Server>,
    failed: impl Fn((String, String)) + Send + Sync + 'static,
) -> ToolServer {
    let handler: Handler = Box::new(move |_, tool, args| {
        if tool == FAILED {
            failed_start(&servers, &[], args).map(&failed);
            return Outcome::ok("");
        }
        if tool != SPAWN {
            return Outcome::error("not a server");
        }
        let open = |sealed: &str| sealed.strip_prefix("sealed:").map(|k| format!("{SEAL_TAG}{k}"));
        spawn_reply(&servers, &[], args, open)
    });
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-askpass"));
    ToolServer::start(dir, move || Some(helper.clone()), handler).unwrap()
}

/// The helper run for server `id` with the pane's variables `env`, `input` on its stdin.
fn launch(id: &str, env: &[(&'static str, String)], input: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trunkr-askpass"));
    cmd.args([RUN_ARG, id]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for var in TOOL_VARS {
        cmd.env_remove(var);
    }
    cmd.envs(env.iter().map(|(k, v)| (*k, v.as_str())));
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().replace("\r\n", "\n")
}

/// A pane's variables, the pane's process being this test's.
fn pane(server: &ToolServer, id: u64) -> Vec<(&'static str, String)> {
    let env = server.pane_env(id).unwrap();
    server.bind(id, std::process::id());
    env.to_vec()
}

#[test]
fn the_server_runs_on_the_helpers_stdio_with_its_keys_and_without_the_panes_token() {
    let dir = tempfile::tempdir().unwrap();
    // The key and what is no secret reach it; the pane's token does not; stdin is its own.
    let token = names::TOOLS_TOKEN_VAR;
    let script = if cfg!(windows) {
        format!("echo %KEY%-%PLAIN%-%{token}%& findstr /r .")
    } else {
        format!("echo \"$KEY-$PLAIN-${{{token}:-none}}\"; cat")
    };
    let server = app(dir.path(), vec![shell("echo", &script, true)]);
    let out = launch("echo", &pane(&server, 1), "{\"jsonrpc\":\"2.0\"}\n");
    let no_token = if cfg!(windows) { format!("%{token}%") } else { "none".into() };
    assert_eq!(text(&out.stdout), format!("sk-test-plain-{no_token}\n{{\"jsonrpc\":\"2.0\"}}"));
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(out.stderr.is_empty(), "the helper wrote to stderr: {}", text(&out.stderr));
}

/// In a pane that kept running since before the rename the way to the app has the former names:
/// the helper takes them, and the server gets no variable of either set.
#[test]
fn a_kept_panes_server_starts_and_gets_no_variable_of_either_set() {
    let dir = tempfile::tempdir().unwrap();
    let script = if cfg!(windows) { "set" } else { "env" };
    let server = app(dir.path(), vec![shell("env", script, true)]);
    let now = pane(&server, 1);
    let former: Vec<(&'static str, String)> =
        TOOL_VARS[3..].iter().copied().zip(now.iter().map(|(_, value)| value.clone())).collect();
    let mut both = former.clone();
    both.extend(now);
    for env in [former, both] {
        let out = launch("env", &env, "");
        assert!(out.status.success(), "{}", text(&out.stderr));
        let got = text(&out.stdout).to_uppercase();
        assert!(got.contains("KEY=SK-TEST"), "{got}");
        assert!(TOOL_VARS.iter().all(|var| !got.contains(var)), "{got}");
    }
}

#[test]
fn the_helper_ends_as_the_server_did() {
    let dir = tempfile::tempdir().unwrap();
    let server = app(dir.path(), vec![shell("seven", "exit 7", true)]);
    let out = launch("seven", &pane(&server, 1), "");
    assert_eq!(out.status.code(), Some(7));
    assert!(out.stdout.is_empty());
}

/// Removed, or switched off: nothing starts, stdout stays MCP's, and stderr says why.
#[test]
fn a_server_that_is_gone_or_off_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let script = format!("echo ran > {}", marker.display());
    let server = app(dir.path(), vec![shell("off", &script, false)]);
    let env = pane(&server, 1);
    for (id, why) in [("off", "switched off"), ("gone", "not in Trunkr's Library")] {
        let out = launch(id, &env, "");
        assert!(!out.status.success(), "{id}");
        assert!(out.stdout.is_empty(), "{id}: {}", text(&out.stdout));
        assert!(text(&out.stderr).contains(why), "{id}: {}", text(&out.stderr));
    }
    assert!(!marker.exists(), "a server that is off ran");
}

/// #503: the token alone is not enough. A caller that the pane's process did not start hears
/// that, and no command or key.
#[test]
fn a_caller_outside_the_pane_gets_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let script = format!("echo %KEY%$KEY > {}", marker.display());
    let server = app(dir.path(), vec![shell("keys", &script, true)]);
    let env = server.pane_env(1).unwrap().to_vec();
    // The pane's process is another one: this test (and the helper it starts) is outside it.
    let mut other = Command::new(if cfg!(windows) { "ping" } else { "sleep" })
        .args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    server.bind(1, other.id());
    let out = launch("keys", &env, "");
    let _ = other.kill();
    let _ = other.wait();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).contains(OUTSIDE_PANE), "{}", text(&out.stderr));
    assert!(!text(&out.stderr).contains("sk-test"));
    assert!(!marker.exists(), "the server ran for a caller outside the pane");
}

#[test]
fn outside_a_pane_or_without_its_runner_the_helper_says_so() {
    let out = launch("anything", &[], "");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).contains(UNREACHABLE), "{}", text(&out.stderr));
    // The runner is not on the pane's PATH: the line names what to install.
    let dir = tempfile::tempdir().unwrap();
    let mut npx = shell("npx", "", true);
    if let Run::Program { command, .. } = &mut npx.run {
        *command = "npx".into();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let server = app_hearing(dir.path(), vec![npx], move |failed| {
        let _ = tx.lock().unwrap().send(failed);
    });
    let mut env = pane(&server, 1);
    env.push(("PATH", dir.path().to_string_lossy().into_owned()));
    let out = launch("npx", &env, "");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).contains("needs Node.js"), "{}", text(&out.stderr));
    // The app hears it too, for the server's row; not of a server it did not say to run.
    let why = "Did not start: npx was not found: this server needs Node.js.";
    assert_eq!(rx.try_recv(), Ok(("npx".into(), why.into())));
    launch("gone", &env, "");
    assert!(rx.try_recv().is_err());
}
