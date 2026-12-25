//! The MCP library's way from other apps' configs (#631): the servers already set up in Claude
//! Code, Claude Desktop, Cursor, Codex, Gemini CLI or OpenCode, read for an import ([`App::read`])
//! and put together, so that one several of them have is offered once ([`merged`]). UI-free: text
//! in, a list out; the app reads the files.
//!
//! An import takes nothing by itself: the app lists what was found, with what each runs, and
//! installs what the user ticked, as a custom server (`mcp_library::custom`'s kind), every
//! variable sealed. Another app's file is only ever read. What would not run here as it runs there
//! is left out, with the reason.

use serde_json::{Map, Value};
use toml_edit::DocumentMut;

use crate::agent_tools::{ABOUT_ARGS, PLUGIN, SERVER_ARGS};
use crate::mcp_library::{
    MAX_ARG, MAX_ARGS, MAX_INPUTS, MAX_NAME, Planned, RUN_ARG, Run, Server, env_name_ok,
    header_name_ok, header_value_ok, is_sse, pairs, plain, strings, text, url_ok, value_ok,
};
use crate::mcp_targets::of_toml;

/// An app an import reads the servers of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum App {
    ClaudeCode,
    ClaudeDesktop,
    Cursor,
    Codex,
    GeminiCli,
    OpenCode,
}

/// A server another app has, as an import would install it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// What it runs, its variables or headers all as keys: any of them may be one.
    pub planned: Planned,
    /// The user has it switched off there.
    pub off: bool,
}

/// A server an import cannot take, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub name: String,
    pub why: String,
}

/// What a config holds: the servers an import can take and those it cannot. Trunkr's own entries
/// are neither.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    pub found: Vec<Found>,
    pub left_out: Vec<LeftOut>,
}

/// Servers the same apps have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub apps: Vec<App>,
    pub found: Vec<Found>,
}

impl Group {
    /// "In Claude Code and Codex".
    pub fn label(&self) -> String {
        let names: Vec<&str> = self.apps.iter().map(|app| app.name()).collect();
        match names.as_slice() {
            [rest @ .., last] if !rest.is_empty() => format!("In {} and {last}", rest.join(", ")),
            names => format!("In {}", names.concat()),
        }
    }

    /// The agents these came from, by their ids: they have them already.
    pub fn agents(&self) -> impl Iterator<Item = &'static str> {
        self.apps.iter().filter_map(|app| app.agent())
    }
}

/// Keys of an entry that change nothing about what the server does: what it is called, whether and
/// for how long the app waits for it, and whether the app asks before its tools run.
const HARMLESS: [&str; 14] = [
    "type",
    "name",
    "description",
    "enabled",
    "disabled",
    "required",
    "timeout",
    "startup_timeout_sec",
    "startup_timeout_ms",
    "tool_timeout_sec",
    "trust",
    "autoApprove",
    "alwaysAllow",
    "alwaysLoad",
];
/// Keys with which an address gets its headers.
const HEADERS: [&str; 2] = ["headers", "http_headers"];
/// Keys with which the app itself fills in an address's headers.
const FILLED_HEADERS: [&str; 3] = ["headersHelper", "env_http_headers", "bearer_token_env_var"];

/// Whether a server's arguments make it Trunkr's helper: its own tools, or a library server.
fn is_helper(args: &[String]) -> bool {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    args == SERVER_ARGS || args == ABOUT_ARGS || args.first() == Some(&RUN_ARG)
}

impl App {
    /// All of them, in the order an import lists them.
    pub const ALL: [App; 6] = [
        App::ClaudeCode,
        App::ClaudeDesktop,
        App::Cursor,
        App::Codex,
        App::GeminiCli,
        App::OpenCode,
    ];

