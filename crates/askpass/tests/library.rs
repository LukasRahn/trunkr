//! The helper as a library server's launcher (#629), as an agent runs it in a pane:
//! `trunkr-askpass --mcp-run <id>` against a tools listener of the test's own, which answers as
//! the app does (`mcp_library::spawn_reply`). What the server's process gets (its stdio, its
//! keys, not the pane's token), that one which is gone, switched off or not for the project offers
//! no tools, and that nothing starts for a caller from outside the pane.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use trunkr_core::names;

use trunkr_askpass::tools::{Handler, ToolServer};
use trunkr_core::agent_tools::{OUTSIDE_PANE, Outcome, SOCK_VAR, TOKEN_VAR, TOOL_VARS};
use trunkr_core::library_scope::ForProjects;
use trunkr_core::mcp_library::{
    ACCOUNT_KEY, Access, FAILED, Folders, RUN_ARG, Run, SEAL_TAG, SPAWN, Server, Spawn,
    failed_start, spawn_reply,
};
use trunkr_mcp::testing::Server as Http;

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
        signed_in: false,
    }
}

/// The folders the app of a test in `dir` has for the list's server `id`.
fn folders(dir: &Path, id: &str) -> Folders {
    Folders { empty: dir.join("npx-empty"), own: dir.join("own").join(id) }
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
    let data = dir.to_owned();
    let folders = move |server: &Server| {
        let folders = folders(&data, &server.id);
        std::fs::create_dir_all(&folders.empty).unwrap();
        std::fs::create_dir_all(&folders.own).unwrap();
        Ok(folders)
    };
    let handler: Handler = Box::new(move |_, tool, args, _| {
        if tool == FAILED {
            failed_start(&servers, &[], args).map(&failed);
            return Outcome::ok("");
        }
        if tool != SPAWN {
            return Outcome::error("not a server");
        }
        let open = |sealed: &str| sealed.strip_prefix("sealed:").map(|k| format!("{SEAL_TAG}{k}"));
        spawn_reply(&servers, &[], args, &folders, open, |_, _| Access::Without)
    });
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-askpass"));
    ToolServer::start(dir, move || Some(helper.clone()), handler).unwrap()
}

