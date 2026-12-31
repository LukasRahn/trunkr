//! The accounts of the agents that can have several: Claude Code, Codex and OpenCode. A pane runs
//! on one of them by its environment alone ([`account_env`]); no account ("System") changes
//! nothing. A Claude login runs in a config folder of its own (`CLAUDE_CONFIG_DIR`), an API-key
//! account by `ANTHROPIC_API_KEY`, a Codex account in a `CODEX_HOME` of its own
//! ([`crate::codex`]), an OpenCode account in a data folder of its own ([`crate::opencode`]).
//!
//! The statuses read files Trunkr does not own, every field shape-checked: an unexpected shape
//! reads as unknown. No token leaves this module.

use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use trunkr_config::format::parse;
use trunkr_config::paths::{create_private_dir, is_safe_id};
use trunkr_core::names;
use trunkr_core::shell::scrub_claude_dir;

use crate::failover::Candidate;
use crate::plugins_copy::same_path;
use crate::{clamp_pct, codex, hooks, opencode};

/// The variable that names Claude Code's folder.
const CLAUDE_VAR: &str = "CLAUDE_CONFIG_DIR";

/// A key and two tokens of the user's own environment: Claude Code takes each before a login.
const KEY_VAR: &str = "ANTHROPIC_API_KEY";
const TOKEN_VAR: &str = "ANTHROPIC_AUTH_TOKEN";
const LOGIN_TOKEN_VAR: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// Variables of a pane, over the app's own: `Some` sets one, `None` removes it.
pub type Vars = Vec<(String, Option<String>)>;

/// The folder below the app's home that holds the accounts' folders of `agent`; `None` for an
/// agent without accounts.
pub(crate) fn accounts_folder(agent: &str) -> Option<&'static str> {
    match agent {
        "claude" => Some("claude-profiles"),
        "codex" => Some("codex-accounts"),
        "opencode" => Some("opencode-accounts"),
        _ => None,
    }
}

/// The folder of `agent`'s account `id`; `None` for an id that would leave the accounts' folder.
pub fn account_dir(trunkr_home: &Path, agent: &str, id: &str) -> Option<PathBuf> {
    let folder = accounts_folder(agent)?;
    is_safe_id(id).then(|| trunkr_home.join(folder).join(id))
}

/// A Claude login account's own folder, `<home>/claude-profiles/<id>`; `None` for an id
/// that would leave it.
pub fn profile_dir(trunkr_home: &Path, id: &str) -> Option<PathBuf> {
    account_dir(trunkr_home, "claude", id)
}

/// What of `.claude.json` is a login: who it is, and the key Claude Code made for it.
const LOGIN_KEYS: [&str; 2] = ["oauthAccount", "primaryApiKey"];

/// Deletes the login that lies in the folder of `agent`'s account `id`, with those of its MCP
/// servers. Its chats and settings stay, and so does everything of the agent's own login
/// (`system`), wherever a link in that folder leads. `Err`: something of it is still there.
///
/// On macOS Claude Code keeps an account's login in the Keychain, which this does not touch.
pub fn forget_login(
    trunkr_home: &Path,
    agent: &str,
    id: &str,
    system: &SystemHomes,
) -> io::Result<()> {
    let Some(dir) = account_dir(trunkr_home, agent, id) else { return Ok(()) };
    let (dir, own, files) = match agent {
        "claude" => (dir, &system.claude, [".credentials.json"].as_slice()),
        "codex" => (dir, &system.codex, [codex::AUTH_FILE, ".credentials.json"].as_slice()),
        "opencode" => {
            let files = [opencode::AUTH_FILE, "mcp-auth.json"].as_slice();
            (dir.join(opencode::DATA_FOLDER), &system.opencode, files)
        }
        _ => return Ok(()),
    };
    if !dir.is_dir() || same_path(&dir, own) {
        return Ok(());
    }
    let mut files: Vec<PathBuf> = files.iter().map(|name| dir.join(name)).collect();
    if agent == "claude" {
        // The copies Claude Code keeps of the file below.
        for folder in [dir.clone(), dir.join("backups")] {
            let found = fs::read_dir(folder).into_iter().flatten().flatten();
            let copy = |name: &std::ffi::OsStr| {
                name.to_str().is_some_and(|name| name.starts_with(".claude.json.backup"))
            };
            files.extend(found.filter(|file| copy(&file.file_name())).map(|file| file.path()));
        }
    }
    let mut done = Ok(());
    for file in files {
        // A link goes, not what it leads to.
        let gone = fs::remove_file(file).or_else(|e| match e.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        });
        done = done.and(gone);
    }
    let config = dir.join(".claude.json");
    if agent != "claude" || !config.exists() || same_path(&config, &system.claude_config) {
        return done;
    }
    let known = read_json(&config).ok_or_else(|| io::Error::other(".claude.json does not read"))?;
    if LOGIN_KEYS.iter().any(|key| known.get(key).is_some()) {
        let file = fs::canonicalize(&config)?;
        let forget = |config: &mut Map<String, Value>| config.retain(|key, _| !is_login(key));
        done = done.and(crate::carry::change_config(&file, forget));
    }
    done
}

fn is_login(key: &str) -> bool {
    LOGIN_KEYS.contains(&key)
}

/// The agent an account is for, by its catalog id: an entry of `claudeAccounts` names none.
pub fn agent_of(account: &Value) -> &str {
    account.get("agent").and_then(Value::as_str).unwrap_or("claude")
}

/// The accounts of `agent` in the config, in the user's order: Claude Code's are its
/// `claudeAccounts`, which sync, the others' its `agentAccounts`, logins of this device.
pub fn accounts_of(config: &Map<String, Value>, agent: &str) -> Vec<Value> {
    let list = config.get(list_of(agent)).and_then(Value::as_array);
    list.into_iter().flatten().filter(|account| agent_of(account) == agent).cloned().collect()
}

/// The config's list that holds `agent`'s accounts.
pub fn list_of(agent: &str) -> &'static str {
    if agent == "claude" { "claudeAccounts" } else { "agentAccounts" }
}

/// The account a new pane of `agent` gets; `None` is System.
pub fn default_of(config: &Map<String, Value>, agent: &str) -> Option<String> {
    let settings = config.get("settings")?;
    let id = match agent {
        "claude" => settings.get("defaultClaudeAccountId"),
        _ => settings.get("defaultAccounts").and_then(|ids| ids.get(agent)),
    };
    id.and_then(Value::as_str).filter(|id| !id.is_empty()).map(Into::into)
}

/// The setting: the agents whose new panes take the account with the most room, on this device.
pub const AUTO: &str = "autoAccount";

/// Whether a new pane of `agent` takes the account with the most room; [`default_of`] is only for
/// as long as nobody knows which that is.
pub fn picks_itself(config: &Map<String, Value>, agent: &str) -> bool {
    config.get("settings").and_then(|s| s.get(AUTO)).is_some_and(|auto| auto[agent] == true)
}

/// What names an account across the agents: its id, or `<agent>:system` for the agent's own login
/// on this device.
pub fn account_key(agent: &str, id: Option<&str>) -> String {
    id.map_or_else(|| format!("{agent}:system"), str::to_owned)
}

/// Whether a pane of `agent` may go on on this account (`None`: System) when its own is full:
/// `settings.failoverAccounts`, unset on for a login and off for an API key, which costs money
/// for every token.
pub fn used_when_full(config: &Map<String, Value>, agent: &str, account: Option<&Value>) -> bool {
    let id = account.and_then(|a| a.get("id")).and_then(Value::as_str);
    let set = config.get("settings").and_then(|s| s.get("failoverAccounts"));
    let set = set.and_then(|on| on.get(account_key(agent, id))).and_then(Value::as_bool);
    let api_key = account.and_then(|a| a.get("kind")).is_some_and(|kind| kind == "api-key");
    set.unwrap_or(!api_key)
}