    pub fn name(self) -> &'static str {
        match self {
            App::ClaudeCode => "Claude Code",
            App::ClaudeDesktop => "Claude Desktop",
            App::Cursor => "Cursor",
            App::Codex => "Codex",
            App::GeminiCli => "Gemini CLI",
            App::OpenCode => "OpenCode",
        }
    }

    /// The agent it is, by its id, where the Library serves that agent.
    pub fn agent(self) -> Option<&'static str> {
        match self {
            App::ClaudeCode => Some("claude"),
            App::Codex => Some("codex"),
            App::GeminiCli => Some("gemini"),
            App::OpenCode => Some("opencode"),
            App::ClaudeDesktop | App::Cursor => None,
        }
    }

    /// The servers of `config`, that app's file. Nothing for a text that is no such config.
    pub fn read(self, config: &str) -> Import {
        let doc = match self {
            App::Codex => config.parse::<DocumentMut>().ok().map(|doc| of_toml(doc.as_item())),
            _ => json_of(config),
        };
        let doc = doc.unwrap_or_default();
        let block = match self {
            App::Codex => "mcp_servers",
            App::OpenCode => "mcp",
            _ => "mcpServers",
        };
        let mut import = Import::default();
        for (name, server) in doc.get(block).and_then(Value::as_object).into_iter().flatten() {
            match self.one(name, server) {
                Ok(Some(found)) => import.found.push(found),
                Ok(None) => {}
                Err(why) => import.left_out.push(LeftOut { name: name.clone(), why }),
            }
        }
        // Claude Code keeps the servers of one project beside the user's own.
        let projects = doc.get("projects").filter(|_| self == App::ClaudeCode);
        for project in projects.and_then(Value::as_object).into_iter().flatten().map(|(_, p)| p) {
            let servers = project.get(block).and_then(Value::as_object).into_iter().flatten();
            for (name, server) in servers {
                let known = import.left_out.iter().any(|left| left.name == *name);
                if !known && !matches!(self.one(name, server), Ok(None)) {
                    let why = "is for one project only".to_owned();
                    import.left_out.push(LeftOut { name: name.clone(), why });
                }
            }
        }
        import
    }

    /// One server as the config has it. `Ok(None)`: Trunkr's own, not for an import. `Err`: why an
    /// import cannot take it.
    fn one(self, name: &str, server: &Value) -> Result<Option<Found>, String> {
        let unread = || "cannot be read".to_owned();
        let keys = server.as_object().ok_or_else(unread)?;
        // OpenCode has the program and its arguments in one list, and other words for the rest.
        let (command, args, env) = match self {
            App::OpenCode => {
                let mut words = strings(server, "command").ok_or_else(unread)?.into_iter();
                (words.next(), Some(words.collect()), "environment")
            }
            _ => (text(server, "command").map(str::to_owned), strings(server, "args"), "env"),
        };
        let args: Vec<String> = args.ok_or_else(unread)?;
        if name == PLUGIN || is_helper(&args) {
            return Ok(None);
        }
        let name = Some(name.trim()).filter(|n| plain(n, MAX_NAME)).ok_or_else(unread)?.to_owned();
        let env = pairs(server, env).ok_or_else(unread)?;
        // Gemini CLI has two keys for an address.
        let url = text(server, "url")
            .or_else(|| text(server, "httpUrl").filter(|_| self == App::GeminiCli));
        let fills_in = format!("has a value {} fills in", self.name());
        if FILLED_HEADERS.iter().any(|key| is_set(keys, key)) {
            return Err(fills_in);
        }
        let mut headers = Vec::new();
        for key in HEADERS.iter().filter(|key| url.is_some() && is_set(keys, key)) {
            headers.extend(pairs(server, key).ok_or_else(unread)?);
        }
        let own = ["command", "args", "env", "environment", "url", "httpUrl"];
        let other = |key: &&String| {
            let key = key.as_str();
            let read = own.contains(&key) || url.is_some() && HEADERS.contains(&key);
            !read && !HARMLESS.contains(&key) && is_set(keys, key)
        };
        let others: Vec<&str> = keys.keys().filter(other).map(String::as_str).collect();
        if !others.is_empty() {
            let others: Vec<String> = others.iter().map(|k| k.chars().take(40).collect()).collect();
            return Err(format!("has a setting an import cannot take: {}", others.join(", ")));
        }
        let said = args.iter().chain(&command).map(String::as_str).chain(url);
        let values = env.iter().chain(&headers).map(|(_, v)| v.as_str());
        if said.chain(values).any(|text| self.fills_in(text)) {
            return Err(fills_in);
        }
        // A value of blanks is none: the seal would refuse it as empty (#908).
        let filled = |(_, v): &(String, String)| !v.trim_matches(crate::js::js_space).is_empty();
        let planned = match (command, url) {
            (None, Some(url)) if url_ok(url) => {
                headers.retain(filled);
                let takes = |(name, value): &(String, String)| {
                    header_name_ok(name) && header_value_ok(value.trim())
                };
                // Two that differ only in case are one header to the server.
                let twice = |(i, (name, _)): (usize, &(String, String))| {
                    headers[..i].iter().any(|(had, _)| had.eq_ignore_ascii_case(name))
                };
                let shaped = headers.len() <= MAX_INPUTS
                    && headers.iter().all(takes)
                    && !headers.iter().enumerate().any(twice);
                if !shaped || is_sse(url) && !headers.is_empty() {
                    return Err("needs headers an import cannot take".into());
                }
                Planned::Url { url: url.to_owned(), secrets: headers }
            }
            (None, Some(_)) => return Err("is at an address that cannot be used".into()),
            (Some(command), None) => {
                let shaped = plain(&command, MAX_ARG)
                    && args.len() <= MAX_ARGS
                    && args.iter().all(|a| a.len() <= MAX_ARG && value_ok(a))
                    && env.iter().all(|(k, v)| env_name_ok(k) && value_ok(v));
                if !shaped {
                    return Err(unread());
                }
                let secrets = env.into_iter().filter(filled).collect();
                Planned::Program { command, args, env: Vec::new(), secrets }
            }
            _ => return Err(unread()),
        };
        let said = |key: &str, is: bool| server.get(key).and_then(Value::as_bool) == Some(is);
        let off = said("enabled", false) || said("disabled", true);
        Ok(Some(Found { name, planned, off }))
    }

    /// Whether the app puts something else in the place of (a part of) `text` before it runs it.
    fn fills_in(self, text: &str) -> bool {
        match self {
            App::Codex => false,
            App::OpenCode => text.contains("{env:") || text.contains("{file:"),
            App::GeminiCli => text.split('$').skip(1).any(|rest| {
                rest.starts_with(|c: char| c == '{' || c == '_' || c.is_ascii_alphanumeric())
            }),
            _ => text.contains("${"),
        }
    }
}

