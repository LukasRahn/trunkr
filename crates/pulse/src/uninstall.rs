//! "Delete my data" at the uninstall (#363): everything this app keeps for the user, deleted, the
//! Pulse hook's registration out first. Windows' uninstaller runs it as
//! `Trunkr.exe --delete-user-data` once the user said yes (`ci/installer/build/installer.nsh`:
//! never at an update, never at a silent uninstall); on Linux the user runs
//! `trunkr --delete-user-data` before `apt remove` (`ci/linux/README.md`).
//!
//! What stays: the data folder of the app's predecessor (`predecessor_dir`, never written, not even
//! here), the OS keystore entry on Linux and macOS, and what the account and Sync keep on the
//! server.

use std::fs::{self, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use trunkr_core::names;

use trunkr_config::instance::LOCK_FILE;
use trunkr_config::paths::is_within;

use crate::hooks;

/// The hook's folder in a Claude folder: the hook copy and its usage cache (`hooks::MARKER`).
const HOOK_DIR: &str = hooks::MARKER;
/// The login profiles' folder in the Trunkr home (`accounts::profile_dir`).
const PROFILES_DIR: &str = "claude-profiles";
/// How long the data folder's delete tries again on Windows: what `Targets::before` ended lets go
/// of its files a moment later (a kept terminal's holder runs from a copy in it, #806), and its
/// console host only once every program on it closed, which Windows gives 5 s.
const IN_USE_WAIT: Duration = Duration::from_secs(10);

/// What gets deleted, each `None` when this user has no such place.
#[derive(Debug, Default, Clone)]
pub struct Targets {
    /// The data folder (`trunkr_config::paths::native_dir`).
    pub data_dir: Option<PathBuf>,
    /// The updater's folder (in `%LOCALAPPDATA%` on Windows).
    pub updater_dir: Option<PathBuf>,
    /// The app's folder in the home folder: the Claude login profiles (logins, transcripts, memory) and the prompt
    /// queues.
    pub trunkr_home: Option<PathBuf>,
    /// The Claude folder the hook is registered in (`~/.claude`, or the inherited
    /// `CLAUDE_CONFIG_DIR`). Only our registration and our hook folder go, the folder stays.
    pub claude_dir: Option<PathBuf>,
    /// The predecessor's data folder: neither it, nor anything in it, nor a folder holding it is
    /// deleted.
    pub predecessor_dir: Option<PathBuf>,
    /// Runs with `data_dir` once the app was found not running, before anything is deleted: ends
    /// what runs on from the data folder (kept terminals' holders, #806).
    pub before: Option<fn(&Path)>,
}

/// Why nothing was deleted.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The app runs on this data folder; it would write the config back right away.
    Running,
    /// A place is not one of ours (wrong name, or the predecessor's folder in or around it).
    NotOurs(PathBuf),
}

/// What a run did.
#[derive(Debug, Default)]
pub struct Report {
    /// What is gone (or was never there).
    pub deleted: Vec<PathBuf>,
    /// What could not be deleted, and why.
    pub failed: Vec<(PathBuf, String)>,
}

impl Report {
    fn note(&mut self, path: PathBuf, done: io::Result<()>) {
        match done {
            Ok(()) => self.deleted.push(path),
            Err(e) => self.failed.push((path, e.to_string())),
        }
    }
}

/// Deletes `targets`: first the hook's registration out of every login profile and the Claude
/// folder (Claude Code would report a missing hook in every session otherwise), then the hook
/// folder, the Trunkr home, the data folder and the updater's folder. Nothing at all when a
/// place is not ours or the app runs.
pub fn delete_user_data(targets: &Targets) -> Result<Report, Refused> {
    let named = [
        (&targets.data_dir, names::DATA_DIR),
        (&targets.updater_dir, names::UPDATER_DIR),
        (&targets.trunkr_home, names::HOME_DIR),
    ];
    let hook_dir = targets.claude_dir.as_ref().map(|d| d.join(HOOK_DIR));
    for (path, name) in named {
        if let Some(path) = path
            && path.file_name().and_then(|n| n.to_str()) != Some(name)
        {
            return Err(Refused::NotOurs(path.clone()));
        }
    }
    let doomed = named.iter().filter_map(|(p, _)| p.as_ref()).chain(&hook_dir);
    if let Some(before) = &targets.predecessor_dir {
        for path in doomed {
            if overlaps(path, before) {
                return Err(Refused::NotOurs(path.clone()));
            }
        }
    }
    if let Some(dir) = &targets.data_dir
        && is_running(dir)
    {
        return Err(Refused::Running);
    }
    if let (Some(before), Some(dir)) = (targets.before, &targets.data_dir) {
        before(dir);
    }

    let mut report = Report::default();
    unhook(targets, &mut report);
    for path in
        [&targets.trunkr_home, &targets.data_dir, &targets.updater_dir].into_iter().flatten()
    {
        let wait =
            if Some(path) == targets.data_dir.as_ref() { IN_USE_WAIT } else { Duration::ZERO };
        report.note(path.clone(), remove_tree_within(path, wait));
    }
    Ok(report)
}

