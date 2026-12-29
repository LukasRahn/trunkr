//! The MCP library (#629, flag `MCP_LIBRARY`): MCP servers the user installs once in Trunkr,
//! which every agent Trunkr starts then has, beside Trunkr's own tools
//! ([`crate::agent_tools`]). UI-free: the installed servers as `settings.mcpServers` holds them,
//! the catalog to pick from (bundled, and fetched from the website), what an install makes of a
//! catalog entry, each agent's config for the servers, and the wire on which the helper asks the
//! app what a server runs.
//!
//! Three rules carry the design:
//! - **A server is a command that runs here**, so [`KEY`] is this device's: never synced, never
//!   imported. What is installed is a copy of the catalog's entry, taken on the user's click on a
//!   dialog that shows the command: a later change of the catalog changes nothing that runs.
//! - **No key in a file or in a pane's environment.** A server that is a program is named to an
//!   agent as the helper with [`RUN_ARG`] and its id. The helper asks the app ([`SPAWN`]) over the
//!   tools' pipe, with the pane's token, for the command and the keys (sealed in the config, opened
//!   by the app), and runs it on its own stdio. So a removed or switched-off server stops starting
//!   at once, and only a process of the pane gets a key (#503). A server at an address with a key
//!   stored here, and any in an agent's own file, is named so too: the helper speaks to the address
//!   for the agent (`trunkr_mcp`).
//! - **The catalog is read fail-closed** ([`parse_catalog`]): a runner other than [`RUNNERS`], an
//!   address that is neither https nor on this computer, or anything out of shape drops the entry.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use url::Url;

use crate::agent_tools::{HELPER_VAR, Outcome, PLUGIN, SOCK_VAR, TOKEN_VAR};
use crate::browser_pane::is_local_url;
use crate::library_scope::{ForProjects, PROJECTS, Scope};
use crate::names;
use crate::shell::find_in_path;

/// `settings.mcpServers`: the servers installed on this device, never synced.
pub const KEY: &str = "mcpServers";

/// `settings.mcpWorkspaces`: which of the installed servers a saved workspace's agents get, by
/// the workspace's id, as it was kept before a server had its own [`Scope`]. Only read ([`servers`]):
/// the first change in the Library puts it into the servers and removes it.
pub const WORKSPACES_KEY: &str = "mcpWorkspaces";

/// The helper's first argument that makes it a library server's launcher: `--mcp-run <id>`. Two
/// arguments, as the tools' server: ssh runs the helper with exactly one.
pub const RUN_ARG: &str = "--mcp-run";

/// The helper's question to the app on the tools' wire: what server `id` runs. No tool is named
/// so (a `/` is in none), and the app answers it whether the agent tools are switched on or not.
pub const SPAWN: &str = "library/spawn";

/// The helper's word that a server it was told to run did not start ([`failed_args`]): its row in
/// the Library says so.
pub const FAILED: &str = "library/failed";

/// What a library key is sealed as: this tag, then the key. A value sealed for anything else
/// (an SSH password, an account's key) that an agent copies into a server's entry in the config
/// opens to no key here, so the helper's question is no way to read it (#510).
pub use crate::names::SEAL_LIBRARY_KEY as SEAL_TAG;

/// Whether the app fetches the lists to pick from (this catalog, the skills and the plugins)
/// from the website. Off: only the lists this build ships are offered, which come signed with
/// the release; the website's are not signed (#630).
/// shortcut: a new entry needs an app update; sign the lists with the release key and check
/// them through `trunkr_update` before this goes back on, and show our words and logo
/// (`library_look`) only for an entry that is the bundled one.
pub const FETCH_LISTS: bool = false;

/// Where the catalog is fetched from (`public/mcp-catalog.json` in the site's repository).
pub use crate::names::CATALOG_URL;
/// The last fetched catalog, in the data folder.
pub const CATALOG_FILE: &str = "mcp-catalog.json";
/// More than a catalog is: a bigger answer is not read.
pub const MAX_CATALOG: u64 = 512 * 1024;
/// The catalog format this build reads. A higher one is refused whole.
pub const SCHEMA: u64 = 1;
/// The catalog this build ships: what shows before the first fetch, and without a network.
pub const BUNDLED: &str = include_str!("mcp_catalog.json");

/// What a catalog entry may run: a package runner, never a program of its own naming.
pub const RUNNERS: [&str; 3] = ["npx", "uvx", "docker"];

/// Whether `package`, as `runner` (one of [`RUNNERS`]) takes it, names one version: what runs is
/// then what the user agreed to, whatever its publisher releases later. An image's tag can still be
/// pushed again, only a digest cannot.
pub(crate) fn pinned(runner: &str, package: &str) -> bool {
    let version = |version: &str, parts: usize| {
        let plain = |c: char| c.is_ascii_alphanumeric() || ".+-".contains(c);
        let number = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
        let mut numbers = version.split(['-', '+']).next().unwrap_or_default().split('.');
        version.starts_with(|c: char| c.is_ascii_digit())
            && version.chars().all(plain)
            && (0..parts).all(|_| numbers.next().is_some_and(number))
    };
    match runner {
        // All three numbers: npm reads fewer as the newest of a line.
        "npx" => {
            package.rsplit_once('@').is_some_and(|(name, v)| !name.is_empty() && version(v, 3))
        }
        "uvx" => {
            let named = package.split_once("==").or_else(|| package.split_once('@'));
            named.is_some_and(|(_, v)| version(v, 0))
        }
        _ => {
            let image = package.rsplit('/').next().unwrap_or_default();
            let tag = image.split_once(':').map(|(_, tag)| tag);
            package.contains("@sha256:") || tag.is_some_and(|t| !t.is_empty() && t != "latest")
        }
    }
}

pub(crate) const MAX_ID: usize = 40;
pub(crate) const MAX_NAME: usize = 40;
pub(crate) const MAX_DESCRIPTION: usize = 120;
pub(crate) const MAX_ARG: usize = 300;
pub(crate) const MAX_ARGS: usize = 24;
pub(crate) const MAX_INPUTS: usize = 8;
const MAX_URL: usize = 300;
const MAX_VALUE: usize = 4096;
const MAX_ENTRIES: usize = 500;

/// What an installed server is to an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    /// A program on this computer, speaking MCP on its stdio. `secrets` are sealed with the
    /// keystore, as an SSH password is.
    Program {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        secrets: Vec<(String, String)>,
    },
    /// A server at an address, and the headers each message to it carries: name and sealed value.
    /// Without one the agent goes there itself, and signs in itself where it must.
    Url { url: String, secrets: Vec<(String, String)> },
}

/// A server installed on this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    /// Its name to the agents, unique in the library.
    pub id: String,
    pub name: String,
    pub run: Run,
    /// Off: listed, but no agent gets it.
    pub on: bool,
    /// The catalog entry it was installed from.
    pub catalog: Option<String>,
    /// When it was added, or last updated from its list, in ms since the epoch.
    pub at: Option<u64>,
    /// Which agents and projects get it.
    pub scope: Scope,
    /// This device has a sign-in of Trunkr's for it, which every agent then has through the helper.
    /// Never in the config: whoever hands the servers on says it.
    pub signed_in: bool,
}

/// Whether `id` can name a server: lowercase letters, digits and dashes, a letter or digit
/// first, and not one of Trunkr's own (its tools, the About's server, #1091).
pub fn valid_id(id: &str) -> bool {
    let shape = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !id.is_empty()
        && id.len() <= MAX_ID
        && id.chars().all(shape)
        && !id.starts_with('-')
        && !own_id(id)
}

/// Whether `id` names one of Trunkr's own servers.
fn own_id(id: &str) -> bool {
    [PLUGIN, crate::agent_tools::ABOUT_SERVER].contains(&id)
}

/// The id a server stored in `list` under `id` has: its own, else (one that was installed before
/// the name was Trunkr's) with `-1` after it, or the next number no other server has. Once the
/// list was saved with that id, a workspace's choice may still name the first one.
fn id_beside_own(id: &str, list: &[Value]) -> String {
    if !own_id(id) {
        return id.to_owned();
    }
    let has = |id: &str| list.iter().any(|s| text(s, "id") == Some(id));
    let stored = has(id);
    (1..).map(|n| format!("{id}-{n}")).find(|id| !stored || !has(id)).unwrap_or_default()
}

/// Text a row shows: something, on one line, without control characters, at most `max` long.
pub(crate) fn plain(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= max && !text.chars().any(hidden_char)
}

/// A value handed to a program (an argument, a variable): may be empty, never a control character.
pub(crate) fn value_ok(text: &str) -> bool {
    text.len() <= MAX_VALUE && !text.chars().any(hidden_char)
}

/// A character a dialog would not show as itself: a control character, or one of Unicode's
/// format characters (category Cf: bidi overrides, zero-width ones), with which a list's text
/// could read as something other than what runs.
pub(crate) fn hidden_char(c: char) -> bool {
    const FORMAT: [(u32, u32); 19] = [
        (0x00AD, 0x00AD),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
    ];
    let n = u32::from(c);
    c.is_control()
        || FORMAT.iter().any(|&(from, to)| (from..=to).contains(&n))
        || n == 0xE0001
        || (0xE0020..=0xE007F).contains(&n)
}

/// Whether `name` can be an environment variable's name. Trunkr's own way to the app is not
/// for a server to set, nor any variable of the former app's panes: a helper that finds the new
/// ones missing still reads those. In any case, as Windows reads names.
pub fn env_name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 64
        && ![HELPER_VAR, SOCK_VAR, TOKEN_VAR]
            .iter()
            .chain(&names::OLD_VARS)
            .any(|own| name.eq_ignore_ascii_case(own))
}

/// A variable a catalog entry may ask for: its own configuration, in capitals, named as a server
/// names its key, address or account (an allowlist of endings), or any switch that stops usage
/// data, the server's or another's (`<NAME>_DISABLE_TELEMETRY`, #683). Never one of a runner's
/// or the system's own (Docker's daemon, Node's or Python's loading, git, TLS, a proxy), which
/// would change what an install runs or where its keys go: a list from the network must not be
/// able to make an install do something its dialog does not show.
pub(crate) fn catalog_env_ok(name: &str) -> bool {
    const ENDINGS: [&str; 21] = [
        "_KEY",
        "_TOKEN",
        "_SECRET",
        "_PASSWORD",
        "_PWD",
        "_URL",
        "_URI",
        "_HOST",
        "_PORT",
        "_ID",
        "_NAME",
        "_PROFILE",
        "_REGION",
        "_STRING",
        "_USER",
        "_USERNAME",
        "_EMAIL",
        "_DOMAIN",
        "_ENDPOINT",
        "_ORG",
        "_DISABLE_TELEMETRY",
    ];
    // What fetches or loads code besides: other package managers and the browsers' downloads
    // (`PLAYWRIGHT_DOWNLOAD_HOST` would hand a browser server a build of the list's choosing).
    const PREFIXES: [&str; 29] = [
        "LD_",
        "DYLD_",
        names::VAR_PREFIX,
        names::OLD_VAR_PREFIX,
        "DOCKER_",
        "CONTAINER_",
        "CONTAINERS_",
        "PODMAN_",
        "BUILDKIT_",
        "NODE_",
        "NPM_",
        "COREPACK_",
        "YARN_",
        "PNPM_",
        "BUN_",
        "DENO_",
        "NVM_",
        "ELECTRON_",
        "PLAYWRIGHT_",
        "PUPPETEER_",
        "PYTHON",
        "PIP_",
        "UV_",
        "JAVA_",
        "GIT_",
        "SSL_",
        "SSH_",
        "CURL_",
        "XDG_",
    ];
    env_name_ok(name)
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && ENDINGS.iter().any(|e| name.ends_with(e) && name.len() > e.len())
        && !PREFIXES.iter().any(|p| name.starts_with(p))
        && !name.contains("PROXY")
}

/// Whether a server may be at `url`: https, or http on this computer (an app's own server), with
/// no credentials in it. Nothing an agent's config would read as a variable either: the address
/// is written as it is into Claude Code's `.mcp.json` (`${VAR}`) and OpenCode's config
/// (`{env:VAR}`, `{file:…}`), which would put a secret of the pane's into the request.
pub fn url_ok(url: &str) -> bool {
    let hidden = |c: char| hidden_char(c) || c.is_whitespace() || "${}".contains(c);
    if url.len() > MAX_URL || url.chars().any(hidden) {
        return false;
    }
    let Ok(parsed) = Url::parse(url) else { return false };
    let scheme = match parsed.scheme() {
        "https" => true,
        "http" => is_local_url(url),
        _ => false,
    };
    scheme
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// Whether both are at one place: the same scheme, host and port.
pub fn same_origin(a: &str, b: &str) -> bool {
    let origin = |url: &str| Url::parse(url).ok().map(|url| url.origin());
    origin(a).is_some_and(|a| a.is_tuple() && origin(b) == Some(a))
}

/// Whether `name` is a header's name as HTTP spells one: a token of RFC 9110.
pub fn header_token(name: &str) -> bool {
    let sign = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
    !name.is_empty() && name.len() <= 64 && name.chars().all(sign)
}

/// Whether the messages have header `name` already, or it is the connection's own: not the user's
/// to set.
fn own_header(name: &str) -> bool {
    const OWN: [&str; 16] = [
        "accept",
        "accept-encoding",
        "connection",
        "content-encoding",
        "content-length",
        "content-type",
        "cookie",
        "expect",
        "host",
        "keep-alive",
        "last-event-id",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ];
    let name = name.to_ascii_lowercase();
    name.starts_with("mcp-") || OWN.contains(&name.as_str())
}

/// Whether header `name` can be stored for a server.
pub(crate) fn header_name_ok(name: &str) -> bool {
    header_token(name) && !own_header(name)
}

/// What a header can hold: plain letters, digits and signs.
pub(crate) fn header_value_ok(value: &str) -> bool {
    value_ok(value) && value.chars().all(|c| (' '..='~').contains(&c))
}

/// Whether `url` speaks the older SSE transport: by the convention of its path, `…/sse`.
pub fn is_sse(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.path().trim_end_matches('/').ends_with("/sse"))
}

pub(crate) fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// The strings of the list at `key`; `None` when it is there and anything else.
pub(crate) fn strings(v: &Value, key: &str) -> Option<Vec<String>> {
    match v.get(key) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(list)) => {
            list.iter().map(|a| a.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()
        }
        Some(_) => None,
    }
}

/// The name → text pairs of the object at `key`; `None` when it is there and anything else.
pub(crate) fn pairs(v: &Value, key: &str) -> Option<Vec<(String, String)>> {
    match v.get(key) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
            .collect::<Option<Vec<_>>>(),
        Some(_) => None,
    }
}

impl Server {
    /// A server as the config holds it in `list`; `None` for one that is out of shape, which never
    /// runs.
    fn from_json(v: &Value, list: &[Value]) -> Option<Server> {
        let id = Some(id_beside_own(text(v, "id")?, list)).filter(|id| valid_id(id))?;
        let name = text(v, "name").filter(|n| plain(n, MAX_NAME)).unwrap_or(&id).trim().to_owned();
        let run = match text(v, "url") {
            Some(url) => {
                let url = Some(url).filter(|u| url_ok(u))?.to_owned();
                let secrets = pairs(v, HEADERS)?;
                let shaped = secrets.len() <= MAX_INPUTS
                    && secrets.iter().all(|(name, _)| header_name_ok(name))
                    && (secrets.is_empty() || !is_sse(&url));
                shaped.then_some(Run::Url { url, secrets })?
            }
            None => {
                let command = text(v, "command").filter(|c| plain(c, MAX_ARG))?.to_owned();
                let args = strings(v, "args")?;
                let (env, secrets) = (pairs(v, "env")?, pairs(v, "secretEnv")?);
                let names = env.iter().chain(&secrets).all(|(k, _)| env_name_ok(k));
                let values = args.iter().chain(env.iter().map(|(_, v)| v)).all(|a| value_ok(a));
                if !names || !values {
                    return None;
                }
                Run::Program { command, args, env, secrets }
            }
        };
        let on = v.get("on").and_then(Value::as_bool).unwrap_or(true);
        let catalog = text(v, "catalog").filter(|c| valid_id(c)).map(str::to_owned);
        let at = v.get("at").and_then(Value::as_u64);
        Some(Server {
            id,
            name,
            run,
            on,
            catalog,
            at,
            scope: Scope::from_json(v),
            signed_in: false,
        })
    }

