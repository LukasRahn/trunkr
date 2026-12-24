//! The config the app runs on: loaded once at startup from the native data folder. Whatever goes
//! wrong there, the app starts — on defaults.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use manifold_config::paths::{CONFIG_FILE, native_dir};
use manifold_config::repair::{Config, Platform};
use manifold_config::store::{ConfigFile, Fallback};
use manifold_secrets::SafeStorage;

/// The loaded config as a gpui global, set before the window opens. The features with settings
/// read it from here.
pub struct AppConfig(pub ConfigFile);

impl gpui::Global for AppConfig {}

/// A switch in `settings`; the repair on load makes sure it is a boolean, so `default` only
/// applies where there is no config at all (a window without one, a test).
pub fn setting(cx: &gpui::App, key: &str, default: bool) -> bool {
    setting_value(cx, key).and_then(|v| v.as_bool()).unwrap_or(default)
}

/// A value in `settings`, as the repaired config has it.
pub fn setting_value<'a>(cx: &'a gpui::App, key: &str) -> Option<&'a serde_json::Value> {
    settings(cx)?.get(key)
}

/// The config's `settings`, none where there is no config.
pub fn settings(cx: &gpui::App) -> Option<&serde_json::Value> {
    cx.try_global::<AppConfig>()?.0.config.get("settings")
}

/// A top-level list of the config (`sshProfiles`, …), empty when there is none.
pub fn list(cx: &gpui::App, key: &str) -> Vec<serde_json::Value> {
    let list = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get(key)?.as_array().cloned());
    list.unwrap_or_default()
}

/// Profile `p` as this device connects with it: its own key file in place of the synced one where
/// it picked one (#569, `manifold_core::ssh::with_device_key`).
pub fn on_this_device(cx: &gpui::App, p: &serde_json::Value) -> serde_json::Value {
    manifold_core::ssh::with_device_key(p, settings(cx))
}

/// `sshProfiles` as this device connects with them ([`on_this_device`]): what every ssh started
/// from a profile reads. Settings shows and saves the synced ones ([`list`]).
pub fn ssh_profiles(cx: &gpui::App) -> Vec<serde_json::Value> {
    list(cx, "sshProfiles").iter().map(|p| on_this_device(cx, p)).collect()
}

/// Sets `settings.<key>` and saves the config, as Electron's `updateConfig` does. A config that
/// could not be read at startup is never written over (see `ConfigFile::save`).
pub fn set_setting(cx: &mut gpui::App, key: &str, value: serde_json::Value) {
    save_setting(cx, key, value);
}

/// [`set_setting`], and whether it is saved on disk now: `false` keeps it in this run only.
pub fn save_setting(cx: &mut gpui::App, key: &str, value: serde_json::Value) -> bool {
    if !cx.has_global::<AppConfig>() {
        return false;
    }
    let file = &mut cx.global_mut::<AppConfig>().0;
    let Some(settings) = file.config.get_mut("settings").and_then(|s| s.as_object_mut()) else {
        return false;
    };
    settings.insert(key.to_owned(), value);
    match file.save(&file.config) {
        Ok(true) => true,
        Ok(false) => {
            log::warn!("settings.{key} not saved: the config is not ours to write");
            false
        }
        Err(e) => {
            log::error!("settings.{key} not saved: {e}");
            false
        }
    }
}

/// Settings set at once, for what must not go on without them: they hold only once they are
/// saved. An error leaves them as they were.
pub fn set_settings_saved<const N: usize>(
    cx: &mut gpui::App,
    values: [(&str, serde_json::Value); N],
) -> Result<(), String> {
    let file = cx.try_global::<AppConfig>().map(|c| &c.0).ok_or(NOT_SAVED)?;
    let next = saved_with(file, values)?;
    cx.global_mut::<AppConfig>().0.config = next;
    Ok(())
}

/// [`set_settings_saved`] in `file`, for the start, before the app has it.
pub fn save_settings<const N: usize>(
    file: &mut ConfigFile,
    values: [(&str, serde_json::Value); N],
) -> Result<(), String> {
    file.config = saved_with(file, values)?;
    Ok(())
}

const NOT_SAVED: &str = "the settings cannot be saved";

