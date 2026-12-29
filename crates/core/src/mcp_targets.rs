//! How each agent gets the Library's servers, and the files of the ones that read them only from a
//! file of their own ([`FILES`]): that file's text with the servers in it ([`written`]). UI-free:
//! text in, text out; the app reads and writes the files.
//!
//! In such a file a server is Trunkr's helper with the server's id (`--mcp-run <id>`), so no
//! command and no key is in it, and the app decides at each start what that one runs. **Only an
//! entry with exactly those arguments is ever changed or removed**: that is what says an entry is
//! Trunkr's. A server at an address is written so too: the helper speaks to it.

use serde_json::{Map, Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

use crate::agent_tools::{SOCK_VAR, TOKEN_VAR, put_codex_entry_right};
use crate::mcp_import::json_of;
use crate::mcp_library::{RUN_ARG, Server, valid_id};

mod leave;
pub use leave::without_ours;

/// The setting with the agents whose own file Trunkr may write, by their ids: the user said yes to
/// each. Never synced: the files are this device's.
pub const ALLOWED_KEY: &str = "libraryAgentFiles";

/// How an agent gets its servers.
#[derive(Clone, Copy, Debug)]
pub enum Way {
    /// Claude Code: a plugin folder its pane names.
    PluginFolder,
    /// OpenCode: a config its pane's environment holds.
    OpencodeEnv,
    /// A file of its own, written on the user's click.
    File(&'static AgentFile),
}

/// The way of `agent` (its id in the catalog of agents); `None`: Trunkr has none for it.
pub fn way(agent: &str) -> Option<Way> {
    match agent {
        "claude" => Some(Way::PluginFolder),
        "opencode" => Some(Way::OpencodeEnv),
        _ => file_of(agent).map(Way::File),
    }
}

/// The file `agent` reads its servers from.
pub fn file_of(agent: &str) -> Option<&'static AgentFile> {
    FILES.iter().find(|f| f.agent == agent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Toml,
    Json,
}

/// An agent's own file with its servers.
#[derive(Debug)]
pub struct AgentFile {
    /// The agent's id and name, as the catalog of agents has them.
    pub agent: &'static str,
    pub name: &'static str,
    /// The file, in the agent's folder.
    pub file: &'static str,
    pub format: Format,
    /// The table in it that names the servers.
    pub block: &'static str,
    /// The helper's entry for a server's id.
    entry: fn(helper: &str, id: &str) -> Value,
}

/// The agents that read their servers from a file of their own. How each hands a pane's way to the
/// app on to the helper was tried with the program itself: neither writes a value into its file.
pub static FILES: [AgentFile; 2] = [
    AgentFile {
        agent: "codex",
        name: "Codex",
        file: "config.toml",
        format: Format::Toml,
        block: "mcp_servers",
        // Codex starts a server with a short list of variables and the ones named here.
        entry: |helper, id| json!({"command": helper, "args": [RUN_ARG, id], "env_vars": [SOCK_VAR, TOKEN_VAR]}),
    },
    AgentFile {
        agent: "gemini",
        name: "Gemini CLI",
        file: "settings.json",
        format: Format::Json,
        block: "mcpServers",
        // Gemini CLI keeps a variable with TOKEN in its name from a server unless it is named; one
        // that is not set arrives empty.
        entry: |helper, id| {
            let own = |name: &str| format!("${name}");
            json!({
                "command": helper,
                "args": [RUN_ARG, id],
                "env": {SOCK_VAR: own(SOCK_VAR), TOKEN_VAR: own(TOKEN_VAR)},
            })
        },
    },
];

/// The servers `agent`'s file is to name: the ones that are switched on and that the agent is to
/// have, but for an address the helper does not speak to.
pub fn named(servers: &[Server], agent: &str) -> Vec<String> {
    let live = servers.iter().filter(|s| s.on && s.has_launcher());
    let own = live.filter(|s| valid_id(&s.id) && s.scope.for_agent(agent));
    own.map(|s| s.id.clone()).collect()
}

/// What [`written`] made of an agent's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// The file's new text; `None`: it is as it should be already.
    pub text: Option<String>,
    /// Servers the agent has another one named as: left alone, so it does not have them.
    pub taken: Vec<String>,
}

/// The server a helper's entry starts: its arguments are `--mcp-run <id>` and nothing else, and it
/// names no address.
fn launched(entry: &Value) -> Option<&str> {
    let args = entry.get("args")?.as_array()?;
    let [run, id] = args.as_slice() else { return None };
    let ours = run.as_str() == Some(RUN_ARG) && entry.get("url").is_none();
    id.as_str().filter(|_| ours)
}

/// [`launched`] of an entry in a TOML file.
pub(crate) fn launches(entry: &Item) -> bool {
    launched(&of_toml(entry)).is_some()
}

/// A TOML item as JSON has it, to read and to compare; nothing is written from it.
pub(crate) fn of_toml(item: &Item) -> Value {
    use toml_edit::Value as Toml;
    fn one(v: &Toml) -> Value {
        match v {
            Toml::String(s) => json!(s.value()),
            Toml::Integer(n) => json!(n.value()),
            // JSON has no NaN and no infinity.
            Toml::Float(n) => json!(n.value().to_string()),
            Toml::Boolean(b) => json!(b.value()),
            Toml::Datetime(at) => json!(at.value().to_string()),
            Toml::Array(all) => all.iter().map(one).collect(),
            Toml::InlineTable(t) => t.iter().map(|(k, v)| (k.to_owned(), one(v))).collect(),
        }
    }
    let table = |t: &Table| t.iter().map(|(k, v)| (k.to_owned(), of_toml(v))).collect();
    match item {
        Item::None => Value::Null,
        Item::Value(v) => one(v),
        Item::Table(t) => table(t),
        Item::ArrayOfTables(all) => all.iter().map(table).collect(),
    }
}

impl AgentFile {
    /// "Codex's config.toml", as a line names it.
    pub fn called(&self) -> String {
        format!("{}'s {}", self.name, self.file)
    }

    fn refused(&self) -> String {
        format!("{} could not be read: left as it is", self.called())
    }

    /// The whole file as JSON has it, comments left out, an empty one without a key in it. `None`:
    /// it does not parse, or its servers are no table.
    fn read(&self, text: &str) -> Option<Map<String, Value>> {
        let doc = match self.format {
            Format::Toml => of_toml(text.parse::<DocumentMut>().ok()?.as_item()),
            Format::Json if text.trim().is_empty() => json!({}),
            Format::Json => json_of(text)?,
        };
        let Value::Object(doc) = doc else { return None };
        doc.get(self.block).is_none_or(Value::is_object).then_some(doc)
    }

    fn servers<'a>(
        &self,
        doc: &'a Map<String, Value>,
    ) -> impl Iterator<Item = (&'a str, &'a Value)> {
        let servers = doc.get(self.block).and_then(Value::as_object);
        servers.into_iter().flatten().map(|(name, entry)| (name.as_str(), entry))
    }

    /// Whether `text` has an entry of Trunkr's for the Library.
    pub fn has_ours(&self, text: &str) -> bool {
        self.read(text).is_some_and(|doc| self.servers(&doc).any(|(_, e)| launched(e).is_some()))
    }

    /// What of the file is not Trunkr's.
    fn others(&self, mut doc: Map<String, Value>) -> Map<String, Value> {
        if let Some(Value::Object(servers)) = doc.get_mut(self.block) {
            servers.retain(|_, entry| launched(entry).is_none());
            if servers.is_empty() {
                doc.remove(self.block);
            }
        }
        doc
    }
}