/// Where the agents keep System's logins, settings and conversations on this device, read once
/// from the app's environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemHomes {
    /// Claude Code's folder, and its `.claude.json`, which is beside it unless the user names the
    /// folder in `CLAUDE_CONFIG_DIR`.
    pub claude: PathBuf,
    pub claude_config: PathBuf,
    /// Codex's folder (`CODEX_HOME`, else `~/.codex`).
    pub codex: PathBuf,
    /// OpenCode's data folder and its database.
    pub opencode: PathBuf,
    pub opencode_db: PathBuf,
    /// OpenCode's folder with the user's own settings.
    pub opencode_config: PathBuf,
    /// Gemini CLI's folder: `.gemini` in the home, or in the folder `GEMINI_CLI_HOME` names.
    pub gemini: PathBuf,
    /// `XDG_DATA_HOME` as a pane on System has it; `None`: not set.
    pub data_home: Option<String>,
    /// The app was started in a pane on an account, whose variables it inherited: what takes them
    /// out again for a pane that is not on one.
    pub scrub: Vars,
}

impl SystemHomes {
    /// `home` is the user's home folder, `trunkr_homes` every folder of the app's in it, `var` the
    /// app's environment.
    pub fn of(
        home: &Path,
        trunkr_homes: &[PathBuf],
        var: impl Fn(&str) -> Option<String>,
    ) -> SystemHomes {
        let set = |key: &str| var(key).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let absolute = |dir: &str| std::path::absolute(dir).unwrap_or_else(|_| dir.into());
        let an_accounts = |dir: &str, agent: &str| {
            let root = accounts_folder(agent).unwrap_or_default();
            let dir = absolute(dir);
            trunkr_homes.iter().any(|home| scrub_claude_dir(dir.to_str(), &home.join(root)))
        };
        let mut scrub = Vars::new();
        let mut users = |key: &str, agent: &str| {
            let dir = set(key)?;
            if an_accounts(&dir, agent) {
                scrub.push((key.to_owned(), None));
                return None;
            }
            Some(absolute(&dir))
        };
        let claude = users(CLAUDE_VAR, "claude");
        let codex = users(codex::HOME_VAR, "codex");
        let mut data_home = set(opencode::DATA_HOME_VAR);
        let inherited = data_home.as_deref().is_some_and(|dir| an_accounts(dir, "opencode"));
        if inherited {
            data_home = set(names::XDG_DATA_HOME_VAR);
            scrub.push((opencode::DATA_HOME_VAR.to_owned(), data_home.clone()));
            scrub.push((names::XDG_DATA_HOME_VAR.to_owned(), None));
        }
        let data = data_home.as_deref().map_or_else(|| home.join(".local").join("share"), absolute);
        let data = data.join(opencode::DATA_FOLDER);
        // An account's pane names System's database, so an inherited one is right as it is; but a
        // pane on System has none unless the user set it.
        let db = opencode::system_db(&data, set(opencode::DB_VAR).as_deref());
        if inherited && db == opencode::system_db(&data, None) {
            scrub.push((opencode::DB_VAR.to_owned(), None));
        }
        let config =
            set("XDG_CONFIG_HOME").as_deref().map_or_else(|| home.join(".config"), absolute);
        let gemini = set("GEMINI_CLI_HOME").as_deref().map_or_else(|| home.to_path_buf(), absolute);
        SystemHomes {
            claude_config: claude.as_deref().unwrap_or(home).join(".claude.json"),
            claude: claude.unwrap_or_else(|| home.join(".claude")),
            codex: codex.unwrap_or_else(|| home.join(".codex")),
            opencode: data,
            opencode_db: db,
            opencode_config: config.join(opencode::DATA_FOLDER),
            gemini: gemini.join(".gemini"),
            data_home,
            scrub,
        }
    }
}

/// The variables a pane's shell gets for `account` (an entry of `claudeAccounts` or
/// `agentAccounts`), its own agent's alone; none for System. `decrypt` opens a stored key
/// (`trunkr_secrets::decode_stored_key`, which refuses a legacy `plain:` one). An error when the
/// account cannot run as itself: a bad id, a key that is not here (a sync brings the account
/// without one its device could not read) or does not open. The pane then says so instead of
/// quietly running under another account.
pub fn account_env(
    account: Option<&Value>,
    trunkr_home: &Path,
    system: &SystemHomes,
    decrypt: impl Fn(&str) -> Option<String>,
) -> Result<Vars, String> {
    let Some(account) = account else { return Ok(Vars::new()) };
    let agent = agent_of(account);
    let id = account.get("id").and_then(Value::as_str).unwrap_or_default();
    let dir = || account_dir(trunkr_home, agent, id).ok_or("Invalid account id");
    let path = |path: &Path| Some(path.to_string_lossy().into_owned());
    match (agent, account.get("kind").and_then(Value::as_str)) {
        ("claude", Some("login")) => Ok(vec![
            (CLAUDE_VAR.into(), path(&dir()?)),
            (KEY_VAR.into(), None),
            (TOKEN_VAR.into(), None),
            (LOGIN_TOKEN_VAR.into(), None),
        ]),
        ("claude", Some("api-key")) => {
            let enc = sealed_key(account)
                .ok_or("Its API key is not on this device. Remove the account and add it again")?;
            let key = decrypt(enc)
                .ok_or("Its API key cannot be read. Remove the account and add it again")?;
            // The one token that Claude Code takes before a key.
            Ok(vec![(KEY_VAR.into(), Some(key)), (TOKEN_VAR.into(), None)])
        }
        ("codex", _) => Ok(vec![(codex::HOME_VAR.into(), path(&dir()?))]),
        ("opencode", _) => Ok(vec![
            (opencode::DATA_HOME_VAR.into(), path(&dir()?)),
            (opencode::DB_VAR.into(), path(&system.opencode_db)),
            (names::XDG_DATA_HOME_VAR.into(), Some(system.data_home.clone().unwrap_or_default())),
            (opencode::AUTH_VAR.into(), None),
        ]),
        _ => Ok(Vars::new()),
    }
}

/// The stored key of an API-key account; `None` for one that came without it.
fn sealed_key(account: &Value) -> Option<&str> {
    account.get("apiKeyEnc").and_then(Value::as_str).filter(|key| !key.is_empty())
}

/// What has to be on the disk before a pane starts on an account: [`Prepare::run`] on the thread
/// that starts its shell, never the UI's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prepare {
    Codex { system: PathBuf, account: PathBuf },
    OpenCode { db: PathBuf, account: PathBuf },
}

impl Prepare {
    /// `None` for System, and for a Claude account, which needs nothing.
    pub fn of(
        account: Option<&Value>,
        trunkr_home: &Path,
        system: &SystemHomes,
    ) -> Option<Prepare> {
        let account = account?;
        let agent = agent_of(account);
        let dir = account_dir(trunkr_home, agent, account.get("id")?.as_str()?)?;
        match agent {
            "codex" => Some(Prepare::Codex { system: system.codex.clone(), account: dir }),
            "opencode" => Some(Prepare::OpenCode { db: system.opencode_db.clone(), account: dir }),
            _ => None,
        }
    }

    /// An error says why the account cannot run as itself, as [`account_env`]'s does.
    pub fn run(&self) -> Result<(), String> {
        match self {
            Prepare::Codex { system, account } => codex::prepare_home(system, account),
            Prepare::OpenCode { db, account } => {
                create_private_dir(account)
                    .map_err(|e| format!("Could not create the account's folder: {e}"))?;
                opencode::prepare_db(db)
            }
        }
    }
}

/// What Claude Code reads in a folder's `.claude` as that folder's project settings and local
/// project settings.
const PROJECT_SETTINGS: [&str; 2] = ["settings.json", "settings.local.json"];

/// Whether `~/.claude` holds settings that Claude Code, started in the home folder, reads as that
/// folder's project settings (#298). Project settings beat user settings, and a login account's
/// own `settings.json` is its user settings (`CLAUDE_CONFIG_DIR`): their `tui`, `model`, … win
/// over the account's, and their permissions and hooks join it. Touches the disk.
pub fn home_has_project_settings(home: &Path) -> bool {
    let dir = home.join(".claude");
    PROJECT_SETTINGS.iter().any(|file| dir.join(file).is_file())
}

/// What keeps Claude Code in its fullscreen view, whose whole conversation follows the pane's width.
const FULLSCREEN_VAR: &str = "CLAUDE_CODE_NO_FLICKER";

