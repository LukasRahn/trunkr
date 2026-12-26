//! Where the app keeps its data: a folder of its own in the OS config folder (`%APPDATA%` on
//! Windows). And the only place that asks the system for the user's home and config folders
//! ([`home_dir`], [`config_dir`]): a debug build's test run and every test get others.

// The one place that may ask the system (`clippy.toml`).
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use trunkr_core::names;

/// The config file in the data folder.
pub const CONFIG_FILE: &str = names::CONFIG_FILE;
/// The repos the user trusted, device-local.
pub const TRUST_FILE: &str = "repo-trust.json";
/// Those on servers, device-local too.
pub const SERVER_TRUST_FILE: &str = "repo-trust-servers.json";
/// The terminals on servers that are to end at the next connection, device-local.
pub const SERVER_ENDS_FILE: &str = "server-ends.json";
/// The folder of the sync vaults' local stores, one sealed file per account (`trunkr_sync`).
pub const SYNC_VAULTS_DIR: &str = "sync-vaults";

/// The sync reset marker beside the config at `config`, `<config>.sync-reset`
/// (`trunkr_sync::reset` reads and writes it).
pub fn sync_reset_marker(config: &Path) -> PathBuf {
    let mut name = config.as_os_str().to_owned();
    name.push(trunkr_core::rename::RESET_SUFFIX);
    PathBuf::from(name)
}

/// The sync reset marker under the config's other name (the former one, or today's): a start
/// that ended between its rename and the config's leaves the two apart, and a marker that is not
/// found would let a config of defaults pass for the user's.
pub fn other_reset_marker(config: &Path) -> Option<PathBuf> {
    let other = match config.file_name()?.to_str()? {
        names::CONFIG_FILE => names::OLD_CONFIG_FILE,
        names::OLD_CONFIG_FILE => names::CONFIG_FILE,
        _ => return None,
    };
    Some(sync_reset_marker(&config.with_file_name(other)))
}

/// The home folder of a debug build's run or of a test, in place of the user's.
pub const TEST_HOME_VAR: &str = "TRUNKR_TEST_HOME";

/// This run's home folder where it is not the user's: decided once, by [`choose_home`] or at the
/// first question.
static HOME: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Decides which home folder this run works in; the first thing `main` does. A debug build takes
/// [`TEST_HOME_VAR`], else `<data_dir>/home` for a run on a data folder of its own (`--data-dir`),
/// unless `real_home` (`--real-home`) says it is the user's all the same. A release build always
/// works in the user's.
pub fn choose_home(data_dir: Option<&Path>, real_home: bool) {
    if cfg!(debug_assertions) {
        let below = data_dir.filter(|_| !real_home).map(|dir| dir.join("home"));
        let _ = HOME.set(test_home().or(below).and_then(made));
    }
}

/// The home folder that stands in for the user's in this run; `None`: the user's own.
pub fn replaced_home() -> Option<&'static Path> {
    if !cfg!(debug_assertions) {
        return None;
    }
    HOME.get_or_init(|| test_home().or_else(test_binary_home).and_then(made)).as_deref()
}

fn test_home() -> Option<PathBuf> {
    std::env::var_os(TEST_HOME_VAR).filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// For a test binary (cargo puts it into `deps`) that was given no home: one in the temp folder,
/// so no test ever works in the user's.
fn test_binary_home() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let test = exe.parent()?.file_name()? == "deps";
    test.then(|| std::env::temp_dir().join("trunkr-test-home"))
}

/// Codex's folder in a home.
const CODEX_FOLDER: &str = ".codex";

/// `home` as an absolute path, with the folders the system's programs expect in it.
fn made(home: PathBuf) -> Option<PathBuf> {
    let home = std::path::absolute(&home).unwrap_or(home);
    // Codex takes no `CODEX_HOME` that is not there.
    for dir in [config_below(&home), local_data_below(&home), home.join(CODEX_FOLDER)] {
        // Without them its programs make their own; the home stays this one either way.
        let _ = std::fs::create_dir_all(dir);
    }
    Some(home)
}

/// The user's home folder.
pub fn home_dir() -> Option<PathBuf> {
    replaced_home().map(Path::to_path_buf).or_else(dirs::home_dir)
}

/// The home folder as an agent in this environment finds it, for a program the agent runs: Node.js'
/// `os.homedir()`, which goes by a variable first, on Windows too.
pub fn agents_home() -> Option<PathBuf> {
    let var = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    var.filter(|home| !home.is_empty()).map(PathBuf::from).or_else(home_dir)
}

/// Where the user's downloads go.
pub fn download_dir() -> Option<PathBuf> {
    replaced_home().map(|home| home.join("Downloads")).or_else(dirs::download_dir)
}

