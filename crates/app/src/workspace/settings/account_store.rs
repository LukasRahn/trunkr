//! The Claude accounts in the config (`claudeAccounts`): an added one with its private profile
//! folder or its encrypted key, and a removed one.

use gpui::App;
use manifold_config::paths::{create_private_dir, manifold_home};
use manifold_config::repair::Config;
use manifold_core::workspaces::validate_unique_name;
use manifold_pulse::accounts::profile_dir;
use manifold_secrets::{SafeStorage, encrypt_secret};
use serde_json::{Value, json};

use super::{accounts, text};
use crate::config::data_dir;

/// A new Claude account (Electron's `claudeAccounts:prepare` and the add after it): a login
/// account gets its private profile folder, an API-key account its key, encrypted with the
/// keystore and never stored without it. Refused with the reason to show.
/// Adds an account; its id.
pub(super) fn add_account(
    name: &str,
    api_key: Option<&str>,
    cx: &mut App,
) -> Result<String, String> {
    let list = accounts(cx);
    let names: Vec<&str> = list.iter().map(|a| text(a, "name")).collect();
    if let Some(problem) = validate_unique_name(name, &names, "account") {
        return Err(problem);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let kind = if api_key.is_some() { "api-key" } else { "login" };
    let mut account = json!({"id": &id, "name": name.trim(), "kind": kind});
    match api_key {
        // Electron's `encryptSecret`: trimmed as JavaScript trims (a BOM goes), empty refused
        // first, and never stored without the keystore.
        Some(key) => {
            let storage = data_dir(cx).and_then(|dir| SafeStorage::open(&dir).ok());
            let storage = storage.unwrap_or_else(SafeStorage::unavailable);
            let enc =
                encrypt_secret(&storage, key, "Enter the API key").map_err(|e| e.to_string())?;
            account["apiKeyEnc"] = json!(enc);
        }
        None => {
            let dir = manifold_home().and_then(|home| profile_dir(&home, &id));
            let dir = dir.ok_or("Could not create the account")?;
            create_private_dir(&dir).map_err(|e| format!("Could not create the account: {e}"))?;
        }
    }
    crate::config::update(cx, |c| with_account(c, account));
    Ok(id)
}

fn with_account(config: &Config, account: Value) -> Config {
    let mut next = config.clone();
    match next.get_mut("claudeAccounts").and_then(Value::as_array_mut) {
        Some(list) => list.push(account),
        None => {
            next.insert("claudeAccounts".into(), json!([account]));
        }
    }
    next
}

/// Account `id` gone (Electron's `onAccountRemove`), and the default with it if it was that one.
/// Its folder stays on disk.
pub(super) fn without_account(config: &Config, id: &str) -> Config {
    let mut next = config.clone();
    if let Some(list) = next.get_mut("claudeAccounts").and_then(Value::as_array_mut) {
        list.retain(|a| text(a, "id") != id);
    }
    if let Some(settings) = next.get_mut("settings").and_then(Value::as_object_mut)
        && settings.get("defaultClaudeAccountId").and_then(Value::as_str) == Some(id)
    {
        settings.insert("defaultClaudeAccountId".into(), Value::Null);
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(v: Value) -> Config {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn removing_an_account_drops_it_and_the_default_on_it() {
        let c = config(json!({
            "claudeAccounts": [{"id": "a", "name": "A"}, {"id": "b", "name": "B"}],
            "settings": {"defaultClaudeAccountId": "a", "theme": "nord"}
        }));
        let next = without_account(&c, "a");
        assert_eq!(next["claudeAccounts"], json!([{"id": "b", "name": "B"}]));
        assert_eq!(next["settings"], json!({"defaultClaudeAccountId": null, "theme": "nord"}));
        // Another account's removal leaves the default alone.
        assert_eq!(without_account(&c, "b")["settings"]["defaultClaudeAccountId"], "a");
    }

    #[test]
    fn a_new_account_joins_the_list_or_starts_it() {
        let first = with_account(&config(json!({})), json!({"id": "a"}));
        assert_eq!(first["claudeAccounts"], json!([{"id": "a"}]));
        let second = with_account(&first, json!({"id": "b"}));
        assert_eq!(second["claudeAccounts"], json!([{"id": "a"}, {"id": "b"}]));
    }

    /// #434: a key copied from a file saved with a BOM is stored without it (JavaScript's trim),
    /// or every request of the pane's `ANTHROPIC_API_KEY` is refused. DPAPI needs no keystore
    /// service: Windows only.
    #[cfg(windows)]
    #[gpui::test]
    fn an_api_key_is_trimmed_as_javascript_trims_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(manifold_config::paths::CONFIG_FILE);
        let platform = manifold_config::repair::Platform::current();
        let file = manifold_config::store::ConfigFile::open(&path, platform);
        cx.update(|cx| cx.set_global(crate::config::AppConfig(file)));
        let id = cx.update(|cx| add_account("Key", Some("\u{feff}sk-test \n"), cx)).unwrap();
        let enc = cx.update(|cx| {
            let account = accounts(cx).into_iter().find(|a| text(a, "id") == id).unwrap();
            text(&account, "apiKeyEnc").to_owned()
        });
        let storage = SafeStorage::open_read_only(dir.path()).unwrap();
        assert_eq!(*storage.decrypt_string(&enc).unwrap(), "sk-test");
        let empty = cx.update(|cx| add_account("Blank", Some("\u{feff} "), cx));
        assert_eq!(empty, Err("Enter the API key".to_owned()));
    }
}
