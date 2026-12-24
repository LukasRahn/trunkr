//! Codex accounts. Codex keeps its login, its settings and its conversations in one folder
//! (`CODEX_HOME`, else `~/.codex`). An account's folder owns only the login and the conversations:
//! its settings come from System's folder again before each start ([`prepare_home`]), so every
//! account works with the same model, servers and rules, and the user keeps one `config.toml`.
//!
//! `config.toml` is a file others write: read up to a size, parsed, never run.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, TableLike, value};
use trunkr_config::atomic::write_atomic;
use trunkr_config::paths::create_private_dir;

/// The variable that names Codex's folder.
pub const HOME_VAR: &str = "CODEX_HOME";
/// The login's file in it.
pub const AUTH_FILE: &str = "auth.json";
const CONFIG_FILE: &str = "config.toml";
/// No `config.toml` a user writes comes near it.
const CONFIG_MAX: u64 = 1024 * 1024;

/// The login of an account of its own is one at OpenAI: with another provider nobody asks for it.
pub const OWN_PROVIDER: &str =
    "Codex uses its own provider in config.toml, so a login would not be used";
const UNREADABLE: &str = "Codex's config.toml cannot be read";

/// The instructions beside `config.toml`, as System has them: one that is gone there goes here.
const FILES: [&str; 2] = ["AGENTS.md", "AGENTS.override.md"];
/// The folders beside it: what is there comes along, what only the account has stays. `hooks.json`
/// is left out on purpose: Codex ties a hook's approval to its path and would ask again.
const FOLDERS: [&str; 3] = ["prompts", "skills", "rules"];
/// Codex puts its own skills there itself, in every folder it starts in.
const OWN_SKILLS: &str = ".system";
const COPY_FILES: usize = 500;
const COPY_BYTES: u64 = 5 * 1024 * 1024;

/// Whether `auth` (an `auth.json`) holds a login: a ChatGPT one that can renew itself, or a key.
pub fn signed_in(auth: &Value) -> bool {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty());
    text(auth.pointer("/tokens/refresh_token")) || text(auth.get("OPENAI_API_KEY"))
}

/// Whether an account beside System would be used at all: `Err` says why not, as
/// [`prepare_home`] would.
pub fn check(system: &Path) -> Result<(), String> {
    let text = config_text(system).map_err(|e| format!("{UNREADABLE}: {e}"))?;
    account_config(&text, None).map(|_| ())
}

/// The account's folder made ready for a start: System's settings with the login kept in this
/// folder, and System's instructions, prompts, skills and rules. Writes only what differs. `Err`
/// says why Codex could not run as this account. Touches the disk: never on the UI's thread.
pub fn prepare_home(system: &Path, account: &Path) -> Result<(), String> {
    // The panes of a restored session start side by side, several on one account.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    create_private_dir(account)
        .map_err(|e| format!("Could not create the account's folder: {e}"))?;
    let theirs = config_text(system).map_err(|e| format!("{UNREADABLE}: {e}"))?;
    // The account's own file counts for the folders trusted under it, and for nothing else.
    let ours = config_text(account).ok();
    let next = account_config(&theirs, ours.as_deref())?;
    let file = account.join(CONFIG_FILE);
    if !fs::read(&file).is_ok_and(|text| text == next.as_bytes()) {
        write_atomic(&file, next.as_bytes())
            .map_err(|e| format!("Could not write the account's config.toml: {e}"))?;
    }
    if let Err(e) = copy_instructions(system, account) {
        log::warn!("codex: an account goes without some of the instructions: {e}");
    }
    Ok(())
}