/// What there is to do to a file's servers.
#[derive(Default)]
struct Steps {
    /// Trunkr's entries for a server that is gone, off, or named otherwise now.
    gone: Vec<String>,
    /// Trunkr's that stay, to be put right where the helper is another one by now.
    stay: Vec<String>,
    /// Servers to add, in the Library's order.
    new: Vec<String>,
    /// The user's own servers of such a name.
    taken: Vec<String>,
}

/// The file's new text with Trunkr's entries as they should be: one for each of `ids`
/// ([`named`]) with `helper` as its program, and none besides. `text` is what the file holds now
/// (empty when there is none). Nothing else changes: the user's own servers, their comments and
/// their order stay, and one of theirs with a wanted name is left alone ([`FileChange::taken`]).
/// `Err`: the file cannot be read as what it should be, or a change would cost it its comments,
/// and it is not to be touched.
pub fn written(
    f: &AgentFile,
    text: &str,
    helper: &str,
    ids: &[String],
) -> Result<FileChange, String> {
    let doc = f.read(text).ok_or_else(|| f.refused())?;
    let mut steps = Steps::default();
    for (name, entry) in f.servers(&doc) {
        let wanted = ids.iter().any(|id| id == name);
        let list = match launched(entry) {
            None if wanted => &mut steps.taken,
            None => continue,
            Some(id) if wanted && id == name => &mut steps.stay,
            Some(_) => &mut steps.gone,
        };
        list.push(name.to_owned());
    }
    let there = |id: &&String| steps.stay.contains(id) || steps.taken.contains(id);
    steps.new = ids.iter().filter(|id| !there(id)).cloned().collect();
    let next = match f.format {
        Format::Toml => in_toml(f, text, helper, &steps),
        Format::Json => in_json(f, text, doc.clone(), helper, &steps),
    };
    let next = next.map_err(|()| f.refused())?;
    // What is the user's reads the same after it, or it is not written.
    if let Some(next) = &next {
        let plain = text.trim().is_empty() || serde_json::from_str::<Value>(text).is_ok();
        if f.format == Format::Json && !plain {
            return Err(format!("{} has comments or a stray comma: left as it is", f.called()));
        }
        let same = f.read(next).is_some_and(|now| f.others(now) == f.others(doc));
        if !same {
            return Err(format!("{} could not be changed safely: left as it is", f.called()));
        }
    }
    Ok(FileChange { text: next, taken: steps.taken })
}

