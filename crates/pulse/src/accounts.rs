//! Claude accounts per pane. A login account runs Claude Code in a config folder of its own
//! (`CLAUDE_CONFIG_DIR`), an API-key account by `ANTHROPIC_API_KEY`, and no account ("System")
//! changes nothing. The account cards read three files Trunkr does not own, every field
//! shape-checked: an unexpected shape reads as unknown.

use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use trunkr_config::format::parse;
use trunkr_config::paths::is_safe_id;
use trunkr_core::names;

use crate::plugins_copy::same_path;
use crate::{clamp_pct, hooks};

/// A login account's own Claude folder, `<home>/claude-profiles/<id>`; `None` for an id
/// that would leave it.
pub fn profile_dir(trunkr_home: &Path, id: &str) -> Option<PathBuf> {
    is_safe_id(id).then(|| trunkr_home.join("claude-profiles").join(id))
}

/// The variables a pane's shell gets for `account` (a `claudeAccounts` entry); none for System.
/// `decrypt` opens a stored key (`trunkr_secrets::decode_stored_key`, which refuses a legacy
/// `plain:` one). An error when the account cannot run as itself: a bad id, a key that does not
/// open. The pane then says so instead of quietly running under another account.
pub fn account_env(
    account: Option<&Value>,
    trunkr_home: &Path,
    decrypt: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let Some(account) = account else { return Ok(Vec::new()) };
    let id = account.get("id").and_then(Value::as_str).unwrap_or_default();
    match account.get("kind").and_then(Value::as_str) {
        Some("login") => {
            let dir = profile_dir(trunkr_home, id).ok_or("Invalid account id")?;
            Ok(vec![("CLAUDE_CONFIG_DIR".into(), dir.to_string_lossy().into_owned())])
        }
        Some("api-key") => match account.get("apiKeyEnc").and_then(Value::as_str) {
            None | Some("") => Ok(Vec::new()),
            Some(enc) => {
                let key =
                    decrypt(enc).ok_or("The stored API key cannot be read. Enter it again")?;
                Ok(vec![("ANTHROPIC_API_KEY".into(), key)])
            }
        },
        _ => Ok(Vec::new()),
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

/// What an account card shows.
#[derive(Clone, Debug, PartialEq)]
pub enum AccountStatus {
    Login {
        id: String,
        signed_in: bool,
        email: Option<String>,
        /// The plan as a badge: `PRO`, `MAX`, ….
        plan: Option<String>,
        usage: Option<Usage>,
    },
    /// Billed per token, off any plan: no sign-in, no plan, no plan usage.
    ApiKey { id: String },
}

/// `pro` → `PRO`; anything but a short plain word is no badge.
pub fn plan_badge(v: &Value) -> Option<String> {
    let t = v.as_str()?.trim();
    let word = t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ((1..=20).contains(&t.len()) && word).then(|| t.to_uppercase())
}

/// The two facts the cards need from `.credentials.json`, and nothing else: whether a claude.ai
/// login is stored, and its plan. No token ever leaves this function.
pub fn credentials_summary(parsed: &Value) -> (bool, Option<String>) {
    match parsed.get("claudeAiOauth").filter(|o| o.is_object()) {
        Some(oauth) => (true, plan_badge(&oauth["subscriptionType"])),
        None => (false, None),
    }
}

/// `oauthAccount.emailAddress` from Claude Code's `.claude.json`.
pub fn email_from(account_config: &Value) -> Option<String> {
    let email = account_config.get("oauthAccount")?.get("emailAddress")?.as_str()?.trim();
    (!email.is_empty()).then(|| email.to_string())
}

/// The bounds the hook writes within, checked again: the cache is a plain file anything can write.
const LIMIT_MAX: usize = 12;
const RESET_MAX: usize = 64;
const GRANT_MAX: usize = 8;

fn limit_from(e: &Value) -> Option<Limit> {
    let key = e.get("k")?.as_str()?;
    let key_ok = key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !(1..=40).contains(&key.len()) || !key_ok {
        return None;
    }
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

/// The last reading of the account in `profile`: the hook keeps it in its folder there, and so does
/// the former app's hook, in its own; the newer of the two.
fn last_usage(profile: &Path) -> Option<Usage> {
    [names::PULSE_DIR, names::FORMER_PULSE_DIR]
        .into_iter()
        .filter_map(|dir| read_json(&profile.join(dir).join("usage-cache.json")))
        .filter_map(|cache| parse_usage_cache(&cache))
        .max_by(|a, b| a.at.total_cmp(&b.at))
}

/// One card per account, in their order: an API-key account as such, a login account from its
/// profile's `.claude.json`, `.credentials.json` and the hook's usage cache. Signed in means an
/// email is recorded or a login is stored (the minutes after a login, before the email). An
/// account whose id is no account id gets no card; the others still do.
pub fn account_statuses(accounts: &[Value], trunkr_home: &Path) -> Vec<AccountStatus> {
    let status = |acc: &Value| {
        let id = acc.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        match acc.get("kind").and_then(Value::as_str)? {
            "api-key" => Some(AccountStatus::ApiKey { id }),
            "login" => {
                let root = profile_dir(trunkr_home, &id)?;
                let json = |p: PathBuf| read_json(&p).unwrap_or(Value::Null);
                let config = json(root.join(".claude.json"));
                let (oauth, plan) = credentials_summary(&json(root.join(".credentials.json")));
                let email = email_from(&config);
                Some(AccountStatus::Login {
                    id,
                    signed_in: email.is_some() || oauth,
                    email,
                    plan,
                    usage: last_usage(&root),
                })
            }
            _ => None,
        }
    };
    accounts.iter().filter_map(status).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decrypt(enc: &str) -> Option<String> {
        enc.strip_prefix("enc:").map(str::to_string)
    }

    #[test]
    fn a_login_account_gets_its_own_claude_folder_and_an_api_key_its_key() {
        let home = Path::new("h");
        let login = json!({"id": "a-1", "name": "Work", "kind": "login"});
        let dir = home.join("claude-profiles").join("a-1").to_string_lossy().into_owned();
        let env = account_env(Some(&login), home, decrypt).unwrap();
        assert_eq!(env, [("CLAUDE_CONFIG_DIR".to_string(), dir)]);
        let api = json!({"id": "b", "kind": "api-key", "apiKeyEnc": "enc:sk-1"});
        let env = account_env(Some(&api), home, decrypt).unwrap();
        assert_eq!(env, [("ANTHROPIC_API_KEY".to_string(), "sk-1".to_string())]);
        assert_eq!(account_env(None, home, decrypt), Ok(vec![]));
        let no_key = json!({"id": "b", "kind": "api-key"});
        assert_eq!(account_env(Some(&no_key), home, decrypt), Ok(vec![]));
    }

    #[test]
    fn an_account_that_cannot_run_as_itself_is_an_error() {
        let home = Path::new("h");
        let traversal = json!({"id": "../..", "kind": "login"});
        assert!(account_env(Some(&traversal), home, decrypt).is_err());
        let broken = json!({"id": "b", "kind": "api-key", "apiKeyEnc": "plain:sk"});
        assert!(account_env(Some(&broken), home, decrypt).is_err());
        assert_eq!(profile_dir(home, &"a".repeat(65)), None);
        assert_eq!(profile_dir(home, "a.b"), None);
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
    fn badges_emails_and_credentials_read_only_what_fits() {
        assert_eq!(plan_badge(&json!(" pro ")).as_deref(), Some("PRO"));
        for bad in [json!("pro plan"), json!(""), json!(5), json!("x".repeat(21))] {
            assert_eq!(plan_badge(&bad), None, "{bad}");
        }
        let creds = json!({"claudeAiOauth": {"accessToken": "secret", "subscriptionType": "max"}});
        assert_eq!(credentials_summary(&creds), (true, Some("MAX".into())));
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
    /// account: the card shows the newer reading, whichever hook made it.
    #[test]
    fn a_card_shows_the_newer_of_both_hooks_readings() {
        let profile = tempfile::tempdir().unwrap();
        let reading = |dir: &str, at: u64, week: u64| {
            fs::create_dir_all(profile.path().join(dir)).unwrap();
            let cache = json!({"at": at, "wk": week}).to_string();
            fs::write(profile.path().join(dir).join("usage-cache.json"), cache).unwrap();
        };
        let week = || last_usage(profile.path()).map(|usage| usage.limits[0].pct);
        assert_eq!(week(), None);
        reading(names::FORMER_PULSE_DIR, 5, 40);
        assert_eq!(week(), Some(40));
        reading(names::PULSE_DIR, 9, 41);
        assert_eq!(week(), Some(41));
        reading(names::FORMER_PULSE_DIR, 12, 42);
        assert_eq!(week(), Some(42));
    }

    #[test]
    fn cards_come_from_the_profile_files() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("claude-profiles").join("a");
        fs::create_dir_all(root.join(names::PULSE_DIR)).unwrap();
        let config = r#"{"oauthAccount": {"emailAddress": "x@y.z"}}"#;
        let creds = r#"{"claudeAiOauth": {"subscriptionType": "pro"}}"#;
        let usage = r#"{"at": 9, "wk": 12}"#;
        fs::write(root.join(".claude.json"), config).unwrap();
        fs::write(root.join(".credentials.json"), creds).unwrap();
        fs::write(root.join(names::PULSE_DIR).join("usage-cache.json"), usage).unwrap();
        let accounts = [
            json!({"id": "a", "kind": "login"}),
            json!({"id": "k", "kind": "api-key"}),
            json!({"id": "../x", "kind": "login"}),
            json!({"id": "n", "kind": "login"}),
        ];
        let cards = account_statuses(&accounts, home.path());
        assert_eq!(cards.len(), 3);
        let AccountStatus::Login { signed_in, email, plan, usage, .. } = &cards[0] else {
            panic!("a login card")
        };
        assert!(*signed_in);
        assert_eq!((email.as_deref(), plan.as_deref()), (Some("x@y.z"), Some("PRO")));
        assert_eq!(usage.as_ref().unwrap().limits[0].pct, 12);
        assert_eq!(cards[1], AccountStatus::ApiKey { id: "k".into() });
        let empty = AccountStatus::Login {
            id: "n".into(),
            signed_in: false,
            email: None,
            plan: None,
            usage: None,
        };
        assert_eq!(cards[2], empty);
    }
}