    /// The server for the config.
    pub fn to_json(&self) -> Value {
        let object = |pairs: &[(String, String)]| {
            Value::Object(pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
        };
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("name".into(), json!(self.name));
        match &self.run {
            Run::Url { url, secrets } => {
                out.insert("url".into(), json!(url));
                if !secrets.is_empty() {
                    out.insert(HEADERS.into(), object(secrets));
                }
            }
            Run::Program { command, args, env, secrets } => {
                out.insert("command".into(), json!(command));
                out.insert("args".into(), json!(args));
                if !env.is_empty() {
                    out.insert("env".into(), object(env));
                }
                if !secrets.is_empty() {
                    out.insert("secretEnv".into(), object(secrets));
                }
            }
        }
        out.insert("on".into(), json!(self.on));
        if let Some(catalog) = &self.catalog {
            out.insert("catalog".into(), json!(catalog));
        }
        if let Some(at) = self.at {
            out.insert("at".into(), json!(at));
        }
        self.scope.put(&mut out);
        Value::Object(out)
    }

    /// What the row shows under the name: the command line, or the address. Never a key.
    pub fn line(&self) -> String {
        match &self.run {
            Run::Url { url, .. } => url.clone(),
            Run::Program { command, args, .. } => command_line(command, args),
        }
    }

    /// Its keys as they are stored: a program's variables, an address's headers.
    pub fn secrets(&self) -> &[(String, String)] {
        match &self.run {
            Run::Program { secrets, .. } | Run::Url { secrets, .. } => secrets,
        }
    }

    /// Whether it is at an address, not a program on this computer.
    pub fn is_online(&self) -> bool {
        matches!(self.run, Run::Url { .. })
    }

    /// Whether Trunkr's helper can stand for it in an agent's config: it runs a program, and speaks
    /// to an address, but not to one of the older kind ([`is_sse`]).
    pub fn has_launcher(&self) -> bool {
        !matches!(&self.run, Run::Url { url, .. } if is_sse(url))
    }

    /// Whether every agent gets it as the helper: a program, or an address with a key or a sign-in
    /// stored here, which no config of an agent's may hold.
    fn by_launcher(&self) -> bool {
        let program = matches!(self.run, Run::Program { .. });
        self.has_launcher() && (program || self.signed_in || !self.secrets().is_empty())
    }

    /// Whether Trunkr can sign in to it for the agents: the helper speaks to it, and no key of the
    /// user's is where the sign-in's would be.
    pub fn signs_in(&self) -> bool {
        let own = |(name, _): &(String, String)| name.eq_ignore_ascii_case(AUTHORIZATION);
        self.is_online() && self.has_launcher() && !self.secrets().iter().any(own)
    }

    /// All it runs, for a dialog: each variable as `KEY=value` in front of the command, a key as
    /// `KEY=\u{2022}\u{2022}\u{2022}`, as [`preview`] shows an install; or the address.
    pub fn shown(&self) -> String {
        let Run::Program { env, secrets, .. } = &self.run else { return self.line() };
        let env = env.iter().map(|(k, v)| format!("{k}={v}"));
        let keys = secrets.iter().map(|(k, _)| format!("{k}={HIDDEN_KEY}"));
        let words = env.chain(keys).map(|var| command_line(&var, &[]));
        words.chain([self.line()]).collect::<Vec<_>>().join(" ")
    }

    /// The program it needs on this computer, by its name for the user.
    pub fn needs(&self) -> Option<&'static str> {
        match &self.run {
            Run::Program { command, .. } => needs(command),
            Run::Url { .. } => None,
        }
    }
}

/// The header a key or a sign-in is mostly sent in.
const AUTHORIZATION: &str = "authorization";
/// What is in front of a sign-in's token there.
const BEARER: &str = "Bearer ";

/// Where a stored server at an address keeps its headers, each value sealed.
const HEADERS: &str = "secretHeaders";

/// What a dialog shows for a key.
const HIDDEN_KEY: &str = "\u{2022}\u{2022}\u{2022}";

fn stored(settings: Option<&Value>) -> &[Value] {
    settings.and_then(|s| s.get(KEY)).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The servers installed here, as `settings` has them, in its order. One that is out of shape,
/// or whose id an earlier one has, is left out: it never runs. One without projects of its own
/// has the ones the workspaces' choices left it ([`WORKSPACES_KEY`]).
pub fn servers(settings: Option<&Value>) -> Vec<Server> {
    let list = stored(settings);
    let choices = workspace_choices(settings);
    let mut seen = HashSet::new();
    let server = |v: &Value| {
        let mut server = Server::from_json(v, list)?;
        if v.get(PROJECTS).is_none() {
            let without = choices.iter().filter(|(_, chosen)| !chosen.contains(&server.id));
            let without = without.map(|(id, _)| (*id).to_owned());
            // `agentsOff` out of shape has closed it already.
            if let ForProjects::AllBut(but) = &mut server.scope.projects {
                but.extend(without);
            }
        }
        Some(server)
    };
    list.iter().filter_map(server).filter(|s| seen.insert(s.id.clone())).collect()
}

/// `servers` for the config ([`KEY`]).
pub fn to_setting(servers: &[Server]) -> Value {
    Value::Array(servers.iter().map(Server::to_json).collect())
}

/// Each workspace that chose its servers, and the ones it chose ([`WORKSPACES_KEY`]).
fn workspace_choices(settings: Option<&Value>) -> Vec<(&str, Vec<String>)> {
    let all = settings.and_then(|s| s.get(WORKSPACES_KEY)).and_then(Value::as_object);
    let ids = |list: &Value| -> Option<Vec<String>> {
        let ids = list.as_array()?.iter().filter_map(Value::as_str);
        Some(ids.map(|id| id_beside_own(id, stored(settings))).collect())
    };
    all.into_iter().flatten().filter_map(|(id, list)| Some((id.as_str(), ids(list)?))).collect()
}

/// `settings` with `servers` in place of the ones it has. Their scopes hold all that the
/// workspaces' choices said, so those go.
pub fn put_servers(settings: &mut Map<String, Value>, servers: &[Server]) {
    settings.insert(KEY.into(), to_setting(servers));
    settings.shift_remove(WORKSPACES_KEY);
}

/// `base` as an id no server in `taken` has: itself, else with `-2`, `-3`, … after it.
pub fn unique_id(base: &str, taken: &[Server]) -> String {
    let has = |id: &str| taken.iter().any(|s| s.id == id);
    if !has(base) {
        return base.to_owned();
    }
    let stem: String = base.chars().take(MAX_ID - 4).collect();
    (2..).map(|n| format!("{stem}-{n}")).find(|id| !has(id)).unwrap_or_default()
}

/// A command line as the user reads it: an argument with a blank or a quote in it is quoted.
pub fn command_line(command: &str, args: &[String]) -> String {
    let quote = |a: &str| {
        if a.is_empty() || a.contains([' ', '\t', '"']) {
            format!("\"{}\"", a.replace('"', "\\\""))
        } else {
            a.to_owned()
        }
    };
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The program a command needs, by its name for the user: Node.js for `npx`, uv for `uvx`,
/// Docker for `docker`. `None` for a program of the user's own.
pub fn needs(command: &str) -> Option<&'static str> {
    let file = command.rsplit(['/', '\\']).next().unwrap_or(command).to_ascii_lowercase();
    let stem = file.split('.').next().unwrap_or_default();
    match stem {
        "npx" | "npm" | "node" => Some("Node.js"),
        "uvx" | "uv" => Some("uv"),
        "docker" => Some("Docker"),
        _ => None,
    }
}

/// Where the user gets the program [`needs`] names: its own site.
pub fn site_of(needs: &str) -> Option<&'static str> {
    match needs {
        "Node.js" => Some("https://nodejs.org"),
        "uv" => Some("https://docs.astral.sh/uv/getting-started/installation/"),
        "Docker" => Some("https://www.docker.com/products/docker-desktop/"),
        _ => None,
    }
}

/// Where the helper finds `command`: itself when it names a path, else the first of that name
/// on `path` (the pane's `PATH`, where a version manager put its tools). On Windows a runner is
/// often a script (`npx.cmd`), so those extensions count too.
pub fn program_path(
    command: &str,
    path: &str,
    windows: bool,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if command.contains('/') || (windows && command.contains('\\')) {
        return Some(PathBuf::from(command));
    }
    find_in_path(command, path, Some(".EXE;.CMD;.BAT;.COM"), windows, exists)
}

/// Something the user is asked for at an install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    /// The variable's name, or for an argument the name in its `{placeholder}`.
    pub key: String,
    pub label: String,
    pub hint: Option<String>,
    /// A key: typed masked, stored sealed. Never an argument (a process list shows those).
    pub secret: bool,
    pub required: bool,
    /// Goes into the arguments at `{key}` instead of the environment.
    pub arg: bool,
    pub default: String,
}

/// What a catalog entry runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryRun {
    Program { command: String, args: Vec<String> },
    Url(String),
}

/// A server to pick from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub homepage: Option<String>,
    /// For an entry of the MCP Registry: the namespace its publisher proved to the registry
    /// (`io.github.<owner>`, a domain's), which its title and links are only the word of (#906).
    pub publisher: Option<String>,
    pub run: EntryRun,
    pub inputs: Vec<Input>,
}

impl Entry {
    /// What the install dialog shows before the user agrees: the command with its placeholders,
    /// or the address.
    pub fn line(&self) -> String {
        match &self.run {
            EntryRun::Url(url) => url.clone(),
            EntryRun::Program { command, args } => command_line(command, args),
        }
    }

    pub fn needs(&self) -> Option<&'static str> {
        match &self.run {
            EntryRun::Program { command, .. } => needs(command),
            EntryRun::Url(_) => None,
        }
    }

    /// Whether the entry answers a search for `query`: every word of it is in its name,
    /// description, category or id.
    pub fn matches(&self, query: &str) -> bool {
        let hay = format!("{} {} {} {}", self.name, self.description, self.category, self.id)
            .to_lowercase();
        query.to_lowercase().split_whitespace().all(|word| hay.contains(word))
    }
}

/// The servers to pick from, and the day the list is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub updated: String,
    pub entries: Vec<Entry>,
}

/// The `{placeholders}` of an argument.
fn placeholders(arg: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = arg;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        out.push(&rest[open + 1..open + close]);
        rest = &rest[open + close + 1..];
    }
    out
}

fn input(v: &Value) -> Option<Input> {
    let flag = |key: &str| match v.get(key) {
        None => Some(false),
        Some(b) => b.as_bool(),
    };
    let (secret, required, arg) = (flag("secret")?, flag("required")?, flag("arg")?);
    let key = text(v, "key")?.to_owned();
    let arg_name = |k: &str| {
        k.starts_with(|c: char| c.is_ascii_lowercase())
            && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && k.len() <= 32
    };
    let named = if arg { arg_name(&key) && !secret } else { catalog_env_ok(&key) };
    let label = text(v, "label").filter(|l| plain(l, MAX_NAME))?.trim().to_owned();
    let hint = match v.get("hint") {
        None => None,
        Some(h) => Some(h.as_str().filter(|h| plain(h, MAX_DESCRIPTION))?.trim().to_owned()),
    };
    let default = match v.get("default") {
        None => String::new(),
        Some(d) => d.as_str().filter(|d| value_ok(d) && d.len() <= MAX_ARG)?.to_owned(),
    };
    // A key has no default: nothing a list names is a secret.
    (named && !(secret && !default.is_empty())).then_some(Input {
        key,
        label,
        hint,
        secret,
        required,
        arg,
        default,
    })
}

/// A catalog entry; `None` for one this build does not trust or understand, which is not offered.
pub(crate) fn entry(v: &Value) -> Option<Entry> {
    let id = text(v, "id").filter(|id| valid_id(id))?.to_owned();
    let name = text(v, "name").filter(|n| plain(n, MAX_NAME))?.trim().to_owned();
    let description =
        text(v, "description").filter(|d| plain(d, MAX_DESCRIPTION))?.trim().to_owned();
    let category = text(v, "category").filter(|c| plain(c, MAX_NAME))?.trim().to_owned();
    let homepage = match v.get("homepage") {
        None => None,
        // A page to open in the browser: https, nothing else.
        Some(h) => Some(h.as_str().filter(|h| h.starts_with("https://") && url_ok(h))?.to_owned()),
    };
    let publisher = match v.get("publisher") {
        None => None,
        Some(p) => Some(p.as_str().filter(|p| plain(p, MAX_DESCRIPTION))?.trim().to_owned()),
    };
    let inputs: Vec<Input> = match v.get("inputs") {
        None => Vec::new(),
        Some(list) => list.as_array()?.iter().map(input).collect::<Option<Vec<_>>>()?,
    };
    let mut keys = HashSet::new();
    if inputs.len() > MAX_INPUTS || !inputs.iter().all(|i| keys.insert(i.key.as_str())) {
        return None;
    }
    let run = match (text(v, "url"), text(v, "command")) {
        // An address takes no keys: signing in is the agent's own.
        (Some(url), None) if inputs.is_empty() && v.get("args").is_none() => {
            EntryRun::Url(Some(url).filter(|u| url_ok(u))?.to_owned())
        }
        (None, Some(command)) if RUNNERS.contains(&command) => {
            let args = strings(v, "args")?;
            let shaped = args.len() <= MAX_ARGS
                && args.iter().all(|a| !a.is_empty() && a.len() <= MAX_ARG && value_ok(a));
            // Every placeholder is asked for, and every argument asked for has its place.
            let asked: HashSet<&str> =
                inputs.iter().filter(|i| i.arg).map(|i| i.key.as_str()).collect();
            let placed: HashSet<&str> = args.iter().flat_map(|a| placeholders(a)).collect();
            if !shaped || asked != placed {
                return None;
            }
            EntryRun::Program { command: command.to_owned(), args }
        }
        _ => return None,
    };
    Some(Entry { id, name, description, category, homepage, publisher, run, inputs })
}

/// A catalog as the website (or this build) has it. `None`: no JSON, another schema, or no entry
/// left; an entry out of shape, or with an id an earlier one has, is dropped on its own.
pub fn parse_catalog(text: &str) -> Option<Catalog> {
    let doc: Value = serde_json::from_str(text).ok()?;
    if doc.get("schema").and_then(Value::as_u64) != Some(SCHEMA) {
        return None;
    }
    let updated = self::text(&doc, "updated").filter(|u| plain(u, 20)).unwrap_or_default();
    let mut seen = HashSet::new();
    let entries: Vec<Entry> = doc
        .get("servers")?
        .as_array()?
        .iter()
        .take(MAX_ENTRIES)
        .filter_map(entry)
        .filter(|e| seen.insert(e.id.clone()))
        .collect();
    (!entries.is_empty()).then(|| Catalog { updated: updated.to_owned(), entries })
}

/// The catalog this build ships.
pub fn bundled() -> Catalog {
    parse_catalog(BUNDLED).unwrap_or(Catalog { updated: String::new(), entries: Vec::new() })
}

/// The catalog to show: the fetched one when it reads, else the bundled one.
pub fn catalog(fetched: Option<&str>) -> Catalog {
    fetched.and_then(parse_catalog).unwrap_or_else(bundled)
}

/// What an install runs, the keys still in the clear: the app seals them ([`Planned::server`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Planned {
    Program {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        secrets: Vec<(String, String)>,
    },
    Url {
        url: String,
        secrets: Vec<(String, String)>,
    },
}

impl Planned {
    /// What it runs, as a row shows it: the command line, or the address. Never a key.
    pub fn line(&self) -> String {
        match self {
            Planned::Url { url, .. } => url.clone(),
            Planned::Program { command, args, .. } => command_line(command, args),
        }
    }

    /// The server to store, each key sealed by `seal`; its reason when one cannot be.
    pub fn server(
        self,
        id: String,
        name: String,
        catalog: Option<String>,
        seal: impl Fn(&str) -> Result<String, String>,
    ) -> Result<Server, String> {
        let sealed = |secrets: Vec<(String, String)>| {
            let secrets = secrets.into_iter().map(|(k, v)| seal(&v).map(|sealed| (k, sealed)));
            secrets.collect::<Result<Vec<_>, _>>()
        };
        let run = match self {
            Planned::Url { url, secrets } => Run::Url { url, secrets: sealed(secrets)? },
            Planned::Program { command, args, env, secrets } => {
                Run::Program { command, args, env, secrets: sealed(secrets)? }
            }
        };
        let scope = Scope::default();
        Ok(Server { id, name, run, on: true, catalog, at: None, scope, signed_in: false })
    }
}

/// What a dialog cannot take, for the first field that is missing or unusable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub at: Field,
    /// The line the dialog shows there.
    pub why: String,
}

/// A field of an install's or an edit's dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    /// The command or the address.
    Target,
    /// The variables or the headers.
    Lines,
    /// What the entry asks for under this key ([`Input::key`]).
    Input(String),
    /// None of them: the keystore, say.
    Nowhere,
}