/// The variable for a pane whose Claude Code reads its settings in `dir`; `None` where the user chose
/// for themselves, in those settings (`tui`) or in the environment (`var`), or the settings do not
/// read. Without it Claude Code leaves that view by itself after a start that was cut short, as a
/// restart of the app cuts it: from then on each line stays broken at the width it was printed at,
/// also once the pane is wider. Touches the disk.
pub fn fullscreen_env(
    dir: &Path,
    var: impl Fn(&str) -> Option<String>,
) -> Option<(String, Option<String>)> {
    const CHOSEN: [&str; 2] = [FULLSCREEN_VAR, "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN"];
    if CHOSEN.iter().any(|key| var(key).is_some()) {
        return None;
    }
    let settings = match std::fs::read(dir.join(PROJECT_SETTINGS[0])) {
        Ok(text) => serde_json::from_slice::<Value>(&text).ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(_) => return None,
    };
    if CHOSEN.iter().any(|key| settings["env"].get(key).is_some()) {
        return None;
    }
    let fullscreen = settings.get("tui").is_none_or(|tui| tui == "fullscreen");
    fullscreen.then(|| (FULLSCREEN_VAR.to_owned(), Some("1".to_owned())))
}

/// Whether a pane under `account` in `folder` runs into that: a login account in the home folder.
/// System and an API-key account read `~/.claude` as their user settings anyway. No disk access
/// (it runs at every paint of the pane header): `folder` is `home` as written, a separator at the
/// end aside, and on Windows without case and with `/` for `\`.
pub fn home_settings_win(
    account: Option<&Value>,
    folder: &Path,
    home: &Path,
    windows: bool,
) -> bool {
    let login = account.and_then(|a| a.get("kind")).and_then(Value::as_str) == Some("login");
    let text = |p: &Path| {
        let s = p.to_string_lossy();
        let s = if windows { s.replace('/', "\\").to_lowercase() } else { s.into_owned() };
        let sep = if windows { '\\' } else { '/' };
        let trimmed = s.trim_end_matches(sep);
        // The root keeps its separator: `/` and `C:\` are folders, `` and `C:` are not.
        if trimmed.is_empty() || trimmed.ends_with(':') { s } else { trimmed.to_owned() }
    };
    login && !home.as_os_str().is_empty() && text(folder) == text(home)
}

/// The settings key naming instruction files Claude Code does not load.
const EXCLUDES: &str = "claudeMdExcludes";

/// What Claude Code's walk up from the working folder loads from a `.claude`. `AGENTS.md` stands in
/// for a `CLAUDE.md` that is missing or excluded, so it has to go with it.
const HOME_INSTRUCTIONS: [&str; 3] = ["CLAUDE.md", "AGENTS.md", "rules/**"];

/// What reads as syntax to Claude Code's matcher (picomatch).
const GLOB_SYNTAX: &str = "()[{}+?*|";

/// What keeps `~/.claude`'s instructions out of a login account (#369). The account's folder stands
/// in for `~/.claude`, but the walk still passes the home folder and takes that `.claude` for a
/// project's, in every pane under the home folder. `scripts/claude-profile-probe.mjs` measures it
/// on the real thing.
pub fn home_excludes(home: &Path, windows: bool) -> [String; 3] {
    let text = home.to_string_lossy();
    let text = if windows { text.replace('\\', "/") } else { text.into_owned() };
    let home = glob_literal(text.trim_end_matches('/'), windows);
    HOME_INSTRUCTIONS.map(|file| format!("{home}/.claude/{file}"))
}

/// `text` as a pattern that matches only itself. Claude Code turns a pattern's every `\` into `/`
/// before matching, so only a class can escape. Its matcher minds case, and on Windows a working
/// folder typed by hand need not spell the home folder as `home` does.
// shortcut: only ASCII letters take both cases, since a class of other letters can match nothing
// (titlecase, past the BMP). `MÜLLER` typed for `Müller` still loads them; upgrade if one is hit.
fn glob_literal(text: &str, windows: bool) -> String {
    let literal = |c: char| {
        if GLOB_SYNTAX.contains(c) {
            format!("[{c}]")
        } else if windows && c.is_ascii_alphabetic() {
            format!("[{}{}]", c.to_ascii_uppercase(), c.to_ascii_lowercase())
        } else {
            c.to_string()
        }
    };
    text.chars().map(literal).collect()
}

/// `settings` with `ours` in its excludes, after what the user keeps there. A value that is no
/// list is not understood, so it stays.
fn with_excludes(settings: &Map<String, Value>, ours: &[String]) -> Map<String, Value> {
    let mut next = settings.clone();
    let mut list = match settings.get(EXCLUDES) {
        None => Vec::new(),
        Some(Value::Array(list)) => list.clone(),
        Some(_) => return next,
    };
    for pattern in ours {
        if !list.iter().any(|entry| entry.as_str() == Some(pattern)) {
            list.push(pattern.as_str().into());
        }
    }
    next.insert(EXCLUDES.into(), Value::Array(list));
    next
}

/// [`home_excludes`] in the account folder `profile`'s `settings.json`. Nothing is written when
/// they are there, and a file that is not understood stays as it is (an error). A file the account
/// shares with Claude Code's own folder `main` stays too: excludes reach user settings as well, so
/// there they would take these instructions from the panes that want them.
pub fn exclude_home_instructions(profile: &Path, main: &Path, home: &Path) -> io::Result<()> {
    let file = "settings.json";
    if same_path(profile, main) || same_path(&profile.join(file), &main.join(file)) {
        return Ok(());
    }
    let ours = home_excludes(home, cfg!(windows));
    hooks::update(profile, |settings| with_excludes(settings, &ours))
}

/// One plan limit as the usage endpoint reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    /// The endpoint's own key: `five_hour`, `seven_day`, `seven_day_opus`, …
    pub key: String,
    /// Used, in percent, 0–100.
    pub pct: u8,
    /// When the window resets (the endpoint's ISO text), if it named one.
    pub resets_at: Option<String>,
}

/// Limit resets the account can use (#679), one grant of them as the usage endpoint reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reset {
    /// How many are left, at least 1.
    pub left: u32,
    /// When they end (the endpoint's ISO text), if it named a time.
    pub ends_at: Option<String>,
}

/// The last reading the Pulse hook took for an account.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// When it was taken (ms). Whether that is fresh is the card's question.
    pub at: f64,
    pub limits: Vec<Limit>,
    /// Empty without any, and from a hook older than #679.
    pub resets: Vec<Reset>,
}

/// What an account's row shows; `key` names the account ([`account_key`]).
#[derive(Clone, Debug, PartialEq)]
pub enum AccountStatus {
    Login {
        key: String,
        signed_in: bool,
        email: Option<String>,
        /// The plan's name: `Pro`, `Max`, ….
        plan: Option<String>,
        usage: Option<Usage>,
    },
    /// Billed per token, off any plan: no sign-in, no plan, no plan usage. `here`: this device has
    /// its key.
    ApiKey { key: String, here: bool },
}

impl AccountStatus {
    pub fn key(&self) -> &str {
        let (AccountStatus::Login { key, .. } | AccountStatus::ApiKey { key, .. }) = self;
        key
    }

    /// Waits for a sign-in.
    pub fn signed_out(&self) -> bool {
        matches!(self, AccountStatus::Login { signed_in: false, .. })
    }
}

/// `pro` → `Pro`; anything but a short plain word is no plan.
fn plan_name(v: &Value) -> Option<String> {
    let t = v.as_str()?.trim();
    let word = t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !(1..=20).contains(&t.len()) || !word {
        return None;
    }
    Some(t[..1].to_uppercase() + &t[1..].to_lowercase())
}

/// The two facts the rows need from `.credentials.json`, and nothing else: whether a claude.ai
/// login is stored, and its plan. No token ever leaves this function.
pub fn credentials_summary(parsed: &Value) -> (bool, Option<String>) {
    match parsed.get("claudeAiOauth").filter(|o| o.is_object()) {
        Some(oauth) => (true, plan_name(&oauth["subscriptionType"])),
        None => (false, None),
    }
}

/// `oauthAccount.emailAddress` from Claude Code's `.claude.json`.
pub fn email_from(account_config: &Value) -> Option<String> {
    let email = account_config.get("oauthAccount")?.get("emailAddress")?.as_str()?.trim();
    (!email.is_empty()).then(|| email.to_string())
}

/// The bounds the hook writes within, checked again: the cache is a plain file anything can write.
pub(crate) const LIMIT_MAX: usize = 12;
pub(crate) const RESET_MAX: usize = 64;
pub(crate) const GRANT_MAX: usize = 8;