/// `file`'s config with `values` in its settings, once that is saved.
fn saved_with<const N: usize>(
    file: &ConfigFile,
    values: [(&str, serde_json::Value); N],
) -> Result<Config, String> {
    let mut next = file.config.clone();
    let settings = next.get_mut("settings").and_then(|s| s.as_object_mut()).ok_or(NOT_SAVED)?;
    for (key, value) in values {
        settings.insert(key.to_owned(), value);
    }
    match file.save(&next) {
        Ok(true) => Ok(next),
        Ok(false) => Err(NOT_SAVED.into()),
        Err(e) => Err(format!("{NOT_SAVED}: {e}")),
    }
}

/// The folder the app keeps its own files in (the picker's recent list, the repo trust): the one
/// its config came from, so a run with `--data-dir` leaves the user's folder alone. `None` when
/// the config has no file behind it, and nothing is saved then either.
pub fn data_dir(cx: &gpui::App) -> Option<PathBuf> {
    folder_of(cx.try_global::<AppConfig>().map(|c| &c.0))
}

fn folder_of(file: Option<&ConfigFile>) -> Option<PathBuf> {
    file?.path()?.parent().map(Path::to_path_buf)
}

/// `--data-dir`: the config in `dir` (created if needed).
pub fn load_isolated(dir: &Path) -> ConfigFile {
    let p = Platform::current();
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::error!("--data-dir {}: {e}", dir.display());
    }
    ConfigFile::open(&dir.join(CONFIG_FILE), p)
}

/// The config in the app's own data folder. The Electron app's folder is never read (#1127): a
/// first start runs on defaults and asks nothing.
pub fn load() -> ConfigFile {
    let p = Platform::current();
    match native_dir() {
        Some(native) => load_from(&native, p),
        None => {
            log::warn!("this system has no config folder: running on defaults, saving nothing");
            ConfigFile::detached(p)
        }
    }
}

pub(crate) fn load_from(native: &Path, p: Platform) -> ConfigFile {
    if let Err(e) = std::fs::create_dir_all(native) {
        log::error!("could not set up {}: {e}", native.display());
    }
    let file = ConfigFile::open(&native.join(CONFIG_FILE), p);
    match file.fallback {
        Fallback::None => {}
        Fallback::Missing => log::warn!("no config yet, running on defaults"),
        // Visible without RUST_LOG (env_logger shows errors only by default).
        _ => log::error!("config: {:?}, running on defaults", file.fallback),
    }
    file
}

/// What the window says once it opens when the config it runs on is not the user's: the file
/// could not be read or was damaged (the app runs on defaults). The log has the details; `None`
/// when all is well.
pub fn load_warning(cx: &gpui::App) -> Option<String> {
    startup_warning(&cx.try_global::<AppConfig>()?.0.fallback)
}

fn startup_warning(fallback: &Fallback) -> Option<String> {
    match fallback {
        Fallback::Unreadable => {
            Some("Settings file not readable. Using defaults, not saving".into())
        }
        Fallback::Corrupt { backup: None } => {
            Some("Settings file damaged. Using defaults, not saving".into())
        }
        Fallback::Corrupt { backup: Some(bak) } => {
            let name = bak.file_name().map(|n| n.to_string_lossy().into_owned());
            Some(format!("Settings file damaged. Using defaults, old one kept as {}", name?))
        }
        Fallback::None | Fallback::Missing => None,
    }
}

/// The commands that run on this device without a question (#500): the config's sealed ones as
/// the start opened them ([`confirmed_at_start`]), and each one confirmed since. Read only from
/// here while the app runs; the workspace's launcher follows it.
#[derive(Default)]
pub struct Confirmed(pub Vec<String>);

impl gpui::Global for Confirmed {}

/// The commands confirmed on this device at the start, and the config to save when that dropped
/// an entry: each entry that opens with this data folder's `keystore` (#864,
/// `confirmed_commands::at_start`). `None` (no keystore, or none to be had): nothing counts.
pub fn confirmed_at_start(
    config: &Config,
    keystore: Option<&SafeStorage>,
) -> (Option<Config>, Vec<String>) {
    let keystore = keystore.filter(|k| k.is_available());
    let open = keystore.map(|k| move |enc: &str| Some(k.decrypt_string(enc).ok()?.to_string()));
    let open = open.as_ref().map(|f| f as &dyn Fn(&str) -> Option<String>);
    manifold_core::confirmed_commands::at_start(config, open)
}

/// [`Confirmed`]'s commands (fingerprints).
pub fn confirmed_here(cx: &gpui::App) -> &[String] {
    cx.try_global::<Confirmed>().map(|c| c.0.as_slice()).unwrap_or_default()
}

