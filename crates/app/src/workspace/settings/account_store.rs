//! The accounts in the config, those of one agent at a time (`trunkr_pulse::accounts`): an added
//! one with its private folder or its encrypted key, a removed one, their order, and which of them
//! the new panes use.

use gpui::App;
use serde_json::{Value, json};
use trunkr_config::paths::{create_private_dir, trunkr_home};
use trunkr_config::repair::Config;
use trunkr_core::own_login;
use trunkr_pulse::accounts::{account_dir, account_key, accounts_of, agent_of, list_of};
use trunkr_pulse::codex;
use trunkr_secrets::{SafeStorage, encrypt_secret};

use super::{config_of, text};
use crate::config::{data_dir, set_setting, setting_value};

/// `agent`'s accounts, in the user's order.
pub(super) fn accounts(agent: &str, cx: &App) -> Vec<Value> {
    config_of(cx).map(|config| accounts_of(config, agent)).unwrap_or_default()
}

/// Whether an account can be called `name` beside those of `list` and the agent's own login; else why not.
pub(super) fn check_name(name: &str, list: &[Value]) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    let same = |other: &str| other.to_lowercase() == name.to_lowercase();
    if own_login::is_like(name) || list.iter().any(|account| same(text(account, "name"))) {
        return Err(format!("\u{201c}{name}\u{201d} exists already"));
    }
    Ok(())
}

/// A new account of `agent`, and its id: a login gets its private folder, an API key is encrypted
/// with the keystore and never stored without it. Refused with the reason to show.
pub(super) fn add_account(
    agent: &str,
    name: &str,
    api_key: Option<&str>,
    cx: &mut App,
) -> Result<String, String> {
    check_name(name, &accounts(agent, cx))?;
    if agent == "codex" {
        codex::check(&crate::agents::system_homes().codex)?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let kind = if api_key.is_some() { "api-key" } else { "login" };
    let mut account = json!({"id": &id, "name": name.trim(), "kind": kind});
    if agent_of(&account) != agent {
        account["agent"] = json!(agent);
    }
    match api_key {
        // Trimmed as JavaScript trims (a BOM goes), empty refused first, and never stored without
        // the keystore.
        Some(key) => {
            let storage = data_dir(cx).and_then(|dir| SafeStorage::open(&dir).ok());
            let storage = storage.unwrap_or_else(SafeStorage::unavailable);
            let enc =
                encrypt_secret(&storage, key, "Enter the API key").map_err(|e| e.to_string())?;
            account["apiKeyEnc"] = json!(enc);
        }
        None => {
            let failed = |why: String| format!("Could not create the account's folder: {why}");
            let dir = trunkr_home().and_then(|home| account_dir(&home, agent, &id));
            let dir = dir.ok_or_else(|| failed("no home folder".into()))?;
            create_private_dir(&dir).map_err(|e| failed(e.to_string()))?;
        }
    }
    crate::config::update(cx, |c| with_account(c, agent, account));
    Ok(id)
}

fn with_account(config: &Config, agent: &str, account: Value) -> Config {
    let mut next = config.clone();
    match next.get_mut(list_of(agent)).and_then(Value::as_array_mut) {
        Some(list) => list.push(account),
        None => {
            next.insert(list_of(agent).into(), json!([account]));
        }
    }
    next
}

/// Account `id` of `agent` gone, with what was set for it: new panes that used it use its own login, and
/// nothing is remembered of when it takes over. Its folder stays on the disk.
pub(super) fn without_account(config: &Config, agent: &str, id: &str) -> Config {
    let mut next = config.clone();
    if let Some(list) = next.get_mut(list_of(agent)).and_then(Value::as_array_mut) {
        list.retain(|a| agent_of(a) != agent || text(a, "id") != id);
    }
    let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut) else {
        return next;
    };
    if agent == "claude" && settings.get("defaultClaudeAccountId").is_some_and(|set| set == id) {
        settings.insert("defaultClaudeAccountId".into(), Value::Null);
    }
    if let Some(defaults) = settings.get_mut("defaultAccounts").and_then(Value::as_object_mut)
        && defaults.get(agent).is_some_and(|set| set == id)
    {
        defaults.shift_remove(agent);
    }
    if let Some(full) = settings.get_mut("failoverAccounts").and_then(Value::as_object_mut) {
        full.shift_remove(&account_key(agent, Some(id)));
    }
    next
}

/// Account `id` of `agent` one place `up` or down among that agent's.
pub(super) fn moved(config: &Config, agent: &str, id: &str, up: bool) -> Config {
    let mut next = config.clone();
    let Some(list) = next.get_mut(list_of(agent)).and_then(Value::as_array_mut) else {
        return next;
    };
    let own: Vec<usize> = (0..list.len()).filter(|&i| agent_of(&list[i]) == agent).collect();
    let Some(at) = own.iter().position(|&i| text(&list[i], "id") == id) else { return next };
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    if let Some(&to) = to.and_then(|to| own.get(to)) {
        list.swap(own[at], to);
    }
    next
}

/// The account `agent`'s new panes use from now on; `None`: its own login.
pub(super) fn set_default(agent: &str, id: Option<&str>, cx: &mut App) {
    match agent {
        "claude" => set_setting(cx, "defaultClaudeAccountId", json!(id)),
        _ => set_entry(cx, "defaultAccounts", agent, id.map(|id| json!(id))),
    }
}