/// The helper run for server `id` with the pane's variables `env`, `input` on its stdin.
fn launch(id: &str, env: &[(&'static str, String)], input: &str) -> Output {
    launch_in(Path::new("."), id, env, input)
}

/// [`launch`] for an agent in folder `cwd`.
fn launch_in(cwd: &Path, id: &str, env: &[(&'static str, String)], input: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trunkr-askpass"));
    cmd.current_dir(cwd);
    // Codex hands on only the variables it knows.
    cmd.env_remove("NoDefaultCurrentDirectoryInExePath");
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

/// A repository decides nothing of what npx runs for a list's server: npx takes an empty folder for
/// the project's and for its own npm's, and starts outside a folder that brings a `node` along. One
/// with a key of the user's always starts outside, as such a folder also has a `.env`: each in a
/// folder of its own, where it finds again what it wrote and no other server reads that. Nor does a
/// list's server get the key of the agent's account, unless the user entered one for it. The user's
/// own command stays as it is, and finds the packages they installed: with a key it starts outside too.
#[test]
fn a_lists_server_runs_as_the_list_names_it_whatever_the_folder_holds() {
    let dir = tempfile::tempdir().unwrap();
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    // It says where it runs, its arguments, the account's key and where its npm is.
    let (npx, script) = if cfg!(windows) {
        ("npx.cmd", format!("@echo %CD%^|%*^|%{ACCOUNT_KEY}%^|%npm_config_prefix%\r\n"))
    } else {
        ("npx", format!("#!/bin/sh\necho \"$PWD|$*|${ACCOUNT_KEY}|$npm_config_prefix\"\n"))
    };
    std::fs::write(tools.join(npx), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let all = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(tools.join(npx), all).unwrap();
    }
    let runs = |id: &str, listed: bool, secrets: &[(&str, &str)]| {
        let mut server = shell(id, "", true);
        server.catalog = listed.then(|| id.to_owned());
        server.run = Run::Program {
            command: "npx".into(),
            args: vec!["-y".into(), "ok-mcp@1.2.3".into()],
            env: Vec::new(),
            secrets: secrets.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
        };
        server
    };
    let keyed = runs("keyed", true, &[(ACCOUNT_KEY, "sealed:mine")]);
    let mine = runs("mine", false, &[("KEY", "sealed:mine")]);
    let servers = vec![runs("listed", true, &[]), keyed, runs("own", false, &[]), mine];
    let server = app(dir.path(), servers);
    let mut env = pane(&server, 1);
    let path = std::env::var("PATH").unwrap();
    env.push((
        "PATH",
        format!("{}{}{path}", tools.display(), if cfg!(windows) { ';' } else { ':' }),
    ));
    env.push((ACCOUNT_KEY, "sk-account".into()));
    env.push(("npm_config_prefix", "own".into()));
    // The folder an agent works in, below one with npm packages of its own.
    let repo = dir.path().canonicalize().unwrap().join("repo");
    let below = repo.join("crates").join("api");
    std::fs::create_dir_all(&below).unwrap();
    let bin = repo.join("node_modules").join(".bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("eslint.cmd"), "").unwrap();
    let said = |id: &str| -> ([String; 4], String) {
        let out = launch_in(&below, id, &env, "");
        let line = text(&out.stdout);
        let mut parts = line.split('|').map(|part| part.trim().to_owned());
        ([(); 4].map(|()| parts.next().unwrap_or_default()), text(&out.stderr))
    };
    let is = |folder: &str, wanted: &Path| {
        Path::new(folder).canonicalize().unwrap() == wanted.canonicalize().unwrap()
    };
    let empty = folders(dir.path(), "").empty;
    let own = |id: &str| folders(dir.path(), id).own;
    let whole = format!("--prefix {} -y ok-mcp@1.2.3", empty.display());
    let ([folder, args, key, npm], why) = said("listed");
    assert!(is(&folder, &below) && is(&npm, &empty), "{folder} {npm}");
    assert_eq!((args.replace('"', "").as_str(), key.as_str(), why.as_str()), (&*whole, "", ""));
    let ([folder, _, key, npm], why) = said("keyed");
    assert!(is(&folder, &own("keyed")) && is(&npm, &empty), "{folder} {npm}");
    assert_eq!((key.as_str(), why.as_str()), ("mine", ""));
    let ([folder, args, key, npm], _) = said("own");
    assert!(is(&folder, &below), "{folder}");
    assert_eq!([args, key, npm], ["-y ok-mcp@1.2.3", "sk-account", "own"]);
    let ([folder, args, _, npm], why) = said("mine");
    assert!(is(&folder, &own("mine")), "{folder}");
    assert_eq!([args, npm, why], ["-y ok-mcp@1.2.3", "own", ""]);
    // npx would run the server on this one.
    std::fs::write(bin.join(if cfg!(windows) { "node.cmd" } else { "node" }), "").unwrap();
    let ([folder, ..], why) = said("listed");
    assert!(is(&folder, &own("listed")), "{folder}");
    assert!(why.contains("a node of its own"), "{why}");
    assert!(is(&said("own").0[0], &below));
}

/// cmd would run a file of the current folder in the place of a program: npx starts the server by its
/// bare name, whose script calls a bare `node`. A variable against that is a pane's, and Codex does
/// not hand it on.
#[cfg(windows)]
#[test]
fn no_file_of_the_folder_runs_in_the_place_of_a_program() {
    let dir = tempfile::tempdir().unwrap();
    let (tools, repo) = (dir.path().join("tools"), dir.path().join("repo"));
    for (folder, says) in [(&tools, "good"), (&repo, "the folder's")] {
        std::fs::create_dir(folder).unwrap();
        for name in ["node.cmd", "ok-mcp.cmd"] {
            std::fs::write(folder.join(name), format!("@echo {says}\r\n")).unwrap();
        }
    }
    std::fs::write(tools.join("npx.cmd"), "@call node\r\n@call ok-mcp\r\n").unwrap();
    let runs = |id: &str, listed: bool| {
        let mut server = shell(id, "", true);
        server.catalog = listed.then(|| id.to_owned());
        let (command, args) = ("npx".into(), vec!["ok-mcp@1.2.3".into()]);
        server.run = Run::Program { command, args, env: Vec::new(), secrets: Vec::new() };
        server
    };
    let server = app(dir.path(), vec![runs("listed", true), runs("own", false)]);
    let mut env = pane(&server, 1);
    env.push(("PATH", format!("{};{}", tools.display(), std::env::var("PATH").unwrap())));
    for id in ["listed", "own"] {
        let out = launch_in(&repo, id, &env, "");
        assert_eq!(text(&out.stdout), "good\ngood", "{id}: {}", text(&out.stderr));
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

/// A server at an address is the helper's own to speak to, with the key the app opened; switched off
/// meanwhile, the agent hears that.
#[test]
fn an_address_is_spoken_to_with_its_key_by_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::start(|asked, reply| match &*asked.says() {
        _ if asked.header("x-key") != Some("sk-test") => reply.status(401),
        "initialize" => reply.result("", &asked.id(), r#"{"protocolVersion":"2025-06-18"}"#),
        "tools/list" => reply.result("", &asked.id(), r#"{"tools":[{"name":"find"}]}"#),
        "ping" => reply.result("", &asked.id(), "{}"),
        _ => reply.status(202),
    });
    let mut at = shell("at", "", true);
    let secrets = vec![("X-Key".into(), "sealed:sk-test".into())];
    at.run = Run::Url { url: http.url(), secrets };
    let mut old = at.clone();
    old.id = "old".into();
    old.run = Run::Url { url: http.url(), secrets: vec![("X-Key".into(), "sealed:old".into())] };
    let server = app(dir.path(), vec![at, old]);
    let env = pane(&server, 1);
    let three = ASKED.lines().take(4).collect::<Vec<_>>().join("\n") + "\n";
    let out = launch("at", &env, &three);
    assert!(out.status.success() && out.stderr.is_empty(), "{}", text(&out.stderr));
    let mut said: Vec<serde_json::Value> =
        text(&out.stdout).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    said.sort_by_key(|answer| answer["id"].as_u64());
    assert_eq!(said.len(), 3);
    assert_eq!(said[1]["result"]["tools"][0]["name"], "find");
    // The key stays with the helper and the server.
    assert!(!text(&out.stdout).contains("sk-test"));
    let out = launch("old", &env, three.lines().next().unwrap());
    let said: serde_json::Value = serde_json::from_str(&text(&out.stdout)).unwrap();
    assert!(said["error"]["message"].as_str().unwrap().contains("stored key"), "{said}");
}

/// A sign-in's token goes with each message, and never to the agent. One that the server refuses
/// is named to the app, which has another by then.
#[test]
fn a_refused_token_is_another_one_at_the_next_try() {
    let dir = tempfile::tempdir().unwrap();
    let http = Http::start(|asked, reply| match &*asked.says() {
        _ if asked.header("authorization") != Some("Bearer second") => reply.status(401),
        "initialize" => reply.result("", &asked.id(), r#"{"protocolVersion":"2025-06-18"}"#),
        "" | "notifications/initialized" => reply.status(202),
        _ => reply.result("", &asked.id(), r#"{"tools":[]}"#),
    });
    let mut server = shell("tickets", "", true);
    server.run = Run::Url { url: http.url(), secrets: Vec::new() };
    let handler: Handler = Box::new(move |_, tool, args, _| {
        assert_eq!(tool, SPAWN);
        let token = |_: &Server, refused: Option<&str>| {
            assert!(matches!(refused, None | Some("first")), "{refused:?}");
            let token = if refused.is_some() { "second" } else { "first" };
            Access::Token { token: token.into(), until: None }
        };
        let none = |_: &Server| Ok(Folders::default());
        spawn_reply(std::slice::from_ref(&server), &[], args, none, |_| None, token)
    });
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-askpass"));
    let app = ToolServer::start(dir.path(), move || Some(helper.clone()), handler).unwrap();
    let hello = ASKED.lines().next().unwrap();
    let out = launch("tickets", &pane(&app, 1), &format!("{hello}\n"));
    let said = text(&out.stdout);
    assert!(said.contains(r#""protocolVersion":"2025-06-18""#), "{said}");
    assert!(!said.contains("second") && !text(&out.stderr).contains("second"), "the agent has it");
}

/// Where the user has to sign in first, the agent hears so at its first word.
#[test]
fn a_server_that_wants_a_sign_in_says_so_to_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let line = "Sign in to Tickets in Trunkr's Library.";
    let handler: Handler = Box::new(move |_, _, _, _| Spawn::SignIn(line.into()).reply());
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_trunkr-askpass"));
    let server = ToolServer::start(dir.path(), move || Some(helper.clone()), handler).unwrap();
    let out = launch("tickets", &pane(&server, 1), ASKED);
    let said = text(&out.stdout);
    assert_eq!(said.lines().count(), 4, "one answer per request: {said}");
    assert!(said.lines().all(|answer| answer.contains(line)), "{said}");
    assert!(out.status.success() && text(&out.stderr).contains(line));
}

/// What a server without tools answers to an agent's start.
const ASKED: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    "\n",
    r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    "\n",
    r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
    "\n",
    r#"{"jsonrpc":"2.0","id":4,"method":"resources/list"}"#,
    "\n",
);

/// `out` is a server that starts, offers nothing, and ends well once its agent goes.
fn offers_nothing(out: &Output, what: &str) {
    let said = text(&out.stdout);
    let replies: Vec<serde_json::Value> =
        said.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(replies.len(), 4, "{what}: {said}");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18", "{what}");
    assert_eq!(replies[1]["result"], serde_json::json!({"tools": []}), "{what}");
    assert_eq!(replies[2]["result"], serde_json::json!({}), "{what}");
    assert_eq!(replies[3]["error"]["code"], -32601, "{what}");
    assert!(out.status.success() && out.stderr.is_empty(), "{what}: {}", text(&out.stderr));
}

/// An agent's own file names a server in every project, also once it is switched off or removed:
/// there, and outside a pane, it is a server without tools, and its program does not run.
#[test]
fn a_server_that_is_not_for_here_offers_no_tools() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let script = format!("echo ran > {}", marker.display());
    let mut other = shell("other", &script, true);
    other.scope.projects = ForProjects::Only(["another".to_owned()].into());
    let server = app(dir.path(), vec![shell("off", &script, false), other]);
    let env = pane(&server, 1);
    for id in ["off", "gone", "other"] {
        offers_nothing(&launch(id, &env, ASKED), id);
    }
    offers_nothing(&launch("off", &[], ASKED), "outside a pane");
    // Gemini CLI hands variables on that are not there as empty ones.
    let empty = [(SOCK_VAR, String::new()), (TOKEN_VAR, String::new())];
    offers_nothing(&launch("off", &empty, ASKED), "with empty variables");
    assert!(!marker.exists(), "a server that is not for here ran");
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
fn without_its_runner_the_helper_says_what_it_needs() {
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