/// Whether `entry` has something under `key`.
fn is_set(entry: &Map<String, Value>, key: &str) -> bool {
    entry.get(key).is_some_and(|v| match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    })
}

/// A JSON config, which may have comments and a comma too many: some of these apps allow both.
pub(crate) fn json_of(config: &str) -> Option<Value> {
    let config = config.trim_start_matches('\u{feff}');
    serde_json::from_str(config).ok().or_else(|| serde_json::from_str(&bare_json(config)).ok())
}

/// `text` without its comments, and without a comma before a closing bracket.
fn bare_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let skipped = if c == '"' {
            let mut escaped = false;
            let end = rest[1..].find(|c: char| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            });
            let end = end.map_or(rest.len(), |at| at + 2);
            out.push_str(&rest[..end]);
            end
        } else if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |at| at + 2)
        } else {
            if matches!(c, '}' | ']') {
                let kept = out.trim_end();
                if kept.ends_with(',') {
                    out.truncate(kept.len() - 1);
                }
            }
            out.push(c);
            c.len_utf8()
        };
        rest = &rest[skipped..];
    }
    out
}

impl Planned {
    /// Whether `a` and `b` name one key of it: a header's name is the same in any case.
    fn one_key(&self, a: &str, b: &str) -> bool {
        match self {
            Planned::Url { .. } => a.eq_ignore_ascii_case(b),
            Planned::Program { .. } => a == b,
        }
    }
}

/// Whether both are one server: the same address, or the same program with the same arguments, and
/// no header or variable that has another value in the one than in the other.
fn same(a: &Planned, b: &Planned) -> bool {
    let differ = |ours: &[(String, String)], theirs: &[(String, String)]| {
        let differs = |(key, value): &(String, String)| {
            theirs.iter().any(|(k, v)| a.one_key(k, key) && v != value)
        };
        ours.iter().any(differs)
    };
    match (a, b) {
        (Planned::Url { url, secrets }, Planned::Url { url: other, secrets: theirs }) => {
            url == other && !differ(secrets, theirs)
        }
        (
            Planned::Program { command, args, secrets, .. },
            Planned::Program { command: other, args: others, secrets: theirs, .. },
        ) => command == other && args == others && !differ(secrets, theirs),
        _ => false,
    }
}

