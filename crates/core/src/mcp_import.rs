//! The MCP library's ways to and from other apps' configs (#631): the servers already set up in
//! Claude Code, Claude Desktop, Cursor or Codex, read for an import ([`from_json`],
//! [`from_codex`]), and Codex's `config.toml` with the library's servers in it
//! ([`codex_library`]). UI-free: text in, text or a list out; the app reads and writes the files.
//!
//! An import takes nothing by itself: the app lists what was found, with what each runs, and
//! installs what the user ticked, as a custom server (`mcp_library::custom`'s kind), every
//! variable sealed. Another app's file is only ever read.
//!
//! Codex is the one agent whose servers live in a file of its own (#445), written only on the
//! user's click. There a library server is the helper with its id, as everywhere, and **only an
//! entry that is the helper is ever changed or removed**: that is what says an entry is
//! Trunkr's. So a server at an address is not written there: nothing would say so later.

use serde_json::Value;
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::agent_tools::{
    ABOUT_ARGS, PLUGIN, SERVER_ARGS, SOCK_VAR, TOKEN_VAR, put_codex_entry_right,
};
use crate::mcp_library::{
    MAX_ARG, MAX_ARGS, MAX_NAME, Planned, RUN_ARG, Run, Server, env_name_ok, pairs, plain, strings,
    text, url_ok, valid_id, value_ok,
};

/// A server another app has, as an import would install it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// What it runs, its variables all as keys: any of them may be one.
    pub planned: Planned,
}

/// What a config holds: the servers an import can take, and how many it cannot (an address with
/// headers or a token, anything out of shape). Trunkr's own entries are neither.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    pub found: Vec<Found>,
    pub left_out: usize,
}

/// Whether a server's arguments make it Trunkr's helper: its own tools, or a library server.
fn is_helper(args: &[String]) -> bool {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    args == SERVER_ARGS || args == ABOUT_ARGS || args.first() == Some(&RUN_ARG)
}

/// One server as another app's config has it (`name`, its command or address, its arguments and
/// variables). `Ok(None)`: Trunkr's own, not for an import. `Err`: one an import cannot take.
fn found(
    name: &str,
    command: Option<&str>,
    url: Option<&str>,
    args: Option<Vec<String>>,
    env: Option<Vec<(String, String)>>,
    bare_address: bool,
) -> Result<Option<Found>, ()> {
    let (args, env) = (args.ok_or(())?, env.ok_or(())?);
    if name == PLUGIN || is_helper(&args) {
        return Ok(None);
    }
    let name = Some(name.trim()).filter(|n| plain(n, MAX_NAME)).ok_or(())?.to_owned();
    let planned = match (command, url) {
        // An address that needs a header or a token set here cannot be carried over.
        (None, Some(url)) if bare_address && url_ok(url) => Planned::Url(url.to_owned()),
        (Some(command), None) => {
            let shaped = plain(command, MAX_ARG)
                && args.len() <= MAX_ARGS
                && args.iter().all(|a| a.len() <= MAX_ARG && value_ok(a))
                && env.iter().all(|(k, v)| env_name_ok(k) && value_ok(v));
            if !shaped {
                return Err(());
            }
            // A value of blanks is none: the seal would refuse it as empty (#908).
            let secrets = env
                .into_iter()
                .filter(|(_, v)| !v.trim_matches(crate::js::js_space).is_empty())
                .collect();
            Planned::Program { command: command.to_owned(), args, env: Vec::new(), secrets }
        }
        _ => return Err(()),
    };
    Ok(Some(Found { name, planned }))
}

fn gather(all: impl Iterator<Item = Result<Option<Found>, ()>>) -> Import {
    let mut import = Import::default();
    for one in all {
        match one {
            Ok(Some(found)) => import.found.push(found),
            Ok(None) => {}
            Err(()) => import.left_out += 1,
        }
    }
    import
}

/// The servers of a JSON config with `mcpServers` on top: Claude Code's `~/.claude.json` (the
/// user's own servers), Claude Desktop's `claude_desktop_config.json`, Cursor's `mcp.json`.
/// Nothing for a text that is no such config.
pub fn from_json(config: &str) -> Import {
    let Ok(doc) = serde_json::from_str::<Value>(config) else { return Import::default() };
    let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
        return Import::default();
    };
    gather(servers.iter().map(|(name, server)| {
        let headers = server.get("headers").and_then(Value::as_object);
        let bare = headers.is_none_or(|h| h.is_empty());
        let (args, env) = (strings(server, "args"), pairs(server, "env"));
        found(name, text(server, "command"), text(server, "url"), args, env, bare)
    }))
}