/// Where the hook keeps the last reading, in its folder.
pub(crate) const USAGE_CACHE: &str = "usage-cache.json";

pub(crate) fn is_limit_key(key: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    (1..=40).contains(&key.len()) && key.bytes().all(plain)
}

fn limit_from(e: &Value) -> Option<Limit> {
    let key = e.get("k")?.as_str().filter(|key| is_limit_key(key))?;
    let pct = clamp_pct(e.get("u")?)?;
    let reset = e.get("r").and_then(Value::as_str);
    let resets_at = reset.filter(|r| r.encode_utf16().count() <= RESET_MAX).map(str::to_string);
    Some(Limit { key: key.into(), pct, resets_at })
}

fn reset_from(e: &Value) -> Option<Reset> {
    let left = e.get("n")?.as_u64().filter(|n| (1..=1000).contains(n))?;
    let end = e.get("e").and_then(Value::as_str);
    let ends_at = end.filter(|r| r.encode_utf16().count() <= RESET_MAX).map(str::to_string);
    Some(Reset { left: left as u32, ends_at })
}

/// The hook's `usage-cache.json`. `lim` (every limit with its reset, #1204) wins; a cache from an
/// older hook has only `s5`/`wk` and still yields those two. No time or not one limit is no
/// reading, never a row of zeros.
pub fn parse_usage_cache(parsed: &Value) -> Option<Usage> {
    let at = parsed.get("at")?.as_f64().filter(|&a| a > 0.0)?;
    let limits: Vec<Limit> = match parsed.get("lim").and_then(Value::as_array) {
        Some(list) => list.iter().filter_map(limit_from).take(LIMIT_MAX).collect(),
        None => [("five_hour", "s5"), ("seven_day", "wk")]
            .into_iter()
            .filter_map(|(key, field)| {
                Some(Limit { key: key.into(), pct: clamp_pct(&parsed[field])?, resets_at: None })
            })
            .collect(),
    };
    let resets = parsed
        .get("rs")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |list| list.iter().filter_map(reset_from).take(GRANT_MAX).collect());
    (!limits.is_empty()).then_some(Usage { at, limits, resets })
}

/// A JSON file, or `None` when it is missing or does not parse.
pub(crate) fn read_json(path: &Path) -> Option<Value> {
    parse(&fs::read_to_string(path).ok()?).ok()
}

/// A login's file is a few KB; the ones here are read again and again.
const AUTH_MAX: u64 = 1024 * 1024;

/// The login file `path`; null when there is none that reads.
fn read_auth(path: &Path) -> Value {
    let small = fs::metadata(path).is_ok_and(|meta| meta.len() <= AUTH_MAX);
    small.then(|| read_json(path)).flatten().unwrap_or(Value::Null)
}

/// The last reading of the account in `profile`: the hook keeps it in its folder there, and so does
/// the former app's hook, in its own; the newer of the two.
pub(crate) fn last_usage(profile: &Path) -> Option<Usage> {
    [names::PULSE_DIR, names::OLD_PULSE_DIR]
        .into_iter()
        .filter_map(|dir| read_json(&profile.join(dir).join(USAGE_CACHE)))
        .filter_map(|cache| parse_usage_cache(&cache))
        .max_by(|a, b| a.at.total_cmp(&b.at))
}

/// A Claude login in `folder`, whose `.claude.json` is `config`: from it, `.credentials.json` and
/// the hook's usage cache. Signed in means an email is recorded (on macOS the login itself is in
/// the keychain) or a login is stored (the minutes after a login, before the email).
fn claude_status(key: String, folder: &Path, config: &Path) -> AccountStatus {
    let email = read_json(config).as_ref().and_then(email_from);
    let (oauth, plan) = credentials_summary(&read_auth(&folder.join(".credentials.json")));
    let signed_in = email.is_some() || oauth;
    AccountStatus::Login { key, signed_in, email, plan, usage: last_usage(folder) }
}

/// A login of Codex or OpenCode, whose file says only whether there is one.
fn login_status(key: String, signed_in: bool) -> AccountStatus {
    AccountStatus::Login { key, signed_in, email: None, plan: None, usage: None }
}

/// The status of `agent`'s System login and then of each of its `accounts`, in their order. An
/// account whose id is no account id gets none; the others still do. Reads the disk.
pub fn account_statuses(
    agent: &str,
    accounts: &[Value],
    trunkr_home: &Path,
    system: &SystemHomes,
) -> Vec<AccountStatus> {
    let codex = |dir: &Path| codex::signed_in(&read_auth(&dir.join(codex::AUTH_FILE)));
    let opencode = |dir: &Path| opencode::signed_in(&read_auth(&dir.join(opencode::AUTH_FILE)));
    let key = account_key(agent, None);
    let own = match agent {
        "claude" => Some(claude_status(key, &system.claude, &system.claude_config)),
        "codex" => Some(login_status(key, codex(&system.codex))),
        "opencode" => Some(login_status(key, opencode(&system.opencode))),
        _ => None,
    };
    let status = |account: &Value| {
        let id = account.get("id").and_then(Value::as_str)?;
        let key = account_key(agent, Some(id));
        let dir = || account_dir(trunkr_home, agent, id);
        match (agent, account.get("kind").and_then(Value::as_str)?) {
            ("claude", "api-key") => {
                Some(AccountStatus::ApiKey { key, here: sealed_key(account).is_some() })
            }
            ("claude", "login") => {
                let dir = dir()?;
                Some(claude_status(key, &dir, &dir.join(".claude.json")))
            }
            ("codex", _) => Some(login_status(key, codex(&dir()?))),
            ("opencode", _) => {
                Some(login_status(key, opencode(&dir()?.join(opencode::DATA_FOLDER))))
            }
            _ => None,
        }
    };
    own.into_iter().chain(accounts.iter().filter_map(status)).collect()
}

/// What is known of `agent`'s accounts when one of them is full: System's and then each of the
/// `config`'s, in their order. `provider`: who refused, for an agent that has logins with several.
/// Codex's readings are not among them: it is asked ([`codex::plan`]). Reads the disk.
pub fn candidates(
    config: &Map<String, Value>,
    agent: &str,
    provider: Option<&str>,
    trunkr_home: &Path,
    system: &SystemHomes,
) -> Vec<Candidate> {
    let accounts = accounts_of(config, agent);
    let text = |account: &Value, key: &str| account.get(key)?.as_str().map(str::to_owned);
    let candidate = |status: AccountStatus| {
        let key = status.key().to_owned();
        let account = accounts.iter().find(|account| text(account, "id").as_ref() == Some(&key));
        let login = login_of(agent, account, trunkr_home, system).unwrap_or(Value::Null);
        let (signed_in, billed, usage) = match status {
            AccountStatus::Login { signed_in, usage, .. } => (signed_in, false, usage),
            AccountStatus::ApiKey { here, .. } => (here, true, None),
        };
        Candidate {
            key,
            signed_in,
            allowed: used_when_full(config, agent, account),
            identity: identity(agent, &login),
            has_provider: agent != "opencode" || provider.is_none_or(|by| login.get(by).is_some()),
            billed,
            usage,
        }
    };
    account_statuses(agent, &accounts, trunkr_home, system).into_iter().map(candidate).collect()
}

/// The file that says whose login `account` of `agent` (`None`: System) is; none for an API key.
fn login_of(
    agent: &str,
    account: Option<&Value>,
    trunkr_home: &Path,
    system: &SystemHomes,
) -> Option<Value> {
    let own = account.map(|account| {
        let login = account.get("kind")? == "login";
        account_dir(trunkr_home, agent, account.get("id")?.as_str()?).filter(|_| login)
    });
    let place = |system: &Path, file: &str| match &own {
        Some(folder) => folder.as_ref().map(|folder| folder.join(file)),
        None => Some(system.to_path_buf()),
    };
    match agent {
        "claude" => read_json(&place(&system.claude_config, ".claude.json")?),
        "codex" => Some(read_auth(&place(&system.codex.join(codex::AUTH_FILE), codex::AUTH_FILE)?)),
        "opencode" => {
            let file = Path::new(opencode::DATA_FOLDER).join(opencode::AUTH_FILE);
            let own = system.opencode.join(opencode::AUTH_FILE);
            Some(read_auth(&place(&own, file.to_str()?)?))
        }
        _ => None,
    }
}