/// The folder's `config.toml`; empty without one.
fn config_text(folder: &Path) -> io::Result<String> {
    let file = folder.join(CONFIG_FILE);
    match fs::metadata(&file) {
        Ok(meta) if meta.len() > CONFIG_MAX => Err(io::Error::other("it is too large")),
        Ok(_) => fs::read_to_string(&file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// `system`'s config for an account: the login in a file of the account's folder (a keystore holds
/// one login for all), no daemon that would outlive the pane under this login, and the folders the
/// user trusted under the account (`account`, its config before) where System says nothing.
fn account_config(system: &str, account: Option<&str>) -> Result<String, String> {
    let mut doc: DocumentMut = system.parse().map_err(|_| UNREADABLE.to_owned())?;
    if provider(&doc).is_some_and(|name| name != "openai") {
        return Err(OWN_PROVIDER.to_owned());
    }
    doc["cli_auth_credentials_store"] = value("file");
    table(&mut doc, "features")?.insert("daemon_auto_start", value(false));
    let before = account.and_then(|text| text.parse::<DocumentMut>().ok());
    let trusted = before.as_ref().and_then(|doc| doc.get("projects")?.as_table_like());
    for (folder, item) in trusted.into_iter().flat_map(|t| t.iter()) {
        let Some(own) = item.as_table_like() else { continue };
        let projects = table(&mut doc, "projects")?;
        if !projects.contains_key(folder) {
            projects.insert(folder, Item::Table(plain(own)));
        }
    }
    Ok(doc.to_string())
}

/// The provider a start uses: the chosen profile's, else the file's.
fn provider(doc: &DocumentMut) -> Option<&str> {
    let profile = doc.get("profile").and_then(Item::as_str);
    let own = profile.and_then(|name| doc.get("profiles")?.get(name)?.get("model_provider"));
    own.or_else(|| doc.get("model_provider")).and_then(Item::as_str)
}

/// The table `key` of `doc`, made when it is not there.
fn table<'a>(doc: &'a mut DocumentMut, key: &str) -> Result<&'a mut dyn TableLike, String> {
    let made = || {
        let mut table = Table::new();
        // No `[projects]` of its own over `[projects."…"]`.
        table.set_implicit(key == "projects");
        Item::Table(table)
    };
    let item = doc.entry(key).or_insert_with(made);
    item.as_table_like_mut().ok_or_else(|| UNREADABLE.to_owned())
}

/// `from`'s plain values in a table without its place in the file it came from: the same trusted
/// folders give the same text at every start.
fn plain(from: &dyn TableLike) -> Table {
    let mut to = Table::new();
    for (key, item) in from.iter() {
        if let Some(v) = item.as_value() {
            let mut v = v.clone();
            v.decor_mut().clear();
            to.insert(key, Item::Value(v));
        }
    }
    to
}

/// A file to copy: where it lies below the folder, its size.
type Found = (PathBuf, u64);

/// [`FILES`] and [`FOLDERS`] of `system` in `account`, each only where it differs.
fn copy_instructions(system: &Path, account: &Path) -> io::Result<()> {
    let mut found = Vec::new();
    for name in FILES {
        match fs::symlink_metadata(system.join(name)) {
            Ok(meta) if meta.is_file() => found.push((PathBuf::from(name), meta.len())),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_file(account.join(name));
            }
            Err(e) => return Err(e),
        }
    }
    for name in FOLDERS {
        list(system, Path::new(name), &mut found)?;
    }
    if found.iter().map(|(_, size)| size).sum::<u64>() > COPY_BYTES {
        return Err(io::Error::other("they are larger than 5 MB"));
    }
    for (name, _) in found {
        copy(&system.join(&name), &account.join(&name))?;
    }
    Ok(())
}