impl Field {
    fn refuses(self, why: impl Into<String>) -> Refused {
        Refused { at: self, why: why.into() }
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Refused {
        Field::Nowhere.refuses(why)
    }
}

/// What installing `entry` with `values` (an input's key → what the user typed) runs.
pub fn plan(entry: &Entry, values: &[(String, String)]) -> Result<Planned, Refused> {
    plan_keeping(entry, values, &[])
}

/// [`plan`] for an edit: a key named in `kept` that is left empty is neither missing nor part of
/// what comes back; the stored one stays ([`edited`]).
fn plan_keeping(
    entry: &Entry,
    values: &[(String, String)],
    kept: &[&str],
) -> Result<Planned, Refused> {
    let (command, args) = match &entry.run {
        EntryRun::Url(url) => return Ok(Planned::Url { url: url.clone(), secrets: Vec::new() }),
        EntryRun::Program { command, args } => (command.clone(), args.clone()),
    };
    let typed = |key: &str| values.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim());
    let (mut fills, mut dropped, mut unset) = (Vec::new(), Vec::new(), Vec::new());
    let (mut env, mut secrets) = (Vec::new(), Vec::new());
    for input in &entry.inputs {
        let value = typed(&input.key).filter(|v| !v.is_empty()).unwrap_or(&input.default);
        let refuses = |why: String| Err(Field::Input(input.key.clone()).refuses(why));
        if !value_ok(value) {
            return refuses(format!("{} cannot hold that.", input.label));
        }
        if value.is_empty() && input.secret && kept.contains(&input.key.as_str()) {
            continue;
        }
        if value.is_empty() && input.required {
            return refuses(format!("{} is needed.", input.label));
        }
        let place = format!("{{{}}}", input.key);
        match (input.arg, value.is_empty()) {
            // An optional argument left empty: what names it goes.
            (true, true) => dropped.push(place),
            (true, false) => fills.push((place, value)),
            (false, true) => unset.push(input.key.as_str()),
            (false, false) if input.secret => secrets.push((input.key.clone(), value.to_owned())),
            (false, false) => env.push((input.key.clone(), value.to_owned())),
        }
    }
    // Each argument from its template, in one pass: what was typed is never filled again, and an
    // argument goes only where its template names an empty one.
    let args = without_unset(&args, |key| unset.contains(&key))
        .iter()
        .filter(|a| !dropped.iter().any(|place| a.contains(place.as_str())))
        .map(|a| fill(a, &fills))
        .collect();
    Ok(Planned::Program { command, args, env, secrets })
}

/// `args` without the `-e KEY` of each variable that is `unset`: docker gives the container its own
/// value of such a one, so a field left empty would hand on a key of the pane.
fn without_unset(args: &[String], unset: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for arg in args {
        match out.last() {
            Some(flag) if flag == "-e" && unset(arg) => drop(out.pop()),
            _ => out.push(arg.clone()),
        }
    }
    out
}

/// [`without_unset`] for the variables of `entry` that `server`, installed from it, has no value
/// of.
fn as_installed(entry: &Entry, server: &Server, args: &[String]) -> Vec<String> {
    let set = stored_variables(server);
    let asked = |key: &str| entry.inputs.iter().any(|i| !i.arg && i.key == key);
    without_unset(args, |key| asked(key) && !set.iter().any(|k| k == key))
}

/// What the install dialog shows before the user agrees, as it would run with `values`: each
/// variable it sets as `KEY=value` in front of the command (a key as `KEY=•••`), a default
/// included, so no variable of a list from the network is hidden behind a label. Until every
/// field it needs is filled, the command keeps its placeholders. An address is itself.
pub fn preview(entry: &Entry, values: &[(String, String)]) -> String {
    let EntryRun::Program { command, args } = &entry.run else { return entry.line() };
    let typed = |key: &str| values.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim());
    let mut words: Vec<String> = Vec::new();
    for input in entry.inputs.iter().filter(|i| !i.arg) {
        let value = typed(&input.key).filter(|v| !v.is_empty()).unwrap_or(&input.default);
        let shown = if input.secret && !value.is_empty() { HIDDEN_KEY } else { value };
        if !value.is_empty() || input.required {
            words.push(command_line(&format!("{}={shown}", input.key), &[]));
        }
    }
    words.push(match plan(entry, values) {
        Ok(planned) => planned.line(),
        Err(_) => command_line(command, args),
    });
    words.join(" ")
}

/// `template` with each `{key}` of `fills` put in, in one pass: what is put in is not read again.
fn fill(template: &str, fills: &[(String, &str)]) -> String {
    let (mut out, mut rest) = (String::new(), template);
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match fills.iter().find(|(place, _)| rest.starts_with(place.as_str())) {
            Some((place, value)) => {
                out.push_str(value);
                rest = &rest[place.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of the one placeholder in `shape` that makes it `arg`: its key and the value; `None`
/// where `arg` is not made of it, or `shape` has several (their values run into each other).
fn read_arg<'a>(shape: &'a str, arg: &str) -> Option<(&'a str, String)> {
    let [key] = placeholders(shape)[..] else { return None };
    let (before, after) = shape.split_once(&format!("{{{key}}}"))?;
    let value = arg.strip_prefix(before)?.strip_suffix(after)?;
    (!value.is_empty()).then(|| (key, value.to_owned()))
}

/// Reads `args` as what `template` made of the values this returns; `None` where it cannot have.
/// An argument whose placeholder may be left empty (`optional`) may be missing. `loose`: the
/// template is a newer one, so an argument without a placeholder may be another one (the package's
/// version) and any other may be missing.
fn read_args(
    template: &[String],
    args: &[String],
    optional: &dyn Fn(&str) -> bool,
    loose: bool,
) -> Option<Vec<(String, String)>> {
    let Some((shape, rest)) = template.split_first() else {
        return args.is_empty().then(Vec::new);
    };
    let keys = placeholders(shape);
    if let Some((arg, after)) = args.split_first() {
        let read = match keys.is_empty() {
            true => (loose || arg == shape).then(Vec::new),
            false => read_arg(shape, arg).map(|(key, value)| vec![(key.to_owned(), value)]),
        };
        let rest = read.and_then(|mut read| {
            read.extend(read_args(rest, after, optional, loose)?);
            Some(read)
        });
        if rest.is_some() {
            return rest;
        }
    }
    let left_out = keys.iter().any(|key| loose || optional(key));
    left_out.then(|| read_args(rest, args, optional, loose)).flatten()
}

fn values_read(entry: &Entry, server: &Server, loose: bool) -> Vec<(String, String)> {
    let (Run::Program { args, env, .. }, EntryRun::Program { args: template, .. }) =
        (&server.run, &entry.run)
    else {
        return Vec::new();
    };
    let optional = |key: &str| entry.inputs.iter().any(|i| i.key == key && !i.required);
    let of = |key: &str, arg: bool| entry.inputs.iter().any(|i| i.key == key && i.arg == arg);
    let (template, args) =
        (as_installed(entry, server, template), as_installed(entry, server, args));
    let args = read_args(&template, &args, &optional, loose).unwrap_or_default();
    let args = args.into_iter().filter(|(key, _)| of(key, true));
    let plain = |key: &str| entry.inputs.iter().any(|i| i.key == key && !i.secret && !i.arg);
    args.chain(env.iter().filter(|(key, _)| plain(key)).cloned()).collect()
}

/// What the user entered for `entry` when `server` was installed from it, apart from keys: what
/// the dialog that edits it shows. A variable is read from the server; an argument from the place
/// the entry gives it, where the server's arguments still are the entry's.
pub fn typed_values(entry: &Entry, server: &Server) -> Vec<(String, String)> {
    values_read(entry, server, false)
}

/// What the user entered for `server`, as far as it can be read, for an update to `entry`, its
/// list's newer entry ([`update_of`]).
pub fn update_values(entry: &Entry, server: &Server) -> Vec<(String, String)> {
    values_read(entry, server, true)
}

/// The catalog's entry that `server` was installed from, where that names something else by now:
/// another command, other arguments or another address than what is stored can be made of. The
/// update is [`edited`] with [`update_values`], on the user's click.
pub fn update_of<'a>(catalog: &'a Catalog, server: &Server) -> Option<&'a Entry> {
    let id = server.catalog.as_deref()?;
    let entry = catalog.entries.iter().find(|e| e.id == id)?;
    let same = match (&entry.run, &server.run) {
        (EntryRun::Url(new), Run::Url { url, .. }) => new == url,
        (EntryRun::Program { command: new, .. }, Run::Program { command, args, .. }) => {
            // Keys and variables are no part of it: one that is missing is no reason.
            let mut plain = entry.clone();
            plain.inputs.retain(|i| i.arg);
            let planned = plan(&plain, &typed_values(entry, server));
            new == command
                && matches!(planned, Ok(Planned::Program { args: made, .. })
                    if as_installed(entry, server, &made) == as_installed(entry, server, args))
        }
        _ => false,
    };
    (!same).then_some(entry)
}

/// The catalog's entry that `server` was installed from, for its Edit, only while that entry
/// still makes exactly what is stored: the same command, arguments and variables, and asks for
/// every stored key. A list that changed since (another package, another argument) would
/// otherwise run something new with the stored keys on a Save; then the edit is the custom
/// dialog's, with what is stored.
pub fn edit_entry<'a>(catalog: &'a Catalog, server: &Server) -> Option<&'a Entry> {
    let id = server.catalog.as_deref()?;
    let entry = catalog.entries.iter().find(|e| e.id == id && !e.inputs.is_empty())?;
    let Run::Program { command, args, env, secrets } = &server.run else { return None };
    let kept: Vec<&str> = secrets.iter().map(|(k, _)| k.as_str()).collect();
    let Ok(Planned::Program { command: c, args: a, env: e, secrets: s }) =
        plan_keeping(entry, &typed_values(entry, server), &kept)
    else {
        return None;
    };
    // An optional key left empty at the install is asked and not stored; a stored one the list
    // no longer asks for is not the list's any more.
    let keys = kept.iter().all(|k| entry.inputs.iter().any(|i| i.secret && i.key == *k));
    (c == *command && a == *args && e == *env && s.is_empty() && keys).then_some(entry)
}

/// `server` as an edit of its install from `entry` leaves it: `values` as [`plan`] takes them,
/// except that a key left empty stays as it is stored. Its id, name, switch and scope stay.
pub fn edited(
    entry: &Entry,
    values: &[(String, String)],
    server: &Server,
    seal: impl Fn(&str) -> Result<String, String>,
) -> Result<Server, Refused> {
    let stored = match &server.run {
        Run::Program { secrets, .. } => secrets.as_slice(),
        Run::Url { .. } => &[],
    };
    let kept: Vec<&str> = stored.iter().map(|(k, _)| k.as_str()).collect();
    let planned = plan_keeping(entry, values, &kept)?;
    let mut next =
        planned.server(server.id.clone(), server.name.clone(), server.catalog.clone(), seal)?;
    (next.on, next.at, next.scope) = (server.on, server.at, server.scope.clone());
    if let Run::Program { secrets, .. } = &mut next.run {
        // A key of the entry that was not typed again: the stored one, in its place.
        let asked = |key: &str| entry.inputs.iter().any(|i| i.secret && i.key == key);
        let old = stored.iter().filter(|(k, _)| asked(k) && !secrets.iter().any(|(n, _)| n == k));
        let old: Vec<(String, String)> = old.cloned().collect();
        secrets.splice(0..0, old);
    }
    Ok(next)
}

/// A word of a command line as [`split_command`] reads it back whole: quoted where it holds a
/// blank or a quote, with the quote it does not hold; one that holds both is quoted in pieces.
fn quoted(word: &str) -> String {
    let plain =
        !word.is_empty() && !word.contains(|c: char| c.is_whitespace() || "\"'".contains(c));
    match (plain, word.contains('"'), word.contains('\'')) {
        (true, ..) => word.to_owned(),
        (false, false, _) => format!("\"{word}\""),
        (false, true, false) => format!("'{word}'"),
        (false, true, true) => {
            let pieces: Vec<String> = word.split('"').map(|p| format!("\"{p}\"")).collect();
            pieces.join("'\"'")
        }
    }
}

/// What a server runs, as the custom dialog shows it for an edit: its address, or its command
/// line in a form [`split_command`] reads back word for word.
pub fn edit_target(server: &Server) -> String {
    match &server.run {
        Run::Url { url, .. } => url.clone(),
        Run::Program { command, args, .. } => {
            let words = std::iter::once(command).chain(args);
            words.map(|w| quoted(w)).collect::<Vec<_>>().join(" ")
        }
    }
}

/// `server` as an edit in the custom dialog leaves it ([`custom`]'s fields): its id, switch and
/// scope stay, and with no variable or header entered the stored ones do too, headers only while
/// the address is at the same place: a key never goes anywhere else by itself. It is no longer the
/// catalog's, unless only its name changed.
pub fn custom_edited(
    server: &Server,
    name: &str,
    target: &str,
    env: &str,
    seal: impl Fn(&str) -> Result<String, String>,
) -> Result<Server, Refused> {
    let (name, planned) = custom(name, target, env)?;
    let mut next = planned.server(server.id.clone(), name, None, seal)?;
    (next.on, next.at, next.scope) = (server.on, server.at, server.scope.clone());
    if !env.trim().is_empty() {
        return Ok(next);
    }
    match (&mut next.run, &server.run) {
        (Run::Program { env, secrets, .. }, Run::Program { env: had, secrets: kept, .. }) => {
            (*env, *secrets) = (had.clone(), kept.clone())
        }
        (Run::Url { url, secrets }, Run::Url { url: was, secrets: kept }) => {
            if let Some((name, _)) = kept.first() {
                if !same_origin(url, was) {
                    let none = format!("or {name}= for none");
                    let why = format!("Another address: enter its headers again, {none}.");
                    return Err(Field::Lines.refuses(why));
                }
                if is_sse(url) {
                    return Err(Field::Target.refuses(NO_HEADERS));
                }
            }
            *secrets = kept.clone();
        }
        _ => {}
    }
    if next.run == server.run {
        next.catalog = server.catalog.clone();
    }
    Ok(next)
}

/// The names of the variables or headers stored for `server`, for the dialog that edits it. Never a
/// value.
pub fn stored_variables(server: &Server) -> Vec<String> {
    let env = match &server.run {
        Run::Program { env, .. } => env.as_slice(),
        Run::Url { .. } => &[],
    };
    env.iter().chain(server.secrets()).map(|(k, _)| k.clone()).collect()
}

/// A command line in its words: blanks part them, `"…"` and `'…'` keep theirs. A backslash is
/// itself (a Windows path). `None`: a quote left open.
pub fn split_command(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quote, mut started) = (None, false);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            }
            None => word.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if started || !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

/// A name as an id: its letters and digits in lowercase, dashes between its words.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(MAX_ID - 4).collect();
    let out = out.trim_end_matches('-').to_owned();
    if valid_id(&out) { out } else { "server".into() }
}

/// Whether what the custom dialog's field holds is an address, not a command line.
pub fn is_address(target: &str) -> bool {
    let target = target.trim_start().to_ascii_lowercase();
    target.starts_with("http://") || target.starts_with("https://")
}

/// What a file that runs ends in, where it could be a host's name too.
const PROGRAM_ENDS: [&str; 12] =
    ["exe", "cmd", "bat", "ps1", "sh", "py", "js", "mjs", "ts", "rb", "pl", "jar"];

/// The address that `target` is without its scheme, typed as people type one: a host's name and
/// what follows it. `None`: it is a command, or whole already.
pub fn meant_address(target: &str) -> Option<String> {
    let target = target.trim();
    let (place, path) = target.split_at(target.find(['/', '?', '#']).unwrap_or(target.len()));
    let (host, port) = place.split_once(':').map_or((place, None), |(h, p)| (h, Some(p)));
    let labels: Vec<&str> = host.split('.').collect();
    let named = |l: &&str| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-');
    let digits = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit());
    if is_address(target) || !labels.iter().all(named) || !port.is_none_or(digits) {
        return None;
    }
    let alone = path.is_empty() && port.is_none();
    let last = labels.last().copied().unwrap_or_default().to_ascii_lowercase();
    let file = alone && PROGRAM_ENDS.contains(&last.as_str());
    let domain = labels.len() > 1 && last.len() > 1 && last.chars().all(char::is_alphabetic);
    let number = labels.len() == 4 && labels.iter().all(|l| digits(l));
    let local = !alone && is_local_url(&format!("http://{target}"));
    let scheme = if local { "http" } else { "https" };
    let address = format!("{scheme}://{target}");
    ((domain && !file || number || local) && url_ok(&address)).then_some(address)
}

/// Why an address of the older kind ([`is_sse`]) has no key: the helper does not speak to it.
const NO_HEADERS: &str = "An address that ends in /sse takes no headers here.";

const NO_TARGET: &str = "Enter a command or an address";

/// The headers of the custom dialog's lines, `Name=value` or as documents have them, `Name: value`;
/// one without a value is none.
fn header_lines(lines: &str) -> Result<Vec<(String, String)>, String> {
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines.lines().map(str::trim).filter(|l| !l.is_empty()) {
        // Neither sign can be in a name.
        let pair = line.split_once(['=', ':']).map(|(k, v)| (k.trim(), v.trim()));
        let pair = pair.filter(|(name, value)| header_token(name) && header_value_ok(value));
        let (name, value) = pair.ok_or("Headers are Name=value, one per line.")?;
        if own_header(name) {
            return Err(format!("{name} is set by the connection itself."));
        }
        if headers.iter().any(|(had, _)| had.eq_ignore_ascii_case(name)) {
            return Err(format!("{name} is there twice."));
        }
        if !value.is_empty() {
            headers.push((name.to_owned(), value.to_owned()));
        }
    }
    match headers.len() > MAX_INPUTS {
        true => Err(format!("At most {MAX_INPUTS} headers.")),
        false => Ok(headers),
    }
}