/// The servers of Codex's `config.toml` (`[mcp_servers.<name>]`). Nothing for a file that does
/// not parse.
pub fn from_codex(config: &str) -> Import {
    let Ok(doc) = config.parse::<DocumentMut>() else { return Import::default() };
    let Some(servers) = doc.get("mcp_servers").and_then(Item::as_table_like) else {
        return Import::default();
    };
    gather(servers.iter().map(|(name, server)| {
        let field = |key: &str| server.get(key);
        let texts = |key: &str| match field(key) {
            None => Some(Vec::new()),
            Some(list) => list.as_array()?.iter().map(|a| a.as_str().map(str::to_owned)).collect(),
        };
        let env = match field("env") {
            None => Some(Vec::new()),
            Some(table) => table.as_table_like().and_then(|t| {
                t.iter().map(|(k, v)| v.as_str().map(|v| (k.to_owned(), v.to_owned()))).collect()
            }),
        };
        let bare = ["bearer_token_env_var", "http_headers", "env_http_headers"]
            .iter()
            .all(|key| field(key).is_none());
        let (command, url) = (field("command").and_then(Item::as_str), field("url"));
        found(name, command, url.and_then(Item::as_str), texts("args"), env, bare)
    }))
}

/// What [`codex_library`] made of Codex's config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexChange {
    /// The file's new text; `None`: it is as it should be already.
    pub text: Option<String>,
    /// Library servers Codex has another server named as: left alone, so not in Codex.
    pub taken: Vec<String>,
}

/// The arguments of entry `name` when it is a library server's launcher (`--mcp-run <id>`, no
/// address): the id it launches.
pub(crate) fn launched(entry: &Item) -> Option<String> {
    let args = entry.get("args")?.as_array()?;
    let mut words = args.iter().map(|a| a.as_str());
    let ours = words.next()? == Some(RUN_ARG) && entry.get("url").is_none();
    words.next()?.filter(|_| ours).map(str::to_owned)
}

/// A server table of Codex's config for the helper with `args`: the pane's way to the app is
/// named to pass on (`env_vars`), as for Trunkr's own server.
fn helper_table(helper: &str, args: &[&str]) -> Table {
    let mut server = Table::new();
    server["command"] = value(helper);
    server["args"] = value(Array::from_iter(args.iter().copied()));
    server["env_vars"] = value(Array::from_iter([SOCK_VAR, TOKEN_VAR]));
    server
}