/// Commands the user typed, picked or agreed to here run from now on (#500): at once
/// ([`Confirmed`]), and at the next starts once sealed with this device's key into the
/// device-local `settings.confirmedCommands` (#864). Nothing is written when all are in already.
/// shortcut: without an OS keystore nothing is written, so each start asks once per command
/// again; keep them some other way if a system without one turns up.
pub fn confirm_commands<'a>(cx: &mut gpui::App, commands: impl IntoIterator<Item = &'a str>) {
    let new = manifold_core::confirmed_commands::unconfirmed(confirmed_here(cx), commands);
    if new.is_empty() {
        return;
    }
    cx.default_global::<Confirmed>().0.extend(new.iter().cloned());
    let key = keystore(true, cx);
    let Some(config) = cx.try_global::<AppConfig>().map(|c| &c.0.config) else { return };
    let seal = |plain: &str| key.as_ref()?.encrypt_string(plain).ok();
    let next = manifold_core::confirmed_commands::confirm(config, &new, seal);
    if next != *config {
        update(cx, |_| next);
    }
}

/// Whether `command` runs on this device without a question (#500): blank, or confirmed here.
pub fn confirmed(cx: &gpui::App, command: &str) -> bool {
    manifold_core::confirmed_commands::runs(confirmed_here(cx), command)
}

/// The keystore of this run's data folder (`--data-dir` too), as a password is stored with.
/// `create`: a folder without a key gets one.
#[cfg(not(test))]
pub fn keystore(create: bool, cx: &gpui::App) -> Option<Arc<SafeStorage>> {
    let dir = data_dir(cx)?;
    let storage = if create { SafeStorage::open(&dir) } else { SafeStorage::open_read_only(&dir) };
    storage.ok().filter(SafeStorage::is_available).map(Arc::new)
}

/// A test's keystore: only its own key, where it set one. The data folder's would be the OS
/// keystore's on Linux and macOS, which a test leaves alone.
#[cfg(test)]
pub fn keystore(_create: bool, cx: &gpui::App) -> Option<Arc<SafeStorage>> {
    cx.try_global::<TestKeystore>().map(|TestKeystore(storage)| storage.clone())
}

/// A key that lives as long as the test (`SafeStorage::with_random_key`), for what
/// [`keystore`] opens.
#[cfg(test)]
pub struct TestKeystore(pub Arc<SafeStorage>);
#[cfg(test)]
impl gpui::Global for TestKeystore {}

/// A command saved from a field (#500): confirmed only when it is not what the field showed when
/// it was filled. `shown` is read back from the field, which changes line breaks, never the stored
/// value: a synced command saved untouched (or after a sync changed it meanwhile) still waits.
pub fn confirm_typed(cx: &mut gpui::App, shown: &str, typed: &str) {
    if manifold_core::confirmed_commands::edited(shown, typed) {
        confirm_commands(cx, [typed]);
    }
}

/// Changes the config and saves it right away (Electron's `updateConfig`). A failed save is
/// logged; the change stays in memory, so the session goes on with it, and the autosave writes
/// it again on its next tick (`Saver::failed`).
pub fn update(cx: &mut gpui::App, change: impl FnOnce(&Config) -> Config) {
    let _ = update_saved(cx, change);
}