fn in_toml(f: &AgentFile, text: &str, helper: &str, steps: &Steps) -> Result<Option<String>, ()> {
    let mut doc: DocumentMut = text.parse().map_err(|_| ())?;
    let mut changed = !steps.new.is_empty() || !steps.gone.is_empty();
    for name in &steps.stay {
        // In place: the keys keep their own comments and spacing.
        changed |= put_codex_entry_right(&mut doc[f.block][name.as_str()], helper);
    }
    if let Some(servers) = doc.get_mut(f.block).and_then(Item::as_table_like_mut) {
        for name in &steps.gone {
            servers.remove(name);
        }
    }
    if !steps.new.is_empty() {
        // Comments at the very end of the file stay above the new entries, and one without a
        // line break after it must not swallow the first entry's header.
        let mut trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
        if !text.trim().is_empty() && !trailing.ends_with('\n') {
            trailing.push('\n');
        }
        doc.set_trailing("");
        let servers = doc.entry(f.block).or_insert_with(|| {
            let mut servers = Table::new();
            servers.set_implicit(true);
            Item::Table(servers)
        });
        let servers = servers.as_table_mut().ok_or(())?;
        for (at, id) in steps.new.iter().enumerate() {
            let mut server = Table::new();
            for (key, v) in (f.entry)(helper, id).as_object().into_iter().flatten() {
                server[key] = match v.as_array() {
                    Some(words) => value(Array::from_iter(words.iter().filter_map(Value::as_str))),
                    None => value(v.as_str().unwrap_or_default()),
                };
            }
            if at == 0 {
                server.decor_mut().set_prefix(trailing.clone());
            }
            // Last in the file, in the Library's order.
            server.set_position(usize::MAX - steps.new.len() + at);
            servers.insert(id, Item::Table(server));
        }
    }
    Ok(changed.then(|| doc.to_string()))
}

fn in_json(
    f: &AgentFile,
    text: &str,
    mut doc: Map<String, Value>,
    helper: &str,
    steps: &Steps,
) -> Result<Option<String>, ()> {
    let mut changed = !steps.new.is_empty() || !steps.gone.is_empty();
    if changed || !steps.stay.is_empty() {
        let servers = doc.entry(f.block).or_insert_with(|| json!({}));
        let servers = servers.as_object_mut().ok_or(())?;
        servers.retain(|name, _| !steps.gone.contains(name));
        for name in &steps.stay {
            let entry = servers.get_mut(name).ok_or(())?;
            changed |= put_right(entry, &(f.entry)(helper, name));
        }
        for id in &steps.new {
            servers.insert(id.clone(), (f.entry)(helper, id));
        }
        if servers.is_empty() {
            doc.remove(f.block);
        }
    }
    Ok(changed.then(|| in_the_same_hand(text, &doc)))
}