/// The plain files below `folder` of `root`; a link is left out, never followed.
fn list(root: &Path, folder: &Path, found: &mut Vec<Found>) -> io::Result<()> {
    let path = root.join(folder);
    if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = folder.join(entry.file_name());
        let meta = entry.metadata()?;
        if meta.is_dir() {
            if entry.file_name() != OWN_SKILLS {
                list(root, &name, found)?;
            }
        } else if meta.is_file() {
            if found.len() == COPY_FILES {
                return Err(io::Error::other(format!("they are more than {COPY_FILES} files")));
            }
            found.push((name, meta.len()));
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let text = fs::read(from)?;
    if fs::read(to).is_ok_and(|there| there == text) {
        return Ok(());
    }
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    write_atomic(to, &text)?;
    // A skill's script stays one that runs.
    #[cfg(unix)]
    fs::set_permissions(to, fs::metadata(from)?.permissions())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SYSTEM: &str = "\
# mine
model = \"gpt-5\"
cli_auth_credentials_store = \"keyring\"

[features]
web_search = true

[mcp_servers.docs]
command = \"docs\"

[projects.'C:\\repo']
trust_level = \"trusted\"
";

    fn folders() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let (system, account) = (root.path().join("system"), root.path().join("account"));
        fs::create_dir(&system).unwrap();
        (root, system, account)
    }

    #[test]
    fn an_account_runs_with_systems_settings_and_its_own_login_and_trust() {
        let (_root, system, account) = folders();
        fs::write(system.join(CONFIG_FILE), SYSTEM).unwrap();
        prepare_home(&system, &account).unwrap();
        let file = account.join(CONFIG_FILE);
        let read = || fs::read_to_string(&file).unwrap().parse::<DocumentMut>().unwrap();
        let doc = read();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"));
        assert_eq!(doc["mcp_servers"]["docs"]["command"].as_str(), Some("docs"));
        assert_eq!(doc["cli_auth_credentials_store"].as_str(), Some("file"));
        assert_eq!(doc["features"]["daemon_auto_start"].as_bool(), Some(false));
        assert_eq!(doc["features"]["web_search"].as_bool(), Some(true));

        // Codex under the account trusts two more folders and changes a setting.
        let mut text = fs::read_to_string(&file).unwrap().replace("gpt-5", "other");
        text.push_str("\n[projects.\"/b\"]\ntrust_level = \"trusted\" # yes\n");
        text.push_str("\n[projects.\"/a\"]\ntrust_level = \"untrusted\"\n");
        fs::write(&file, text).unwrap();
        prepare_home(&system, &account).unwrap();
        let doc = read();
        assert_eq!(doc["model"].as_str(), Some("gpt-5"), "System's");
        assert_eq!(doc["projects"]["/a"]["trust_level"].as_str(), Some("untrusted"));
        assert_eq!(doc["projects"]["/b"]["trust_level"].as_str(), Some("trusted"));
        assert_eq!(doc["projects"][r"C:\repo"]["trust_level"].as_str(), Some("trusted"));

        // Nothing changed: nothing is written.
        let written = fs::read(&file).unwrap();
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        prepare_home(&system, &account).unwrap();
        assert_eq!(fs::read(&file).unwrap(), written);
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
        assert_eq!(fs::read_to_string(system.join(CONFIG_FILE)).unwrap(), SYSTEM);
    }

    #[test]
    fn without_a_config_the_account_still_keeps_its_login_in_its_folder() {
        let (_root, system, account) = folders();
        prepare_home(&system, &account).unwrap();
        let text = fs::read_to_string(account.join(CONFIG_FILE)).unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["cli_auth_credentials_store"].as_str(), Some("file"));
        assert_eq!(doc["features"]["daemon_auto_start"].as_bool(), Some(false));
    }

    #[test]
    fn a_config_an_account_cannot_run_with_is_an_error() {
        let (_root, system, account) = folders();
        let refused = |text: &str| {
            fs::write(system.join(CONFIG_FILE), text).unwrap();
            assert_eq!(check(&system), prepare_home(&system, &account), "{text}");
            check(&system).unwrap_err()
        };
        assert_eq!(refused("model = "), UNREADABLE);
        assert_eq!(refused("features = 1"), UNREADABLE);
        assert_eq!(refused("model_provider = \"azure\""), OWN_PROVIDER);
        let profile = "profile = \"p\"\n[profiles.p]\nmodel_provider = \"azure\"";
        assert_eq!(refused(profile), OWN_PROVIDER);
        for fine in ["model_provider = \"openai\"", "[profiles.p]\nmodel_provider = \"azure\""] {
            fs::write(system.join(CONFIG_FILE), fine).unwrap();
            assert_eq!(prepare_home(&system, &account), Ok(()), "{fine}");
        }
    }

    #[test]
    fn systems_instructions_come_along_and_its_login_does_not() {
        let (_root, system, account) = folders();
        let put = |name: &str, text: &str| {
            let file = system.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        };
        for name in ["AGENTS.md", "AGENTS.override.md", "prompts/a.md", "skills/x/SKILL.md"] {
            put(name, name);
        }
        for name in ["skills/.system/own.md", AUTH_FILE, "hooks.json", "sessions/s.jsonl"] {
            put(name, name);
        }
        fs::create_dir_all(account.join("skills").join("mine")).unwrap();
        fs::write(account.join("skills").join("mine").join("SKILL.md"), "mine").unwrap();
        prepare_home(&system, &account).unwrap();
        let read = |name: &str| fs::read_to_string(account.join(name)).ok();
        assert_eq!(read("prompts/a.md").as_deref(), Some("prompts/a.md"));
        assert_eq!(read("skills/x/SKILL.md").as_deref(), Some("skills/x/SKILL.md"));
        assert_eq!(
            read("skills/mine/SKILL.md").as_deref(),
            Some("mine"),
            "the account's own stays"
        );
        assert!(read("AGENTS.override.md").is_some());
        for name in ["skills/.system/own.md", AUTH_FILE, "hooks.json", "sessions/s.jsonl"] {
            assert_eq!(read(name), None, "{name}");
        }
        // One the user took away again no longer speaks to the account's Codex either.
        fs::remove_file(system.join("AGENTS.override.md")).unwrap();
        prepare_home(&system, &account).unwrap();
        assert_eq!(read("AGENTS.override.md"), None);

        // Too much to copy: nothing comes, and the account runs all the same.
        put("AGENTS.md", "new");
        put("skills/big.bin", &"x".repeat(COPY_BYTES as usize));
        assert_eq!(prepare_home(&system, &account), Ok(()));
        assert_eq!(read("skills/big.bin"), None);
        assert_eq!(read("AGENTS.md").as_deref(), Some("AGENTS.md"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let (root, system, account) = folders();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        fs::create_dir(system.join("skills")).unwrap();
        std::os::unix::fs::symlink(&outside, system.join("skills").join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), system.join("AGENTS.md")).unwrap();
        prepare_home(&system, &account).unwrap();
        assert!(!account.join("skills").exists() && !account.join("AGENTS.md").exists());
    }

    #[test]
    fn signed_in_is_a_login_that_renews_itself_or_a_key() {
        assert!(signed_in(&json!({"tokens": {"refresh_token": "r"}, "OPENAI_API_KEY": null})));
        assert!(signed_in(&json!({"OPENAI_API_KEY": "sk"})));
        for no in [json!({"tokens": {"refresh_token": ""}}), json!({}), json!("x"), Value::Null] {
            assert!(!signed_in(&no), "{no}");
        }
    }
}