/// [`update`]: `Ok(true)` when the file on disk holds the change, `Ok(false)` when nothing was
/// written (no config, or a file this app does not write over), an error when the write failed.
pub fn update_saved(
    cx: &mut gpui::App,
    change: impl FnOnce(&Config) -> Config,
) -> std::io::Result<bool> {
    if !cx.has_global::<AppConfig>() {
        return Ok(false);
    }
    let file = &mut cx.global_mut::<AppConfig>().0;
    file.config = change(&file.config);
    file.save(&file.config).inspect_err(|e| log::error!("could not save the config: {e}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{load_from, startup_warning};
    use manifold_config::paths::{CONFIG_FILE, TRUST_FILE};
    use manifold_config::repair::{Platform, default_config};
    use manifold_config::store::{ConfigFile, Fallback};
    use std::fs;
    use std::path::{Path, PathBuf};

    const WIN: Platform = Platform::Windows;

    /// The Electron app's data folder beside the native one, as a computer it ran on has it: a
    /// config, a key, a trust list and a sync vault.
    pub(crate) fn electrons_folder(root: &Path) -> PathBuf {
        let electron = root.join("manifold");
        fs::create_dir_all(electron.join("sync-vaults")).unwrap();
        fs::write(electron.join(CONFIG_FILE), r#"{"settings": {"theme": "nord"}}"#).unwrap();
        fs::write(electron.join(TRUST_FILE), r#"{"version": 1, "trusted": ["/x"]}"#).unwrap();
        let state = r#"{"os_crypt": {"encrypted_key": "RFBBUEkAAAA="}}"#;
        fs::write(electron.join("Local State"), state).unwrap();
        let vault = electron.join("sync-vaults").join("0123456789abcdef0123456789abcdef.json");
        fs::write(vault, "{}").unwrap();
        electron
    }

    /// Every file under `dir` with its bytes, by path.
    pub(crate) fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(snapshot(&path));
            } else {
                files.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
        files.sort();
        files
    }

    #[test]
    fn a_config_that_is_not_the_users_is_said_at_start() {
        assert_eq!(startup_warning(&Fallback::None), None);
        assert_eq!(startup_warning(&Fallback::Missing), None);
        let unreadable = startup_warning(&Fallback::Unreadable).unwrap();
        assert!(unreadable.contains("not readable") && unreadable.contains("not saving"));
        let kept = startup_warning(&Fallback::Corrupt { backup: None }).unwrap();
        assert!(kept.contains("damaged") && kept.contains("not saving"));
        let bak = PathBuf::from("dir").join(format!("{CONFIG_FILE}.bak"));
        let moved = startup_warning(&Fallback::Corrupt { backup: Some(bak) }).unwrap();
        assert!(moved.ends_with(&format!("kept as {CONFIG_FILE}.bak")), "{moved}");
    }

    /// #1127: WHEN the app starts on a computer that has an old Electron data folder THEN it
    /// does not read that folder: nothing of it comes over, and it stays as it was. Also where an
    /// earlier version left an import pending (`electron-import-pending`, the user's Import).
    #[test]
    fn a_start_beside_an_old_electron_folder_reads_nothing_of_it() {
        let root = tempfile::tempdir().unwrap();
        let electron = electrons_folder(root.path());
        let before = snapshot(&electron);
        let native = root.path().join("manifold-native");
        let file = load_from(&native, WIN);
        assert_eq!(file.fallback, Fallback::Missing);
        assert_eq!(file.config, default_config(WIN));
        assert_eq!(snapshot(&native), vec![], "nothing came over");
        fs::write(native.join(CONFIG_FILE), r#"{"settings": {"theme": "ocean"}}"#).unwrap();
        fs::write(native.join("electron-import-pending"), "import").unwrap();
        let file = load_from(&native, WIN);
        assert_eq!(file.config["settings"]["theme"], "ocean");
        assert!(!native.join(TRUST_FILE).exists() && !native.join("sync-vaults").exists());
        assert_eq!(snapshot(&electron), before, "Electron's folder is as it was");
    }

    /// #1127: WHEN the app starts on a new computer THEN it starts with empty settings, and says
    /// nothing about them.
    #[test]
    fn a_first_start_on_a_new_computer_runs_on_empty_settings() {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("manifold-native");
        let file = load_from(&native, WIN);
        assert_eq!(file.fallback, Fallback::Missing);
        assert_eq!(file.config, default_config(WIN));
        assert_eq!(startup_warning(&file.fallback), None);
        assert_eq!(file.path(), Some(native.join(CONFIG_FILE).as_path()));
        assert!(native.is_dir(), "its folder is made, for the first save");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1, "and nothing else");
    }

    #[test]
    fn a_folder_that_cannot_be_created_still_starts_on_defaults() {
        let root = tempfile::tempdir().unwrap();
        // A file where a parent folder should be: creating the native folder fails.
        let blocker = root.path().join("blocker");
        fs::write(&blocker, "").unwrap();
        let file = load_from(&blocker.join("manifold-native"), WIN);
        assert_eq!(file.config, default_config(WIN));
        assert!(file.save(&file.config).is_err());
    }

    #[test]
    fn the_apps_own_files_go_beside_the_config_it_runs_on() {
        let root = tempfile::tempdir().unwrap();
        let isolated = super::load_isolated(&root.path().join("check"));
        assert_eq!(super::folder_of(Some(&isolated)), Some(root.path().join("check")));
        // No file behind the config, or no config: no folder, so nothing is written anywhere.
        assert_eq!(super::folder_of(Some(&ConfigFile::detached(WIN))), None);
        assert_eq!(super::folder_of(None), None);
    }
}