/// Codex's `config.toml` with the library in it (#631): `config` is its text (empty when there is
/// none), `helper` the launcher's program, `servers` the library. Every program that is switched on
/// and that Codex is to have gets an entry of its id; an entry that launches a server which is
/// gone, switched off, not for Codex or an address goes; one whose helper moved is put right.
/// Nothing else changes: the user's own servers, comments and order stay, and a server of the
/// user's with a library server's name is left alone ([`CodexChange::taken`]). `Err`: the file does
/// not parse, or `mcp_servers` is no table, and it is not touched.
pub fn codex_library(
    config: &str,
    helper: &str,
    servers: &[Server],
) -> Result<CodexChange, String> {
    let refused = || "Codex's config.toml could not be read: Trunkr left it as it is.".to_owned();
    let mut doc: DocumentMut = config.parse().map_err(|_| refused())?;
    let wanted: Vec<&str> = servers
        .iter()
        .filter(|s| s.on && matches!(s.run, Run::Program { .. }) && valid_id(&s.id))
        .filter(|s| s.scope.for_agent("codex"))
        .map(|s| s.id.as_str())
        .collect();
    let existing = match doc.get("mcp_servers") {
        None => Vec::new(),
        Some(table) => {
            let table = table.as_table_like().ok_or_else(refused)?;
            table.iter().map(|(name, entry)| (name.to_owned(), launched(entry))).collect()
        }
    };
    let (mut changed, mut taken, mut added) = (false, Vec::new(), Vec::new());
    for (name, launches) in &existing {
        let ours = launches.as_deref() == Some(name.as_str());
        let entry = &mut doc["mcp_servers"][name.as_str()];
        match (launches, wanted.contains(&name.as_str())) {
            // The user's own server of a library server's name.
            (None, true) => taken.push(name.clone()),
            (None, false) => {}
            // Trunkr's, still wanted: its helper and the variables it gets put right where this
            // build's are others.
            (Some(_), true) if ours => changed |= put_codex_entry_right(entry, helper),
            // Trunkr's, for a server that is gone, off, or named otherwise now.
            (Some(_), _) => {
                if let Some(table) = doc["mcp_servers"].as_table_like_mut() {
                    table.remove(name);
                    changed = true;
                }
            }
        }
    }
    for id in &wanted {
        let there = existing.iter().any(|(name, launches)| {
            name == id && (launches.is_none() || launches.as_deref() == Some(id))
        });
        if !there {
            added.push(*id);
        }
    }
    if !added.is_empty() {
        // Comments at the very end of the file stay above the new entries, and one without a
        // line break after it must not swallow the first entry's header (as `codex_config`).
        let mut trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
        if !config.trim().is_empty() && !trailing.ends_with('\n') {
            trailing.push('\n');
        }
        doc.set_trailing("");
        let table = doc.entry("mcp_servers").or_insert_with(|| {
            let mut servers = Table::new();
            servers.set_implicit(true);
            Item::Table(servers)
        });
        let table = table.as_table_mut().ok_or_else(refused)?;
        for (at, id) in added.iter().enumerate() {
            let mut server = helper_table(helper, &[RUN_ARG, id]);
            if at == 0 {
                server.decor_mut().set_prefix(trailing.clone());
            }
            // Last in the file, in the library's order.
            server.set_position(usize::MAX - added.len() + at);
            table.insert(id, Item::Table(server));
        }
        changed = true;
    }
    Ok(CodexChange { text: changed.then(|| doc.to_string()), taken })
}

