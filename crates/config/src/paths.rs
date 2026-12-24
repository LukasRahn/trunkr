//! Where the app keeps its data: a folder of its own in the OS config folder (`%APPDATA%` on
//! Windows), beside the Electron app's old one, which it neither reads nor writes (#1127). No
//! environment variable moves either folder — tests pass their own paths instead.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The config file in the data folder.
pub const CONFIG_FILE: &str = "manifold.config.json";
/// The repos the user trusted, device-local (Electron's `repo-trust-store.ts`).
pub const TRUST_FILE: &str = "repo-trust.json";
/// The folder of the sync vaults' local stores, one sealed file per account (`manifold_sync`).
pub const SYNC_VAULTS_DIR: &str = "sync-vaults";

/// The sync reset marker beside the config at `config`, `<config>.sync-reset` (Electron's
/// `resetMarkerPath`; `manifold_sync::reset` reads and writes it).
pub fn sync_reset_marker(config: &Path) -> PathBuf {
    let mut name = config.as_os_str().to_owned();
    name.push(".sync-reset");
    PathBuf::from(name)
}

/// The native app's own data folder.
pub fn native_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("manifold-native"))
}

/// Creates `dir` owner-only (0700, as Chromium makes Electron's folder), every folder it makes on
/// the way too, and narrows `dir` to that if it is wider. For the native app's default folder (its
/// config names hosts and paths, and anyone who can open its lock file can keep the app from
/// starting) and what lies under [`manifold_home`] (queued prompts, Claude's sessions). Windows
/// has no mode bits, and the user's own folders are per user already.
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

/// The Electron app's old data folder (its Electron `userData`), only to keep out of: no mod's
/// `files` reaches it and the uninstall deletes nothing in it. On Windows its `Local State` can
/// hold the key of this app's secrets, which the import of earlier versions copied.
pub fn electron_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("manifold"))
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

/// Manifold's private per-user root, `~/.manifold`, shared by both apps and every instance of
/// them (Electron's `manifoldHome`): the prompt queues and the Claude profiles live there.
pub fn manifold_home() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".manifold"))
}

/// The key of an app instance by its data folder (Electron's `setManifoldInstance`, #1356): the
/// first 12 hex digits of the folder's SHA-256. Both apps number their panes from `pane-1`, so
/// what is kept per pane under [`manifold_home`] is kept per instance too — under the native
/// folder's key, a Claude in native pane 3 never takes the prompts queued for Electron's pane 3.
pub fn instance_key(data_dir: &Path) -> String {
    let digest = Sha256::digest(data_dir.to_string_lossy().as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// An instance's prompt-queue root, `<home>/prompt-queue/<instance>` (Electron's
/// `promptQueueRoot`): every pane's queue folder lies in it.
pub fn queue_root(home: &Path, instance: &str) -> PathBuf {
    home.join("prompt-queue").join(instance)
}

/// Whether an id (a pane's, an account's) may become a folder name: 1 to 64 letters, digits and
/// `-`, so it can never name a folder outside its parent. A config (or a peer) can carry any id.
pub fn is_safe_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A pane's prompt-queue folder, `<home>/prompt-queue/<instance>/<pane id>` (Electron's
/// `paneQueueDir`). `None` for an id that is not [`is_safe_id`].
pub fn pane_queue_dir(home: &Path, instance: &str, pane_id: &str) -> Option<PathBuf> {
    is_safe_id(pane_id).then(|| queue_root(home, instance).join(pane_id))
}

#[cfg(test)]
mod tests {
    use super::{electron_dir, instance_key, is_within, native_dir, pane_queue_dir};
    use std::path::Path;

    #[test]
    fn native_and_electron_folders_are_siblings() {
        let (native, electron) = (native_dir().unwrap(), electron_dir().unwrap());
        assert_eq!(native.parent(), electron.parent());
        assert_eq!(native.file_name().unwrap(), "manifold-native");
        assert_eq!(electron.file_name().unwrap(), "manifold");
    }

    #[test]
    fn a_folder_is_within_itself_but_not_its_parent_or_sibling() {
        let root = tempfile::tempdir().unwrap();
        let electron = root.path().join("manifold");
        std::fs::create_dir(&electron).unwrap();
        std::fs::create_dir(root.path().join("x")).unwrap();
        assert!(is_within(&electron, &electron));
        assert!(is_within(&electron.join("sub").join("new"), &electron), "not made yet");
        assert!(is_within(&root.path().join("x").join("..").join("manifold"), &electron));
        assert!(is_within(&root.path().join("MANIFOLD"), &electron), "another case");
        assert!(!is_within(&root.path().join("manifold-native"), &electron), "a sibling");
        assert!(!is_within(root.path(), &electron), "its parent");
    }

    #[cfg(unix)]
    #[test]
    fn the_native_folder_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("config").join("manifold-native");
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
    fn the_instance_key_is_electrons() {
        // Expected from Node: createHash('sha256').update(dir).digest('hex').slice(0, 12).
        let windows = ["C:", "Users", "alex", "AppData", "Roaming", "manifold-native"].join("\\");
        assert_eq!(instance_key(Path::new(&windows)), "ee32c145566a");
        let user = format!("J{}rgen", char::from(0xfc));
        let umlaut = ["C:", "Users", &user, "AppData", "Roaming", "manifold-native"].join("\\");
        assert_eq!(instance_key(Path::new(&umlaut)), "a8296d12bd43");
        assert_eq!(instance_key(Path::new("/home/u/.config/manifold-native")), "69ba0fc1fc32");
    }

    #[test]
    fn a_queue_folder_only_for_a_pane_id() {
        let home = Path::new("/h/.manifold");
        assert_eq!(
            pane_queue_dir(home, "ee32c145566a", "pane-3").unwrap(),
            home.join("prompt-queue").join("ee32c145566a").join("pane-3")
        );
        assert!(pane_queue_dir(home, "k", &"a".repeat(64)).is_some());
        let umlaut = char::from(0xe4).to_string();
        for bad in ["", "..", "../x", "a/b", "a\\b", "pane 1", "pane.1", "C:", &umlaut] {
            assert_eq!(pane_queue_dir(home, "k", bad), None, "{bad:?}");
        }
        assert_eq!(pane_queue_dir(home, "k", &"a".repeat(65)), None);
    }
}
