//! OpenCode's status (#283): a plugin of ours, `opencode-plugin.js`, that
//! writes the Pulse line itself. OpenCode loads plugins from the folder `OPENCODE_CONFIG_DIR` names
//! on top of the user's own config, so the app keeps the plugin in a folder of its data folder and
//! names that folder only in its panes' environment. Nothing of OpenCode's own config is
//! written.
//!
//! An `OPENCODE_CONFIG_DIR` the user set is theirs: the app does not take it over, and OpenCode in
//! those panes reports nothing. OpenCode puts a `package.json`, `node_modules` and a `.gitignore`
//! into the folder at its start (measured), which is why the folder is one of its own.
//!
//! An OpenCode account has a data folder of its own (`XDG_DATA_HOME`), so its login is its own,
//! while `OPENCODE_DB` names System's database: every account sees every conversation, and nothing
//! has to be copied between them. The plugin gives the shells OpenCode starts the user's
//! `XDG_DATA_HOME` back, where other programs keep their data.
//!
//! The data folder can come from the app under its former name, with that app's plugin beside ours:
//! it goes, but not while the folder is still that app's own, which may run on it again. There the
//! plugin itself sees to it that one of the two answers.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use trunkr_core::names;

use trunkr_config::atomic::write_atomic;

/// The plugin, kept in sync with its tests (`opencode-plugin.test.mjs`).
pub const PLUGIN_JS: &str = include_str!("../opencode-plugin.js");

/// The pane variable that points OpenCode at the plugin's folder.
pub const CONFIG_DIR_VAR: &str = "OPENCODE_CONFIG_DIR";

/// The variable that names the folder programs keep their data in; OpenCode's own is
/// [`DATA_FOLDER`] in it.
pub const DATA_HOME_VAR: &str = "XDG_DATA_HOME";
/// Names OpenCode's database, the conversations.
pub const DB_VAR: &str = "OPENCODE_DB";
/// Logins given in the environment, over the ones in the file.
pub const AUTH_VAR: &str = "OPENCODE_AUTH_CONTENT";
pub const DATA_FOLDER: &str = "opencode";
/// The logins' file in OpenCode's data folder.
pub const AUTH_FILE: &str = "auth.json";
const DB_FILE: &str = "opencode.db";

/// Whether `auth` (an `auth.json`) holds a login with any provider.
pub fn signed_in(auth: &Value) -> bool {
    auth.as_object().is_some_and(|logins| !logins.is_empty())
}

/// System's database: the one the user names (`OPENCODE_DB`, a relative one below the data
/// folder), else the one in OpenCode's `data` folder.
pub fn system_db(data: &Path, named: Option<&str>) -> PathBuf {
    data.join(named.filter(|db| !db.is_empty()).unwrap_or(DB_FILE))
}

/// The database `db` made ready for an account's start: its folder is there (OpenCode makes only
/// the account's). `Err` when this OpenCode, one of another release channel, keeps its
/// conversations in a file of another name, which an account would not find.
pub fn prepare_db(db: &Path) -> Result<(), String> {
    let Some(folder) = db.parent().filter(|_| db.is_absolute()) else { return Ok(()) };
    let channels = |name: &str| name.starts_with("opencode-") && name.ends_with(".db");
    let elsewhere = || {
        let mut files = fs::read_dir(folder).into_iter().flatten().flatten();
        files.any(|file| file.file_name().to_str().is_some_and(channels))
    };
    if db.ends_with(DB_FILE) && !db.exists() && elsewhere() {
        return Err("This OpenCode keeps its data elsewhere".to_owned());
    }
    fs::create_dir_all(folder).map_err(|e| format!("Could not create OpenCode's data folder: {e}"))
}

/// The folder `OPENCODE_CONFIG_DIR` names: `opencode` in the data folder.
pub fn config_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("opencode")
}

