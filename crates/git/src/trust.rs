//! Which repository roots the user has vouched for on this device.
//!
//! Why a gate at all: the badge runs `git status` on its own, and a repository's `.git/config` can
//! name commands git starts while doing it (`filter.<name>.clean`, triggered by nothing more than a
//! stale stat). The driver name is chosen by whoever made the folder, so no `-c` switches it off;
//! the only answer is to run no git in a folder the user has not vouched for.
//!
//! The list lives in `repo-trust.json` beside the config, never in the config itself: the config
//! syncs, and the same absolute path is a different folder on another device.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_config::format::{parse, to_pretty};
use trunkr_config::repair::Platform;
use trunkr_config::store::backup_path;
use trunkr_core::git_names::worktrees_folder;

/// What a menu action answers in a repository that is not trusted yet.
pub const UNTRUSTED_ACTION_MESSAGE: &str =
    "This folder is not trusted yet. Trust it in the Git tab";

/// The key for a repository root: two spellings of one folder give the same key, two folders
/// never do. Case is folded on Windows only: elsewhere `/Repo` and `/repo` can be two folders,
/// and a key that is too loose hands trust to one the user never approved. Too strict costs at
/// most one extra question.
pub fn trust_key(path: &str, platform: Platform) -> String {
    let raw = path.replace('\\', "/");
    // A leading `//` is a UNC host (`\\server\share`), not a repeat: losing it would turn a
    // network path into a local one. On POSIX `//home/x` is `/home/x`.
    let unc = platform == Platform::Windows && raw.starts_with("//");
    let mut p = String::with_capacity(raw.len() + 1);
    if unc {
        p.push('/');
    }
    for c in raw.chars() {
        if c != '/' || !p.ends_with('/') || (unc && p.len() == 1) {
            p.push(c);
        }
    }
    // git hands its toplevel back without a trailing separator; a hand-written entry with one
    // must not become a second decision about the same folder.
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    if platform == Platform::Windows { p.to_lowercase() } else { p }
}

/// False for a path that could never name a repository root: blank, a filesystem root (`/`, `C:`,
/// `C:\`), or one with a NUL. Refused on both sides, so a bad entry in the file vouches for
/// nothing.
pub fn is_usable_trust_path(path: &str) -> bool {
    let p = path.trim();
    let drive = p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':';
    let drive_root = drive && (p.len() == 2 || (p.len() == 3 && p.ends_with(['/', '\\'])));
    !p.is_empty() && p != "/" && !drive_root && !p.contains('\0')
}

/// Is `root` one of `trusted`? An EXACT key match, never a prefix: a repository inside a trusted
/// one (a submodule, an archive extracted into it) is its own root and its own decision.
pub fn is_repo_trusted<'a>(
    root: &str,
    trusted: impl IntoIterator<Item = &'a str>,
    platform: Platform,
) -> bool {
    if !is_usable_trust_path(root) {
        return false;
    }
    let key = trust_key(root, platform);
    trusted.into_iter().any(|t| is_usable_trust_path(t) && trust_key(t, platform) == key)
}

/// What the store may do with `repo-trust.json` (#255). A file it could not take in is never
/// written over with only the decisions made since: those would replace every earlier one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileState {
    /// Read, or not there yet: written on each new decision.
    Ok,
    /// Not a trust list (no JSON, another shape): moved aside to `.bak` before the first write.
    Corrupt,
    /// Could not be read, or a later version wrote it: left alone, decisions last this session.
    ReadOnly,
}

/// The writes' shared state: the number of the last one done, and what may happen to the file.
struct Written {
    seq: u64,
    file: FileState,
}

/// The trusted roots, read from `repo-trust.json` at the start and written back on each new one.
pub struct TrustStore {
    /// `None`: nowhere to save (no config folder), so decisions last this session.
    path: Option<PathBuf>,
    platform: Platform,
    keys: Vec<String>,
    /// The keys read from the file, until [`Self::take_read`] hands them on.
    read: Vec<String>,
    /// Numbers the writes in the order decided.
    seq: u64,
    /// An older list never lands over a newer one, nor any over a file it must not replace.
    written: Arc<Mutex<Written>>,
}