/// What the apps have, each server once: the ones the same apps have are together, in the order
/// they were found. One goes by the name the first app has for it.
pub fn merged(imports: &[(App, Import)]) -> Vec<Group> {
    let mut all: Vec<(Vec<App>, Found)> = Vec::new();
    for (app, import) in imports {
        for found in &import.found {
            let Some((apps, there)) =
                all.iter_mut().find(|(_, f)| same(&f.planned, &found.planned))
            else {
                all.push((vec![*app], found.clone()));
                continue;
            };
            if !apps.contains(app) {
                apps.push(*app);
            }
            there.off &= found.off;
            let (Planned::Program { secrets, .. } | Planned::Url { secrets, .. }) =
                &mut there.planned;
            let (Planned::Program { secrets: more, .. } | Planned::Url { secrets: more, .. }) =
                &found.planned;
            let new = |(key, _): &&(String, String)| {
                !secrets.iter().any(|(had, _)| found.planned.one_key(had, key))
            };
            let new: Vec<_> = more.iter().filter(new).cloned().collect();
            secrets.extend(new);
        }
    }
    let mut groups: Vec<Group> = Vec::new();
    for (apps, found) in all {
        match groups.iter_mut().find(|group| group.apps == apps) {
            Some(group) => group.found.push(found),
            None => groups.push(Group { apps, found: vec![found] }),
        }
    }
    groups
}

impl Found {
    /// Whether installed `server` is this one: the same address or command line.
    pub fn is(&self, server: &Server) -> bool {
        match (&self.planned, &server.run) {
            (Planned::Url { url, .. }, Run::Url { url: own, .. }) => url == own,
            (Planned::Program { command, args, .. }, Run::Program { command: c, args: a, .. }) => {
                command == c && args == a
            }
            _ => false,
        }
    }
}