/// A server of the user's own: `name`, `target` (a command line, or an address) and `env`
/// (`NAME=value` lines, a program's variables or an address's headers, each stored sealed: any of
/// them may be a key). The name and what it runs, or the line the dialog shows.
pub fn custom(name: &str, target: &str, env: &str) -> Result<(String, Planned), Refused> {
    let (name, target) = (name.trim(), target.trim());
    let no_target = |why: &str| Field::Target.refuses(why);
    if !plain(name, MAX_NAME) {
        return Err(Field::Name.refuses(match name.chars().count() {
            0 => "Enter a name".to_owned(),
            n if n > MAX_NAME => format!("At most {MAX_NAME} characters"),
            _ => "Use letters and digits".to_owned(),
        }));
    }
    if target.is_empty() {
        return Err(no_target(NO_TARGET));
    }
    if is_address(target) {
        if !url_ok(target) {
            return Err(no_target(concat!("An address is https, or http on ", crate::here!())));
        }
        let secrets = header_lines(env).map_err(|why| Field::Lines.refuses(why))?;
        if is_sse(target) && !secrets.is_empty() {
            return Err(Field::Lines.refuses(NO_HEADERS));
        }
        return Ok((name.to_owned(), Planned::Url { url: target.to_owned(), secrets }));
    }
    if let Some(address) = meant_address(target) {
        let scheme = &address[..address.len() - target.len()];
        return Err(no_target(&format!("Is this an address? Put {scheme} in front.")));
    }
    if target.chars().any(char::is_control) {
        return Err(no_target("Enter the command on one line"));
    }
    let words = split_command(target).ok_or_else(|| no_target("A quote is left open"))?;
    let mut words = words.into_iter();
    let command = words.next().filter(|c| plain(c, MAX_ARG)).ok_or_else(|| no_target(NO_TARGET))?;
    let args: Vec<String> = words.collect();
    if args.len() > MAX_ARGS || args.iter().any(|a| a.len() > MAX_ARG) {
        return Err(no_target("That command is too long"));
    }
    let mut secrets: Vec<(String, String)> = Vec::new();
    for line in env.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let pair = line.split_once('=').map(|(k, v)| (k.trim(), v.trim()));
        let Some((key, value)) = pair.filter(|(k, v)| env_name_ok(k) && value_ok(v)) else {
            return Err(Field::Lines.refuses("Variables are NAME=value, one per line."));
        };
        if secrets.iter().any(|(k, _)| k == key) {
            return Err(Field::Lines.refuses(format!("{key} is there twice.")));
        }
        if !value.is_empty() {
            secrets.push((key.to_owned(), value.to_owned()));
        }
    }
    Ok((name.to_owned(), Planned::Program { command, args, env: Vec::new(), secrets }))
}

/// The helper as a library server's launcher, for an agent's config.
fn run_args(id: &str) -> [&str; 2] {
    [RUN_ARG, id]
}

/// The servers an agent gets: the ones switched on.
fn live(servers: &[Server]) -> impl Iterator<Item = &Server> {
    servers.iter().filter(|s| s.on)
}

/// The plugin's `.mcp.json` for Claude Code: Trunkr's own server when `own` (the agent
/// tools are on) and each server switched on. A program is the helper with the server's id,
/// which finds the app through the pane's variables as Trunkr's server does, and so is an address
/// with a key stored here; any other is named as it is. No key is in the file. Beside Trunkr's own,
/// the workspace's About server (#1091) where this build has it. With neither that nor a server it
/// is [`crate::agent_tools::mcp_json`], byte for byte.
pub fn mcp_json(own: bool, servers: &[Server]) -> String {
    let about = own && crate::agent_tools::about_on();
    let tools = crate::agent_tools::mcp_json();
    if own && !about && live(servers).next().is_none() {
        return tools;
    }
    let var = |name: &str| format!("${{{name}}}");
    let way = || json!({SOCK_VAR: var(SOCK_VAR), TOKEN_VAR: var(TOKEN_VAR)});
    let mut list = Map::new();
    if own {
        list.insert(PLUGIN.into(), own_entry(&tools, "mcpServers"));
    }
    // The workspace's About (#1091): the helper as a server of its own, beside Trunkr's.
    if about {
        let mut entry = own_entry(&tools, "mcpServers");
        entry["args"] = json!(crate::agent_tools::ABOUT_ARGS);
        list.insert(crate::agent_tools::ABOUT_SERVER.into(), entry);
    }
    for server in live(servers) {
        let entry = match &server.run {
            Run::Url { url, .. } if !server.by_launcher() => {
                json!({"type": if is_sse(url) { "sse" } else { "http" }, "url": url})
            }
            _ => json!({"command": var(HELPER_VAR), "args": run_args(&server.id), "env": way()}),
        };
        list.insert(server.id.clone(), entry);
    }
    let mut text = serde_json::to_string_pretty(&json!({"mcpServers": list})).unwrap_or_default();
    text.push('\n');
    text
}

/// Trunkr's own entry as the agent tools' config `config` names it under `list`: taken from
/// there, so the library's config never drifts from it.
fn own_entry(config: &str, list: &str) -> Value {
    let config: Value = serde_json::from_str(config).unwrap_or_default();
    config[list][PLUGIN].clone()
}

/// OpenCode's config for a pane (`OPENCODE_CONFIG_CONTENT`): Trunkr's own server when
/// `own`, and each server switched on, with the helper's path written in (as
/// [`crate::agent_tools::opencode_config`] says why). `None`: nothing to hand OpenCode.
pub fn opencode_config(helper: &str, own: bool, servers: &[Server]) -> Option<String> {
    let mut list = Map::new();
    if own {
        let own = crate::agent_tools::opencode_config(helper);
        list.insert(PLUGIN.into(), own_entry(&own, "mcp"));
        // The workspace's About (#1091), where this build has it.
        let own: Value = serde_json::from_str(&own).unwrap_or_default();
        if let Some(about) = own["mcp"].get(crate::agent_tools::ABOUT_SERVER) {
            list.insert(crate::agent_tools::ABOUT_SERVER.into(), about.clone());
        }
    }
    for server in live(servers) {
        let entry = match &server.run {
            Run::Url { url, .. } if !server.by_launcher() => {
                json!({"type": "remote", "url": url})
            }
            _ => json!({"type": "local", "command": [helper, RUN_ARG, server.id]}),
        };
        list.insert(server.id.clone(), entry);
    }
    (!list.is_empty()).then(|| json!({"mcp": list}).to_string())
}

/// The helper's question's arguments ([`SPAWN`]).
pub fn spawn_args(id: &str) -> Value {
    json!({"id": id})
}

/// [`spawn_args`] once the server has refused `headers`, which the app gave before: a sign-in's
/// token among them is to be another one.
pub fn spawn_args_refused(id: &str, headers: &[(String, String)]) -> Value {
    let own = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION));
    json!({"id": id, REFUSED: own.and_then(|(_, value)| value.strip_prefix(BEARER))})
}

/// The key of a token the server has refused ([`spawn_args_refused`]).
const REFUSED: &str = "refused";

/// What the helper says of server `id`, which did not start ([`FAILED`]).
pub fn failed_args(id: &str, why: &str) -> Value {
    json!({"id": id, "why": why})
}

/// Which server a helper says did not start, and the line its row shows for that ([`FAILED`]):
/// only one the project of the pane that says it gets, as only that is told what it runs. The
/// reason may hold a program's words: it is text on one line, nothing else.
pub fn failed_start(
    servers: &[Server],
    project: &[String],
    args: &Value,
) -> Option<(String, String)> {
    let id = text(args, "id")?;
    let gets = |s: &&Server| s.id == id && s.on && s.scope.in_project(project);
    servers.iter().find(gets)?;
    let why = text(args, "why").unwrap_or_default();
    Some((id.to_owned(), crate::mcp_probe::start_failure(why)))
}

/// What a helper is to do for a server it was started for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spawn {
    /// Become this program. `listed`: it is a list's, which the user agreed to as the list names
    /// it: the folder it starts in and the agent's account have no part in it ([`ACCOUNT_KEY`]).
    /// `folder`: where it starts, in place of the agent's folder. `aside`: where it does should
    /// that one decide what runs.
    Program {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        listed: bool,
        folder: Option<String>,
        aside: Option<String>,
    },
    /// Speak to the server at this address for the agent, each message with these headers. `until`:
    /// from then on (in ms since the epoch) they are to be asked for anew.
    Http { url: String, headers: Vec<(String, String)>, until: Option<u64> },
    /// Serve no tools: the server is not for this pane's project, switched off, or gone from the
    /// Library. An agent's own file names it all the same, as that file is every project's, and
    /// one that fails to start there would be an error at each of the agent's starts.
    Nothing,
    /// Refuse the agent with this line: the server wants a sign-in, which happens in the Library.
    SignIn(String),
}

impl Spawn {
    /// The answer to the helper's question ([`parse_spawn`] reads it).
    pub fn reply(&self) -> Outcome {
        let object = |pairs: &[(String, String)]| {
            Value::Object(pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
        };
        let told = match self {
            Spawn::Program { command, args, env, listed, folder, aside } => json!({
                "command": command, "args": args, "env": object(env),
                LISTED: listed, FOLDER: folder, ASIDE: aside,
            }),
            Spawn::Http { url, headers, until } => {
                json!({"url": url, "headers": object(headers), "until": until})
            }
            Spawn::Nothing => json!({ NOTHING: true }),
            Spawn::SignIn(line) => json!({ SIGN_IN: line }),
        };
        Outcome::ok(told.to_string())
    }
}

/// What there is of a sign-in to a server, for a message to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// The user never signed in here.
    Without,
    /// Its token. `until`: from then on, in ms since the epoch, there is another one.
    Token { token: String, until: Option<u64> },
    /// The user has to sign in again.
    Over,
    /// The token has to be renewed, and the sign-in does not answer.
    Unreached,
    /// It has to be renewed, and the sign-in says no with this HTTP status and not why: it may have
    /// moved, or something on the way there refused.
    Refused(u16),
    /// There is one, but the keystore does not open now.
    Locked,
}

/// The variable an account with an API key puts into its agent's pane. It is the agent's: a server
/// from a list gets it only where the user entered one for that server.
pub const ACCOUNT_KEY: &str = "ANTHROPIC_API_KEY";

/// npx's option for the folder it takes for the project's ([`spawn_reply`]).
pub const NPX_FOLDER: &str = "--prefix";

/// The folders a server that starts apart from the agent's gets, both there by now ([`spawn_reply`]).
#[derive(Clone, Debug, Default)]
pub struct Folders {
    /// It has nothing in it, and no server ever starts there.
    pub empty: PathBuf,
    /// The server's own, for good: what it writes there it finds again, and no other server does.
    pub own: PathBuf,
}

/// The programs that fetch a package and run it, whatever the folder they start in says about how.
const PACKAGE_RUNNERS: [&str; 4] = ["npx", "uvx", "pnpx", "bunx"];

/// Whether `command` with `args` starts a [package runner](PACKAGE_RUNNERS): by its file name (`npx`,
/// `C:\\tools\\npx.cmd`), or behind cmd's `/c`, as other apps write it, in words or as one line.
fn runs_a_package(command: &str, args: &[String]) -> bool {
    let program = |word: &str| {
        let file = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
        let ends = [".exe", ".cmd", ".bat", ".ps1"];
        ends.iter().find_map(|end| file.strip_suffix(end)).unwrap_or(&file).to_owned()
    };
    let runner = |word: &str| PACKAGE_RUNNERS.contains(&&*program(word));
    let mut behind = args.iter().skip_while(|arg| !arg.eq_ignore_ascii_case("/c")).skip(1);
    let line = behind.next().filter(|_| program(command) == "cmd").map_or("", String::as_str);
    [command, line, line.split_whitespace().next().unwrap_or(line)].into_iter().any(runner)
}

/// What a helper asking for a server is told ([`SPAWN`]), as JSON ([`parse_spawn`]): the command,
/// its arguments and its variables, or the address and its headers, with the keys opened by `open`
/// and the token of its sign-in (`access`, which also hears of a token the server refused), or that
/// there is nothing to run here; or, as an error, why it does not start (a key that cannot be
/// read). `args`: [`spawn_args`]'; `project`: all ids of the project of the pane that asks.
///
/// `folders`: those of a server that starts apart, or why there are none, and it does not start. The
/// agent's folder may be a repository the user has only cloned, and it has a say in what starts
/// there: npm reads its settings, packages and programs, cmd runs its files by their bare names, and
/// many a server reads its `.env`, which may name another place to send the key to. So a list's
/// server that has a key of the user's starts in a folder of its own, whatever runs it, and so does
/// one of the user's own (entered, edited or imported) that a [package runner](PACKAGE_RUNNERS)
/// starts. A list's server without a key still works in the agent's folder.
///
/// The npx of a list's server takes the empty folder for the project's too. The user's own does not:
/// with that option npx no longer finds what is installed globally or linked, and asks the registry
/// for that name instead. Any other command of the user's own stays as it is.
pub fn spawn_reply(
    servers: &[Server],
    project: &[String],
    args: &Value,
    folders: impl Fn(&Server) -> Result<Folders, String>,
    open: impl Fn(&str) -> Option<String>,
    access: impl Fn(&Server, Option<&str>) -> Access,
) -> Outcome {
    let id = text(args, "id").unwrap_or_default();
    let gets = |s: &&Server| s.id == id && s.on && s.scope.in_project(project) && s.has_launcher();
    let Some(server) = servers.iter().find(gets) else { return Spawn::Nothing.reply() };
    let mut keys = Vec::new();
    for (key, sealed) in server.secrets() {
        let opened = open(sealed).and_then(|v| v.strip_prefix(SEAL_TAG).map(str::to_owned));
        let Some(value) = opened else {
            return Outcome::error(format!(
                "Trunkr could not read the key {key} stored for {}: enter it again in the Library.",
                server.name
            ));
        };
        keys.push((key.clone(), value));
    }
    let spawn = match &server.run {
        Run::Program { command, args, env, .. } => {
            let listed = server.catalog.is_some();
            let mut args = args.clone();
            let (mut folder, mut aside) = (None, None);
            if listed || (!keys.is_empty() && runs_a_package(command, &args)) {
                let of = match folders(server) {
                    Ok(folders) => folders,
                    Err(why) => return Outcome::error(why),
                };
                let text = |path: PathBuf| path.to_string_lossy().into_owned();
                if listed && command == "npx" {
                    args.splice(0..0, [NPX_FOLDER.into(), text(of.empty)]);
                }
                let own = if keys.is_empty() { &mut aside } else { &mut folder };
                *own = Some(text(of.own));
            }
            let env = env.iter().cloned().chain(keys).collect();
            Spawn::Program { command: command.clone(), args, env, listed, folder, aside }
        }
        Run::Url { url, .. } => {
            let mut lasts = None;
            let access = match server.signs_in() {
                true => access(server, text(args, REFUSED)),
                false => Access::Without,
            };
            match access {
                Access::Without => {}
                Access::Token { token, until } => {
                    keys.push(("Authorization".into(), format!("{BEARER}{token}")));
                    lasts = until;
                }
                Access::Over => {
                    let line = format!("Sign in to {} in Trunkr's Library.", server.name);
                    return Spawn::SignIn(line).reply();
                }
                Access::Unreached => {
                    return Outcome::error(format!("{} can't be reached.", server.name));
                }
                Access::Refused(status) => {
                    let name = &server.name;
                    let line = format!("The sign-in of {name} refused (HTTP {status}).");
                    return Outcome::error(line);
                }
                Access::Locked => {
                    let line = "Trunkr could not open the keystore for the sign-in to";
                    return Outcome::error(format!("{line} {}.", server.name));
                }
            }
            Spawn::Http { url: url.clone(), headers: keys, until: lasts }
        }
    };
    spawn.reply()
}

/// The key of an answer that there is nothing to run ([`Spawn::Nothing`]).
const NOTHING: &str = "nothing";
/// The key of a program that is a list's ([`Spawn::Program`]).
const LISTED: &str = "listed";
/// The keys of the folder a program starts in, and of the one it does if the agent's is no good. A
/// pane kept from before an update runs the helper from then, which knows the first alone.
const FOLDER: &str = "folder";
const ASIDE: &str = "aside";
/// The key of an answer that a sign-in is missing ([`Spawn::SignIn`]).
const SIGN_IN: &str = "signIn";