/// Puts the plugin into `config_dir`'s `plugins` folder, unless it is there byte for byte. Atomic,
/// so OpenCode never loads half a file. The former app's goes, once the folder is no longer its.
pub fn install(config_dir: &Path) -> io::Result<()> {
    let dir = config_dir.join("plugins");
    let file = dir.join(names::OPENCODE_PLUGIN);
    let data = config_dir.parent().and_then(Path::file_name);
    if data.is_none_or(|name| name != names::OLD_DATA_DIR) {
        let _ = fs::remove_file(dir.join(names::OLD_OPENCODE_PLUGIN));
    }
    if fs::read(&file).is_ok_and(|b| b == PLUGIN_JS.as_bytes()) {
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    write_atomic(&file, PLUGIN_JS.as_bytes())
}

/// Whether the app's panes may get `OPENCODE_CONFIG_DIR`: only when the app's own environment has
/// none (`inherited`, a blank one counting as none), or has the folder of the app's panes it was
/// started from, of either name: that one holds the plugin.
pub fn may_set(inherited: Option<&str>) -> bool {
    let Some(dir) = inherited.map(str::trim).filter(|dir| !dir.is_empty()) else { return true };
    let plugins = Path::new(dir).join("plugins");
    let ours = [names::OPENCODE_PLUGIN, names::OLD_OPENCODE_PLUGIN];
    ours.iter().any(|plugin| plugins.join(plugin).is_file())
}

#[cfg(test)]
mod tests {
    use super::{PLUGIN_JS, config_dir, install, may_set, prepare_db, signed_in, system_db};
    use serde_json::{Value, json};
    use std::fs;
    use trunkr_core::names;

    #[test]
    fn the_plugin_goes_into_a_folder_of_the_data_folder_once() {
        let data = tempfile::tempdir().unwrap();
        let dir = config_dir(data.path());
        assert_eq!(dir, data.path().join("opencode"));
        install(&dir).unwrap();
        let file = dir.join("plugins").join(names::OPENCODE_PLUGIN);
        assert_eq!(fs::read_to_string(&file).unwrap(), PLUGIN_JS);
        // An old copy is put right; the same one is left as it is.
        fs::write(&file, "old").unwrap();
        install(&dir).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), PLUGIN_JS);
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        install(&dir).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);
    }

    /// A data folder taken over holds one plugin, ours; the former app's own folder keeps its.
    #[test]
    fn the_former_apps_plugin_goes_once_the_folder_is_ours() {
        let root = tempfile::tempdir().unwrap();
        for (data, stays) in [("taken-over", false), (names::OLD_DATA_DIR, true)] {
            let dir = config_dir(&root.path().join(data));
            let former = dir.join("plugins").join(names::OLD_OPENCODE_PLUGIN);
            // In place already, as at every start but the first.
            install(&dir).unwrap();
            fs::write(&former, "theirs").unwrap();
            install(&dir).unwrap();
            assert_eq!(former.is_file(), stays, "{data}");
            assert!(dir.join("plugins").join(names::OPENCODE_PLUGIN).is_file());
        }
    }

    #[test]
    fn the_plugin_writes_the_line_only_in_a_pane_and_names_opencode() {
        assert!(PLUGIN_JS.contains(names::PANE_ID_VAR));
        assert!(PLUGIN_JS.contains("isTTY"));
        assert!(PLUGIN_JS.contains("agent: 'opencode'"));
    }

    #[test]
    fn the_plugin_gives_the_shells_the_users_data_folder_back() {
        assert!(PLUGIN_JS.contains("'shell.env'"));
        assert!(PLUGIN_JS.contains(names::XDG_DATA_HOME_VAR));
        assert!(PLUGIN_JS.contains(super::DB_VAR));
    }

    #[test]
    fn accounts_share_systems_database_but_not_one_of_another_channel() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("opencode");
        let db = system_db(&data, None);
        assert_eq!(db, data.join("opencode.db"));
        assert_eq!(system_db(&data, Some("")), db);
        assert_eq!(system_db(&data, Some("work.db")), data.join("work.db"));
        let own = root.path().join("elsewhere").join("my.db");
        assert_eq!(system_db(&data, own.to_str()), own);

        assert_eq!(prepare_db(&db), Ok(()));
        assert!(data.is_dir(), "a first start on an account finds the folder");
        fs::write(data.join("opencode-local.db"), "").unwrap();
        assert!(prepare_db(&db).is_err());
        assert_eq!(prepare_db(&own), Ok(()), "the one the user names is meant");
        fs::write(&db, "").unwrap();
        assert_eq!(prepare_db(&db), Ok(()));
    }

    #[test]
    fn signed_in_is_a_login_with_any_provider() {
        assert!(signed_in(&json!({"openrouter": {"type": "api"}})));
        assert!(!signed_in(&json!({})) && !signed_in(&json!([1])) && !signed_in(&Value::Null));
    }

    /// Decision 4 of the spec: a folder the user set is respected.
    #[test]
    fn a_folder_the_user_set_is_theirs() {
        assert!(may_set(None));
        assert!(may_set(Some("")));
        assert!(may_set(Some("  ")));
        assert!(!may_set(Some("/home/me/oc")));
    }

    /// The app started from one of its own panes, or from one of the former app's: that pane's
    /// folder is not the user's.
    #[test]
    fn a_folder_inherited_from_a_pane_is_not_the_users() {
        for plugin in [names::OPENCODE_PLUGIN, names::OLD_OPENCODE_PLUGIN] {
            let dir = tempfile::tempdir().unwrap();
            assert!(!may_set(dir.path().to_str()));
            fs::create_dir(dir.path().join("plugins")).unwrap();
            fs::write(dir.path().join("plugins").join(plugin), "").unwrap();
            assert!(may_set(dir.path().to_str()), "{plugin}");
        }
    }
}