/// The OS's folder for settings: `%APPDATA%`, `~/Library/Application Support`, `~/.config`.
pub fn config_dir() -> Option<PathBuf> {
    replaced_home().map(config_below).or_else(dirs::config_dir)
}

/// The OS's folder for data that stays on this device: `%LOCALAPPDATA%`, `~/Library/Application
/// Support`, `~/.local/share`.
pub fn local_data_dir() -> Option<PathBuf> {
    replaced_home().map(local_data_below).or_else(dirs::data_local_dir)
}

fn config_below(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("AppData").join("Roaming")
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        home.join(".config")
    }
}

fn local_data_below(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("AppData").join("Local")
    } else if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        home.join(".local").join("share")
    }
}

/// What the programs of a run with a home of its own find in their environment, so a shell, git
/// or an agent's login in it is not the user's: `Some` sets a variable, `None` removes it. Empty
/// in a run on the user's home.
pub fn home_env() -> Vec<(String, Option<String>)> {
    let Some(home) = replaced_home() else { return Vec::new() };
    let mut env = env_below(home);
    // The `PATH` this run was started with, so that it can hold stand-ins for the agents: on
    // Windows a pane takes the user's from the registry otherwise.
    if let Ok(path) = std::env::var("PATH") {
        env.push(("PATH".to_owned(), Some(path)));
    }
    env
}

fn env_below(home: &Path) -> Vec<(String, Option<String>)> {
    let text = |p: PathBuf| Some(p.to_string_lossy().into_owned());
    let mut env = vec![
        ("HOME".to_owned(), text(home.to_path_buf())),
        ("XDG_CONFIG_HOME".to_owned(), text(home.join(".config"))),
        ("XDG_DATA_HOME".to_owned(), text(home.join(".local").join("share"))),
        ("XDG_STATE_HOME".to_owned(), text(home.join(".local").join("state"))),
        ("XDG_CACHE_HOME".to_owned(), text(home.join(".cache"))),
        // Each would lead an agent out of that home again.
        ("CLAUDE_CONFIG_DIR".to_owned(), None),
        ("OPENCODE_CONFIG".to_owned(), None),
        ("OPENCODE_CONFIG_DIR".to_owned(), None),
        ("OPENCODE_DB".to_owned(), None),
        ("OPENCODE_AUTH_CONTENT".to_owned(), None),
        ("GEMINI_CLI_HOME".to_owned(), None),
        // Codex asks Windows for the home, whatever `USERPROFILE` says.
        ("CODEX_HOME".to_owned(), text(home.join(CODEX_FOLDER))),
    ];
    if cfg!(windows) {
        env.push(("USERPROFILE".to_owned(), text(home.to_path_buf())));
        env.push(("APPDATA".to_owned(), text(config_below(home))));
        env.push(("LOCALAPPDATA".to_owned(), text(local_data_below(home))));
        // Windows PowerShell makes its `~` of these two.
        let home = home.to_string_lossy();
        if let Some((drive, path)) = home.split_at_checked(2).filter(|(d, _)| d.ends_with(':')) {
            env.push(("HOMEDRIVE".to_owned(), Some(drive.to_owned())));
            env.push(("HOMEPATH".to_owned(), Some(path.to_owned())));
        }
    }
    env
}

/// Whether this is a build being worked on that runs in the user's own home. One with a home of its
/// own ([`choose_home`]) has the real names in there, an older install's too.
pub fn is_dev() -> bool {
    cfg!(debug_assertions) && replaced_home().is_none()
}

/// The names of the app's folder in the config folder and in the home.
struct Folders {
    data: &'static str,
    home: &'static str,
    /// The same two of an install under the app's former name, which a start takes over.
    old: Option<(&'static str, &'static str)>,
}

/// A build being worked on (`dev`, [`is_dev`]) has folders of its own, and what an older install
/// left is none of its business. Linux names the data folder in lower case, as it does.
const fn folders(dev: bool) -> Folders {
    if dev {
        return Folders { data: names::DEV_DATA_DIR, home: names::DEV_HOME_DIR, old: None };
    }
    let lower = !cfg!(any(windows, target_os = "macos"));
    let data = if lower { names::LINUX_DATA_DIR } else { names::DATA_DIR };
    let old = Some((names::OLD_DATA_DIR, names::OLD_HOME_DIR));
    Folders { data, home: names::HOME_DIR, old }
}

/// The app's own data folder. Where an install under the former name still has its own, a start
/// settles which of the two it works on (`crate::rename`).
pub fn native_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join(folders(is_dev()).data))
}

/// The data folder of an install under the app's former name.
pub fn old_native_dir() -> Option<PathBuf> {
    let (old, _) = folders(is_dev()).old?;
    config_dir().map(|d| d.join(old))
}