/// `settings.<setting>.<key>` set to `value`, or taken out.
pub(super) fn set_entry(cx: &mut App, setting: &str, key: &str, value: Option<Value>) {
    let entries = setting_value(cx, setting).and_then(Value::as_object);
    let mut entries = entries.cloned().unwrap_or_default();
    match value {
        Some(value) => entries.insert(key.into(), value),
        None => entries.shift_remove(key),
    };
    set_setting(cx, setting, Value::Object(entries));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(v: Value) -> Config {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn removing_an_account_drops_it_and_what_was_set_for_it() {
        let c = config(json!({
            "claudeAccounts": [{"id": "a", "name": "A"}, {"id": "b", "name": "B"}],
            "agentAccounts": [{"id": "c", "agent": "codex"}, {"id": "o", "agent": "opencode"}],
            "settings": {
                "defaultClaudeAccountId": "a",
                "defaultAccounts": {"codex": "c", "opencode": "o"},
                "failoverAccounts": {"a": false, "c": false, "codex:system": false}
            }
        }));
        let next = without_account(&c, "claude", "a");
        assert_eq!(next["claudeAccounts"], json!([{"id": "b", "name": "B"}]));
        assert_eq!(next["agentAccounts"], c["agentAccounts"]);
        let settings = &next["settings"];
        assert_eq!(settings["defaultClaudeAccountId"], Value::Null);
        assert_eq!(settings["defaultAccounts"], c["settings"]["defaultAccounts"]);
        assert_eq!(settings["failoverAccounts"], json!({"c": false, "codex:system": false}));
        // Another account's removal leaves the default alone.
        assert_eq!(without_account(&c, "claude", "b")["settings"], c["settings"]);

        let next = without_account(&c, "codex", "c");
        assert_eq!(next["agentAccounts"], json!([{"id": "o", "agent": "opencode"}]));
        assert_eq!(next["claudeAccounts"], c["claudeAccounts"]);
        let settings = &next["settings"];
        assert_eq!(settings["defaultAccounts"], json!({"opencode": "o"}));
        assert_eq!(settings["failoverAccounts"], json!({"a": false, "codex:system": false}));
        assert_eq!(settings["defaultClaudeAccountId"], "a");
    }

    #[test]
    fn a_new_account_joins_its_agents_list_or_starts_it() {
        let first = with_account(&config(json!({})), "claude", json!({"id": "a"}));
        assert_eq!(first["claudeAccounts"], json!([{"id": "a"}]));
        let second = with_account(&first, "claude", json!({"id": "b"}));
        assert_eq!(second["claudeAccounts"], json!([{"id": "a"}, {"id": "b"}]));
        let third = with_account(&second, "codex", json!({"id": "c", "agent": "codex"}));
        assert_eq!(third["claudeAccounts"], second["claudeAccounts"]);
        assert_eq!(third["agentAccounts"], json!([{"id": "c", "agent": "codex"}]));
    }

    /// Codex's and OpenCode's accounts share a list: one moves past those of its own agent only.
    #[test]
    fn an_account_moves_among_those_of_its_agent() {
        let of = |id: &str, agent: &str| json!({"id": id, "agent": agent});
        let list = [of("c", "codex"), of("o", "opencode"), of("d", "codex"), of("e", "codex")];
        let c = config(json!({"agentAccounts": list}));
        let ids = |c: &Config| {
            let ids = c["agentAccounts"].as_array().unwrap().iter().map(|a| text(a, "id"));
            ids.collect::<String>()
        };
        assert_eq!(ids(&moved(&c, "codex", "d", true)), "doce");
        assert_eq!(ids(&moved(&c, "codex", "d", false)), "coed");
        assert_eq!(ids(&moved(&c, "codex", "c", true)), "code", "the first stays");
        assert_eq!(ids(&moved(&c, "codex", "e", false)), "code", "the last stays");
        assert_eq!(ids(&moved(&c, "opencode", "o", true)), "code", "the only one stays");
        assert_eq!(ids(&moved(&c, "codex", "o", true)), "code", "another agent's");
    }

    #[test]
    fn a_name_is_wanted_and_taken_once() {
        let list = [json!({"name": "Work"})];
        assert_eq!(check_name(" Team ", &list), Ok(()));
        assert_eq!(check_name("  ", &list), Err("Enter a name".into()));
        let taken = |name: &str| check_name(name, &list).unwrap_err();
        assert_eq!(taken(" work "), "\u{201c}work\u{201d} exists already");
        assert_eq!(taken("System"), "\u{201c}System\u{201d} exists already");
    }

    /// #434: a key copied from a file saved with a BOM is stored without it (JavaScript's trim),
    /// or every request of the pane's `ANTHROPIC_API_KEY` is refused. DPAPI needs no keystore
    /// service: Windows only.
    #[cfg(windows)]
    #[gpui::test]
    fn an_api_key_is_trimmed_as_javascript_trims_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(trunkr_config::paths::CONFIG_FILE);
        let platform = trunkr_config::repair::Platform::current();
        let file = trunkr_config::store::ConfigFile::open(&path, platform);
        cx.update(|cx| cx.set_global(crate::config::AppConfig(file)));
        let add =
            |name: &str, key: &str| cx.update(|cx| add_account("claude", name, Some(key), cx));
        let id = add("Key", "\u{feff}sk-test \n").unwrap();
        assert_eq!(add("Blank", "\u{feff} "), Err("Enter the API key".to_owned()));
        let enc = cx.update(|cx| {
            let list = accounts("claude", cx);
            text(list.iter().find(|a| text(a, "id") == id).unwrap(), "apiKeyEnc").to_owned()
        });
        let storage = SafeStorage::open_read_only(dir.path()).unwrap();
        assert_eq!(*storage.decrypt_string(&enc).unwrap(), "sk-test");
    }
}