/// A decision's write, done once the store's lock is released: a slow disk must not hold up every
/// `is_trusted` behind it.
#[must_use]
pub struct PendingWrite {
    path: PathBuf,
    text: String,
    seq: u64,
    written: Arc<Mutex<Written>>,
}

impl PendingWrite {
    /// A trust that cannot be written stays for this session: the user clicked, and asking again
    /// on every poll would be worse than one lost decision. A corrupt file goes aside first; when
    /// that fails it stays, and so does every later decision only in memory. False when the file
    /// did not take the decision.
    pub fn write(self) -> bool {
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        // A newer list, which holds this decision too, was here first.
        if self.seq <= written.seq {
            return true;
        }
        written.seq = self.seq;
        if written.file == FileState::Corrupt {
            let moved = fs::rename(&self.path, backup_path(&self.path, ""));
            written.file = match moved {
                Ok(()) => FileState::Ok,
                Err(e) if e.kind() == ErrorKind::NotFound => FileState::Ok,
                Err(_) => FileState::ReadOnly,
            };
        }
        written.file == FileState::Ok && write_atomic(&self.path, self.text.as_bytes()).is_ok()
    }
}

/// What reading `repo-trust.json` gave: its usable entries, and what may be done with the file.
fn read_file(path: &Path) -> (Vec<String>, FileState) {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return (Vec::new(), FileState::Ok),
        Err(_) => return (Vec::new(), FileState::ReadOnly),
    };
    let Ok(file) = parse(&String::from_utf8_lossy(&bytes)) else {
        return (Vec::new(), FileState::Corrupt);
    };
    // A file a later version wrote may mean something this one does not understand.
    match file.get("version").and_then(Value::as_f64) {
        Some(1.0) => {}
        Some(v) if v > 1.0 => return (Vec::new(), FileState::ReadOnly),
        _ => return (Vec::new(), FileState::Corrupt),
    }
    let Some(entries) = file.get("trusted").and_then(Value::as_array) else {
        return (Vec::new(), FileState::Corrupt);
    };
    let entries = entries.iter().filter_map(Value::as_str).filter(|e| is_usable_trust_path(e));
    (entries.map(str::to_string).collect(), FileState::Ok)
}

impl TrustStore {
    /// Reads the file. Anything unreadable trusts nothing: the cost is asking again, the
    /// alternative is guessing about code execution. Reading never writes.
    pub fn open(path: Option<PathBuf>, platform: Platform) -> TrustStore {
        let (entries, file) = path.as_deref().map_or((Vec::new(), FileState::Ok), read_file);
        let written = Arc::new(Mutex::new(Written { seq: 0, file }));
        let mut store =
            TrustStore { path, platform, keys: Vec::new(), read: Vec::new(), seq: 0, written };
        for entry in entries {
            store.add(trust_key(&entry, platform));
        }
        store.read = store.keys.clone();
        store
    }

    /// The keys read from the file, once: whether their folders are still there is for the
    /// store's owner to look, off the thread that opened it ([`crate::service::Git::new`]).
    pub fn take_read(&mut self) -> Vec<String> {
        std::mem::take(&mut self.read)
    }

    pub fn is_trusted(&self, root: &str) -> bool {
        is_repo_trusted(root, self.keys.iter().map(String::as_str), self.platform)
    }

    /// Records trust for a root and writes it. False for a path that could never be one.
    pub fn trust(&mut self, root: &str) -> bool {
        let (usable, write) = self.record(root);
        if let Some(write) = write {
            write.write();
        }
        usable
    }