/// Creates `dir` owner-only (0700), every folder it makes on the way too, and narrows `dir` to that
/// if it is wider. For the app's default folder (its config names hosts and paths, and anyone who
/// can open its lock file can keep the app from starting) and what lies under [`trunkr_home`]
/// (queued prompts, Claude's sessions). Windows has no mode bits, and the user's own folders are
/// per user already.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(not(unix))]
    return std::fs::create_dir_all(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let mode = std::fs::metadata(dir)?.permissions().mode();
        if mode & 0o077 == 0 {
            return Ok(());
        }
        // The owner's bits as they are: a folder made read-only stays so.
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o700))
    }
}

/// The data folder of the app before this one, only to keep out of (#1127): the uninstall
/// deletes nothing in it. On Windows its `Local State` can hold the key of this app's secrets,
/// which the import of earlier versions copied.
pub fn predecessor_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join(names::PREDECESSOR_DIR))
}

/// Whether `dir` is `folder` or lies in it, as the file system resolves both (links, `..`, short
/// names), for a place that must be refused. Case is ignored on every platform: a false match only
/// refuses, a missed one would let the place through.
pub fn is_within(dir: &Path, folder: &Path) -> bool {
    let key = |p: &Path| -> Vec<String> {
        let parts = resolved(p);
        parts.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
    };
    key(dir).starts_with(&key(folder))
}

/// `p` made absolute, its longest existing part resolved by the file system and the rest (not
/// made yet) as written.
fn resolved(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let found = p.ancestors().find_map(|a| {
        let rest = p.strip_prefix(a).ok()?;
        Some(std::fs::canonicalize(a).ok()?.join(rest))
    });
    found.unwrap_or(p)
}

/// Whether this run works in the home folder with the app's former name ([`use_old_home`]).
static OLD_HOME_IN_USE: OnceLock<bool> = OnceLock::new();

/// Settles whether this run works in the home folder with the app's former name, which could not
/// move yet (`crate::rename`): the start's, before anything asks for [`trunkr_home`].
pub fn use_old_home(old: bool) {
    let _ = OLD_HOME_IN_USE.set(old);
}

/// The name of [`trunkr_home`] in the user's home.
pub fn home_name() -> &'static str {
    let folders = folders(is_dev());
    match folders.old {
        Some((_, old)) if OLD_HOME_IN_USE.get() == Some(&true) => old,
        _ => folders.home,
    }
}

/// Trunkr's private per-user root in the user's home, shared by every instance of the app: the prompt
/// queues and the Claude profiles live there.
pub fn trunkr_home() -> Option<PathBuf> {
    home_dir().map(|home| home.join(home_name()))
}

/// Every folder in the home that is one of the app's, a build's being worked on and the one with
/// the former name too: a Claude folder in one of them is an account's, whichever this run works in.
pub fn trunkr_homes() -> Vec<PathBuf> {
    let names = [names::HOME_DIR, names::DEV_HOME_DIR, names::OLD_HOME_DIR];
    home_dir().map(|home| names.map(|name| home.join(name)).into()).unwrap_or_default()
}