/// Whose the `login` of `agent` is: the person, and the organisation it counts for, as each has a
/// limit of its own. `None` where it does not say. Only for telling the same one twice: it is never
/// kept, shown or logged.
fn identity(agent: &str, login: &Value) -> Option<String> {
    let text = |at: &str| login.pointer(at).and_then(Value::as_str).filter(|t| !t.is_empty());
    let (who, of) = match agent {
        "claude" => {
            let who = text("/oauthAccount/accountUuid").or(text("/oauthAccount/emailAddress"))?;
            (who.to_owned(), text("/oauthAccount/organizationUuid"))
        }
        // People of one organisation have the same account id.
        "codex" => (codex::person(login)?, text("/tokens/account_id")),
        _ => return None,
    };
    Some(format!("{who} {}", of.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decrypt(enc: &str) -> Option<String> {
        enc.strip_prefix("enc:").map(str::to_string)
    }

    fn env(account: &Value) -> Result<Vars, String> {
        let system = SystemHomes {
            opencode_db: "/data/opencode/opencode.db".into(),
            data_home: Some("/data".into()),
            ..SystemHomes::default()
        };
        account_env(Some(account), Path::new("h"), &system, decrypt)
    }

    fn vars(vars: &[(&str, Option<&str>)]) -> Vars {
        vars.iter().map(|(k, v)| ((*k).to_owned(), v.map(str::to_owned))).collect()
    }

    /// Claude Code stays in the view that follows the pane's width, unless the user chose another.
    #[test]
    fn claude_code_stays_fullscreen_unless_the_user_chose() {
        let dir = tempfile::tempdir().unwrap();
        let on = |set: &[&str]| {
            fullscreen_env(dir.path(), |key| set.contains(&key).then(|| "0".to_owned())).is_some()
        };
        assert!(on(&[]), "no settings yet");
        for (text, want) in [
            (r#"{"model": "x"}"#, true),
            (r#"{"tui": "fullscreen"}"#, true),
            (r#"{"tui": "default"}"#, false),
            (r#"{"env": {"CLAUDE_CODE_NO_FLICKER": "0"}}"#, false),
            (r#"{"env": {"OTHER": "1"}}"#, true),
            ("{ half", false),
        ] {
            fs::write(dir.path().join("settings.json"), text).unwrap();
            assert_eq!(on(&[]), want, "{text}");
        }
        fs::remove_file(dir.path().join("settings.json")).unwrap();
        assert!(!on(&["CLAUDE_CODE_NO_FLICKER"]));
        assert!(!on(&["CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN"]));
    }

    #[test]
    fn each_agents_account_sets_that_agents_variables_alone() {
        let dir = |folder: &str| Path::new("h").join(folder).join("a-1");
        let login = json!({"id": "a-1", "name": "Work", "kind": "login"});
        let claude = dir("claude-profiles");
        // A key or a token of the user's own environment would run before the account.
        assert_eq!(
            env(&login),
            Ok(vars(&[
                ("CLAUDE_CONFIG_DIR", claude.to_str()),
                ("ANTHROPIC_API_KEY", None),
                ("ANTHROPIC_AUTH_TOKEN", None),
                ("CLAUDE_CODE_OAUTH_TOKEN", None),
            ]))
        );
        let api = json!({"id": "b", "kind": "api-key", "apiKeyEnc": "enc:sk-1"});
        assert_eq!(
            env(&api),
            Ok(vars(&[("ANTHROPIC_API_KEY", Some("sk-1")), ("ANTHROPIC_AUTH_TOKEN", None)]))
        );
        let codex = dir("codex-accounts");
        assert_eq!(
            env(&json!({"id": "a-1", "agent": "codex", "kind": "login"})),
            Ok(vars(&[("CODEX_HOME", codex.to_str())]))
        );
        let opencode = dir("opencode-accounts");
        assert_eq!(
            env(&json!({"id": "a-1", "agent": "opencode", "kind": "login"})),
            Ok(vars(&[
                ("XDG_DATA_HOME", opencode.to_str()),
                ("OPENCODE_DB", Some("/data/opencode/opencode.db")),
                (names::XDG_DATA_HOME_VAR, Some("/data")),
                ("OPENCODE_AUTH_CONTENT", None),
            ]))
        );
        assert_eq!(env(&json!({"id": "a-1", "agent": "gemini", "kind": "login"})), Ok(vec![]));
        let system = SystemHomes::default();
        assert_eq!(account_env(None, Path::new("h"), &system, decrypt), Ok(vec![]));
    }

    #[test]
    fn an_account_that_cannot_run_as_itself_is_an_error() {
        for agent in ["claude", "codex", "opencode"] {
            let traversal = json!({"id": "../..", "agent": agent, "kind": "login"});
            assert!(env(&traversal).is_err(), "{agent}");
            assert_eq!(account_dir(Path::new("h"), agent, &"a".repeat(65)), None);
        }
        assert!(env(&json!({"id": "b", "kind": "api-key", "apiKeyEnc": "plain:sk"})).is_err());
        // As a sync brings it where its key could not be kept.
        for without in [
            json!({"id": "b", "kind": "api-key"}),
            json!({"id": "b", "kind": "api-key", "apiKeyEnc": ""}),
        ] {
            assert!(env(&without).unwrap_err().contains("not on this device"));
        }
        assert_eq!(profile_dir(Path::new("h"), "a.b"), None);
    }

    #[test]
    fn each_agent_has_its_own_accounts_and_its_own_default() {
        let config = json!({
            "claudeAccounts": [{"id": "w", "kind": "login"}],
            "agentAccounts": [
                {"id": "c", "agent": "codex", "kind": "login"},
                {"id": "o", "agent": "opencode", "kind": "login"},
                {"id": "stray", "kind": "login"}
            ],
            "settings": {"defaultClaudeAccountId": "w", "defaultAccounts": {"codex": "c", "x": 1}}
        });
        let config = config.as_object().unwrap();
        let of = |agent: &str| {
            let ids = accounts_of(config, agent);
            let ids: Vec<String> = ids.iter().map(|a| a["id"].as_str().unwrap().into()).collect();
            (ids.join(" "), default_of(config, agent))
        };
        assert_eq!(of("claude"), ("w".into(), Some("w".into())));
        assert_eq!(of("codex"), ("c".into(), Some("c".into())));
        assert_eq!(of("opencode"), ("o".into(), None));
        assert_eq!(account_key("codex", Some("c")), "c");
        assert_eq!(account_key("codex", None), "codex:system");
    }

    /// An API key costs money for every token, so it takes over only where the user says so.
    #[test]
    fn a_login_takes_over_unless_set_off_and_an_api_key_only_when_set_on() {
        let used = |set: Value| {
            let config = json!({"settings": {"failoverAccounts": set}});
            let config = config.as_object().unwrap();
            let login = json!({"id": "w", "kind": "login"});
            let key = json!({"id": "k", "kind": "api-key"});
            [None, Some(&login), Some(&key)].map(|a| used_when_full(config, "claude", a))
        };
        assert_eq!(used(Value::Null), [true, true, false]);
        assert_eq!(
            used(json!({"claude:system": false, "w": false, "k": true})),
            [false, false, true]
        );
        assert_eq!(used(json!({"codex:system": false, "w": "no"})), [true, true, false]);
    }

    /// The homes with `set` in the environment, below a home folder of a test's own.
    fn homes(home: &Path, set: &[(&str, &Path)]) -> SystemHomes {
        let var = |key: &str| {
            let (_, value) = set.iter().find(|(k, _)| *k == key)?;
            Some(value.to_string_lossy().into_owned())
        };
        SystemHomes::of(home, &[home.join(names::HOME_DIR)], var)
    }

    #[test]
    fn systems_folders_are_the_agents_own_or_the_ones_the_user_names() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let plain = homes(home, &[]);
        assert_eq!(plain.claude, home.join(".claude"));
        assert_eq!(plain.claude_config, home.join(".claude.json"));
        assert_eq!(plain.codex, home.join(".codex"));
        let data = home.join(".local").join("share").join("opencode");
        assert_eq!((&plain.opencode, &plain.opencode_db), (&data, &data.join("opencode.db")));
        assert_eq!(plain.opencode_config, home.join(".config").join("opencode"));
        assert_eq!(plain.gemini, home.join(".gemini"));
        assert_eq!((plain.data_home, plain.scrub), (None, vec![]));

        let own = home.join("own");
        let named = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "GEMINI_CLI_HOME",
        ];
        let named = homes(home, &named.map(|var| (var, own.as_path())));
        assert_eq!(named.opencode_config, own.join("opencode"));
        assert_eq!(named.gemini, own.join(".gemini"), "it names the folder that one is in");
        assert_eq!((&named.claude, &named.codex), (&own, &own));
        assert_eq!(named.claude_config, own.join(".claude.json"));
        assert_eq!(named.opencode, own.join("opencode"));
        assert_eq!(named.data_home.as_deref(), own.to_str());
        assert!(named.scrub.is_empty());
    }

    /// The app was started in a pane on an account: its panes on System are not on that one.
    #[test]
    fn an_inherited_account_is_taken_out_again() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let dir = |agent| account_dir(&home.join(names::HOME_DIR), agent, "a").unwrap();
        let (claude, codex) = (dir("claude"), dir("codex"));
        let inherited = homes(home, &[("CLAUDE_CONFIG_DIR", &claude), ("CODEX_HOME", &codex)]);
        assert_eq!(inherited.scrub, vars(&[("CLAUDE_CONFIG_DIR", None), ("CODEX_HOME", None)]));
        assert_eq!(inherited.claude, home.join(".claude"));
        assert_eq!(inherited.codex, home.join(".codex"));

        let (opencode, before) = (dir("opencode"), home.join("data"));
        let db = before.join("opencode").join("opencode.db");
        let account: [(&str, &Path); 3] = [
            ("XDG_DATA_HOME", &opencode),
            (names::XDG_DATA_HOME_VAR, &before),
            ("OPENCODE_DB", &db),
        ];
        let inherited = homes(home, &account);
        assert_eq!(
            (&inherited.opencode_db, inherited.data_home.as_deref()),
            (&db, before.to_str())
        );
        let gone = [
            ("XDG_DATA_HOME", before.to_str()),
            (names::XDG_DATA_HOME_VAR, None),
            ("OPENCODE_DB", None),
        ];
        assert_eq!(inherited.scrub, vars(&gone));
        // It was not set before; and a database the user names stays theirs.
        let own = home.join("own.db");
        let account: [(&str, &Path); 2] = [("XDG_DATA_HOME", &opencode), ("OPENCODE_DB", &own)];
        let inherited = homes(home, &account);
        assert_eq!(inherited.opencode, home.join(".local").join("share").join("opencode"));
        assert_eq!(inherited.opencode_db, own);
        assert_eq!(
            inherited.scrub,
            vars(&[("XDG_DATA_HOME", None), (names::XDG_DATA_HOME_VAR, None)])
        );
    }

    #[test]
    fn an_account_names_what_its_start_needs() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(names::HOME_DIR);
        let system = homes(root.path(), &[]);
        let of = |agent: &str| {
            let account = json!({"id": "a", "agent": agent, "kind": "login"});
            Prepare::of(Some(&account), &home, &system)
        };
        assert_eq!(of("claude"), None);
        assert_eq!(Prepare::of(None, &home, &system), None);
        assert_eq!(of("codex").unwrap().run(), Ok(()));
        assert!(home.join("codex-accounts").join("a").join("config.toml").is_file());
        assert_eq!(of("opencode").unwrap().run(), Ok(()));
        assert!(home.join("opencode-accounts").join("a").is_dir());
        assert!(system.opencode.is_dir());
        fs::write(system.opencode.join("opencode-local.db"), "").unwrap();
        assert!(of("opencode").unwrap().run().is_err());
    }

    #[test]
    fn only_a_login_account_in_the_home_folder_gets_the_home_settings() {
        let login = json!({"id": "a", "kind": "login"});
        let api = json!({"id": "b", "kind": "api-key"});
        let home = Path::new("/home/u");
        let win =
            |a: &Value, folder: &str| home_settings_win(Some(a), Path::new(folder), home, false);
        assert!(win(&login, "/home/u"));
        assert!(win(&login, "/home/u/"));
        assert!(!win(&login, "/home/u/src"));
        assert!(!win(&login, "/home"));
        assert!(!win(&login, "/home/U"));
        assert!(!win(&api, "/home/u"));
        assert!(!home_settings_win(None, home, home, false));
        assert!(!home_settings_win(Some(&login), Path::new(""), Path::new(""), false));
        // Windows: no case, either separator.
        let home = Path::new(r"C:\Users\Alex");
        let win = |folder: &str| home_settings_win(Some(&login), Path::new(folder), home, true);
        assert!(win(r"c:\users\alex"));
        assert!(win("C:/Users/alex/"));
        assert!(!win(r"C:\Users"));
        assert!(!win(r"C:\Users\alex\repo"));
        let root = |folder: &str, home: &str| {
            home_settings_win(Some(&login), Path::new(folder), Path::new(home), true)
        };
        assert!(root(r"C:\", r"c:\"));
        assert!(!root("C:", r"C:\"));
    }

    #[test]
    fn home_settings_are_either_settings_file_in_dot_claude() {
        let home = tempfile::tempdir().unwrap();
        assert!(!home_has_project_settings(home.path()));
        let dir = home.path().join(".claude");
        fs::create_dir_all(dir.join("settings.json")).unwrap();
        assert!(!home_has_project_settings(home.path()), "a folder is no settings file");
        fs::write(dir.join("settings.local.json"), "{}").unwrap();
        assert!(home_has_project_settings(home.path()));
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        fs::write(home.path().join(".claude").join("settings.json"), "{}").unwrap();
        assert!(home_has_project_settings(home.path()));
    }

    #[test]
    fn the_excludes_name_this_home_and_nothing_but_it() {
        let posix = home_excludes(Path::new("/home/u/"), false);
        let want =
            ["/home/u/.claude/CLAUDE.md", "/home/u/.claude/AGENTS.md", "/home/u/.claude/rules/**"];
        assert_eq!(posix, want);
        // Any case on Windows, and what a pattern would read as syntax in a class. These are the
        // patterns the probe proved against Claude Code.
        let win = home_excludes(Path::new(r"C:\Users\Jo (A+B)\"), true);
        let home = "[Cc]:/[Uu][Ss][Ee][Rr][Ss]/[Jj][Oo] [(][Aa][+][Bb][)]";
        assert_eq!(win[0], format!("{home}/.claude/CLAUDE.md"));
        let umlaut = home_excludes(Path::new(r"C:\Müller"), true);
        assert_eq!(umlaut[0], "[Cc]:/[Mm]ü[Ll][Ll][Ee][Rr]/.claude/CLAUDE.md");
        let odd = home_excludes(Path::new("/a[b]{c}*?|"), false);
        assert_eq!(odd[0], "/a[[]b][{]c[}][*][?][|]/.claude/CLAUDE.md");
        // Plain to the matcher, as the probe measured: a class around `!` would negate.
        let plain = "/a!b@c$d^e,f'g~h%i&j#k=l;m";
        assert_eq!(home_excludes(Path::new(plain), false)[0], format!("{plain}/.claude/CLAUDE.md"));
    }

    /// The probe holds a copy in JavaScript: this keeps what it proves the same as what ships.
    #[test]
    fn the_probe_tests_these_patterns() {
        let probe = include_str!("../../../scripts/claude-profile-probe.mjs");
        assert!(probe.contains(&format!("const SYNTAX = '{GLOB_SYNTAX}'")));
        let list = HOME_INSTRUCTIONS.map(|file| format!("'{file}'")).join(", ");
        assert!(probe.contains(&format!("const INSTRUCTIONS = [{list}]")));
    }

    #[test]
    fn the_excludes_join_the_file_once_and_leave_the_rest() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("settings.json");
        let (home, main) = (Path::new("/h"), Path::new("/h/.claude"));
        let [memory, agents, rules] = home_excludes(home, cfg!(windows));
        let excludes = |text: &str| -> Value {
            serde_json::from_str::<Value>(text).unwrap()[EXCLUDES].clone()
        };

        // A folder that holds nothing yet: a new account.
        exclude_home_instructions(profile.path(), main, home).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(excludes(&text), json!([&memory, &agents, &rules]));

        // What the user keeps stays, in front, and so does every other key.
        fs::write(&file, format!(r#"{{"model":"x","{EXCLUDES}":["mine","{rules}"]}}"#)).unwrap();
        exclude_home_instructions(profile.path(), main, home).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(excludes(&text), json!(["mine", &rules, &memory, &agents]));
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["model"], "x");

        // There already: no write, so a compact file stays compact.
        let compact =
            serde_json::to_string(&json!({EXCLUDES: [&memory, &agents, &rules]})).unwrap();
        fs::write(&file, &compact).unwrap();
        exclude_home_instructions(profile.path(), main, home).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), compact);

        // Not understood: left alone, a shape of the key as much as the file.
        let odd = format!(r#"{{"{EXCLUDES}":"mine"}}"#);
        fs::write(&file, &odd).unwrap();
        exclude_home_instructions(profile.path(), main, home).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), odd);
        fs::write(&file, "{nope").unwrap();
        assert!(exclude_home_instructions(profile.path(), main, home).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{nope");
    }

    /// Excludes reach user settings too: in a file shared with `~/.claude` they would take these
    /// instructions from the System panes, which want them.
    #[test]
    fn a_settings_file_shared_with_the_main_folder_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let home = Path::new("/h");
        exclude_home_instructions(dir.path(), dir.path(), home).unwrap();
        assert!(!dir.path().join("settings.json").exists());
        #[cfg(unix)]
        {
            let (main, profile) = (dir.path().join("main"), dir.path().join("profile"));
            fs::create_dir_all(&main).unwrap();
            fs::create_dir_all(&profile).unwrap();
            fs::write(main.join("settings.json"), "{}").unwrap();
            let link = profile.join("settings.json");
            std::os::unix::fs::symlink(main.join("settings.json"), link).unwrap();
            exclude_home_instructions(&profile, &main, home).unwrap();
            assert_eq!(fs::read_to_string(main.join("settings.json")).unwrap(), "{}");

            // A linked folder, before either side has the file.
            let (empty, linked) = (dir.path().join("empty"), dir.path().join("linked"));
            fs::create_dir_all(&empty).unwrap();
            std::os::unix::fs::symlink(&empty, &linked).unwrap();
            exclude_home_instructions(&linked, &empty, home).unwrap();
            assert!(!empty.join("settings.json").exists());
        }
    }

    #[test]
    fn plans_emails_and_credentials_read_only_what_fits() {
        assert_eq!(plan_name(&json!(" pro ")).as_deref(), Some("Pro"));
        for bad in [json!("pro plan"), json!(""), json!(5), json!("x".repeat(21))] {
            assert_eq!(plan_name(&bad), None, "{bad}");
        }
        let creds = json!({"claudeAiOauth": {"accessToken": "secret", "subscriptionType": "max"}});
        assert_eq!(credentials_summary(&creds), (true, Some("Max".into())));
        assert_eq!(credentials_summary(&json!({"claudeAiOauth": "x"})), (false, None));
        assert_eq!(credentials_summary(&Value::Null), (false, None));
        let config = json!({"oauthAccount": {"emailAddress": " a@b.c "}});
        assert_eq!(email_from(&config).as_deref(), Some("a@b.c"));
        assert_eq!(email_from(&json!({"oauthAccount": {"emailAddress": "  "}})), None);
    }

    /// #679: the limit resets the hook kept, checked again: the cache is a plain file.
    #[test]
    fn the_usage_cache_reads_the_limit_resets_within_their_bounds() {
        let rs = json!([{"n": 1, "e": "2026-12-10T00:00:00Z"}, {"n": 2, "e": null}, {"n": 0},
            {"n": 1.5}, {"n": 5000}, {"e": "x"}, {"n": 3, "e": "x".repeat(65)}]);
        let usage = parse_usage_cache(&json!({"at": 9, "wk": 1, "rs": rs})).unwrap();
        let end = Some("2026-12-10T00:00:00Z".to_string());
        let held = [
            Reset { left: 1, ends_at: end },
            Reset { left: 2, ends_at: None },
            Reset { left: 3, ends_at: None },
        ];
        assert_eq!(usage.resets, held);
        let many = json!({"at": 9, "wk": 1, "rs": vec![json!({"n": 1}); 20]});
        assert_eq!(parse_usage_cache(&many).unwrap().resets.len(), 8);
        let older = parse_usage_cache(&json!({"at": 9, "wk": 1, "rs": "x"})).unwrap();
        assert!(older.resets.is_empty());
    }

    #[test]
    fn the_usage_cache_reads_every_limit_or_the_old_pair() {
        let lim = json!([{"k": "five_hour", "u": 41.6, "r": "2026-10-20T12:00:00Z"},
            {"k": "seven_day", "u": 130}, {"k": "Bad Key", "u": 5}, {"k": "x", "u": "n"}]);
        let usage = parse_usage_cache(&json!({"at": 1000, "lim": lim})).unwrap();
        let reset = Some("2026-10-20T12:00:00Z".to_string());
        let five = Limit { key: "five_hour".into(), pct: 42, resets_at: reset };
        let week = Limit { key: "seven_day".into(), pct: 100, resets_at: None };
        assert_eq!(usage, Usage { at: 1000.0, limits: vec![five, week], resets: vec![] });
        let old = parse_usage_cache(&json!({"at": 5, "wk": 61.4, "s5": 3})).unwrap();
        let keys: Vec<(&str, u8)> = old.limits.iter().map(|l| (l.key.as_str(), l.pct)).collect();
        assert_eq!(keys, [("five_hour", 3), ("seven_day", 61)]);
        assert_eq!(parse_usage_cache(&json!({"at": 0, "wk": 5})), None);
        assert_eq!(parse_usage_cache(&json!({"at": 5, "lim": []})), None);
        let many: Vec<Value> = (0..20).map(|i| json!({"k": format!("k{i}"), "u": i})).collect();
        assert_eq!(parse_usage_cache(&json!({"at": 1, "lim": many})).unwrap().limits.len(), 12);
    }

    /// The app under its former name has a hook of its own with a cache of its own, about the same
    /// account: the row shows the newer reading, whichever hook made it.
    #[test]
    fn a_row_shows_the_newer_of_both_hooks_readings() {
        let profile = tempfile::tempdir().unwrap();
        let reading = |dir: &str, at: u64, week: u64| {
            fs::create_dir_all(profile.path().join(dir)).unwrap();
            let cache = json!({"at": at, "wk": week}).to_string();
            fs::write(profile.path().join(dir).join("usage-cache.json"), cache).unwrap();
        };
        let week = || last_usage(profile.path()).map(|usage| usage.limits[0].pct);
        assert_eq!(week(), None);
        reading(names::OLD_PULSE_DIR, 5, 40);
        assert_eq!(week(), Some(40));
        reading(names::PULSE_DIR, 9, 41);
        assert_eq!(week(), Some(41));
        reading(names::OLD_PULSE_DIR, 12, 42);
        assert_eq!(week(), Some(42));
    }

    /// What decides whether an agent may go on somewhere, from the logins' files.
    #[test]
    fn a_candidate_is_told_by_its_logins_file() {
        let user = tempfile::tempdir().unwrap();
        let system = homes(user.path(), &[]);
        let home = user.path().join(names::HOME_DIR);
        let put = |file: PathBuf, text: Value| {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text.to_string()).unwrap();
        };
        let claude = |who: &str, org: &str| {
            json!({"oauthAccount": {
                "emailAddress": "x@example.test", "accountUuid": who, "organizationUuid": org
            }})
        };
        let at = |id: &str| home.join("claude-profiles").join(id).join(".claude.json");
        put(system.claude_config.clone(), claude("u-1", "o-1"));
        put(at("same"), claude("u-1", "o-1"));
        put(at("other"), claude("u-1", "o-2"));
        let login = |id: &str| json!({"id": id, "kind": "login"});
        let config = json!({
            "claudeAccounts": [
                login("same"), login("other"), login("out"),
                {"id": "key", "kind": "api-key", "apiKeyEnc": "x"},
                {"id": "none", "kind": "api-key"}
            ],
            "agentAccounts": [
                {"id": "c", "agent": "codex", "kind": "login"},
                {"id": "o", "agent": "opencode", "kind": "login"}
            ],
            "settings": {"failoverAccounts": {"other": false, "key": true}}
        });
        let config = config.as_object().unwrap();
        let all = |agent, provider| candidates(config, agent, provider, &home, &system);
        let found = all("claude", None);
        let keys: Vec<&str> = found.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["claude:system", "same", "other", "out", "key", "none"]);
        assert!(found[0].identity.is_some() && found[0].identity == found[1].identity);
        assert_ne!(found[0].identity, found[2].identity, "another organisation");
        assert_eq!([&found[3], &found[4]].map(|c| c.identity.clone()), [None, None]);
        let usable: Vec<bool> = found.iter().map(|c| c.signed_in && c.allowed).collect();
        assert_eq!(usable, [true, true, false, false, true, false]);

        // Two people of one organisation have the same account id: `sub` tells them apart.
        let codex = |claims: &str| {
            json!({"tokens": {
                "refresh_token": "r", "account_id": "org", "id_token": format!("e30.{claims}.x")
            }})
        };
        let own = home.join("codex-accounts").join("c").join("auth.json");
        put(system.codex.join("auth.json"), codex("eyJzdWIiOiJtYXJhIn0"));
        let identities = || {
            let found = all("codex", None);
            [0, 1].map(|i| found[i].identity.clone())
        };
        put(own.clone(), codex("eyJzdWIiOiJtYXJhIn0"));
        assert_eq!(identities(), [(); 2].map(|_| Some("mara org".to_owned())));
        put(own.clone(), codex("eyJzdWIiOiJub2FoIn0"));
        assert_eq!(identities()[1].as_deref(), Some("noah org"));
        put(own, codex("?"));
        assert_eq!(identities()[1], None);

        let own = home.join("opencode-accounts").join("o").join("opencode").join("auth.json");
        put(own, json!({"zen": {"type": "api", "key": "k"}}));
        let has = |provider| all("opencode", provider)[1].has_provider;
        assert_eq!([Some("zen"), Some("openai"), None].map(has), [true, false, true]);
    }

    /// A removed account's login goes and its chats stay; the agent's own login stays whatever
    /// the account's folder leads to.
    #[test]
    fn a_removed_accounts_login_goes_and_its_chats_stay() {
        let user = tempfile::tempdir().unwrap();
        let system = homes(user.path(), &[]);
        let home = user.path().join(names::HOME_DIR);
        let put = |path: &Path, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let [claude, codex, opencode] =
            ["claude", "codex", "opencode"].map(|agent| account_dir(&home, agent, "a").unwrap());
        let own = [
            system.claude.join(".credentials.json"),
            system.codex.join("auth.json"),
            system.opencode.join("auth.json"),
        ];
        let logins = [
            claude.join(".credentials.json"),
            claude.join(".claude.json.backup"),
            claude.join("backups").join(".claude.json.backup.1790000000000"),
            codex.join("auth.json"),
            codex.join(".credentials.json"),
            opencode.join("opencode").join("auth.json"),
            opencode.join("opencode").join("mcp-auth.json"),
        ];
        let stay = [
            claude.join("projects").join("C--shop").join("1.jsonl"),
            claude.join("settings.json"),
            codex.join("sessions").join("1.jsonl"),
            codex.join("config.toml"),
            opencode.join("opencode").join("log").join("1.log"),
        ];
        for file in own.iter().chain(&logins).chain(&stay) {
            put(file, "{}");
        }
        let config = r#"{"theme": "dark", "oauthAccount": {"emailAddress": "x@y.z"},
            "primaryApiKey": "k", "projects": {"C:/shop": {"hasTrustDialogAccepted": true}}}"#;
        put(&claude.join(".claude.json"), config);
        put(&system.claude_config, config);
        for agent in ["claude", "codex", "opencode", "goose"] {
            forget_login(&home, agent, "a", &system).unwrap();
            // Nothing there any more, no folder at all, no id of one.
            forget_login(&home, agent, "a", &system).unwrap();
            forget_login(&home, agent, "never", &system).unwrap();
            forget_login(&home, agent, "../a", &system).unwrap();
        }
        let left = |files: &[PathBuf]| files.iter().filter(|f| f.is_file()).count();
        assert_eq!((left(&logins), left(&stay), left(&own)), (0, stay.len(), own.len()));
        let now = read_json(&claude.join(".claude.json")).unwrap();
        let keys: Vec<&String> = now.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["theme", "projects"]);
        assert!(!claude.join(".claude.json.lock").exists());
        assert_eq!(fs::read_to_string(&system.claude_config).unwrap(), config);
        let accounts = [json!({"id": "a", "name": "A", "kind": "login"})];
        assert!(account_statuses("claude", &accounts, &home, &system)[1].signed_out());
        // The user names the account's folder as the agent's own: then it is that.
        put(&logins[3], "{}");
        let named = homes(user.path(), &[("CODEX_HOME", &codex)]);
        let named = SystemHomes { codex: codex.clone(), ..named };
        forget_login(&home, "codex", "a", &named).unwrap();
        assert!(logins[3].is_file());
        // What cannot be read may hold a key: it is said.
        put(&claude.join(".claude.json"), "{");
        assert!(forget_login(&home, "claude", "a", &system).is_err());
    }

    #[test]
    fn the_statuses_come_from_the_logins_files_system_first() {
        let user = tempfile::tempdir().unwrap();
        let system = homes(user.path(), &[]);
        let home = user.path().join(names::HOME_DIR);
        let root = home.join("claude-profiles").join("a");
        fs::create_dir_all(root.join(names::PULSE_DIR)).unwrap();
        let config = r#"{"oauthAccount": {"emailAddress": "x@y.z"}}"#;
        let creds = r#"{"claudeAiOauth": {"subscriptionType": "pro"}}"#;
        let usage = r#"{"at": 9, "wk": 12}"#;
        fs::write(root.join(".claude.json"), config).unwrap();
        fs::write(root.join(".credentials.json"), creds).unwrap();
        fs::write(root.join(names::PULSE_DIR).join("usage-cache.json"), usage).unwrap();
        // As on macOS, where System's login itself is in the keychain.
        fs::write(&system.claude_config, config).unwrap();
        let accounts = [
            json!({"id": "a", "kind": "login"}),
            json!({"id": "k", "kind": "api-key"}),
            json!({"id": "../x", "kind": "login"}),
            json!({"id": "n", "kind": "login"}),
        ];
        let status =
            |agent: &str, accounts: &[Value]| account_statuses(agent, accounts, &home, &system);
        let claude = status("claude", &accounts);
        let keys: Vec<&str> = claude.iter().map(AccountStatus::key).collect();
        assert_eq!(keys, ["claude:system", "a", "k", "n"]);
        let AccountStatus::Login { signed_in, email, plan, usage, .. } = &claude[1] else {
            panic!("a login")
        };
        assert!(*signed_in && !claude[0].signed_out());
        assert_eq!((email.as_deref(), plan.as_deref()), (Some("x@y.z"), Some("Pro")));
        assert_eq!(usage.as_ref().unwrap().limits[0].pct, 12);
        assert_eq!(claude[2], AccountStatus::ApiKey { key: "k".into(), here: false });
        assert!(claude[3].signed_out());

        // Codex and OpenCode: whether there is a login, and nothing of it.
        let put = |dir: PathBuf, auth: &str| {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("auth.json"), auth).unwrap();
        };
        put(system.codex.clone(), r#"{"OPENAI_API_KEY": "sk"}"#);
        put(home.join("codex-accounts").join("c"), r#"{"tokens": {"refresh_token": ""}}"#);
        put(system.opencode.clone(), "{}");
        put(home.join("opencode-accounts").join("c").join("opencode"), r#"{"p": {}}"#);
        let account = [json!({"id": "c", "kind": "login"})];
        let out = |agent: &str| -> Vec<(String, bool)> {
            let all = status(agent, &account);
            all.iter().map(|s| (s.key().to_owned(), s.signed_out())).collect()
        };
        assert_eq!(out("codex"), [("codex:system".to_owned(), false), ("c".to_owned(), true)]);
        let opencode = [("opencode:system".to_owned(), true), ("c".to_owned(), false)];
        assert_eq!(out("opencode"), opencode);
        assert!(out("gemini").is_empty());
    }
}