    /// [`Self::trust`], handing the write back for after the lock.
    pub fn record(&mut self, root: &str) -> (bool, Option<PendingWrite>) {
        if !is_usable_trust_path(root) {
            return (false, None);
        }
        let new = self.add(trust_key(root, self.platform));
        (true, if new { self.pending() } else { None })
    }

    /// Takes the trust of `root` back, handing the write back for after the lock; `None` when it
    /// was not trusted.
    pub fn forget(&mut self, root: &str) -> Option<PendingWrite> {
        let key = trust_key(root, self.platform);
        let before = self.keys.len();
        self.keys.retain(|k| *k != key);
        if self.keys.len() < before { self.pending() } else { None }
    }

    /// Takes the trust of a whole repository back: of each of `folders` (its checkouts) and of what
    /// was trusted in the folder that keeps the app's own worktrees of one ([`worktrees_folder`]).
    pub fn forget_all(&mut self, folders: &[String]) -> Option<PendingWrite> {
        let gone: Vec<String> = folders.iter().map(|f| trust_key(f, self.platform)).collect();
        let below: Vec<String> = folders
            .iter()
            .map(|f| trust_key(&worktrees_folder(Path::new(f)).to_string_lossy(), self.platform))
            .map(|folder| format!("{folder}/"))
            .collect();
        let before = self.keys.len();
        self.keys.retain(|k| !gone.contains(k) && !below.iter().any(|b| k.starts_with(b)));
        if self.keys.len() < before { self.pending() } else { None }
    }

    /// The key `root` is kept under; `None` for a path that could never be one.
    pub fn key(&self, root: &str) -> Option<String> {
        is_usable_trust_path(root).then(|| trust_key(root, self.platform))
    }

    /// Every trusted key, in the order trusted.
    pub fn list(&self) -> &[String] {
        &self.keys
    }

    fn add(&mut self, key: String) -> bool {
        let new = !self.keys.contains(&key);
        if new {
            self.keys.push(key);
        }
        new
    }