/// The key of an app instance by its data folder: the first 12 hex digits of the folder's SHA-256.
/// Every instance numbers its panes from `pane-1`, so what is kept per pane under [`trunkr_home`]
/// is kept per instance too: a Claude in one's pane 3 never takes the prompts queued for another's.
pub fn instance_key(data_dir: &Path) -> String {
    let digest = Sha256::digest(data_dir.to_string_lossy().as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// An instance's prompt-queue root, `<home>/prompt-queue/<instance>`: every pane's queue folder
/// lies in it.
pub fn queue_root(home: &Path, instance: &str) -> PathBuf {
    home.join("prompt-queue").join(instance)
}

/// Whether an id (a pane's, an account's) may become a folder name: 1 to 64 letters, digits and
/// `-`, so it can never name a folder outside its parent. A config (or a peer) can carry any id.
pub fn is_safe_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A pane's prompt-queue folder, `<home>/prompt-queue/<instance>/<pane id>`. `None` for an id that
/// is not [`is_safe_id`].
pub fn pane_queue_dir(home: &Path, instance: &str, pane_id: &str) -> Option<PathBuf> {
    is_safe_id(pane_id).then(|| queue_root(home, instance).join(pane_id))
}

#[cfg(test)]
mod tests {
    use super::{instance_key, is_within, native_dir, pane_queue_dir, predecessor_dir};
    use std::path::Path;
    use trunkr_core::names;

    /// No test works in the user's home, and every folder of the app follows.
    #[test]
    fn a_tests_home_is_never_the_users() {
        let home = super::replaced_home().expect("a home of its own");
        assert_ne!(Some(home), dirs::home_dir().as_deref());
        for dir in [super::config_dir(), super::local_data_dir(), native_dir()] {
            assert!(dir.as_ref().is_some_and(|d| d.starts_with(home)), "{dir:?}");
        }
        assert!(super::trunkr_home().unwrap().starts_with(home));
    }

    #[test]
    fn a_replaced_homes_programs_find_nothing_of_the_users() {
        let home = std::env::temp_dir().join("h");
        let env = super::env_below(&home);
        let var = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert_eq!(var("HOME"), Some(home.to_str().map(Into::into)));
        assert_eq!(var("CLAUDE_CONFIG_DIR"), Some(None));
        assert_eq!(var("CODEX_HOME"), Some(home.join(".codex").to_str().map(Into::into)));
        for (key, value) in env.iter().filter(|(k, _)| !k.starts_with("HOME")) {
            assert!(value.as_ref().is_none_or(|v| Path::new(v).starts_with(&home)), "{key}");
        }
        if cfg!(windows) {
            assert_eq!(var("USERPROFILE"), var("HOME"));
            let joined = var("HOMEDRIVE").unwrap().unwrap() + &var("HOMEPATH").unwrap().unwrap();
            assert_eq!(Some(joined), var("HOME").unwrap());
        }
    }

    #[test]
    fn the_data_folder_and_its_predecessors_are_siblings() {
        let (native, before) = (native_dir().unwrap(), predecessor_dir().unwrap());
        assert_eq!(native.parent(), before.parent());
        assert_eq!(native.file_name().unwrap(), super::folders(false).data);
        assert_eq!(super::old_native_dir().unwrap(), native.with_file_name(names::OLD_DATA_DIR));
        assert_eq!(before.file_name().unwrap(), names::PREDECESSOR_DIR);
    }

    /// A build being worked on, started in the user's own home, shares no folder with the installed
    /// app and knows nothing of an older install.
    #[test]
    fn a_debug_build_in_the_users_home_has_folders_of_its_own() {
        assert!(!super::is_dev(), "a test has a home of its own");
        let (dev, real) = (super::folders(true), super::folders(false));
        assert!(dev.old.is_none());
        let (old_data, old_home) = real.old.unwrap();
        assert!(![real.data, old_data].contains(&dev.data));
        assert!(![real.home, old_home].contains(&dev.home));
    }

    #[test]
    fn a_folder_is_within_itself_but_not_its_parent_or_sibling() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("app");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(root.path().join("x")).unwrap();
        assert!(is_within(&folder, &folder));
        assert!(is_within(&folder.join("sub").join("new"), &folder), "not made yet");
        assert!(is_within(&root.path().join("x").join("..").join("app"), &folder));
        assert!(is_within(&root.path().join("APP"), &folder), "another case");
        assert!(!is_within(&root.path().join("app-native"), &folder), "a sibling");
        assert!(!is_within(root.path(), &folder), "its parent");
    }

    #[cfg(unix)]
    #[test]
    fn the_native_folder_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("config").join(names::DATA_DIR);
        let mode = |dir: &Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        super::create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // Made 0755 by an earlier version: narrowed at the next start.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // Narrowed, never widened.
        for (before, after) in [(0o555, 0o500), (0o500, 0o500)] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(before)).unwrap();
            super::create_private_dir(&dir).unwrap();
            assert_eq!(mode(&dir), after, "{before:o}");
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn the_instance_key_is_the_start_of_the_folders_sha256() {
        // Expected from Node: createHash('sha256').update(dir).digest('hex').slice(0, 12).
        let windows = ["C:", "Users", "alex", "AppData", "Roaming", "trunkr"].join("\\");
        assert_eq!(instance_key(Path::new(&windows)), "39b55da72b2b");
        let user = format!("J{}rgen", char::from(0xfc));
        let umlaut = ["C:", "Users", &user, "AppData", "Roaming", "trunkr"].join("\\");
        assert_eq!(instance_key(Path::new(&umlaut)), "9ea9c014ba04");
        assert_eq!(instance_key(Path::new("/home/u/.config/trunkr")), "5c5631e538a4");
    }

    #[test]
    fn a_queue_folder_only_for_a_pane_id() {
        let home = Path::new("/h/.trunkr");
        assert_eq!(
            pane_queue_dir(home, "39b55da72b2b", "pane-3").unwrap(),
            home.join("prompt-queue").join("39b55da72b2b").join("pane-3")
        );
        assert!(pane_queue_dir(home, "k", &"a".repeat(64)).is_some());
        let umlaut = char::from(0xe4).to_string();
        for bad in ["", "..", "../x", "a/b", "a\\b", "pane 1", "pane.1", "C:", &umlaut] {
            assert_eq!(pane_queue_dir(home, "k", bad), None, "{bad:?}");
        }
        assert_eq!(pane_queue_dir(home, "k", &"a".repeat(65)), None);
    }
}
