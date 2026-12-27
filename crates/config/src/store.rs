//! Opening and saving the config file, and what happens when it is not usable.

use crate::atomic::{sweep_orphan_tmps, write_atomic};
use crate::format::{parse, to_pretty};
use crate::repair::{Config, Platform, default_config, drops_a_part, is_newer, repair};
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Why [`ConfigFile::open`] answered what it answered. Everything but `None` is not, or not all of,
/// the user's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// The file was read (and repaired).
    None,
    /// There is no file yet.
    Missing,
    /// It did not parse. It was moved aside to `backup`; `None` if even that failed, and then it
    /// is the only copy of the user's settings, left alone like an unreadable one.
    Corrupt { backup: Option<PathBuf> },
    /// It parsed, but a part of it had another shape and is the default now. A copy of the file is
    /// at `backup`; `None` if that could not be written, and then the file is left alone.
    Repaired { backup: Option<PathBuf> },
    /// A newer version of the app wrote it, and this one may not know all of it. A copy, as with
    /// [`Fallback::Repaired`].
    Newer { backup: Option<PathBuf> },
    /// It is there but could not be read (a virus scanner holding it at startup). That says
    /// nothing about its content, so it is left alone and not written over this session.
    Unreadable,
}

impl Fallback {
    /// The file is not written over this session: whatever is in it is still the user's.
    pub fn keeps_file(&self) -> bool {
        use Fallback::{Corrupt, Newer, Repaired, Unreadable};
        let alone = matches!(self, Corrupt { backup: None } | Repaired { backup: None });
        alone || matches!(self, Unreadable | Newer { backup: None })
    }
}

/// The app's one handle on its config file: what was loaded, why, and the way to write it.
pub struct ConfigFile {
    pub config: Config,
    pub fallback: Fallback,
    /// `None`: no file behind it at all (see [`ConfigFile::detached`]).
    path: Option<PathBuf>,
    /// Every write of this file goes through it, so all of them share one order.
    saver: Saver,
}

impl ConfigFile {
    /// Loads `path`, sweeping leftover tmp files of crashed saves first. Never fails: whatever is
    /// wrong with the file, the answer is the defaults and the reason.
    pub fn open(path: &Path, p: Platform) -> ConfigFile {
        sweep_orphan_tmps(path);
        let (config, fallback) = match read(path) {
            Read::Parsed(v) if is_newer(&v) => {
                (repair(&v, p), Fallback::Newer { backup: copy_aside(path) })
            }
            Read::Parsed(v) if drops_a_part(&v) => {
                (repair(&v, p), Fallback::Repaired { backup: copy_aside(path) })
            }
            Read::Parsed(v) => (repair(&v, p), Fallback::None),
            Read::Missing => (default_config(p), Fallback::Missing),
            Read::Unreadable => (default_config(p), Fallback::Unreadable),
            Read::Corrupt => (default_config(p), Fallback::Corrupt { backup: back_up(path) }),
        };
        ConfigFile::new(config, fallback, Some(path.to_path_buf()))
    }

    /// The defaults with no file behind them, for a system without a config folder at all: the
    /// app runs, nothing is saved.
    pub fn detached(p: Platform) -> ConfigFile {
        ConfigFile::new(default_config(p), Fallback::Missing, None)
    }