    fn pending(&mut self) -> Option<PendingWrite> {
        let path = self.path.clone()?;
        self.seq += 1;
        let file = json!({"version": 1, "trusted": self.keys});
        Some(PendingWrite {
            path,
            text: to_pretty(&file),
            seq: self.seq,
            written: self.written.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Platform = Platform::Windows;
    const LINUX: Platform = Platform::Linux;
    const MAC: Platform = Platform::Mac;

    fn store(dir: &tempfile::TempDir, platform: Platform) -> TrustStore {
        TrustStore::open(Some(dir.path().join("repo-trust.json")), platform)
    }

    #[test]
    fn a_key_folds_separators_and_on_windows_case() {
        assert_eq!(trust_key(r"C:\Users\me\repo", WIN), trust_key("C:/Users/me/repo", WIN));
        assert_eq!(trust_key("C:/Foo/Repo", WIN), trust_key("c:/foo/repo", WIN));
        assert_ne!(trust_key("/home/me/Repo", LINUX), trust_key("/home/me/repo", LINUX));
        assert_ne!(trust_key("/Users/me/Repo", MAC), trust_key("/Users/me/repo", MAC));
    }

    #[test]
    fn a_key_drops_a_trailing_separator_and_repeats_but_keeps_a_unc_host() {
        assert_eq!(trust_key("/home/me/repo/", LINUX), "/home/me/repo");
        assert_eq!(trust_key(r"C:\repo\", WIN), "c:/repo");
        assert_eq!(trust_key("/home//me///repo", LINUX), "/home/me/repo");
        assert_eq!(trust_key(r"\\server\share\repo", WIN), "//server/share/repo");
        assert_eq!(trust_key(r"\\\server\\share", WIN), "//server/share");
        assert_eq!(trust_key("//home/me/repo", LINUX), "/home/me/repo");
        assert_eq!(trust_key("/", LINUX), "/");
    }

    #[test]
    fn trust_matches_any_spelling_but_never_a_nested_repo_or_a_parent() {
        assert!(is_repo_trusted("C:/Work/app", [r"C:\Work\app"], WIN));
        assert!(is_repo_trusted("/home/me/app/", ["/home/me/app"], LINUX));
        assert!(!is_repo_trusted("/home/me/app/vendor/evil", ["/home/me/app"], LINUX));
        assert!(!is_repo_trusted("/home/me/app-evil", ["/home/me/app"], LINUX));
        assert!(!is_repo_trusted("/home/me", ["/home/me/app"], LINUX));
        assert!(!is_repo_trusted("/home/me/app", [], LINUX));
    }

    #[test]
    fn unusable_paths_are_refused_on_both_sides() {
        assert!(!is_repo_trusted("", ["/home/me/app"], LINUX));
        assert!(!is_repo_trusted("   ", ["   "], LINUX));
        assert!(!is_repo_trusted("/", ["/"], LINUX));
        assert!(!is_repo_trusted("/home/me/app\0", ["/home/me/app\0"], LINUX));
        assert!(is_usable_trust_path("/home/me/app") && is_usable_trust_path(r"C:\repo"));
        for root in ["/", r"C:\", "C:/", "D:", "", "\t ", "/a\0b"] {
            assert!(!is_usable_trust_path(root), "{root:?}");
        }
    }

    #[test]
    fn nothing_is_trusted_before_the_user_says_so_and_reading_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!store(&dir, LINUX).is_trusted("/home/me/app"));
        assert!(!dir.path().join("repo-trust.json").exists());
    }

    #[test]
    fn a_decision_survives_a_restart_and_covers_only_its_own_repo() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, LINUX);
        assert!(s.trust("/home/me/app"));
        assert!(s.is_trusted("/home/me/app"));
        assert!(!s.is_trusted("/home/me/other") && !s.is_trusted("/home/me/app/vendor/nested"));
        assert!(store(&dir, LINUX).is_trusted("/home/me/app"));
        s.trust("/home/me/app/");
        assert_eq!(s.list(), ["/home/me/app"]);
    }

    #[test]
    fn a_forgotten_root_stays_untrusted_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, WIN);
        s.trust(r"C:\Work\App");
        s.trust("C:/Work/Other");
        s.forget("c:/work/app/").unwrap().write();
        assert!(!s.is_trusted(r"C:\Work\App"));
        assert_eq!(store(&dir, WIN).list(), ["c:/work/other"]);
        assert!(s.forget("c:/work/app").is_none());
    }

    #[test]
    fn a_repository_s_trust_goes_with_its_worktrees_and_leaves_its_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, LINUX);
        for root in ["/w/app", "/w/app.worktrees/x", "/w/far", "/w/app-two", "/w/app/sub"] {
            s.trust(root);
        }
        assert!(s.forget_all(&["/w/app".into(), "/w/far".into()]).unwrap().write());
        assert_eq!(store(&dir, LINUX).list(), ["/w/app-two", "/w/app/sub"]);
        assert!(s.forget_all(&["/w/app".into()]).is_none());
        // A list that cannot be saved says so: after a restart the folder would be trusted again.
        let file = dir.path().join("repo-trust.json");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(!s.forget_all(&["/w/app-two".into()]).unwrap().write());
    }

    #[test]
    fn a_path_that_cannot_be_a_root_is_not_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, WIN);
        for root in ["", "/", r"C:\", "C:/", "D:"] {
            assert!(!s.trust(root), "{root:?}");
        }
        assert!(s.list().is_empty());
        assert!(!dir.path().join("repo-trust.json").exists());
    }

    #[test]
    fn a_damaged_or_foreign_file_trusts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("repo-trust.json");
        for bad in [
            "{ this is not json",
            r#"{"version": 2, "trusted": ["/home/me/app"]}"#,
            r#"{"trusted": ["/home/me/app"]}"#,
            r#"{"version": 1, "trusted": {"/home/me/app": true}}"#,
            "null",
        ] {
            fs::write(&file, bad).unwrap();
            assert!(!store(&dir, LINUX).is_trusted("/home/me/app"), "{bad}");
        }
        // The same path in a well-formed file is trusted, so the refusals are about the file.
        fs::write(&file, r#"{"version": 1, "trusted": ["/home/me/app", 42, null, "", "/"]}"#)
            .unwrap();
        assert_eq!(store(&dir, LINUX).list(), ["/home/me/app"]);
    }

    #[test]
    fn the_file_holds_the_normalized_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, WIN);
        s.trust(r"C:\Work\App");
        let written = fs::read_to_string(dir.path().join("repo-trust.json")).unwrap();
        assert_eq!(written, "{\n  \"version\": 1,\n  \"trusted\": [\n    \"c:/work/app\"\n  ]\n}");
        assert!(s.is_trusted(r"C:\Work\App") && s.is_trusted("c:/work/app/"));
    }

    #[test]
    fn an_older_write_never_lands_over_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = store(&dir, LINUX);
        let (_, first) = s.record("/home/me/a");
        let (_, second) = s.record("/home/me/b");
        second.unwrap().write();
        first.unwrap().write();
        assert_eq!(store(&dir, LINUX).list(), ["/home/me/a", "/home/me/b"]);
    }

    #[test]
    fn a_file_from_a_later_version_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("repo-trust.json");
        let future = r#"{"version": 2, "trusted": ["/home/me/a", "/home/me/b"], "extra": 1}"#;
        fs::write(&file, future).unwrap();
        let mut s = store(&dir, LINUX);
        assert!(s.trust("/home/me/new"));
        assert!(s.is_trusted("/home/me/new"), "the decision lasts this session");
        assert_eq!(fs::read_to_string(&file).unwrap(), future);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no backup, no tmp");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        // A folder under the file's name: reading it fails on every platform.
        let file = dir.path().join("repo-trust.json");
        fs::create_dir(&file).unwrap();
        let mut s = store(&dir, LINUX);
        assert!(s.trust("/home/me/new"));
        assert!(s.is_trusted("/home/me/new"));
        assert!(file.is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_corrupt_file_goes_aside_once_before_the_first_write() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("repo-trust.json");
        let bak = dir.path().join("repo-trust.json.bak");
        for corrupt in ["{ this is not json", r#"{"version": 1, "trusted": {"/a": true}}"#, "null"]
        {
            fs::write(&file, corrupt).unwrap();
            let _ = fs::remove_file(&bak);
            let mut s = store(&dir, LINUX);
            assert!(!bak.exists(), "reading moves nothing: {corrupt}");
            s.trust("/home/me/a");
            assert_eq!(fs::read_to_string(&bak).unwrap(), corrupt);
            s.trust("/home/me/b");
            assert_eq!(store(&dir, LINUX).list(), ["/home/me/a", "/home/me/b"], "{corrupt}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "one backup: {corrupt}");
        }
    }

    #[test]
    fn a_corrupt_file_never_replaces_an_earlier_backup() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("repo-trust.json");
        fs::write(dir.path().join("repo-trust.json.bak"), "first").unwrap();
        fs::write(&file, "second {").unwrap();
        store(&dir, LINUX).trust("/home/me/a");
        assert_eq!(fs::read_to_string(dir.path().join("repo-trust.json.bak")).unwrap(), "first");
        let kept = fs::read_dir(dir.path()).unwrap().filter_map(|e| {
            let name = e.unwrap().file_name().into_string().unwrap();
            (name.ends_with(".bak") && name != "repo-trust.json.bak").then_some(name)
        });
        let kept: Vec<String> = kept.collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read_to_string(dir.path().join(&kept[0])).unwrap(), "second {");
    }

    #[test]
    fn without_a_folder_trust_lasts_the_session() {
        let mut s = TrustStore::open(None, LINUX);
        assert!(s.trust("/home/me/app"));
        assert!(s.is_trusted("/home/me/app"));
    }
}