/// [`remove_tree`], tried again on Windows within `wait` while it fails: a file still in use
/// (a program that just ended ran from it) goes once it is let go.
fn remove_tree_within(path: &Path, wait: Duration) -> io::Result<()> {
    let until = Instant::now() + wait;
    loop {
        match remove_tree(path) {
            Err(_) if cfg!(windows) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

/// The hook's registration out of every login profile and the Claude folder, then the hook
/// folder: a profile whose folder cannot be deleted afterwards no longer names the hook. A
/// settings.json that does not parse may keep our registration, so then the hook stays too.
fn unhook(targets: &Targets, report: &mut Report) {
    let mut kept = None;
    if let Some(home) = &targets.trunkr_home {
        for profile in subfolders(&home.join(PROFILES_DIR)) {
            if let Err(e) = hooks::unregister(&profile) {
                kept = Some(format!("a login profile may still name it: {e}"));
            }
        }
    }
    let Some(claude) = &targets.claude_dir else { return };
    let hook_dir = claude.join(HOOK_DIR);
    // `write_settings` keeps the file as it was before its first edit: one made only now holds
    // nothing but our registration, while an older one is the user's file from before Trunkr.
    let bak = claude.join(hooks::SETTINGS_BACKUP);
    let had_bak = bak.exists();
    match (hooks::unregister(claude), kept) {
        (Ok(()), None) => report.note(hook_dir.clone(), remove_tree(&hook_dir)),
        (Ok(()), Some(why)) => report.failed.push((hook_dir.clone(), why)),
        (Err(e), _) => report.failed.push((claude.join("settings.json"), e.to_string())),
    }
    if !had_bak {
        let _ = fs::remove_file(&bak);
    }
}

/// Whether `a` is `b`, lies in it or holds it: as written (a link in that folder is in it, whatever
/// it points at) and as resolved, case ignored there ([`is_within`]: a false match only refuses the
/// run, a missed one would delete in that folder).
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a) || is_within(a, b) || is_within(b, a)
}

/// Whether an app holds `dir`'s instance lock (`trunkr_config::instance`). Opened, never
/// created: a folder without the file has no app.
fn is_running(dir: &Path) -> bool {
    let Ok(lock) = OpenOptions::new().write(true).open(dir.join(LOCK_FILE)) else { return false };
    matches!(lock.try_lock(), Err(TryLockError::WouldBlock))
}

/// `dir`'s folders, links not followed.
pub(crate) fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// `path` and everything in it, links removed but never followed; gone already is done. A git
/// clone in a profile (a plugin) has read-only files, which Windows will not delete: the second
/// try clears that first.
fn remove_tree(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) if cfg!(windows) => {
            clear_read_only(path);
            match fs::remove_dir_all(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                done => done,
            }
        }
        done => done,
    }
}

/// Every file under `path` writable, links not followed.
fn clear_read_only(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else { return };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            clear_read_only(&entry.path());
        }
    } else if meta.permissions().readonly() {
        let mut writable = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // Windows only: a file attribute there.
        writable.set_readonly(false);
        let _ = fs::set_permissions(path, writable);
    }
}

#[cfg(test)]
mod tests {
    use super::{Refused, Report, Targets, delete_user_data, unhook};
    use crate::hooks::{self, HOOK_JS, hook_path};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use trunkr_config::instance;
    use trunkr_core::names;