    fn new(config: Config, fallback: Fallback, path: Option<PathBuf>) -> ConfigFile {
        // Nothing is written over a file that is still the only copy (see `save`).
        let target = path.clone().filter(|_| !fallback.keeps_file());
        let saver = Saver {
            path: target,
            next: Arc::default(),
            written: Arc::default(),
            failed: Arc::default(),
        };
        ConfigFile { config, fallback, path, saver }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes `config` atomically. `Ok(false)`: refused — the file could not be read (or not moved
    /// aside) when it was opened, and writing would replace the user's real settings with these;
    /// or there is no file.
    pub fn save(&self, config: &Config) -> io::Result<bool> {
        self.saver.save(self.saver.ticket(), config)
    }

    /// A handle that saves this file from any thread (the autosave writes off the UI thread),
    /// in one order with [`ConfigFile::save`] and under its refusals.
    pub fn saver(&self) -> Saver {
        self.saver.clone()
    }
}

/// Saves the config from any thread; of saves that overlap, the newest wins. Take a
/// [`Saver::ticket`] when the config is read, then save that config with it: a save whose ticket
/// is older than one already written is skipped, so a slow autosave can never put an old config
/// back over the one the quit just wrote.
#[derive(Clone)]
pub struct Saver {
    /// `None`: nothing may be written (no file, or one that could not be read).
    path: Option<PathBuf>,
    next: Arc<AtomicU64>,
    /// The newest ticket written; the lock also keeps two writes from running at once.
    written: Arc<Mutex<u64>>,
    /// The newest ticket whose write failed, 0 once one at least as new is written: what is in
    /// memory is not on disk, so the next save must not be skipped for looking unchanged.
    /// Changed under the `written` lock only.
    failed: Arc<AtomicU64>,
}

impl Saver {
    /// A number for the config as it is now, newer than every one handed out before.
    pub fn ticket(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Writes `config` atomically, unless a save with a newer ticket was written already.
    /// `Ok(false)`: not written (refused, or older than what is on disk).
    pub fn save(&self, ticket: u64, config: &Config) -> io::Result<bool> {
        let Some(path) = &self.path else { return Ok(false) };
        let mut written = self.written.lock().unwrap_or_else(|e| e.into_inner());
        if ticket <= *written {
            return Ok(false);
        }
        if let Err(e) = write_atomic(path, to_pretty(config).as_bytes()) {
            self.failed.fetch_max(ticket, Ordering::Relaxed);
            return Err(e);
        }
        // An older config landing after a newer one failed leaves the newer one unwritten.
        if self.failed.load(Ordering::Relaxed) <= ticket {
            self.failed.store(0, Ordering::Relaxed);
        }
        *written = ticket;
        Ok(true)
    }

    /// A write of this file failed, and no save at least as new has been written since.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed) != 0
    }
}

enum Read {
    Parsed(Value),
    Missing,
    Unreadable,
    Corrupt,
}

fn read(path: &Path) -> Read {
    // A check that fails (access denied) says nothing about the file: it may be there, and must
    // not be written over as if it were missing.
    match path.try_exists() {
        Ok(true) => {}
        Ok(false) => return Read::Missing,
        // A file where a parent folder should be: nothing can be there.
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => return Read::Missing,
        Err(_) => return Read::Unreadable,
    }
    let Ok(bytes) = fs::read(path) else { return Read::Unreadable };
    // Invalid UTF-8 is replaced rather than refused, as Node's `readFileSync(path, 'utf8')` does.
    let text = String::from_utf8_lossy(&bytes);
    // A byte order mark, as Windows PowerShell 5.1 writes one after a hand edit: the rest is
    // still the user's settings, not a corrupt file.
    match parse(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(v) => Read::Parsed(v),
        Err(_) => Read::Corrupt,
    }
}

/// Moves a corrupt file aside.
fn back_up(path: &Path) -> Option<PathBuf> {
    let bak = backup_path(path, "");
    fs::rename(path, &bak).ok().map(|()| bak)
}

/// A copy of the file as it is, which the next save writes over. Starts that save nothing make
/// one copy only.
fn copy_aside(path: &Path) -> Option<PathBuf> {
    let text = fs::read(path).ok()?;
    let first = sibling(path, ".bak");
    if fs::read(&first).is_ok_and(|kept| kept == text) {
        return Some(first);
    }
    let bak = backup_path(path, "");
    write_atomic(&bak, &text).ok().map(|()| bak)
}

/// `<file><tag>.bak`, or `<file><tag>.<millis>.bak` when that exists already: a second backup
/// must never replace the first, which may be the only copy of the original.
pub fn backup_path(path: &Path, tag: &str) -> PathBuf {
    let bak = sibling(path, &format!("{tag}.bak"));
    if !bak.exists() {
        return bak;
    }
    let millis = trunkr_core::clock::epoch_now_ms();
    sibling(path, &format!("{tag}.{millis}.bak"))
}

/// `path` with `suffix` appended to its file name.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or(OsStr::new("")).to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::{ConfigFile, Fallback};
    use crate::format::to_pretty;
    use crate::paths::CONFIG_FILE;
    use crate::repair::{Platform, default_config};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;

    const WIN: Platform = Platform::Windows;

    /// Every entry of `dir` with its content (a folder reads as "<dir>").
    fn listing(dir: &Path) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let content = fs::read_to_string(e.path()).unwrap_or_else(|_| "<dir>".into());
                (e.file_name().to_string_lossy().into_owned(), content)
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = ConfigFile::open(&dir.path().join(CONFIG_FILE), WIN);
        assert_eq!(file.fallback, Fallback::Missing);
        assert_eq!(file.config, default_config(WIN));
        assert!(listing(dir.path()).is_empty());
    }

