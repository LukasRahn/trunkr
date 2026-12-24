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
//! The data folder can come from the app under its former name, with that app's plugin beside ours:
//! it goes, but not while the folder is still that app's own, which may run on it again. There the
//! plugin itself sees to it that one of the two answers.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use trunkr_core::names;

use trunkr_config::atomic::write_atomic;

/// The plugin, kept in sync with its tests (`opencode-plugin.test.mjs`).
pub const PLUGIN_JS: &str = include_str!("../opencode-plugin.js");

/// The pane variable that points OpenCode at the plugin's folder.
pub const CONFIG_DIR_VAR: &str = "OPENCODE_CONFIG_DIR";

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
        let _ = fs::remove_file(dir.join(names::FORMER_OPENCODE_PLUGIN));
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
    let ours = [names::OPENCODE_PLUGIN, names::FORMER_OPENCODE_PLUGIN];
    ours.iter().any(|plugin| plugins.join(plugin).is_file())
}

#[cfg(test)]
mod tests {
    use super::{PLUGIN_JS, config_dir, install, may_set};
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
            let former = dir.join("plugins").join(names::FORMER_OPENCODE_PLUGIN);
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
        for plugin in [names::OPENCODE_PLUGIN, names::FORMER_OPENCODE_PLUGIN] {
            let dir = tempfile::tempdir().unwrap();
            assert!(!may_set(dir.path().to_str()));
            fs::create_dir(dir.path().join("plugins")).unwrap();
            fs::write(dir.path().join("plugins").join(plugin), "").unwrap();
            assert!(may_set(dir.path().to_str()), "{plugin}");
        }
    }
}