/// Which agents have an entry of their own for one of `servers`: the server's id and the agent's.
pub fn own_entries(imports: &[(App, Import)], servers: &[Server]) -> Vec<(String, &'static str)> {
    let agents = imports.iter().filter_map(|(app, import)| Some((app.agent()?, import)));
    let own = agents.flat_map(|(agent, import)| {
        let has = move |s: &&Server| import.found.iter().any(|found| found.is(s));
        servers.iter().filter(has).map(move |s| (s.id.clone(), agent))
    });
    own.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(import: &Import) -> Vec<&str> {
        import.found.iter().map(|f| f.name.as_str()).collect()
    }

    /// The servers left out, each with why.
    fn left(import: &Import) -> Vec<(&str, &str)> {
        import.left_out.iter().map(|l| (l.name.as_str(), l.why.as_str())).collect()
    }

    const UNREAD: &str = "cannot be read";

    fn at(url: &str, headers: &[(&str, &str)]) -> Planned {
        let secrets = headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Planned::Url { url: url.into(), secrets }
    }

    /// #631: what another app runs is found with its command line and its variables as keys;
    /// Trunkr's own entries are not for an import, and what cannot be carried says why.
    #[test]
    fn a_json_config_gives_its_servers_and_says_what_it_cannot_take() {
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
                "keyed": {"url": "https://api.example.com/mcp",
                    "headers": {"Authorization": "Bearer sk-2", "X-Empty": ""}},
                // Not for an import.
                "her-headers": {"url": "https://api.example.com/mcp",
                    "headers": {"Authorization": "Bearer ${TOKEN}"}},
                "their-headers": {"url": "https://api.example.com/mcp", "headersHelper": "/bin/x"},
                "its-headers": {"url": "https://api.example.com/mcp",
                    "headers": {"Mcp-Session-Id": "1"}},
                "headers-twice": {"url": "https://api.example.com/mcp",
                    "headers": {"X-Key": "1", "x-key": "2"}},
                "plain-http": {"url": "http://example.com/mcp"},
                "no-command": {"args": ["x"]},
                "odd-args": {"command": "npx", "args": "-y x"},
                "odd-env": {"command": "npx", "env": {"NOT A NAME": "x"}},
                "two-lines": {"command": "npx", "args": ["a\nb"]},
                "filled": {"command": "npx", "env": {"KEY": "${MY_KEY:-none}"}},
                "client": {"url": "https://mcp.example.com/mcp", "oauth": {"clientId": "c"}}
            },
            "projects": {
                "/work": {"mcpServers": {
                    "project-only": {"command": "npx"},
                    "trunkr-time": {"command": "/h", "args": ["--mcp-run", "time"]}}},
                "/other": {"mcpServers": {"project-only": {"command": "npx"}}}
            }
        });
        let import = App::ClaudeCode.read(&config.to_string());
        assert_eq!(names(&import), ["obsidian", "linear", "local", "keyed"]);
        assert_eq!(
            left(&import),
            [
                ("her-headers", "has a value Claude Code fills in"),
                ("their-headers", "has a value Claude Code fills in"),
                ("its-headers", "needs headers an import cannot take"),
                ("headers-twice", "needs headers an import cannot take"),
                ("plain-http", "is at an address that cannot be used"),
                ("no-command", UNREAD),
                ("odd-args", UNREAD),
                ("odd-env", UNREAD),
                ("two-lines", UNREAD),
                ("filled", "has a value Claude Code fills in"),
                ("client", "has a setting an import cannot take: oauth"),
                ("project-only", "is for one project only"),
            ]
        );
        let Planned::Program { command, args, env, secrets } = &import.found[0].planned else {
            panic!()
        };
        assert_eq!((command.as_str(), args.len()), ("uvx", 1));
        assert!(env.is_empty(), "every variable is a key");
        assert_eq!(secrets, &[("OBSIDIAN_API_KEY".to_owned(), "sk-1".to_owned())]);
        assert_eq!(import.found[0].planned.line(), "uvx mcp-obsidian");
        assert_eq!(import.found[1].planned, at("https://mcp.linear.app/mcp", &[]));
        let keyed = at("https://api.example.com/mcp", &[("Authorization", "Bearer sk-2")]);
        assert_eq!(import.found[3].planned, keyed);
        assert_eq!(keyed.line(), "https://api.example.com/mcp");
        for none in ["", "not json", "{}", r#"{"mcpServers": []}"#] {
            assert_eq!(App::Cursor.read(none), Import::default(), "{none}");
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
startup_timeout_sec = 20

[mcp_servers.docs.env]
DOCS_TOKEN = "t-1$1"

[mcp_servers.figma]
url = "https://mcp.figma.com/mcp"

[mcp_servers.keyed]
url = "https://api.example.com/mcp"
http_headers = {{ "X-Key" = "$k" }}

[mcp_servers.private]
url = "https://api.example.com/mcp"
bearer_token_env_var = "PRIVATE_TOKEN"

[mcp_servers.some]
command = "some-mcp"
cwd = "/work"
enabled_tools = ["read"]
disabled_tools = []

[mcp_servers.{PLUGIN}]
command = "/app/trunkr-askpass"
args = ["--mcp", "stdio"]

[mcp_servers.time]
command = "/app/trunkr-askpass"
args = ["--mcp-run", "time"]
"#
        );
        let import = App::Codex.read(&config);
        assert_eq!(names(&import), ["docs", "figma", "keyed"]);
        assert_eq!(import.found[2].planned, at("https://api.example.com/mcp", &[("X-Key", "$k")]));
        let why = "has a setting an import cannot take: cwd, enabled_tools";
        assert_eq!(left(&import), [("private", "has a value Codex fills in"), ("some", why)]);
        let Planned::Program { secrets, .. } = &import.found[0].planned else { panic!() };
        assert_eq!(secrets, &[("DOCS_TOKEN".to_owned(), "t-1$1".to_owned())]);
        assert_eq!(App::Codex.read("not [ toml"), Import::default());
        assert_eq!(App::Codex.read("model = \"x\"\n"), Import::default());
    }

    #[test]
    fn gemini_cli_and_opencode_give_theirs() {
        let gemini = r#"{
            // The user's own words, and "a // in a text" is none.
            "note": "see https://example.com /* here */", /* both kinds */
            "mcpServers": {
                "docs": {"command": "npx", "args": ["-y", "docs-mcp"], "trust": true, "timeout": 5},
                "figma": {"httpUrl": "https://mcp.figma.com/mcp"},
                "keyed": {"command": "x", "env": {"KEY": "$MY_KEY"}},
                "price": {"command": "x", "env": {"PRICE": "5$ or $"}},
                "some": {"command": "x", "includeTools": ["a"], "excludeTools": []},
            },
        }"#;
        let import = App::GeminiCli.read(gemini);
        assert_eq!(names(&import), ["docs", "figma", "price"]);
        assert_eq!(
            left(&import),
            [
                ("keyed", "has a value Gemini CLI fills in"),
                ("some", "has a setting an import cannot take: includeTools"),
            ]
        );
        assert_eq!(import.found[1].planned, at("https://mcp.figma.com/mcp", &[]));
        let opencode = json!({"mcp": {
            "docs": {"type": "local", "command": ["npx", "-y", "docs-mcp"], "enabled": true,
                "environment": {"KEY": "k"}},
            "linear": {"type": "remote", "url": "https://mcp.linear.app/mcp", "oauth": false,
                "enabled": false},
            "filled": {"type": "remote", "url": "https://mcp.example.com/{env:TEAM}"},
            "named": {"type": "local", "command": "npx -y x"},
            PLUGIN: {"type": "local", "command": ["/h", "--mcp", "stdio"]},
            "time": {"type": "local", "command": ["/h", "--mcp-run", "time"]},
        }});
        let import = App::OpenCode.read(&opencode.to_string());
        assert_eq!(names(&import), ["docs", "linear"]);
        assert_eq!(left(&import), [("filled", "has a value OpenCode fills in"), ("named", UNREAD)]);
        assert_eq!(import.found[0].planned.line(), "npx -y docs-mcp");
        let off: Vec<bool> = import.found.iter().map(|f| f.off).collect();
        assert_eq!(off, [false, true]);
    }

    /// One server several apps have is offered once, off for the agents it came from; two that
    /// only share a command line, but not a key, stay two.
    #[test]
    fn a_server_in_several_apps_is_one() {
        let program = |key: &str| {
            let env = if key.is_empty() { json!({}) } else { json!({"KEY": key}) };
            json!({"command": "npx", "args": ["-y", "docs-mcp"], "env": env})
        };
        let read = |app: App, servers: Value| {
            let block = if app == App::OpenCode { "mcp" } else { "mcpServers" };
            (app, app.read(&json!({block: servers}).to_string()))
        };
        let linear = "https://mcp.linear.app/mcp";
        let imports = [
            read(App::ClaudeCode, json!({"docs": program(""), "linear": {"url": linear}})),
            read(App::Cursor, json!({"documents": program("k-1"), "own": {"command": "own"}})),
            read(App::GeminiCli, json!({"docs": program("k-2"), "lin": {"httpUrl": linear}})),
            read(App::OpenCode, json!({"line": {"url": linear, "enabled": false}})),
        ];
        let groups = merged(&imports);
        let shown: Vec<(String, Vec<&str>)> = groups
            .iter()
            .map(|g| (g.label(), g.found.iter().map(|f| f.name.as_str()).collect()))
            .collect();
        assert_eq!(
            shown,
            [
                ("In Claude Code and Cursor".to_owned(), vec!["docs"]),
                ("In Claude Code, Gemini CLI and OpenCode".to_owned(), vec!["linear"]),
                ("In Cursor".to_owned(), vec!["own"]),
                ("In Gemini CLI".to_owned(), vec!["docs"]),
            ]
        );
        assert_eq!(groups[1].agents().collect::<Vec<_>>(), ["claude", "gemini", "opencode"]);
        assert!(!groups[1].found[0].off, "two of the three have it on");
        let Planned::Program { secrets, .. } = &groups[0].found[0].planned else { panic!() };
        assert_eq!(secrets, &[("KEY".to_owned(), "k-1".to_owned())], "the key one of them has");
        // A header's name is the same in any case: it is one key, sent once.
        let keyed = |name: &str| json!({"team": {"url": linear, "headers": {name: "Bearer k"}}});
        let imports_keyed = [
            read(App::ClaudeCode, keyed("Authorization")),
            read(App::Cursor, keyed("authorization")),
        ];
        let one = merged(&imports_keyed);
        assert_eq!((one.len(), one[0].found.len()), (1, 1));
        assert_eq!(one[0].found[0].planned, at(linear, &[("Authorization", "Bearer k")]));
        // Which of the installed ones an agent has already.
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let install = |found: &Found| {
            found.planned.clone().server(found.name.clone(), "x".into(), None, seal).unwrap()
        };
        let servers = [install(&groups[0].found[0]), install(&groups[1].found[0])];
        let own = own_entries(&imports, &servers);
        let own: Vec<(&str, &str)> = own.iter().map(|(id, agent)| (id.as_str(), *agent)).collect();
        assert_eq!(
            own,
            [
                ("docs", "claude"),
                ("linear", "claude"),
                ("docs", "gemini"),
                ("linear", "gemini"),
                ("linear", "opencode"),
            ]
        );
    }
}