/// Whether Codex's `config` has the library as [`codex_library`] would leave it (an unreadable
/// file counts as not).
pub fn codex_has_library(config: &str, helper: &str, servers: &[Server]) -> bool {
    codex_library(config, helper, servers).is_ok_and(|change| change.text.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::codex_config;
    use serde_json::json;

    fn program(id: &str, on: bool) -> Server {
        Server {
            id: id.into(),
            name: id.into(),
            run: Run::Program {
                command: "npx".into(),
                args: vec!["-y".into(), format!("{id}-mcp")],
                env: Vec::new(),
                secrets: vec![("API_KEY".into(), "sealed:k".into())],
            },
            on,
            catalog: None,
            at: None,
            scope: Default::default(),
        }
    }

    fn at(id: &str) -> Server {
        let run = Run::Url("https://mcp.example.com/mcp".into());
        Server {
            id: id.into(),
            name: id.into(),
            run,
            on: true,
            catalog: None,
            at: None,
            scope: Default::default(),
        }
    }

    fn names(import: &Import) -> Vec<&str> {
        import.found.iter().map(|f| f.name.as_str()).collect()
    }

    /// #631: what another app runs is found with its command line and its variables as keys;
    /// Trunkr's own entries are not for an import, and what cannot be carried is counted.
    #[test]
    fn a_json_config_gives_its_servers_and_counts_what_it_cannot_take() {
        let config = json!({
            "numStartups": 12,
            "mcpServers": {
                "obsidian": {"command": "uvx", "args": ["mcp-obsidian"],
                    "env": {"OBSIDIAN_API_KEY": "sk-1", "EMPTY": "", "BLANK": "  "}},
                "linear": {"type": "http", "url": "https://mcp.linear.app/mcp"},
                "local": {"url": "http://127.0.0.1:3845/mcp", "headers": {}},
                // Trunkr's own: its tools, and a library server's launcher.
                PLUGIN: {"command": "/app/trunkr-askpass", "args": ["--mcp", "stdio"]},
                "time": {"command": "/app/trunkr-askpass", "args": ["--mcp-run", "time"]},
                // Not for an import.
                "with-headers": {"url": "https://api.example.com/mcp",
                    "headers": {"Authorization": "Bearer sk-2"}},
                "plain-http": {"url": "http://example.com/mcp"},
                "no-command": {"args": ["x"]},
                "odd-args": {"command": "npx", "args": "-y x"},
                "odd-env": {"command": "npx", "env": {"NOT A NAME": "x"}},
                "two-lines": {"command": "npx", "args": ["a\nb"]}
            },
            "projects": {"/work": {"mcpServers": {"project-only": {"command": "npx"}}}}
        });
        let import = from_json(&config.to_string());
        assert_eq!(names(&import), ["obsidian", "linear", "local"]);
        assert_eq!(import.left_out, 6);
        let Planned::Program { command, args, env, secrets } = &import.found[0].planned else {
            panic!()
        };
        assert_eq!((command.as_str(), args.len()), ("uvx", 1));
        assert!(env.is_empty(), "every variable is a key");
        assert_eq!(secrets, &[("OBSIDIAN_API_KEY".to_owned(), "sk-1".to_owned())]);
        assert_eq!(import.found[0].planned.line(), "uvx mcp-obsidian");
        assert_eq!(import.found[1].planned, Planned::Url("https://mcp.linear.app/mcp".into()));
        for none in ["", "not json", "{}", r#"{"mcpServers": []}"#] {
            assert_eq!(from_json(none), Import::default(), "{none}");
        }
    }

    #[test]
    fn codex_config_gives_its_servers_too() {
        let config = format!(
            r#"
model = "gpt-5"

[mcp_servers.docs]
command = "npx"
args = ["-y", "docs-mcp"]

[mcp_servers.docs.env]
DOCS_TOKEN = "t-1"

[mcp_servers.figma]
url = "https://mcp.figma.com/mcp"

[mcp_servers.private]
url = "https://api.example.com/mcp"
bearer_token_env_var = "PRIVATE_TOKEN"

[mcp_servers.{PLUGIN}]
command = "/app/trunkr-askpass"
args = ["--mcp", "stdio"]

[mcp_servers.time]
command = "/app/trunkr-askpass"
args = ["--mcp-run", "time"]
"#
        );
        let import = from_codex(&config);
        assert_eq!(names(&import), ["docs", "figma"]);
        assert_eq!(import.left_out, 1, "an address with a token of its own");
        let Planned::Program { secrets, .. } = &import.found[0].planned else { panic!() };
        assert_eq!(secrets, &[("DOCS_TOKEN".to_owned(), "t-1".to_owned())]);
        assert_eq!(from_codex("not [ toml"), Import::default());
        assert_eq!(from_codex("model = \"x\"\n"), Import::default());
    }

    /// #631: Codex's config names every program of the library that is switched on, no longer
    /// names one that left, and nothing else in the file changes.
    #[test]
    fn codex_gets_the_live_programs_and_loses_the_ones_that_left() {
        let user = "# my settings\nmodel = \"gpt-5\" # the big one\n\n[mcp_servers.mine]\ncommand = \"my-server\"\n# the end\n";
        let library =
            [program("git", true), program("obsidian", true), program("off", false), at("linear")];
        let change = codex_library(user, "/app/trunkr-askpass", &library).unwrap();
        assert_eq!(change.taken, Vec::<String>::new());
        let text = change.text.expect("two entries to add");
        assert!(text.starts_with(user.trim_end_matches("# the end\n")), "{text}");
        assert!(
            text.contains("# the end\n[mcp_servers.git]"),
            "the last comment stays above: {text}"
        );
        let doc: DocumentMut = text.parse().unwrap();
        let listed: Vec<&str> =
            doc["mcp_servers"].as_table().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(listed, ["mine", "git", "obsidian"], "no server that is off, no address");
        let git = &doc["mcp_servers"]["git"];
        assert_eq!(git["command"].as_str(), Some("/app/trunkr-askpass"));
        let words = |item: &Item| -> Vec<String> {
            item.as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(words(&git["args"]), ["--mcp-run", "git"]);
        assert_eq!(words(&git["env_vars"]), [SOCK_VAR, TOKEN_VAR]);
        assert!(!text.contains("sealed:k") && !text.contains("API_KEY"), "a key in Codex's file");
        // As it should be: nothing to write.
        assert!(codex_has_library(&text, "/app/trunkr-askpass", &library));
        assert_eq!(codex_library(&text, "/app/trunkr-askpass", &library).unwrap().text, None);
        // Obsidian switched off, git removed, a new one installed, the helper moved.
        let mut next = vec![program("obsidian", false), program("time", true)];
        let change = codex_library(&text, "/app/trunkr-askpass", &next).unwrap();
        let doc: DocumentMut = change.text.as_deref().unwrap().parse().unwrap();
        let listed: Vec<&str> =
            doc["mcp_servers"].as_table().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(listed, ["mine", "time"]);
        assert!(
            change
                .text
                .as_deref()
                .unwrap()
                .starts_with("# my settings\nmodel = \"gpt-5\" # the big one\n")
        );
        next.push(program("git", true));
        let moved = codex_library(&text, "/new/trunkr-askpass", &next).unwrap().text.unwrap();
        let doc: DocumentMut = moved.parse().unwrap();
        assert_eq!(doc["mcp_servers"]["git"]["command"].as_str(), Some("/new/trunkr-askpass"));
        assert_eq!(doc["mcp_servers"]["mine"]["command"].as_str(), Some("my-server"));
        // The library emptied: every entry of Trunkr's goes, the user's stays.
        let emptied = codex_library(&text, "/app/trunkr-askpass", &[]).unwrap().text.unwrap();
        let doc: DocumentMut = emptied.parse().unwrap();
        let listed: Vec<&str> =
            doc["mcp_servers"].as_table().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(listed, ["mine"]);
        // Nothing to add to a file that is not there: nothing written.
        assert_eq!(codex_library("", "/h", &[]).unwrap().text, None);
        assert!(codex_library("", "/h", &[program("git", true)]).unwrap().text.is_some());
        assert!(codex_library("not [ toml", "/h", &library).is_err());
        assert!(codex_library("mcp_servers = 3\n", "/h", &library).is_err());
        assert!(!codex_has_library("not [ toml", "/h", &library));
    }

    /// The launchers from before the rename pass on today's variables after the same click, and a
    /// server whose id became Trunkr's own is named by its new one.
    #[test]
    fn codexs_former_launchers_are_put_right() {
        use crate::names::{OLD_TOOLS_SOCK_VAR, OLD_TOOLS_TOKEN_VAR};
        let entry = |id: &str| {
            format!(
                "[mcp_servers.{id}]\ncommand = \"/old/helper\"\nargs = [\"--mcp-run\", \"{id}\"]\n\
                 env_vars = [\"{OLD_TOOLS_SOCK_VAR}\", \"{OLD_TOOLS_TOKEN_VAR}\"]\n"
            )
        };
        let config = entry("git") + &entry("trunkr-about");
        let library = [program("git", true), program("trunkr-about-1", true)];
        // The same program, so only the variables tell.
        assert!(!codex_has_library(&config, "/old/helper", &library[..1]));
        let text = codex_library(&config, "/new/helper", &library).unwrap().text.unwrap();
        assert!(!text.contains(OLD_TOOLS_SOCK_VAR) && !text.contains(OLD_TOOLS_TOKEN_VAR));
        assert!(codex_has_library(&text, "/new/helper", &library));
        let doc: DocumentMut = text.parse().unwrap();
        let listed: Vec<&str> =
            doc["mcp_servers"].as_table().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(listed, ["git", "trunkr-about-1"]);
    }

    /// #631: a server of the user's own with a library server's name is left alone, and so is
    /// Trunkr's own entry for its tools.
    #[test]
    fn codex_keeps_a_server_of_the_users_with_the_same_name() {
        let own = codex_config("", "/app/trunkr-askpass").unwrap().unwrap();
        let config =
            format!("{own}\n[mcp_servers.git]\ncommand = \"git-mcp\"\nargs = [\"serve\"]\n");
        let library = [program("git", true), program("time", true)];
        let change = codex_library(&config, "/app/trunkr-askpass", &library).unwrap();
        assert_eq!(change.taken, ["git"]);
        let doc: DocumentMut = change.text.unwrap().parse().unwrap();
        assert_eq!(doc["mcp_servers"]["git"]["command"].as_str(), Some("git-mcp"));
        let tools = &doc["mcp_servers"][PLUGIN];
        assert_eq!(tools["args"].as_array().unwrap().len(), 2, "Trunkr's own tools stay");
        assert!(doc["mcp_servers"].get("time").is_some());
        // An entry named for one server that launches another is not Trunkr's as it stands.
        let crossed = "[mcp_servers.time]\ncommand = \"/h\"\nargs = [\"--mcp-run\", \"git\"]\n";
        let fixed = codex_library(crossed, "/h", &[program("time", true)]).unwrap().text.unwrap();
        let doc: DocumentMut = fixed.parse().unwrap();
        let args = doc["mcp_servers"]["time"]["args"].as_array().unwrap();
        assert_eq!(args.get(1).and_then(|a| a.as_str()), Some("time"));
    }
}