    /// A user as the app leaves them: data folder, updater folder, Trunkr home with two login
    /// profiles and a prompt queue, the hook installed and registered everywhere, and the
    /// predecessor's folder beside it.
    struct User {
        _root: tempfile::TempDir,
        targets: Targets,
        claude: PathBuf,
        profiles: Vec<PathBuf>,
        predecessor: PathBuf,
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn user() -> User {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("AppData").join("Roaming");
        let data = config.join(names::DATA_DIR);
        let predecessor = config.join(names::PREDECESSOR_DIR);
        let updater = root.path().join("AppData").join("Local").join(names::UPDATER_DIR);
        let home = root.path().join(names::HOME_DIR);
        let claude = root.path().join(".claude");
        put(&data.join(names::CONFIG_FILE), "{}");
        put(&data.join("sync-vaults").join("a.json"), "sealed");
        put(&updater.join("pending").join("Trunkr-1.0.0-setup.exe"), "MZ");
        put(&home.join("prompt-queue").join("5c5631e538a4").join("pane-1").join("1.json"), "{}");
        put(&predecessor.join(names::CONFIG_FILE), "{\"theirs\": true}");
        put(&claude.join("settings.json"), "{\"model\": \"opus\"}");
        let profiles: Vec<PathBuf> =
            ["work", "home"].iter().map(|id| home.join("claude-profiles").join(id)).collect();
        for p in &profiles {
            put(&p.join(".credentials.json"), "{\"login\": 1}");
            put(&p.join("projects").join("x").join("t.jsonl"), "{}\n");
        }
        hooks::enable(&claude, &profiles).unwrap();
        put(&claude.join(names::PULSE_DIR).join("usage-cache.json"), "{}");
        let targets = Targets {
            data_dir: Some(data),
            updater_dir: Some(updater),
            trunkr_home: Some(home),
            claude_dir: Some(claude.clone()),
            predecessor_dir: Some(predecessor.clone()),
            before: None,
        };
        User { _root: root, targets, claude, profiles, predecessor }
    }