    #[test]
    fn saves_then_loads_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let file = ConfigFile::open(&path, WIN);
        let mut config = file.config.clone();
        config.insert("recents".into(), json!(["C:/x"]));
        assert!(file.save(&config).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), to_pretty(&Value::Object(config.clone())));
        let again = ConfigFile::open(&path, WIN);
        assert_eq!(again.fallback, Fallback::None);
        assert_eq!(again.config, config);
    }

    #[test]
    fn a_loaded_file_is_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, r#"{"settings": {"fontSize": 999}}"#).unwrap();
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::None);
        assert_eq!(file.config["settings"]["fontSize"], 40);
    }

    #[test]
    fn invalid_utf8_is_replaced_as_node_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, [br#"{"recents": ["a"#.as_slice(), &[0xFF], br#""]}"#].concat()).unwrap();
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::None);
        assert_eq!(file.config["recents"], json!([format!("a{}", char::REPLACEMENT_CHARACTER)]));
    }

    /// Both read by `JSON.parse` (#43): a pane name cut in the middle of an emoji, and a number
    /// beyond f64, which the repair takes for no number.
    #[test]
    fn a_lone_surrogate_or_a_huge_number_does_not_make_the_file_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, r#"{"recents": ["a\ud83d"], "settings": {"fontSize": 1e400}}"#).unwrap();
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::None);
        assert_eq!(file.config["recents"], json!([format!("a{}", char::REPLACEMENT_CHARACTER)]));
        assert_eq!(file.config["settings"]["fontSize"], 13);
        assert!(path.exists());
    }

    #[test]
    fn a_byte_order_mark_does_not_make_the_file_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, "\u{feff}{\"recents\": [\"C:/x\"]}").unwrap();
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::None);
        assert_eq!(file.config["recents"], json!(["C:/x"]));
    }

    #[test]
    fn a_failed_save_is_flagged_until_one_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        // Its folder is not there yet: the write fails.
        let path = dir.path().join("later").join(CONFIG_FILE);
        let file = ConfigFile::open(&path, WIN);
        let saver = file.saver();
        assert!(!saver.failed());
        assert!(file.save(&file.config).is_err());
        assert!(saver.failed() && file.saver().failed());
        fs::create_dir(dir.path().join("later")).unwrap();
        assert!(saver.save(saver.ticket(), &file.config).unwrap());
        assert!(!saver.failed() && !file.saver().failed());
    }

    /// The autosave read config A (ticket 1), then a setting's save of B (ticket 2) failed, then
    /// A's write went through: B is still not on disk, so the next save must not be skipped.
    #[test]
    fn an_older_save_after_a_newer_one_failed_keeps_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("later").join(CONFIG_FILE);
        let file = ConfigFile::open(&path, WIN);
        let saver = file.saver();
        let (older, newer) = (saver.ticket(), saver.ticket());
        assert!(saver.save(newer, &file.config).is_err());
        fs::create_dir(dir.path().join("later")).unwrap();
        assert!(saver.save(older, &file.config).unwrap());
        assert!(saver.failed(), "the newer config was never written");
        assert!(saver.save(saver.ticket(), &file.config).unwrap());
        assert!(!saver.failed());
    }

    #[test]
    fn corrupt_file_is_backed_up_and_defaults_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, "{nope").unwrap();
        let file = ConfigFile::open(&path, WIN);
        let bak = dir.path().join(format!("{CONFIG_FILE}.bak"));
        assert_eq!(file.fallback, Fallback::Corrupt { backup: Some(bak.clone()) });
        assert_eq!(file.config, default_config(WIN));
        assert_eq!(fs::read_to_string(&bak).unwrap(), "{nope");
        assert!(!path.exists());
    }

    /// A list of another shape is emptied by the repair: the file as it was stays beside it, and
    /// the config does not count as the user's (sync takes the loss for a reset, not a deletion).
    #[test]
    fn a_file_the_repair_drops_a_part_of_is_copied_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let text = r#"{"workspaces": {"id": "a"}, "recents": ["C:/x"]}"#;
        fs::write(&path, text).unwrap();
        let bak = dir.path().join(format!("{CONFIG_FILE}.bak"));
        // A start that saves nothing makes no second copy.
        for _ in 0..2 {
            let file = ConfigFile::open(&path, WIN);
            assert_eq!(file.fallback, Fallback::Repaired { backup: Some(bak.clone()) });
            assert_eq!(file.config["recents"], json!(["C:/x"]), "the rest is still read");
            assert_eq!(listing(dir.path()).len(), 2);
        }
        let file = ConfigFile::open(&path, WIN);
        assert!(file.save(&file.config).unwrap());
        assert_eq!(fs::read_to_string(&bak).unwrap(), text);
        assert_eq!(ConfigFile::open(&path, WIN).fallback, Fallback::None);
        assert!(Fallback::Repaired { backup: None }.keeps_file(), "the only copy stays");
    }

    /// WHEN a newer version of the app wrote the file THEN it stays as it was beside the one this
    /// version makes of it, and only that start says so.
    #[test]
    fn a_newer_versions_file_is_copied_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let text = r#"{"version": 2, "settings": {"theme": "one of its own"}}"#;
        fs::write(&path, text).unwrap();
        let bak = dir.path().join(format!("{CONFIG_FILE}.bak"));
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::Newer { backup: Some(bak.clone()) });
        assert!(!file.fallback.keeps_file() && Fallback::Newer { backup: None }.keeps_file());
        assert!(file.save(&file.config).unwrap());
        assert_eq!(fs::read_to_string(&bak).unwrap(), text);
        assert_eq!(ConfigFile::open(&path, WIN).fallback, Fallback::None);
    }

    #[test]
    fn a_second_corrupt_load_never_overwrites_the_first_bak() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let first = dir.path().join(format!("{CONFIG_FILE}.bak"));
        fs::write(&first, "first").unwrap();
        fs::write(&path, "{second").unwrap();
        let file = ConfigFile::open(&path, WIN);
        let Fallback::Corrupt { backup: Some(second) } = file.fallback else {
            panic!("expected a backup, got {:?}", file.fallback)
        };
        assert_ne!(second, first);
        let name = second.file_name().unwrap().to_str().unwrap();
        let stamp =
            name.strip_prefix(&format!("{CONFIG_FILE}.")).unwrap().strip_suffix(".bak").unwrap();
        assert!(stamp.len() >= 13 && stamp.bytes().all(|b| b.is_ascii_digit()), "{name}");
        assert_eq!(fs::read_to_string(&first).unwrap(), "first");
        assert_eq!(fs::read_to_string(&second).unwrap(), "{second");
    }

    /// A file that is there but cannot be moved (another handle holds it without share-delete):
    /// defaults load, no backup is claimed that does not exist, and nothing is written over it.
    #[cfg(windows)]
    #[test]
    fn a_corrupt_file_that_cannot_be_moved_claims_no_backup() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, "{nope").unwrap();
        // FILE_SHARE_READ only: reading works, renaming does not.
        let hold = fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::Corrupt { backup: None });
        assert_eq!(file.config, default_config(WIN));
        // The other program lets go, and the autosave comes: the only copy stays.
        drop(hold);
        assert!(!file.save(&file.config).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{nope");
    }

    #[test]
    fn an_unreadable_file_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        // A folder where the file should be: it exists, but reading it fails.
        fs::create_dir(&path).unwrap();
        let before = listing(dir.path());
        let file = ConfigFile::open(&path, WIN);
        assert_eq!(file.fallback, Fallback::Unreadable);
        assert_eq!(file.config, default_config(WIN));
        assert!(!file.save(&file.config).unwrap());
        assert!(path.is_dir());
        assert_eq!(listing(dir.path()), before);
    }

    #[test]
    fn a_detached_file_is_never_saved() {
        let file = ConfigFile::detached(WIN);
        assert_eq!(file.fallback, Fallback::Missing);
        assert_eq!(file.config, default_config(WIN));
        assert_eq!(file.path(), None);
        assert!(!file.save(&file.config).unwrap());
    }

    #[test]
    fn open_sweeps_orphan_tmps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let orphan = dir.path().join(format!("{CONFIG_FILE}.{}.1.tmp", std::process::id()));
        fs::write(&orphan, "stale").unwrap();
        fs::write(&path, "{}").unwrap();
        ConfigFile::open(&path, WIN);
        assert!(!orphan.exists());
        assert!(path.exists());
    }

    #[test]
    fn the_newest_save_wins_and_a_refused_file_stays_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let file = ConfigFile::open(&path, WIN);
        let saver = file.saver();
        let (old, new) = (saver.ticket(), saver.ticket());
        let mut config = file.config.clone();
        let layout = serde_json::json!({"tabs": [{"title": "New", "tree": {}}], "activeTab": 0});
        config.insert("lastLayout".into(), layout);
        assert!(saver.save(new, &config).unwrap());
        // The older one arrives late: skipped, the newer stays.
        assert!(!saver.save(old, &file.config).unwrap());
        assert!(!saver.save(new, &file.config).unwrap());
        let back = ConfigFile::open(&path, WIN);
        assert_eq!(back.config["lastLayout"]["tabs"][0]["title"], "New");
        // Clones share the order, and so does the file's own save.
        let late = saver.ticket();
        assert!(file.save(&config).unwrap());
        assert!(!saver.clone().save(late, &file.config).unwrap());
        assert_eq!(ConfigFile::open(&path, WIN).config["lastLayout"]["tabs"][0]["title"], "New");
        // No file behind it, or one that could not be read: nothing is written.
        assert!(!ConfigFile::detached(WIN).saver().save(9, &config).unwrap());
        let unreadable = ConfigFile::new(config.clone(), Fallback::Unreadable, Some(path.clone()));
        let before = fs::read(&path).unwrap();
        assert!(!unreadable.saver().save(9, &config).unwrap());
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