/// An entry of Trunkr's in a JSON file as `own` has it: what else the user put into it stays.
/// Whether that changed anything.
fn put_right(entry: &mut Value, own: &Value) -> bool {
    let (Some(entry), Some(own)) = (entry.as_object_mut(), own.as_object()) else { return false };
    let mut changed = false;
    for (key, value) in own {
        match (entry.get_mut(key), value) {
            (Some(there), value) if there == value => {}
            // The variables beside Trunkr's own are the user's.
            (Some(there @ Value::Object(_)), Value::Object(_)) => {
                changed |= put_right(there, value);
            }
            _ => {
                entry.insert(key.clone(), value.clone());
                changed = true;
            }
        }
    }
    changed
}

/// `doc` as text, indented as `text` is, with its line ends.
fn in_the_same_hand(text: &str, doc: &Map<String, Value>) -> String {
    let blank = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = text.lines().find(|line| blank(line) > 0).map(|line| &line[..blank(line)]);
    let indent = indent.unwrap_or("  ");
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // No text in it has a line end of its own: JSON writes those as an escape.
    let pretty = serde_json::to_string_pretty(doc).unwrap_or_default();
    let lines = pretty.lines().map(|line| {
        let deep = blank(line);
        indent.repeat(deep / 2) + &line[deep..]
    });
    let mut out = lines.collect::<Vec<_>>().join(end);
    if text.is_empty() || text.ends_with('\n') {
        out.push_str(end);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::{PLUGIN, codex_config};
    use crate::mcp_library::Run;

    const HELPER: &str = "/app/trunkr-askpass";

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn codex() -> &'static AgentFile {
        file_of("codex").unwrap()
    }

    fn gemini() -> &'static AgentFile {
        file_of("gemini").unwrap()
    }

    /// The names of the servers `text` has, in their order.
    fn listed(f: &AgentFile, text: &str) -> Vec<String> {
        f.servers(&f.read(text).unwrap()).map(|(name, _)| name.to_owned()).collect()
    }

    fn server(id: &str, run: Run) -> Server {
        let (id, name) = (id.to_owned(), id.to_owned());
        let scope = Default::default();
        Server { id, name, run, on: true, catalog: None, at: None, scope, signed_in: false }
    }

    fn program(id: &str) -> Server {
        let run = Run::Program {
            command: "npx".into(),
            args: vec!["-y".into(), format!("{id}-mcp")],
            env: Vec::new(),
            secrets: vec![("API_KEY".into(), "sealed:k".into())],
        };
        server(id, run)
    }

    #[test]
    fn a_file_names_the_servers_its_agent_is_to_have() {
        let mut off = program("off");
        off.on = false;
        let mut other = program("other");
        other.scope.set_agent("codex", false);
        let at =
            |id: &str, url: &str| server(id, Run::Url { url: url.into(), secrets: Vec::new() });
        let linear = at("linear", "https://mcp.example.com/mcp");
        let old = at("old", "https://mcp.example.com/sse");
        let servers = [program("git"), off, linear, old, other, program("Not An Id")];
        assert_eq!(named(&servers, "codex"), ["git", "linear"]);
        assert_eq!(named(&servers, "gemini"), ["git", "linear", "other"]);
        for f in &FILES {
            let def = crate::agents::find(f.agent).unwrap();
            assert_eq!(def.name, f.name);
            assert!(matches!(way(f.agent), Some(Way::File(file)) if file.agent == f.agent));
        }
        assert!(way("aider").is_none());
    }

    /// Codex's file names what it is to have, no longer names what left, and nothing else in it
    /// changes.
    #[test]
    fn codex_gets_the_new_entries_and_loses_the_ones_that_left() {
        let user = "# my settings\nmodel = \"gpt-5\" # the big one\n\n[mcp_servers.mine]\ncommand = \"my-server\"\n# the end\n";
        let text = written(codex(), user, HELPER, &ids(&["git", "obsidian"])).unwrap();
        assert_eq!(text.taken, Vec::<String>::new());
        let text = text.text.expect("two entries to add");
        assert!(text.starts_with(user), "{text}");
        assert!(text.contains("# the end\n[mcp_servers.git]"), "{text}");
        assert_eq!(listed(codex(), &text), ["mine", "git", "obsidian"]);
        let doc = codex().read(&text).unwrap();
        assert_eq!(
            doc["mcp_servers"]["git"],
            json!({"command": HELPER, "args": ["--mcp-run", "git"], "env_vars": [SOCK_VAR, TOKEN_VAR]})
        );
        // As it should be: nothing to write.
        let again = written(codex(), &text, HELPER, &ids(&["git", "obsidian"])).unwrap();
        assert_eq!(again.text, None);
        // One left, a new one came, the helper moved.
        let moved = written(codex(), &text, "/new/helper", &ids(&["git", "time"])).unwrap();
        let moved = moved.text.unwrap();
        assert_eq!(listed(codex(), &moved), ["mine", "git", "time"]);
        let doc = codex().read(&moved).unwrap();
        assert_eq!(doc["mcp_servers"]["git"]["command"], "/new/helper");
        assert_eq!(doc["mcp_servers"]["mine"]["command"], "my-server");
        // None left: Trunkr's go, the user's file is as it was.
        assert!(codex().has_ours(&text));
        let emptied = written(codex(), &text, HELPER, &[]).unwrap().text.unwrap();
        assert!(!codex().has_ours(&emptied));
        assert_eq!(listed(codex(), &emptied), ["mine"]);
        assert!(emptied.starts_with("# my settings\nmodel = \"gpt-5\" # the big one\n"));
    }

    #[test]
    fn gemini_cli_gets_them_among_its_own_settings() {
        let user = "{\n    \"theme\": \"Dark\",\n    \"mcpServers\": {\n        \"mine\": {\"command\": \"my-server\", \"args\": [1.50]}\n    },\n    \"last\": true\n}";
        let text = written(gemini(), user, HELPER, &ids(&["git", "time"])).unwrap().text.unwrap();
        assert!(text.starts_with("{\n    \"theme\": \"Dark\",\n    \"mcpServers\": {\n"), "{text}");
        assert!(text.ends_with("    \"last\": true\n}"), "its order and its end stay: {text}");
        assert_eq!(listed(gemini(), &text), ["mine", "git", "time"]);
        let doc = gemini().read(&text).unwrap();
        assert_eq!(
            doc["mcpServers"]["git"],
            json!({"command": HELPER, "args": ["--mcp-run", "git"],
                "env": {SOCK_VAR: "$TRUNKR_TOOLS_SOCK", TOKEN_VAR: "$TRUNKR_TOOLS_TOKEN"}})
        );
        assert_eq!(written(gemini(), &text, HELPER, &ids(&["git", "time"])).unwrap().text, None);
        // What the user added to an entry of Trunkr's stays when it is put right.
        let mut trusted = doc.clone();
        trusted["mcpServers"]["git"]["trust"] = json!(true);
        trusted["mcpServers"]["git"]["env"]["TZ"] = json!("UTC");
        trusted["mcpServers"]["git"]["env"][TOKEN_VAR] = json!("");
        let trusted = Value::Object(trusted).to_string();
        let moved = written(gemini(), &trusted, "/new/helper", &ids(&["git"])).unwrap();
        let moved = gemini().read(&moved.text.unwrap()).unwrap();
        assert_eq!(
            moved["mcpServers"]["git"],
            json!({"command": "/new/helper", "args": ["--mcp-run", "git"],
                "env": {SOCK_VAR: "$TRUNKR_TOOLS_SOCK", TOKEN_VAR: "$TRUNKR_TOOLS_TOKEN", "TZ": "UTC"},
                "trust": true})
        );
        assert_eq!(moved["mcpServers"].as_object().unwrap().len(), 2, "time left");
        // Without one of Trunkr's it is the user's own again.
        let emptied = written(gemini(), &text, HELPER, &[]).unwrap().text.unwrap();
        assert_eq!(gemini().read(&emptied), gemini().read(user));
        // A file that is new has nothing but the servers, and none is made for nothing.
        let new = written(gemini(), "", HELPER, &ids(&["git"])).unwrap().text.unwrap();
        assert!(new.starts_with("{\n  \"mcpServers\": {\n    \"git\": {") && new.ends_with("}\n"));
        assert_eq!(written(gemini(), "", HELPER, &[]).unwrap().text, None);
        assert_eq!(written(codex(), "", HELPER, &[]).unwrap().text, None);
        // Windows' line ends stay what they are.
        let dos = written(gemini(), "{\r\n\t\"a\": 1\r\n}\r\n", HELPER, &ids(&["git"])).unwrap();
        let dos = dos.text.unwrap();
        assert!(dos.starts_with("{\r\n\t\"a\": 1,\r\n\t\"mcpServers\""), "{dos:?}");
        assert!(!dos.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn what_cannot_be_read_is_left_as_it_is() {
        for text in ["not [ toml", "mcp_servers = 3\n"] {
            let why = written(codex(), text, HELPER, &ids(&["git"])).unwrap_err();
            assert_eq!(why, "Codex's config.toml could not be read: left as it is");
            assert!(!codex().has_ours(text));
        }
        for text in ["{ theme", "[]", r#"{"mcpServers": []}"#] {
            let why = written(gemini(), text, HELPER, &ids(&["git"])).unwrap_err();
            assert_eq!(why, "Gemini CLI's settings.json could not be read: left as it is");
        }
        // Comments are the user's: such a file is read, and is not written.
        let good = written(gemini(), "", HELPER, &ids(&["git"])).unwrap().text.unwrap();
        let commented = format!("// mine\n{good}");
        assert!(gemini().has_ours(&commented));
        assert_eq!(written(gemini(), &commented, HELPER, &ids(&["git"])).unwrap().text, None);
        for more in [&[][..], &["git", "time"]] {
            let why = written(gemini(), &commented, HELPER, &ids(more)).unwrap_err();
            let left = "Gemini CLI's settings.json has comments or a stray comma: left as it is";
            assert_eq!(why, left);
        }
        // Servers in one line of a TOML file take no entry of their own.
        assert!(written(codex(), "mcp_servers = {}\n", HELPER, &ids(&["git"])).is_err());
    }

    /// The launchers from before the rename pass on today's variables, and a server whose id
    /// became Trunkr's own is named by its new one.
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
        // The same program, so only the variables tell.
        assert!(written(codex(), &config, "/old/helper", &ids(&["git"])).unwrap().text.is_some());
        let now = ids(&["git", "trunkr-about-1"]);
        let text = written(codex(), &config, "/new/helper", &now).unwrap().text.unwrap();
        assert!(!text.contains(OLD_TOOLS_SOCK_VAR) && !text.contains(OLD_TOOLS_TOKEN_VAR));
        assert_eq!(written(codex(), &text, "/new/helper", &now).unwrap().text, None);
        assert_eq!(listed(codex(), &text), ["git", "trunkr-about-1"]);
    }

    /// A server of the user's own with a wanted name is left alone, and so is Trunkr's own entry
    /// for its tools, and one that only looks like the helper's.
    #[test]
    fn the_users_server_of_the_same_name_stays() {
        let own = codex_config("", HELPER).unwrap().unwrap();
        let config =
            format!("{own}\n[mcp_servers.git]\ncommand = \"git-mcp\"\nargs = [\"serve\"]\n");
        let change = written(codex(), &config, HELPER, &ids(&["git", "time"])).unwrap();
        assert_eq!(change.taken, ["git"]);
        let doc = codex().read(&change.text.unwrap()).unwrap();
        assert_eq!(doc["mcp_servers"]["git"]["command"], "git-mcp");
        assert_eq!(doc["mcp_servers"][PLUGIN]["args"], json!(["--mcp", "stdio"]));
        assert!(doc["mcp_servers"].get("time").is_some());
        let theirs = r#"{"mcpServers": {"git": {"command": "x", "args": ["--mcp-run", "git", "-v"]},
            "time": {"url": "https://example.com", "args": ["--mcp-run", "time"]}}}"#;
        let change = written(gemini(), theirs, HELPER, &ids(&["git", "time"])).unwrap();
        assert_eq!((change.text, change.taken), (None, ids(&["git", "time"])));
        assert_eq!(written(gemini(), theirs, HELPER, &[]).unwrap().text, None);
        // An entry named for one server that starts another is not Trunkr's as it stands.
        let crossed = "[mcp_servers.time]\ncommand = \"/h\"\nargs = [\"--mcp-run\", \"git\"]\n";
        let fixed = written(codex(), crossed, "/h", &ids(&["time"])).unwrap().text.unwrap();
        let doc = codex().read(&fixed).unwrap();
        assert_eq!(doc["mcp_servers"]["time"]["args"], json!(["--mcp-run", "time"]));
    }
}