    /// #806: on Windows a file in the data folder that is still in use a moment after `before`
    /// (a kept terminal's holder as it ends) does not keep the folder.
    #[cfg(windows)]
    #[test]
    fn the_data_folder_goes_once_a_file_in_it_is_let_go() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::Duration;
        let u = user();
        let data = u.targets.data_dir.clone().unwrap();
        let held = data.join("holders").join("bin").join("held.exe");
        put(&held, "MZ");
        let file = fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
        let let_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(file);
        });
        let report = delete_user_data(&u.targets).unwrap();
        let_go.join().unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!data.exists());
    }

    fn settings(dir: &Path) -> Value {
        Value::Object(hooks::read_settings(dir).unwrap())
    }

    fn registered(dir: &Path) -> bool {
        settings(dir).to_string().contains(hooks::MARKER)
    }

    #[test]
    fn everything_in_the_table_goes_and_the_hook_is_unregistered() {
        let u = user();
        assert!(registered(&u.claude) && u.profiles.iter().all(|p| registered(p)));
        assert_eq!(fs::read_to_string(hook_path(&u.claude)).unwrap(), HOOK_JS);

        let report = delete_user_data(&u.targets).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        let t = &u.targets;
        for gone in [&t.data_dir, &t.updater_dir, &t.trunkr_home] {
            assert!(!gone.as_ref().unwrap().exists(), "{gone:?} is still there");
        }
        assert!(!u.claude.join(names::PULSE_DIR).exists());
        // Claude Code's own folder and its other settings stay, only our groups are out.
        assert!(!registered(&u.claude));
        assert_eq!(settings(&u.claude)["model"], json!("opus"));
        // The enable made the backup, holding the file from before Trunkr: it stays.
        let bak = fs::read_to_string(u.claude.join(hooks::SETTINGS_BACKUP)).unwrap();
        assert_eq!(bak, "{\"model\": \"opus\"}");
    }

    /// A backup only this run would make holds just our registration: it does not stay behind.
    #[test]
    fn no_backup_is_left_that_only_this_run_made() {
        let u = user();
        fs::remove_file(u.claude.join(hooks::SETTINGS_BACKUP)).unwrap();
        delete_user_data(&u.targets).unwrap();
        assert!(!registered(&u.claude));
        assert_eq!(fs::read_dir(&u.claude).unwrap().count(), 1, "only settings.json");
    }

    #[test]
    fn the_predecessors_folder_stays_byte_for_byte() {
        let u = user();
        delete_user_data(&u.targets).unwrap();
        let config = fs::read_to_string(u.predecessor.join(names::CONFIG_FILE)).unwrap();
        assert_eq!(config, "{\"theirs\": true}");
        assert_eq!(fs::read_dir(&u.predecessor).unwrap().count(), 1);
    }

    /// The first step on its own: every registration out and the hook gone while the profiles are
    /// all still there, so one that then cannot be deleted no longer names the hook.
    #[test]
    fn the_registration_goes_before_the_profiles() {
        let u = user();
        let mut report = Report::default();
        unhook(&u.targets, &mut report);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(u.profiles.iter().all(|p| p.join(".credentials.json").is_file()));
        assert!(u.profiles.iter().all(|p| !registered(p)));
        assert!(!registered(&u.claude));
        assert!(!hook_path(&u.claude).exists());
    }

    #[test]
    fn a_settings_file_that_does_not_parse_keeps_the_hook() {
        let u = user();
        fs::write(u.claude.join("settings.json"), "{ not json").unwrap();
        let report = delete_user_data(&u.targets).unwrap();
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, u.claude.join("settings.json"));
        // The registration may still be in there, so its hook stays where it points.
        assert!(hook_path(&u.claude).is_file());
        assert_eq!(fs::read_to_string(u.claude.join("settings.json")).unwrap(), "{ not json");
        // Everything else went all the same.
        assert!(!u.targets.data_dir.as_ref().unwrap().exists());
        assert!(!u.targets.trunkr_home.as_ref().unwrap().exists());
    }

    #[test]
    fn a_profile_settings_file_that_does_not_parse_keeps_the_hook() {
        let u = user();
        fs::write(u.profiles[0].join("settings.json"), "{ not json").unwrap();
        let mut report = Report::default();
        unhook(&u.targets, &mut report);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, u.claude.join(names::PULSE_DIR));
        assert!(hook_path(&u.claude).is_file());
        assert!(!registered(&u.claude) && !registered(&u.profiles[1]));
    }

    #[test]
    fn nothing_goes_while_the_app_runs() {
        let u = user();
        let data = u.targets.data_dir.clone().unwrap();
        let running = instance::claim(&data, false).unwrap().unwrap();
        assert_eq!(delete_user_data(&u.targets).unwrap_err(), Refused::Running);
        assert!(data.join(names::CONFIG_FILE).is_file());
        assert!(registered(&u.claude));
        drop(running);
        assert!(delete_user_data(&u.targets).unwrap().failed.is_empty());
        assert!(!data.exists());
    }

    #[test]
    fn a_place_that_is_not_ours_refuses_the_whole_run() {
        let u = user();
        let into_theirs = |t: &mut Targets| t.data_dir = Some(u.predecessor.clone());
        let holding_theirs = |t: &mut Targets| {
            t.predecessor_dir = t.data_dir.as_ref().map(|d| d.join(names::PREDECESSOR_DIR))
        };
        let renamed =
            |t: &mut Targets| t.updater_dir = Some(u.predecessor.parent().unwrap().into());
        let inside_theirs =
            |t: &mut Targets| t.trunkr_home = Some(u.predecessor.join("sub").join(names::HOME_DIR));
        // The predecessor's folder in another case: the same folder on Windows and macOS, and on
        // Linux a refusal too, the safe side.
        let other_case = |t: &mut Targets| {
            t.trunkr_home = Some(
                u.predecessor
                    .with_file_name(names::PREDECESSOR_DIR.to_uppercase())
                    .join(names::HOME_DIR),
            )
        };
        let changes: [&dyn Fn(&mut Targets); 5] =
            [&into_theirs, &holding_theirs, &renamed, &inside_theirs, &other_case];
        for (i, change) in changes.iter().enumerate() {
            let mut t = u.targets.clone();
            change(&mut t);
            assert!(matches!(delete_user_data(&t), Err(Refused::NotOurs(_))), "case {i}");
            assert!(u.targets.data_dir.as_ref().unwrap().exists(), "case {i}");
            assert!(registered(&u.claude), "case {i}");
        }
        assert!(u.predecessor.join(names::CONFIG_FILE).is_file());
    }

    #[test]
    fn missing_places_count_as_deleted() {
        let root = tempfile::tempdir().unwrap();
        let t = Targets {
            data_dir: Some(root.path().join(names::DATA_DIR)),
            updater_dir: Some(root.path().join(names::UPDATER_DIR)),
            trunkr_home: Some(root.path().join(names::HOME_DIR)),
            claude_dir: Some(root.path().join(".claude")),
            predecessor_dir: Some(root.path().join(names::PREDECESSOR_DIR)),
            before: None,
        };
        let report = delete_user_data(&t).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        // A user without Claude Code gets no Claude folder from it.
        assert!(!root.path().join(".claude").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_home_is_removed_not_followed() {
        let u = user();
        let outside = u.claude.with_file_name("projects");
        put(&outside.join("keep.txt"), "mine");
        let home = u.targets.trunkr_home.clone().unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
        delete_user_data(&u.targets).unwrap();
        assert!(!home.exists());
        assert_eq!(fs::read_to_string(outside.join("keep.txt")).unwrap(), "mine");
    }

    #[test]
    fn read_only_files_go_too() {
        let u = user();
        let object =
            u.profiles[0].join("plugins").join("x").join(".git").join("objects").join("ab");
        put(&object, "blob");
        let mut perms = fs::metadata(&object).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&object, perms).unwrap();
        let report = delete_user_data(&u.targets).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(!u.targets.trunkr_home.as_ref().unwrap().exists());
    }
}