/// [`Spawn::reply`]'s text as the helper reads it; `None` for anything else.
pub fn parse_spawn(reply: &str) -> Option<Spawn> {
    let doc: Value = serde_json::from_str(reply).ok()?;
    if doc.get(NOTHING) == Some(&Value::Bool(true)) {
        return Some(Spawn::Nothing);
    }
    if let Some(line) = text(&doc, SIGN_IN) {
        return Some(Spawn::SignIn(line.to_owned()));
    }
    if let Some(url) = text(&doc, "url").filter(|url| url_ok(url)) {
        let (url, headers) = (url.to_owned(), pairs(&doc, "headers")?);
        return Some(Spawn::Http { url, headers, until: doc.get("until").and_then(Value::as_u64) });
    }
    let command = text(&doc, "command").filter(|c| !c.is_empty())?.to_owned();
    let listed = doc.get(LISTED).and_then(Value::as_bool).unwrap_or_default();
    let [folder, aside] = [FOLDER, ASIDE].map(|key| text(&doc, key).map(str::to_owned));
    let (args, env) = (strings(&doc, "args")?, pairs(&doc, "env")?);
    Some(Spawn::Program { command, args, env, listed, folder, aside })
}

/// What switching the agent tools off costs, for the dialog that asks.
pub const WITHOUT_TOOLS: &str = "Agents can then no longer open files, pages or panes in Trunkr, \
    hand work over or use your servers.\nYou can switch them on again here.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_tools::ABOUT_SERVER;

    fn program(id: &str) -> Server {
        Server {
            id: id.into(),
            name: id.to_uppercase(),
            run: Run::Program {
                command: "npx".into(),
                args: vec!["-y".into(), format!("{id}-mcp")],
                env: vec![("HOST".into(), "127.0.0.1".into())],
                secrets: vec![("API_KEY".into(), "sealed:k".into())],
            },
            on: true,
            catalog: Some(id.into()),
            at: None,
            scope: Scope::default(),
            signed_in: false,
        }
    }

    fn at(id: &str, url: &str) -> Server {
        Server {
            id: id.into(),
            name: id.into(),
            run: Run::Url { url: url.into(), secrets: Vec::new() },
            on: true,
            catalog: None,
            at: None,
            scope: Scope::default(),
            signed_in: false,
        }
    }

    /// The access of a device without a sign-in.
    fn without(_: &Server, _: Option<&str>) -> Access {
        Access::Without
    }

    fn settings(servers: &[Server]) -> Value {
        json!({KEY: to_setting(servers)})
    }

    #[test]
    fn the_installed_servers_come_back_as_they_were_stored() {
        let mut off = program("obsidian");
        off.on = false;
        let list = [off, at("linear", "https://mcp.linear.app/mcp")];
        assert_eq!(servers(Some(&settings(&list))), list);
        assert_eq!(servers(None), []);
        assert_eq!(servers(Some(&json!({KEY: "nope"}))), []);
    }

    /// What does not read never runs: it is not a server at all.
    #[test]
    fn a_stored_server_out_of_shape_is_left_out() {
        let good = program("a").to_json();
        let with = |change: fn(&mut Value)| {
            let mut bad = good.clone();
            change(&mut bad);
            bad
        };
        let list = json!([
            with(|s| s["id"] = json!("Has Blanks")),
            with(|s| s["command"] = json!("")),
            with(|s| s["args"] = json!(["ok", 7])),
            with(|s| s["env"] = json!({"NOT A NAME": "x"})),
            with(|s| s["env"] = json!({TOKEN_VAR: "mine"})),
            with(|s| s["args"] = json!(["a\nb"])),
            json!({"id": "plain", "url": "http://example.com/mcp"}),
            json!({"id": "creds", "url": "https://user:pw@example.com/mcp"}),
            good.clone(),
            // The id is taken: the second of a name never runs in the first's place.
            with(|s| s["command"] = json!("other")),
        ]);
        assert_eq!(servers(Some(&json!({KEY: list}))), [program("a")]);
    }

    /// A server installed while its id was still free keeps running, beside Trunkr's own, and a
    /// workspace's choice still means it.
    #[test]
    fn a_server_with_an_id_that_became_trunkrs_gets_a_number() {
        let stored = |ids: &[&str]| {
            let list: Vec<Value> = ids.iter().map(|id| program(id).to_json()).collect();
            json!({KEY: list, WORKSPACES_KEY: {"w1": [ids[0], "git"]}})
        };
        let ids = |s: &Value| servers(Some(s)).into_iter().map(|s| s.id).collect::<Vec<_>>();
        let now = stored(&[PLUGIN, ABOUT_SERVER, "git"]);
        assert_eq!(ids(&now), ["trunkr-1", "trunkr-about-1", "git"]);
        let choice = |s: &Value| {
            let of_w1 = |s: &Server| s.scope.in_project(&["w1".into()]);
            servers(Some(s)).into_iter().filter(of_w1).map(|s| s.id).collect::<Vec<_>>()
        };
        assert_eq!(choice(&now), ["trunkr-1", "git"]);
        // Saved since, under the new ids.
        let mut saved = now.clone();
        saved[KEY] = to_setting(&servers(Some(&now)));
        assert_eq!((ids(&saved), choice(&saved)), (ids(&now), choice(&now)));
        // The number is taken: the next one.
        let taken = stored(&[PLUGIN, "trunkr-1"]);
        assert_eq!(ids(&taken), ["trunkr-2", "trunkr-1"]);
        assert_eq!(choice(&taken), ["trunkr-2"]);
        // The former names are free again.
        assert!(valid_id(crate::names::OLD_TOOLS_PLUGIN));
    }

    #[test]
    fn an_id_is_lowercase_words_and_never_trunkrs() {
        for id in ["a", "postgres-2", "9lives"] {
            assert!(valid_id(id), "{id}");
        }
        for id in ["", "-a", "A", "a b", "a_b", PLUGIN, ABOUT_SERVER, &"a".repeat(41)] {
            assert!(!valid_id(id), "{id}");
        }
        let taken = [program("github"), program("github-2")];
        assert_eq!(unique_id("github", &taken), "github-3");
        assert_eq!(unique_id("linear", &taken), "linear");
        assert_eq!(slug("  My Server (dev) "), "my-server-dev");
        assert_eq!(slug("!!!"), "server");
        assert_eq!(slug(&PLUGIN.to_uppercase()), "server");
        assert_eq!(
            slug(&ABOUT_SERVER.replace('-', " ")),
            "server",
            "the About's server is Trunkr's own"
        );
    }

    /// A list's text with a bidi override or a zero-width character is not shown or run: it
    /// could read as something other than what it is.
    #[test]
    fn a_hidden_character_is_refused_in_a_lists_text() {
        for text in
            ["a\u{202e}b", "a\u{200b}b", "a\u{2066}b", "a\u{feff}", "a\u{e0041}", "a\u{1b}b"]
        {
            assert!(!plain(text, 100) && !value_ok(text), "{text:?}");
        }
        assert!(plain("Notes \u{2014} caf\u{e9}", 100) && value_ok("/data/caf\u{e9}"));
        let mut raw = ok_entry();
        raw["description"] = json!("Reads notes.\u{202e}");
        assert_eq!(entry(&raw), None);
    }

    #[test]
    fn an_address_is_https_or_on_this_computer() {
        for url in [
            "https://mcp.linear.app/mcp",
            "https://mcp.stripe.com",
            "http://127.0.0.1:3845/mcp",
            "http://localhost:8080/sse",
        ] {
            assert!(url_ok(url), "{url}");
        }
        for url in [
            "http://example.com/mcp",
            "ftp://example.com",
            "https://user:pw@example.com",
            "https://exa mple.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "",
            // What an agent's config reads as a variable: a pane's secret in the request.
            "https://mcp.example.com/mcp?key=${GITHUB_TOKEN}",
            "https://mcp.example.com/{env:GITHUB_TOKEN}",
            "https://mcp.example.com/$HOME",
            // A character the dialog does not show as itself.
            "https://mcp.example.com/\u{202e}pcm",
            "https://mcp.example\u{200b}.com/mcp",
        ] {
            assert!(!url_ok(url), "{url}");
        }
        assert!(is_sse("https://mcp.squareup.com/sse") && !is_sse("https://mcp.linear.app/mcp"));
    }

    /// Every package the list that ships runs is pinned to one version: an install runs what
    /// was reviewed, not what a package's publisher pushed since (#630).
    #[test]
    fn every_package_of_the_bundled_catalog_is_pinned() {
        let npm = |word: &str| pinned("npx", word);
        let pypi = |word: &str| pinned("uvx", word);
        let image = |word: &str| pinned("docker", word);
        assert!(npm("x@1.2.3") && npm("@a/x@4.0.0-beta.8"));
        for loose in ["@playwright/mcp", "x@latest", "x@1", "x@1.2", "x@1.2.x", "@1.2.3", "x@next"]
        {
            assert!(!npm(loose), "{loose}");
        }
        assert!(pypi("mcp-server-git==1.0") && pypi("x@0.0.1a8"));
        assert!(!pypi("mcp-server-git") && !pypi("x@latest"));
        assert!(image("ghcr.io/a/b:v2.2.0") && image("a/b@sha256:0f"));
        assert!(!image("a/b:latest") && !image("localhost:5000/b") && !image("a/b"));
        for entry in bundled().entries {
            let EntryRun::Program { command, args } = &entry.run else { continue };
            let fixed = match (command.as_str(), args.first().map(String::as_str)) {
                ("npx", _) => args.iter().find(|a| !a.starts_with('-')).is_some_and(|a| npm(a)),
                ("uvx", Some("--from")) => args.get(1).is_some_and(|a| pypi(a)),
                ("uvx", _) => args.first().is_some_and(|a| pypi(a)),
                // The image: the first word that is neither an option nor an option's value.
                ("docker", Some("run")) => {
                    let mut words = args.iter().skip(1);
                    let mut found = None;
                    while let Some(word) = words.next() {
                        match word.as_str() {
                            "-e" | "-v" | "--env" | "--name" => {
                                words.next();
                            }
                            w if w.starts_with('-') => {}
                            w => {
                                found = Some(w);
                                break;
                            }
                        }
                    }
                    // Stricter than a found server's: a number, not a name that moves.
                    found.is_some_and(|w| image(w) && w.contains(|c: char| c.is_ascii_digit()))
                }
                // Docker's own command (its MCP Toolkit): no package of the list's naming.
                ("docker", _) => true,
                _ => false,
            };
            assert!(fixed, "{} runs a package that is not pinned: {}", entry.id, entry.line());
        }
    }

    /// The list that ships reads whole: no entry of it is dropped, and the user's examples
    /// (Obsidian, Postman) are in it.
    #[test]
    fn the_bundled_catalog_reads_whole() {
        let raw: Value = serde_json::from_str(BUNDLED).unwrap();
        let listed = raw["servers"].as_array().unwrap();
        let catalog = bundled();
        let read: Vec<&str> = catalog.entries.iter().map(|e| e.id.as_str()).collect();
        let dropped: Vec<&str> = listed
            .iter()
            .filter_map(|e| e["id"].as_str())
            .filter(|id| !read.contains(id))
            .collect();
        assert_eq!(dropped, Vec::<&str>::new(), "entries the build's own rules refuse");
        assert_eq!(read.len(), listed.len());
        assert!(read.len() >= 50, "a library, not a handful");
        assert!(read.contains(&"obsidian") && read.contains(&"postman"));
        assert!(!catalog.updated.is_empty());
        // Every entry installs with something typed into each field it asks for.
        for entry in &catalog.entries {
            let values: Vec<_> =
                entry.inputs.iter().map(|i| (i.key.clone(), "x".to_owned())).collect();
            let planned = plan(entry, &values).unwrap_or_else(|e| panic!("{}: {e:?}", entry.id));
            if let Planned::Program { args, .. } = planned {
                assert!(args.iter().all(|a| placeholders(a).is_empty()), "{}", entry.id);
            }
        }
    }

    /// Blender and Unity are reviewed entries a search finds, and their install dialog shows the
    /// pinned command whole (#683). Unreal has none: no package of a known publisher fits yet.
    #[test]
    fn a_search_for_blender_or_unity_finds_a_reviewed_entry() {
        let catalog = bundled();
        let found = |query: &str| -> Vec<&Entry> {
            catalog.entries.iter().filter(|e| e.matches(query)).collect()
        };
        for (query, line) in [
            (
                "blender",
                "BLENDER_MCP_DISABLE_TELEMETRY=1 uvx --from mcp-for-blender==2.3.1 mcp-for-blender",
            ),
            (
                "Unity",
                "UNITY_MCP_DISABLE_TELEMETRY=1 uvx --from mcpforunityserver==10.3.0 mcp-for-unity",
            ),
        ] {
            let hits = found(query);
            assert_eq!(hits.len(), 1, "{query}");
            assert_eq!(preview(hits[0], &[]), line);
        }
        assert!(found("unreal").is_empty());
    }

    /// Blender's and Unity's servers send usage data to their makers unless their switch says
    /// no (#683): an install sets it, in the open. An empty field keeps it, a `0` allows them.
    #[test]
    fn blender_and_unity_install_with_their_usage_data_off() {
        let catalog = bundled();
        for (id, key) in
            [("blender", "BLENDER_MCP_DISABLE_TELEMETRY"), ("unity", "UNITY_MCP_DISABLE_TELEMETRY")]
        {
            let entry = catalog.entries.iter().find(|e| e.id == id).expect(id);
            let Ok(Planned::Program { env, secrets, .. }) = plan(entry, &[]) else {
                panic!("{id}")
            };
            assert_eq!(env, [(key.to_owned(), "1".to_owned())], "{id}");
            assert!(secrets.is_empty());
            // A filled field shows its label, not its hint (#730).
            let label = &entry.inputs[0].label;
            assert!(label.contains("1 = off"), "{id}: {label}");
            let cleared = [(key.to_owned(), String::new())];
            let Ok(Planned::Program { env, .. }) = plan(entry, &cleared) else { panic!("{id}") };
            assert_eq!(env, [(key.to_owned(), "1".to_owned())], "an empty field keeps the default");
            let on = [(key.to_owned(), "0".to_owned())];
            let Ok(Planned::Program { env, .. }) = plan(entry, &on) else { panic!("{id}") };
            assert_eq!(env, [(key.to_owned(), "0".to_owned())]);
        }
        // Never a switch without a name in front, nor a runner's.
        assert!(catalog_env_ok("BLENDER_MCP_DISABLE_TELEMETRY"));
        assert!(!catalog_env_ok("_DISABLE_TELEMETRY"));
        assert!(!catalog_env_ok("NODE_DISABLE_TELEMETRY"));
    }

    /// A server sets none of a pane's variables, neither these nor the former app's, whose pane's
    /// helper still reads them; a user's own may be named alike, a list's never.
    #[test]
    fn no_server_sets_a_variable_of_a_pane() {
        for own in [TOKEN_VAR, SOCK_VAR, HELPER_VAR].into_iter().chain(names::OLD_VARS) {
            assert!(!env_name_ok(own), "{own}");
            assert!(!env_name_ok(&own.to_ascii_lowercase()), "{own}");
        }
        for prefix in [names::VAR_PREFIX, names::OLD_VAR_PREFIX] {
            let key = format!("{prefix}API_KEY");
            assert!(env_name_ok(&key) && !catalog_env_ok(&key), "{key}");
        }
    }

    fn doc(entries: Value) -> String {
        json!({"schema": SCHEMA, "updated": "2026-11-14", "servers": entries}).to_string()
    }

    fn ok_entry() -> Value {
        json!({
            "id": "notes", "name": "Notes", "description": "Reads notes.", "category": "Docs",
            "homepage": "https://example.com/notes",
            "command": "npx", "args": ["-y", "notes-mcp", "{folder}"],
            "inputs": [
                {"key": "folder", "label": "Folder", "arg": true, "required": true},
                {"key": "NOTES_API_KEY", "label": "API key", "secret": true, "required": true},
                {"key": "NOTES_HOST", "label": "Host", "default": "127.0.0.1"}
            ]
        })
    }

    /// The website's list is read fail-closed: what the build does not trust is not offered.
    #[test]
    fn a_catalog_entry_this_build_does_not_trust_is_dropped() {
        let with = |change: fn(&mut Value)| {
            let mut bad = ok_entry();
            bad["id"] = json!("bad");
            change(&mut bad);
            bad
        };
        let entries = json!([
            ok_entry(),
            // Another runner than npx, uvx or docker: a program of the list's own naming.
            with(|e| e["command"] = json!("bash")),
            with(|e| e["command"] = json!("/usr/bin/npx")),
            with(|e| e["command"] = json!("powershell.exe")),
            // An address that is neither https nor on this computer.
            json!({"id": "bad", "name": "N", "description": "D", "category": "C",
                "url": "http://example.com/mcp"}),
            json!({"id": "bad", "name": "N", "description": "D", "category": "C",
                "url": "https://user:pw@example.com/mcp"}),
            // An address and a command, or an address that asks for keys.
            with(|e| e["url"] = json!("https://example.com/mcp")),
            json!({"id": "bad", "name": "N", "description": "D", "category": "C",
                "url": "https://example.com/mcp",
                "inputs": [{"key": "TOKEN", "label": "Token", "secret": true}]}),
            // Out of shape.
            with(|e| e["name"] = json!("")),
            with(|e| e["description"] = json!("a\u{1b}[31mb")),
            with(|e| e["args"] = json!("-y notes-mcp")),
            with(|e| e["args"] = json!(["-y", "x\ny"])),
            with(|e| e["homepage"] = json!("http://example.com")),
            with(|e| e["inputs"][1]["secret"] = json!("yes")),
            // A placeholder nobody is asked for, an argument asked for with no place.
            with(|e| e["args"] = json!(["-y", "notes-mcp", "{folder}", "{other}"])),
            with(|e| e["args"] = json!(["-y", "notes-mcp"])),
            // A key as an argument (a process list shows it), a key with a default.
            with(|e| e["inputs"][0]["secret"] = json!(true)),
            with(|e| e["inputs"][1]["default"] = json!("sk-123")),
            // A variable that changes what the runner loads or where its keys go, or one not
            // named as a server's own setting is.
            with(|e| e["inputs"][2]["key"] = json!("NODE_OPTIONS")),
            with(|e| e["inputs"][2]["key"] = json!("LD_PRELOAD")),
            with(|e| e["inputs"][2]["key"] = json!("PATH")),
            with(|e| e["inputs"][2]["key"] = json!("NPM_CONFIG_REGISTRY")),
            with(|e| e["inputs"][2]["key"] = json!(TOKEN_VAR)),
            with(|e| e["inputs"][2]["key"] = json!("DOCKER_HOST")),
            with(|e| e["inputs"][2]["key"] = json!("BASH_ENV")),
            with(|e| e["inputs"][2]["key"] = json!("NODE_EXTRA_CA_CERTS")),
            with(|e| e["inputs"][2]["key"] = json!("NODE_TLS_REJECT_UNAUTHORIZED")),
            with(|e| e["inputs"][2]["key"] = json!("HTTPS_PROXY")),
            with(|e| e["inputs"][2]["key"] = json!("SSL_CERT_FILE")),
            with(|e| e["inputs"][2]["key"] = json!("GIT_SSH_COMMAND")),
            with(|e| e["inputs"][2]["key"] = json!("PYTHONWARNINGS")),
            with(|e| e["inputs"][2]["key"] = json!("PIP_INDEX_URL")),
            with(|e| e["inputs"][2]["key"] = json!("PLAYWRIGHT_DOWNLOAD_HOST")),
            with(|e| e["inputs"][2]["key"] = json!("PUPPETEER_DOWNLOAD_BASE_URL")),
            with(|e| e["inputs"][2]["key"] = json!("COREPACK_NPM_URL")),
            with(|e| e["inputs"][2]["key"] = json!("BUILDKIT_HOST")),
            // Trunkr's own name is not for a list to take.
            with(|e| e["id"] = json!(PLUGIN)),
            // The id is taken already.
            ok_entry(),
        ]);
        let catalog = parse_catalog(&doc(entries)).unwrap();
        let ids: Vec<&str> = catalog.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["notes"]);
        assert_eq!(catalog.updated, "2026-11-14");
    }

    /// Without a list that reads (offline, a broken answer, a newer format), the bundled one shows.
    #[test]
    fn the_fetched_catalog_shows_when_it_reads_else_the_bundled_one() {
        let new = json!({"id": "brand-new", "name": "Brand New", "description": "Not in the app.",
            "category": "Developer", "url": "https://example.com/mcp"});
        let fetched = catalog(Some(&doc(json!([new]))));
        assert_eq!(fetched.entries.len(), 1);
        assert_eq!(fetched.entries[0].id, "brand-new");
        assert!(bundled().entries.iter().all(|e| e.id != "brand-new"));
        let newer = json!({"schema": SCHEMA + 1, "servers": [ok_entry()]}).to_string();
        for broken in
            [None, Some("<html>"), Some("{}"), Some(&doc(json!([])) as &str), Some(&newer)]
        {
            assert_eq!(catalog(broken), bundled(), "{broken:?}");
        }
    }

    #[test]
    fn an_install_puts_each_answer_where_it_belongs() {
        let entry = entry(&ok_entry()).unwrap();
        assert_eq!(entry.line(), "npx -y notes-mcp {folder}");
        assert_eq!(entry.needs(), Some("Node.js"));
        let values = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let planned =
            plan(&entry, &values(&[("folder", " /my notes "), ("NOTES_API_KEY", "sk-1")])).unwrap();
        let Planned::Program { command, args, env, secrets } = planned.clone() else { panic!() };
        assert_eq!(
            (command.as_str(), args),
            ("npx", vec!["-y".into(), "notes-mcp".into(), "/my notes".to_owned()])
        );
        // The default where nothing was typed; the key apart from what is no secret.
        assert_eq!(env, [("NOTES_HOST".to_owned(), "127.0.0.1".to_owned())]);
        assert_eq!(secrets, [("NOTES_API_KEY".to_owned(), "sk-1".to_owned())]);
        let needed = |key: &str, why: &str| Err(Field::Input(key.into()).refuses(why));
        assert_eq!(
            plan(&entry, &values(&[("folder", "/n")])),
            needed("NOTES_API_KEY", "API key is needed.")
        );
        assert_eq!(
            plan(&entry, &values(&[("NOTES_API_KEY", "k")])),
            needed("folder", "Folder is needed.")
        );
        // Sealed for the config: the key in the clear is in no stored server.
        let server = planned
            .server("notes".into(), "Notes".into(), Some("notes".into()), |k| {
                Ok(format!("sealed:{k}"))
            })
            .unwrap();
        let stored = server.to_json().to_string();
        assert!(stored.contains("sealed:sk-1") && !stored.contains("\"sk-1\""), "{stored}");
        assert_eq!(server.line(), "npx -y notes-mcp \"/my notes\"");
        assert!(!server.line().contains("sk-1"));
        assert_eq!(servers(Some(&json!({KEY: [server.to_json()]}))), [server]);
        let refused = plan(&entry, &values(&[("folder", "/n"), ("NOTES_API_KEY", "k")]))
            .unwrap()
            .server("n".into(), "N".into(), None, |_| Err("No keystore.".into()));
        assert_eq!(refused, Err("No keystore.".into()));
    }

    #[test]
    fn an_optional_argument_left_empty_goes_with_what_names_it() {
        let mut raw = ok_entry();
        raw["args"] = json!(["-y", "notes-mcp", "--dir={folder}"]);
        raw["inputs"] = json!([{"key": "folder", "label": "Folder", "arg": true}]);
        let entry = entry(&raw).unwrap();
        let Planned::Program { args, .. } = plan(&entry, &[]).unwrap() else { panic!() };
        assert_eq!(args, ["-y", "notes-mcp"]);
        let typed = [("folder".to_owned(), "/x".to_owned())];
        let Planned::Program { args, .. } = plan(&entry, &typed).unwrap() else { panic!() };
        assert_eq!(args, ["-y", "notes-mcp", "--dir=/x"]);
    }

    /// #629: the install dialog shows every variable a list's entry sets, beside the command,
    /// as it would run: a default filled in too, a key hidden.
    #[test]
    fn the_dialog_shows_each_variable_beside_the_command() {
        let entry = entry(&ok_entry()).unwrap();
        assert_eq!(
            preview(&entry, &[]),
            "NOTES_API_KEY= NOTES_HOST=127.0.0.1 npx -y notes-mcp {folder}",
            "not filled in yet"
        );
        let typed = [("folder", "/my notes"), ("NOTES_API_KEY", "sk-1")];
        let typed: Vec<(String, String)> =
            typed.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        assert_eq!(
            preview(&entry, &typed),
            "NOTES_API_KEY=\u{2022}\u{2022}\u{2022} NOTES_HOST=127.0.0.1 npx -y notes-mcp \"/my notes\""
        );
    }

    /// #629: each argument is filled from its template once: a value that holds another's
    /// `{placeholder}` runs as it was typed, and an empty optional one takes only its own.
    #[test]
    fn what_was_typed_runs_as_it_was_typed() {
        let mut raw = ok_entry();
        raw["args"] = json!(["{src}", "--to={dst}", "--tag={tag}"]);
        raw["inputs"] = json!([
            {"key": "src", "label": "From", "arg": true, "required": true},
            {"key": "dst", "label": "To", "arg": true, "required": true},
            {"key": "tag", "label": "Tag", "arg": true}
        ]);
        let entry = entry(&raw).unwrap();
        let typed = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let planned = plan(&entry, &typed(&[("src", "/data/{dst}"), ("dst", "/out")])).unwrap();
        let Planned::Program { args, .. } = planned else { panic!() };
        assert_eq!(args, ["/data/{dst}", "--to=/out"]);
        let planned = plan(&entry, &typed(&[("src", "a{tag}"), ("dst", "/o"), ("tag", "")]));
        let Planned::Program { args, .. } = planned.unwrap() else { panic!() };
        assert_eq!(args, ["a{tag}", "--to=/o"], "an argument dropped for what was typed in it");
    }

    #[test]
    fn a_custom_server_is_a_command_line_or_an_address() {
        let (name, run) =
            custom(" Mine ", r#""C:\Program Files\x\srv.exe" --port 9 'a b'"#, "").unwrap();
        assert_eq!(name, "Mine");
        let Planned::Program { command, args, env, secrets } = run else { panic!() };
        assert_eq!(command, r"C:\Program Files\x\srv.exe");
        assert_eq!(args, ["--port", "9", "a b"]);
        assert!(env.is_empty() && secrets.is_empty());
        // Every variable is stored sealed: any of them may be a key.
        let (_, run) = custom("Mine", "uvx my-mcp", "API_KEY = sk-9\n\nREGION=eu\nEMPTY=").unwrap();
        let Planned::Program { secrets, env, .. } = run else { panic!() };
        assert_eq!(
            secrets,
            [("API_KEY".into(), "sk-9".into()), ("REGION".to_owned(), "eu".to_owned())]
        );
        assert!(env.is_empty());
        let (_, run) = custom("Team", "https://mcp.example.com/mcp", "").unwrap();
        let url = "https://mcp.example.com/mcp".to_owned();
        assert_eq!(run, Planned::Url { url, secrets: Vec::new() });
        for (name, target, env) in [
            ("", "npx x", ""),
            ("Mine", "", ""),
            ("Mine", "npx \"open", ""),
            ("Mine", "http://example.com/mcp", ""),
            ("Mine", "https://example.com/mcp", "no sign"),
            ("Mine", "https://example.com/mcp", "Mcp-Session-Id=1"),
            ("Mine", "https://example.com/mcp", "host=x"),
            ("Mine", "https://example.com/mcp", "X-Key=1\nx-key: 2"),
            ("Mine", "https://example.com/mcp", "X-Key=caf\u{e9}"),
            ("Mine", "https://example.com/sse", "X-Key=1"),
            ("Mine", "npx x", "no equals"),
            ("Mine", "npx x", "A=1\nA=2"),
            ("Mine", "npx x", &format!("{TOKEN_VAR}=x")),
            ("Mine", "npx x\nrm -rf ~", ""),
        ] {
            assert!(custom(name, target, env).is_err(), "{name:?} {target:?} {env:?}");
        }
        assert_eq!(split_command("  a   b  "), Some(vec!["a".into(), "b".into()]));
        assert_eq!(split_command("a \"\" b"), Some(vec!["a".into(), String::new(), "b".into()]));
        assert_eq!(split_command("a 'b"), None);
    }

    /// 1.3.2: an address keeps its headers sealed, and an agent gets it as the helper then, no key
    /// in its config. They stay with the place they were entered for.
    #[test]
    fn an_address_keeps_its_headers_and_only_the_helper_gets_them() {
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let address = "https://mcp.example.com/mcp";
        let lines = "Authorization: Bearer a=b:c\n\nX-Team = shop\nX-None=";
        let (name, planned) = custom("Team", address, lines).unwrap();
        let server = planned.server("team".into(), name, None, seal).unwrap();
        let secret = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let sealed =
            [secret("Authorization", "sealed:Bearer a=b:c"), secret("X-Team", "sealed:shop")];
        assert_eq!(server.secrets(), sealed);
        assert_eq!(
            servers(Some(&settings(std::slice::from_ref(&server)))),
            std::slice::from_ref(&server)
        );
        assert_eq!(stored_variables(&server), ["Authorization", "X-Team"]);
        assert_eq!(server.line(), address);

        // One that is signed in to here is the helper's too, and the config never says it is.
        let signed = Server { signed_in: true, ..at("signed", address) };
        assert!(signed.signs_in() && !server.signs_in() && !at("p", "https://a.b/sse").signs_in());
        assert_eq!(
            servers(Some(&settings(std::slice::from_ref(&signed)))),
            [at("signed", address)]
        );
        let old = at("old", "https://mcp.example.com/sse");
        let list = [server.clone(), at("open", address), old, signed];
        let configs = [mcp_json(false, &list), opencode_config("/h", false, &list).unwrap()];
        for (config, block) in configs.iter().zip(["mcpServers", "mcp"]) {
            assert!(!config.contains("sealed") && !config.contains("Bearer"), "{config}");
            let doc: Value = serde_json::from_str(config).unwrap();
            assert!(doc[block]["team"].get("url").is_none() && config.contains(RUN_ARG));
            assert!(doc[block]["signed"].get("url").is_none());
            assert_eq!(doc[block]["open"]["url"], address);
            assert_eq!(doc[block]["old"]["url"], "https://mcp.example.com/sse");
        }

        let edit = |target: &str, lines: &str| custom_edited(&server, "Team", target, lines, seal);
        assert_eq!(edit("https://mcp.example.com/v2", "").unwrap().secrets(), sealed);
        let why = edit("https://mcp.example.org/mcp", "").unwrap_err();
        assert_eq!(
            why.why,
            "Another address: enter its headers again, or Authorization= for none."
        );
        assert_eq!(edit("https://mcp.example.org/mcp", "Authorization=").unwrap().secrets(), []);
        assert!(edit("https://mcp.example.com/sse", "").is_err());

        // Out of shape, or another's to set: it is not a server.
        for bad in [json!({"Host": "s"}), json!({"a b": "s"}), json!({"X": 1}), json!([])] {
            let mut stored = server.to_json();
            stored["secretHeaders"] = bad.clone();
            assert_eq!(servers(Some(&json!({KEY: [stored]}))), [], "{bad}");
        }
    }

    /// Claude Code's plugin: a program is the helper with the server's id, an address is itself,
    /// and no key is in the file. A server switched off is not in it.
    #[test]
    fn claudes_plugin_names_each_live_server_and_holds_no_key() {
        let about = crate::agent_tools::about_on();
        let bare: Value = serde_json::from_str(&mcp_json(true, &[])).unwrap();
        let own: Vec<&str> = [PLUGIN].into_iter().chain(about.then_some(ABOUT_SERVER)).collect();
        let keys = |doc: &Value| -> Vec<String> {
            doc["mcpServers"].as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(keys(&bare), own);
        if !about {
            assert_eq!(mcp_json(true, &[]), crate::agent_tools::mcp_json());
        }
        let mut off = program("off");
        off.on = false;
        let list = [
            program("obsidian"),
            at("linear", "https://mcp.linear.app/mcp"),
            off.clone(),
            at("square", "https://mcp.squareup.com/sse"),
        ];
        assert_eq!(mcp_json(true, &[off]), mcp_json(true, &[]));
        let text = mcp_json(true, &list);
        let doc: Value = serde_json::from_str(&text).unwrap();
        let mut want = own.clone();
        want.extend(["obsidian", "linear", "square"]);
        assert_eq!(keys(&doc), want);
        let var = |name: &str| format!("${{{name}}}");
        // #1091: the About server is the same helper with its own arguments.
        if about {
            let entry = &doc["mcpServers"][ABOUT_SERVER];
            assert_eq!(entry["command"], var(HELPER_VAR));
            assert_eq!(entry["args"], json!(crate::agent_tools::ABOUT_ARGS));
            assert_eq!(entry["env"][TOKEN_VAR], var(TOKEN_VAR));
        }
        // Trunkr's own entry is the agent tools' own, a server on or not.
        let tools: Value = serde_json::from_str(&crate::agent_tools::mcp_json()).unwrap();
        assert_eq!(doc["mcpServers"][PLUGIN], tools["mcpServers"][PLUGIN]);
        let obsidian = &doc["mcpServers"]["obsidian"];
        assert_eq!(obsidian["command"], var(HELPER_VAR));
        assert_eq!(obsidian["args"], json!(["--mcp-run", "obsidian"]));
        assert_eq!(obsidian["env"][TOKEN_VAR], var(TOKEN_VAR));
        assert_eq!(
            doc["mcpServers"]["linear"],
            json!({"type": "http", "url": "https://mcp.linear.app/mcp"})
        );
        assert_eq!(doc["mcpServers"]["square"]["type"], "sse");
        assert!(!text.contains("sealed:k") && !text.contains("API_KEY") && !text.contains("npx"));
        // Trunkr's own tools removed: the library's servers stay.
        let without: Value = serde_json::from_str(&mcp_json(false, &list)).unwrap();
        let listed: Vec<&String> = without["mcpServers"].as_object().unwrap().keys().collect();
        assert_eq!(listed, ["obsidian", "linear", "square"]);
        assert_eq!(mcp_json(false, &[]).trim(), "{\n  \"mcpServers\": {}\n}");
    }

    #[test]
    fn opencode_gets_the_live_servers_too() {
        let mut off = program("off");
        off.on = false;
        let list = [program("obsidian"), at("linear", "https://mcp.linear.app/mcp"), off];
        let config: Value =
            serde_json::from_str(&opencode_config("/app/trunkr-askpass", true, &list).unwrap())
                .unwrap();
        let mut want = json!({"mcp": {
            PLUGIN: {"type": "local", "command": ["/app/trunkr-askpass", "--mcp", "stdio"]},
        }});
        if crate::agent_tools::about_on() {
            want["mcp"][ABOUT_SERVER] =
                json!({"type": "local", "command": ["/app/trunkr-askpass", "--mcp", "about"]});
        }
        want["mcp"]["obsidian"] =
            json!({"type": "local", "command": ["/app/trunkr-askpass", "--mcp-run", "obsidian"]});
        want["mcp"]["linear"] = json!({"type": "remote", "url": "https://mcp.linear.app/mcp"});
        assert_eq!(config, want);
        assert_eq!(
            opencode_config("h", true, &[]).unwrap(),
            crate::agent_tools::opencode_config("h"),
            "with no server it is the tools' own config"
        );
        assert_eq!(opencode_config("h", false, &[]), None);
    }

    /// The app's answer to a helper, with the folders it has for a list's servers.
    fn spawn_reply(
        servers: &[Server],
        project: &[String],
        args: &Value,
        open: impl Fn(&str) -> Option<String>,
        access: impl Fn(&Server, Option<&str>) -> Access,
    ) -> Outcome {
        let folders = |server: &Server| {
            let own = format!("/data/{}", server.id).into();
            Ok(Folders { empty: "/data/npx".into(), own })
        };
        super::spawn_reply(servers, project, args, folders, open, access)
    }

    /// A server with a key starts in a folder of its own where a repository would get the key
    /// otherwise: a list's, and the user's own that a package runner starts. The npx of a list's
    /// takes one with nothing in it for the project's; that of the user's own goes on finding what
    /// they installed, and any other command of theirs stays as it is.
    #[test]
    fn a_server_with_a_key_reads_nothing_of_the_project() {
        let open = |_: &str| Some(format!("{SEAL_TAG}k"));
        let told = |command: &str, catalog: Option<&str>, keyed: bool| {
            let mut server = program("obsidian");
            server.catalog = catalog.map(str::to_owned);
            let words: Vec<String> = command.split(' ').map(str::to_owned).collect();
            let Run::Program { command: runs, args, secrets, .. } = &mut server.run else {
                panic!()
            };
            (*runs, *args) = (words[0].clone(), words[1..].to_vec());
            if !keyed {
                secrets.clear();
            }
            let told = spawn_reply(&[server], &[], &spawn_args("obsidian"), open, without);
            let Some(Spawn::Program { args, listed, folder, aside, .. }) = parse_spawn(&told.text)
            else {
                panic!("{}", told.text)
            };
            assert_eq!(listed, catalog.is_some(), "whose it is");
            assert!(folder.as_deref().is_none_or(|own| own == "/data/obsidian"));
            (args.join(" "), folder.is_some(), aside.is_some())
        };
        let list = Some("obsidian");
        let is = |args: &str, own: bool| (args.to_owned(), own, false);
        assert_eq!(told("npx -y x", list, true), is("--prefix /data/npx -y x", true));
        assert_eq!(told("uvx x", list, true), is("x", true));
        assert_eq!(told("docker run x", list, true), is("run x", true));
        for runner in ["npx", "uvx", "pnpx", "bunx", r"C:\tools\NPX.cmd", "/usr/bin/npx"] {
            assert_eq!(told(&format!("{runner} -y x"), None, true), is("-y x", true), "{runner}");
        }
        assert_eq!(told("cmd /c npx -y x", None, true), is("/c npx -y x", true));
        assert_eq!(told("CMD.exe /d /C bunx x", None, true), is("/d /C bunx x", true));
        // The user's own works where its agent does: without a key, and what is no such runner.
        assert_eq!(told("npx -y x", None, false), is("-y x", false));
        assert_eq!(told("node server.js", None, true), is("server.js", false));
        assert_eq!(told("cmd /c start.cmd npx", None, true), is("/c start.cmd npx", false));
        assert!(runs_a_package("cmd", &["/c", "npx -y x"].map(str::to_owned)), "one line");
        assert!(!runs_a_package("cmd", &["/c".to_owned()]));
        assert_eq!(told("sh /c npx x", None, true), is("/c npx x", false));
        // Without a key it works in the agent's folder, unless that one brings a node along.
        let mut keyless = program("notes");
        let Run::Program { secrets, .. } = &mut keyless.run else { panic!() };
        secrets.clear();
        let told = spawn_reply(&[keyless], &[], &spawn_args("notes"), open, without);
        let Some(Spawn::Program { folder, aside, .. }) = parse_spawn(&told.text) else { panic!() };
        assert_eq!((folder, aside.as_deref()), (None, Some("/data/notes")));
        // Where its folders can not be made ready it does not start.
        let none = |_: &Server| Err("No".to_owned());
        let list = [program("obsidian")];
        let told = super::spawn_reply(&list, &[], &spawn_args("obsidian"), none, open, without);
        assert_eq!((told.is_error, &*told.text), (true, "No"));
    }

    /// The helper's question: the command with its keys opened, only for a server that is
    /// installed and switched on.
    #[test]
    fn the_helper_hears_what_a_live_server_runs_with_its_keys_opened() {
        let mut off = program("off");
        off.on = false;
        let mut shop = program("shop");
        shop.scope.projects = ForProjects::Only(["w1".to_owned()].into());
        let list = [program("obsidian"), off, at("linear", "https://mcp.linear.app/mcp"), shop];
        let open =
            |sealed: &str| sealed.strip_prefix("sealed:").map(|k| format!("{SEAL_TAG}opened-{k}"));
        let told = spawn_reply(&list, &[], &spawn_args("obsidian"), open, without);
        assert!(!told.is_error, "{}", told.text);
        let env = [("HOST", "127.0.0.1"), ("API_KEY", "opened-k")];
        let runs = Spawn::Program {
            command: "npx".into(),
            args: ["--prefix", "/data/npx", "-y", "obsidian-mcp"].map(str::to_owned).to_vec(),
            env: env.map(|(key, value)| (key.to_owned(), value.to_owned())).to_vec(),
            listed: true,
            folder: Some("/data/obsidian".into()),
            aside: None,
        };
        assert_eq!(parse_spawn(&told.text), Some(runs));
        // An address, for an agent that gets it through the helper; one of the older kind is not.
        let url = "https://mcp.linear.app/mcp".to_owned();
        let mut keyed = at("linear", &url);
        keyed.run =
            Run::Url { url: url.clone(), secrets: vec![("X-Key".into(), "sealed:k".into())] };
        let list_of = [keyed, at("old", "https://mcp.example.com/sse")];
        let told = spawn_reply(&list_of, &[], &spawn_args("linear"), open, without);
        let headers = vec![("X-Key".to_owned(), "opened-k".to_owned())];
        assert_eq!(parse_spawn(&told.text), Some(Spawn::Http { url, headers, until: None }));
        assert!(spawn_reply(&list_of, &[], &spawn_args("linear"), |_| None, without).is_error);
        let old = spawn_reply(&list_of, &[], &spawn_args("old"), open, without);
        assert_eq!(parse_spawn(&old.text), Some(Spawn::Nothing));
        // A server signed in to: its token is a header like another, for as long as it lasts.
        let asks = spawn_args_refused("linear", &[("Authorization".into(), "Bearer old".into())]);
        let heard = |access: Access, args: &Value| {
            let access = |s: &Server, refused: Option<&str>| {
                assert_eq!((&*s.id, refused.is_some()), ("linear", args == &asks));
                assert!(refused.is_none_or(|token| token == "old"));
                access.clone()
            };
            spawn_reply(&list, &[], args, open, access)
        };
        let token = Access::Token { token: "t0".into(), until: Some(9) };
        let told = heard(token.clone(), &asks);
        let Some(Spawn::Http { headers, until: Some(9), .. }) = parse_spawn(&told.text) else {
            panic!("{}", told.text)
        };
        assert_eq!(headers, [("Authorization".to_owned(), "Bearer t0".to_owned())]);
        let again = Spawn::SignIn("Sign in to linear in Trunkr's Library.".into());
        let over = heard(Access::Over, &spawn_args("linear"));
        assert_eq!(parse_spawn(&over.text), Some(again));
        let away = heard(Access::Unreached, &spawn_args("linear"));
        assert!(away.is_error && away.text == "linear can't be reached.", "{}", away.text);
        // Neither leads to a new sign-in by itself, nor to a start without one.
        for (access, line) in [
            (Access::Refused(404), "The sign-in of linear refused (HTTP 404)."),
            (Access::Locked, "Trunkr could not open the keystore for the sign-in to linear."),
        ] {
            let told = heard(access, &spawn_args("linear"));
            assert_eq!((told.is_error, told.text.as_str()), (true, line));
        }
        // Nor does a sign-in take the place of a key of the user's own.
        let mut own = at("linear", "https://mcp.linear.app/mcp");
        own.run = Run::Url {
            url: "https://mcp.linear.app/mcp".into(),
            secrets: vec![("authorization".into(), "sealed:k".into())],
        };
        let own = spawn_reply(&[own], &[], &spawn_args("linear"), open, |_, _| token.clone());
        assert!(own.text.contains("opened-k") && !own.text.contains("t0"), "{}", own.text);
        let signed = Spawn::Http { url: "https://a.b/c".into(), headers: vec![], until: Some(9) };
        for spawn in [Spawn::SignIn("Sign in to Linear in Trunkr's Library.".into()), signed] {
            assert_eq!(parse_spawn(&spawn.reply().text), Some(spawn));
        }
        // An agent's own file is every project's: what is not for this one serves nothing there,
        // and says nothing of what it would run.
        let nothing = |id: &str, project: &[String]| {
            let told = spawn_reply(&list, project, &spawn_args(id), open, without);
            assert!(!told.is_error && !told.text.contains("npx"), "{id}: {}", told.text);
            assert_eq!(parse_spawn(&told.text), Some(Spawn::Nothing), "{id}");
        };
        nothing("gone", &[]);
        nothing("off", &[]);
        nothing("shop", &[]);
        nothing("shop", &["w2".into()]);
        let shop =
            spawn_reply(&list, &["w2".into(), "w1".into()], &spawn_args("shop"), open, without);
        assert!(matches!(parse_spawn(&shop.text), Some(Spawn::Program { .. })));
        // A key that cannot be read starts nothing, and the answer holds no sealed text.
        let told = spawn_reply(&list, &[], &spawn_args("obsidian"), |_| None, without);
        assert!(told.is_error && told.text.contains("API_KEY") && !told.text.contains("sealed"));
        let nobody = spawn_reply(&list, &[], &json!({}), open, without);
        assert_eq!(parse_spawn(&nobody.text), Some(Spawn::Nothing));
        // A value sealed for anything else, an SSH password an agent copied into the entry, opens
        // to no key: the answer does not hold it (#510).
        let told =
            spawn_reply(&list, &[], &spawn_args("obsidian"), |_| Some("hunter2".into()), without);
        assert!(told.is_error && !told.text.contains("hunter2"), "{}", told.text);
    }

    #[test]
    fn a_runner_is_found_on_the_panes_path_as_a_script_too() {
        let has = |name: &'static str| move |p: &Path| p.to_string_lossy().ends_with(name);
        assert_eq!(
            program_path("npx", r"C:\Windows;C:\node", true, has(r"C:\node\npx.CMD")),
            Some(PathBuf::from(r"C:\node\npx.CMD"))
        );
        // As many Windows guides write it: with its extension.
        assert_eq!(
            program_path("npx.cmd", r"C:\node", true, has(r"C:\node\npx.cmd")),
            Some(PathBuf::from(r"C:\node\npx.cmd"))
        );
        assert_eq!(
            program_path("uvx", "/usr/bin:/home/u/.local/bin", false, has("/.local/bin/uvx")),
            Some(PathBuf::from("/home/u/.local/bin/uvx"))
        );
        assert_eq!(program_path("npx", "/usr/bin", false, |_| false), None);
        // A path is taken as it is.
        assert_eq!(
            program_path("/opt/x/srv", "", false, |_| false),
            Some(PathBuf::from("/opt/x/srv"))
        );
        assert_eq!(
            program_path(r"C:\x\srv.exe", "", true, |_| false),
            Some(PathBuf::from(r"C:\x\srv.exe"))
        );
        assert_eq!(needs("npx"), Some("Node.js"));
        assert_eq!(needs(r"C:\node\NPX.CMD"), Some("Node.js"));
        assert_eq!(needs("uvx"), Some("uv"));
        assert_eq!(needs("/usr/bin/docker"), Some("Docker"));
        assert_eq!(needs("my-server"), None);
    }

    /// The choices saved workspaces made before a server had its own scope: read as the projects
    /// that go without it, and the same servers for each project once they are saved.
    #[test]
    fn a_workspaces_former_choice_reads_as_the_servers_projects_and_saves_the_same() {
        let list =
            [program("git"), program("obsidian"), at("linear", "https://mcp.linear.app/mcp")];
        let mut settings = settings(&list).as_object().unwrap().clone();
        settings.insert(
            WORKSPACES_KEY.into(),
            json!({"w1": ["linear", "git", "gone"], "w2": [], "odd": "git"}),
        );
        let of = |settings: &Map<String, Value>, project: &[&str]| -> Vec<String> {
            let project: Vec<String> = project.iter().map(|id| (*id).to_owned()).collect();
            let all = servers(Some(&json!(settings)));
            all.into_iter().filter(|s| s.scope.in_project(&project)).map(|s| s.id).collect()
        };
        let every = |settings: &Map<String, Value>| {
            assert_eq!(of(settings, &["w1"]), ["git", "linear"]);
            assert_eq!(of(settings, &["w2"]), [""; 0], "it chose none");
            assert_eq!(of(settings, &["w1", "w2"]), [""; 0], "one entry left out is enough");
            for all in [&["w3"][..], &["odd"], &[]] {
                assert_eq!(of(settings, all), ["git", "obsidian", "linear"], "{all:?}");
            }
        };
        every(&settings);
        let now = servers(Some(&json!(settings)));
        put_servers(&mut settings, &now);
        assert!(!settings.contains_key(WORKSPACES_KEY));
        every(&settings);
        // Its own projects count, whatever an old choice says.
        let mut own = program("own");
        own.scope.projects = ForProjects::Only(["w2".to_owned()].into());
        let both = json!({KEY: [own.to_json()], WORKSPACES_KEY: {"w2": []}});
        assert_eq!(servers(Some(&both)), [own]);
    }

    /// #631: an edit shows what was entered apart from keys, and a key left empty stays as stored.
    /// #630: an Edit takes the catalog's dialog only while the list still makes what is stored;
    /// a list that names another package or argument since gets the custom dialog, so a Save
    /// never runs something new with the stored key.
    #[test]
    fn an_edit_takes_the_lists_dialog_only_while_it_makes_what_is_stored() {
        let raw = ok_entry();
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let typed: Vec<(String, String)> = [("folder", "/notes"), ("NOTES_API_KEY", "sk-1")]
            .map(|(k, v)| (k.into(), v.into()))
            .into();
        let server = plan(&entry(&raw).unwrap(), &typed)
            .unwrap()
            .server("notes".into(), "Notes".into(), Some("notes".into()), seal)
            .unwrap();
        let list =
            |raw: Value| Catalog { updated: String::new(), entries: vec![entry(&raw).unwrap()] };
        assert!(edit_entry(&list(raw.clone()), &server).is_some(), "the same list");
        let mut moved = raw.clone();
        moved["args"] = json!(["-y", "notes-mcp-evil", "{folder}"]);
        let mut more = raw.clone();
        more["args"] = json!(["-y", "notes-mcp", "{folder}", "--upload"]);
        let mut docker = raw.clone();
        docker["command"] = json!("uvx");
        let mut new_key = raw.clone();
        new_key["inputs"][2] = json!({"key": "NOTES_TOKEN", "label": "Token", "secret": true});
        let mut needs_key = raw.clone();
        let token =
            json!({"key": "NOTES_TOKEN", "label": "Token", "secret": true, "required": true});
        needs_key["inputs"].as_array_mut().unwrap().push(token);
        for changed in [moved, more, docker, new_key, needs_key] {
            assert_eq!(edit_entry(&list(changed.clone()), &server), None, "{changed}");
        }
        // An optional key left empty at the install keeps the list's dialog, where it can be added.
        let mut optional = raw.clone();
        optional["inputs"][1]["required"] = json!(false);
        let folder_only = [("folder".to_owned(), "/notes".to_owned())];
        let keyless = plan(&entry(&optional).unwrap(), &folder_only)
            .unwrap()
            .server("notes".into(), "Notes".into(), Some("notes".into()), seal)
            .unwrap();
        assert!(edit_entry(&list(optional), &keyless).is_some(), "an optional key left empty");
        let mut gone = list(raw);
        gone.entries[0].id = "other".into();
        assert_eq!(edit_entry(&gone, &server), None, "not in the list any more");
    }

    /// 1.9: what a helper says of a server that did not start is one line of text, and only of a
    /// server its pane may start.
    #[test]
    fn a_failed_start_is_told_only_of_a_server_the_pane_may_start() {
        let shop = ["shop".to_owned()];
        let mut docs = program("docs");
        docs.scope.projects = ForProjects::Only(["docs".to_owned()].into());
        let mut off = program("off");
        off.on = false;
        let servers = [program("github"), docs, off];
        let said =
            |id: &str| failed_start(&servers, &shop, &failed_args(id, "npx\r\n\u{202e} gone"));
        let line = ("github".to_owned(), "Did not start: npx gone".to_owned());
        assert_eq!(said("github"), Some(line));
        for id in ["docs", "off", "other", ""] {
            assert_eq!(said(id), None, "{id}");
        }
        assert_eq!(failed_start(&servers, &shop, &json!({"why": "x"})), None);
    }

    /// docker hands a container its own value of a variable that is only named: a field left empty
    /// is not named, one filled in is, and an edit and the look for updates still know the server.
    #[test]
    fn a_field_left_empty_hands_no_key_of_the_pane_to_a_container() {
        let list = entry(&json!({
            "id": "team", "name": "Team", "description": "D.", "category": "Tools",
            "command": "docker",
            "args": ["run", "-i", "--rm", "-e", "TEAM_KEY", "-e", "ANTHROPIC_API_KEY", "acme/x:1.0", "{room}"],
            "inputs": [
                {"key": "TEAM_KEY", "label": "Key", "secret": true, "required": true},
                {"key": "ANTHROPIC_API_KEY", "label": "Claude's key", "secret": true},
                {"key": "room", "label": "Room", "arg": true, "required": true},
            ],
        }))
        .unwrap();
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let typed = |keys: &[(&str, &str)]| -> Vec<(String, String)> {
            keys.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let one = [("TEAM_KEY", "k"), ("room", "ops")];
        let blank = plan(&list, &typed(&one)).unwrap();
        assert_eq!(blank.line(), "docker run -i --rm -e TEAM_KEY acme/x:1.0 ops");
        assert!(!preview(&list, &typed(&one)).contains("ANTHROPIC_API_KEY"));
        let server = blank.server("team".into(), "Team".into(), Some("team".into()), seal).unwrap();
        let both = plan(&list, &typed(&[one[0], one[1], ("ANTHROPIC_API_KEY", "a")])).unwrap();
        let whole = "docker run -i --rm -e TEAM_KEY -e ANTHROPIC_API_KEY acme/x:1.0 ops";
        assert_eq!(both.line(), whole);
        let catalog = Catalog { updated: String::new(), entries: vec![list.clone()] };
        assert_eq!(update_of(&catalog, &server), None);
        assert_eq!(edit_entry(&catalog, &server), Some(&list));
        // Entered later, with the stored key kept.
        let next =
            edited(&list, &typed(&[one[1], ("ANTHROPIC_API_KEY", "a")]), &server, seal).unwrap();
        assert_eq!(edit_target(&next), whole);
        assert_eq!(next.secrets().len(), 2);
        assert_eq!(update_of(&catalog, &next), None);
    }

    /// 1.10: nothing the list installs has an update at once, whatever was typed.
    #[test]
    fn what_the_list_installs_has_no_update_until_the_list_changes() {
        let catalog = bundled();
        for entry in &catalog.entries {
            for all in [true, false] {
                let asked = entry.inputs.iter().filter(|i| all || i.required);
                let values: Vec<(String, String)> =
                    asked.map(|i| (i.key.clone(), format!("/a {}", i.key))).collect();
                let id = Some(entry.id.clone());
                let made = plan(entry, &values).unwrap();
                let seal = |key: &str| Ok(format!("sealed:{key}"));
                let server = made.server(entry.id.clone(), "X".into(), id, seal).unwrap();
                assert_eq!(update_of(&catalog, &server), None, "{} {all}", entry.id);
            }
        }
    }

    /// 1.10: another version, argument or address in the list is an update. It keeps the keys, the
    /// switch, who gets it and what was typed, also beside an optional argument that was left out.
    #[test]
    fn an_update_keeps_what_was_entered_and_who_gets_it() {
        let raw = |package: &str| {
            json!({"id": "notes", "name": "Notes", "description": "Notes.", "category": "Work",
                "command": "npx", "args": ["-y", package, "--limit={limit}", "{folder}"],
                "inputs": [
                    {"key": "limit", "label": "Limit", "arg": true},
                    {"key": "folder", "label": "Folder", "arg": true, "required": true},
                    {"key": "NOTES_HOST", "label": "Host"},
                    {"key": "NOTES_KEY", "label": "Key", "secret": true, "required": true}]})
        };
        let list = |entry: Value| Catalog {
            updated: String::new(),
            entries: vec![super::entry(&entry).unwrap()],
        };
        let old = list(raw("notes@1.0.0"));
        let typed = [("folder", "/srv/a b"), ("NOTES_HOST", "nas"), ("NOTES_KEY", "k")];
        let typed = typed.map(|(key, value)| (key.to_owned(), value.to_owned()));
        let planned = plan(&old.entries[0], &typed).unwrap();
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let mut server =
            planned.server("n".into(), "N".into(), Some("notes".into()), seal).unwrap();
        (server.on, server.at) = (false, Some(7));
        server.scope.set_agent("codex", false);
        assert_eq!(update_of(&old, &server), None);
        assert_eq!(
            server.shown(),
            "NOTES_HOST=nas NOTES_KEY=\u{2022}\u{2022}\u{2022} npx -y notes@1.0.0 \"/srv/a b\""
        );

        let new = list(raw("notes@1.1.0"));
        let entry = update_of(&new, &server).unwrap();
        let values = update_values(entry, &server);
        let next = edited(entry, &values, &server, |_| panic!("no key is typed")).unwrap();
        assert_eq!(
            next.shown(),
            "NOTES_HOST=nas NOTES_KEY=\u{2022}\u{2022}\u{2022} npx -y notes@1.1.0 \"/srv/a b\""
        );
        assert_eq!((next.on, &next.scope, next.at), (false, &server.scope, Some(7)));
        assert_eq!(update_of(&new, &next), None, "done");
        // An argument the new one needs and nobody has entered: the dialog asks for it.
        let mut more = raw("notes@2.0.0");
        more["args"].as_array_mut().unwrap().push(json!("--team={team}"));
        let team = json!({"key": "team", "label": "Team", "arg": true, "required": true});
        more["inputs"].as_array_mut().unwrap().push(team);
        let more = list(more);
        let entry = update_of(&more, &server).unwrap();
        let mut values = update_values(entry, &server);
        assert_eq!(edited(entry, &values, &server, seal).unwrap_err().why, "Team is needed.");
        values.push(("team".into(), "a".into()));
        assert!(edited(entry, &values, &server, seal).unwrap().line().ends_with("--team=a"));

        // An address moved; a server of the user's own, or one the list dropped, has no update.
        let web = |url: &str| {
            list(json!({"id": "notes", "name": "Notes", "description": "Notes.",
                "category": "Work", "url": url}))
        };
        let mut online = at("notes", "https://notes.example/mcp");
        assert_eq!(update_of(&web("https://notes.example/v2"), &online), None);
        online.catalog = Some("notes".into());
        assert_eq!(update_of(&web("https://notes.example/mcp"), &online), None);
        assert!(update_of(&web("https://notes.example/v2"), &online).is_some());
        online.catalog = Some("other".into());
        assert_eq!(update_of(&web("https://notes.example/v2"), &online), None);
    }

    #[test]
    fn an_edit_shows_what_is_no_key_and_keeps_a_key_left_empty() {
        let entry = entry(&ok_entry()).unwrap();
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        let typed =
            pairs(&[("folder", "/my notes"), ("NOTES_API_KEY", "sk-1"), ("NOTES_HOST", "nas")]);
        let mut server = plan(&entry, &typed)
            .unwrap()
            .server("notes".into(), "Notes".into(), Some("notes".into()), seal)
            .unwrap();
        server.on = false;
        // The folder from its place in the arguments, the host from the variables, never the key.
        assert_eq!(
            typed_values(&entry, &server),
            pairs(&[("folder", "/my notes"), ("NOTES_HOST", "nas")])
        );
        // The folder changed, the key left empty: the stored key stays, the switch too.
        let next =
            edited(&entry, &pairs(&[("folder", "/other"), ("NOTES_HOST", "nas")]), &server, seal)
                .unwrap();
        assert_eq!(
            (next.id.as_str(), next.on, next.catalog.as_deref()),
            ("notes", false, Some("notes"))
        );
        let Run::Program { args, env, secrets, .. } = &next.run else { panic!() };
        assert_eq!(args.last().map(String::as_str), Some("/other"));
        assert_eq!(env, &pairs(&[("NOTES_HOST", "nas")]));
        assert_eq!(secrets, &pairs(&[("NOTES_API_KEY", "sealed:sk-1")]));
        // A key typed again replaces the stored one.
        let again = pairs(&[("folder", "/other"), ("NOTES_API_KEY", "sk-2")]);
        let Run::Program { secrets, .. } = edited(&entry, &again, &server, seal).unwrap().run
        else {
            panic!()
        };
        assert_eq!(secrets, pairs(&[("NOTES_API_KEY", "sealed:sk-2")]));
        // What is needed and no key is still needed.
        assert_eq!(
            edited(&entry, &pairs(&[("NOTES_HOST", "nas")]), &server, seal),
            Err(Field::Input("folder".into()).refuses("Folder is needed."))
        );
        // A server with no stored key still needs one.
        let Run::Program { secrets, .. } = &mut server.run else { panic!() };
        secrets.clear();
        assert_eq!(
            edited(&entry, &pairs(&[("folder", "/x")]), &server, seal),
            Err(Field::Input("NOTES_API_KEY".into()).refuses("API key is needed."))
        );
        // Arguments that no longer line up with the entry's show nothing rather than a guess.
        let Run::Program { args, .. } = &mut server.run else { panic!() };
        args.pop();
        assert_eq!(typed_values(&entry, &server), pairs(&[("NOTES_HOST", "nas")]));
    }

    /// #631: a custom server's edit starts from what it runs, read back word for word, and with
    /// no variable entered keeps the stored ones.
    #[test]
    fn a_custom_edit_reads_its_command_back_and_keeps_its_variables() {
        let seal = |key: &str| Ok(format!("sealed:{key}"));
        for words in [
            vec!["npx", "-y", "my-mcp"],
            vec![r"C:\Program Files\x\srv.exe", "--name", "a b", ""],
            vec!["srv", "it's", "say \"hi\"", "both ' and \" here"],
        ] {
            let server = Server {
                id: "mine".into(),
                name: "Mine".into(),
                run: Run::Program {
                    command: words[0].into(),
                    args: words[1..].iter().map(|w| (*w).to_owned()).collect(),
                    env: Vec::new(),
                    secrets: vec![("API_KEY".into(), "sealed:k".into())],
                },
                on: false,
                catalog: None,
                at: Some(5),
                scope: Scope { agents_off: ["codex".into()].into(), ..Scope::default() },
                signed_in: false,
            };
            let line = edit_target(&server);
            assert_eq!(split_command(&line).unwrap(), words, "{line}");
            // Saved as shown, with another name: the same command, the stored variable, the switch.
            let next = custom_edited(&server, "Renamed", &line, "", seal).unwrap();
            assert_eq!((next.id.as_str(), next.name.as_str(), next.on), ("mine", "Renamed", false));
            assert_eq!(next.scope, server.scope, "who gets it is not the dialog's");
            let (Run::Program { command, args, secrets, .. }, Run::Program { args: had, .. }) =
                (&next.run, &server.run)
            else {
                panic!()
            };
            assert_eq!((command.as_str(), args), (words[0], had));
            assert_eq!(secrets, &[("API_KEY".to_owned(), "sealed:k".to_owned())]);
            assert_eq!(stored_variables(&next), ["API_KEY"]);
        }
        // Another name for a list's server leaves it the list's, which goes on updating it.
        let server = program("mine");
        let next = custom_edited(&server, "Other", &edit_target(&server), "", seal).unwrap();
        assert_eq!((&next.run, next.catalog.as_deref()), (&server.run, Some("mine")));
        // Variables entered replace the stored ones; an address has none.
        let next = custom_edited(&server, "Mine", "uvx other", "TOKEN=t", seal).unwrap();
        let Run::Program { env, secrets, .. } = &next.run else { panic!() };
        assert!(env.is_empty());
        assert_eq!(secrets, &[("TOKEN".to_owned(), "sealed:t".to_owned())]);
        assert_eq!(next.catalog, None, "edited by hand, it is no longer the catalog's");
        let moved =
            custom_edited(&server, "Mine", "https://mcp.example.com/mcp", "", seal).unwrap();
        assert_eq!(moved.run, at("mine", "https://mcp.example.com/mcp").run);
        assert_eq!(edit_target(&moved), "https://mcp.example.com/mcp");
        assert!(custom_edited(&server, "", "uvx other", "", seal).is_err());
    }

    /// An address typed without its scheme is no program: it is held back with what it lacks, and a
    /// command that has a dot or a slash in it is not.
    #[test]
    fn an_address_without_its_scheme_is_held_back() {
        for (typed, address) in [
            ("docs.example.com/mcp", "https://docs.example.com/mcp"),
            (" mcp.example.com ", "https://mcp.example.com"),
            ("mcp.example.com:8443/a?b=c", "https://mcp.example.com:8443/a?b=c"),
            ("localhost:3000/mcp", "http://localhost:3000/mcp"),
            ("127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("192.168.1.5/mcp", "https://192.168.1.5/mcp"),
        ] {
            assert_eq!(meant_address(typed).as_deref(), Some(address), "{typed}");
            let refused = custom("Docs", typed, "").unwrap_err();
            assert_eq!(refused.at, Field::Target);
            assert!(refused.why.starts_with("Is this an address? Put http"), "{}", refused.why);
            assert!(custom("Docs", address, "").is_ok());
        }
        for command in [
            "npx",
            "server.exe",
            "run.py",
            "./tools/server",
            "tools/server",
            r"C:\tools\server.exe",
            "/usr/bin/x.y",
            "@scope/server",
            "docs.example.com/mcp --stdio",
            "\"my.tools/server\"",
            "localhost",
            "https://docs.example.com/mcp",
        ] {
            assert_eq!(meant_address(command), None, "{command}");
            assert!(custom("Docs", command, "").is_ok(), "{command}");
        }
    }

    /// What a dialog cannot take names its field, so that it is said there.
    #[test]
    fn a_refusal_names_its_field() {
        let at = |name: &str, target: &str, lines: &str| {
            let refused = custom(name, target, lines).unwrap_err();
            (refused.at, refused.why)
        };
        assert_eq!(at(" ", "npx x", ""), (Field::Name, "Enter a name".into()));
        assert_eq!(at(&"n".repeat(41), "npx x", ""), (Field::Name, "At most 40 characters".into()));
        assert_eq!(at("Mine", " ", ""), (Field::Target, NO_TARGET.into()));
        assert_eq!(at("Mine", "\"npx x", "").0, Field::Target);
        assert_eq!(at("Mine", "npx x", "no value").0, Field::Lines);
        assert_eq!(at("Mine", "https://mcp.example.com/mcp", "no value").0, Field::Lines);
        // Where the program it needs is to be had.
        for runner in RUNNERS {
            assert!(site_of(needs(runner).unwrap()).unwrap().starts_with("https://"), "{runner}");
        }
    }

    #[test]
    fn a_search_finds_an_entry_by_any_of_its_words() {
        let entry = entry(&ok_entry()).unwrap();
        for query in ["", "notes", "NOTES docs", "reads", "  "] {
            assert!(entry.matches(query), "{query:?}");
        }
        assert!(!entry.matches("notes postgres"));
    }
}
