//! Claude Code's memory notes' round (#280): right after a settings round that
//! succeeded, under the vault it just checked. Pull, the vault's and the rollback checks, read the
//! synced memory folders, merge each bucket against its base, push with the server's revision as
//! the lock, then write into the folders and save the base. Pushed first and written after: a round
//! that dies between the two leaves the disk as it was, and the next one finds the server's notes
//! still to write; written first, a failed push would leave a base that claims what the server
//! does not have.
//!
//! Nothing of the notes is said in a state but names and counts: a note's text never leaves the
//! sealed payload, the sealed base and the folders.

use super::{Config, MAX_SYNC_ATTEMPTS, SyncGet, SyncManager, parse_envelope, same_salts};
use crate::lineage::new_id;
use crate::memory::{
    Base, Entry, Join, Merged, Mine, Note, Payload, PayloadError, Row, merge_bucket, note_key,
    read_row, respelt,
};
use crate::memory_store::{BucketBase, MemoryBase, MemoryStore};
use crate::store::account_key;
use crate::vault::{self, MemoryError, Vmk};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, TryLockError};
use std::thread;
use std::time::{Duration, Instant};
use trunkr_account::manager::{MemoryBlob, MemoryPut, SyncError};
use trunkr_config::format::to_compact;
use trunkr_core::path_links::{is_under, set_path_link};
use trunkr_core::picker::label_from_cwd;
use trunkr_pulse::memory::Profile;
use trunkr_pulse::memory::sync::{
    self as folders, Found, Key, MemoryFolder, ReadBucket, Sharer, Signature, Stamp, Wait,
    WriteError, owner,
};
use trunkr_secrets::Zeroizing;

/// Where this device keeps the buckets it syncs, in the config's `ui` (never synced): per Trunkr
/// account by its store's name ([`account_key`]), a list of bucket keys (`ws:<id>`,
/// `folder:<path>`).
pub const MEMORY_KEYS: &str = "memorySync";

/// How often the app asks whether a note changed ([`SyncManager::memory_tick`]): notes leave a
/// device the user walked away from within this long.
pub const MEMORY_PACE: Duration = Duration::from_secs(600);

/// How often [`SyncManager::between_rounds`] looks whether one ended.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// The bucket keys this device syncs for `account`, in order; a key outside the grammar is none.
pub fn memory_keys(config: &Config, account: &str) -> Vec<String> {
    let all = config.get("ui").and_then(|u| u.get(MEMORY_KEYS));
    let keys = all.and_then(|m| m.get(account_key(account))).and_then(Value::as_array);
    let mut out: Vec<String> = keys
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|k| Key::parse(k).is_some())
        .map(str::to_owned)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `config` with the bucket `key` synced (or no longer) for `account` on this device.
pub fn set_memory_sync(config: &Config, account: &str, key: &str, on: bool) -> Config {
    let mut keys = memory_keys(config, account);
    keys.retain(|k| k != key);
    if on && Key::parse(key).is_some() {
        keys.push(key.to_owned());
        keys.sort();
    }
    let mut out = config.clone();
    let ui = out.entry("ui").or_insert_with(|| Value::Object(Map::new()));
    if !ui.is_object() {
        *ui = Value::Object(Map::new());
    }
    if let Some(ui) = ui.as_object_mut() {
        let all = ui.entry(MEMORY_KEYS).or_insert_with(|| Value::Object(Map::new()));
        if !all.is_object() {
            *all = Value::Object(Map::new());
        }
        if let Some(all) = all.as_object_mut() {
            all.insert(account_key(account), keys.into());
        }
    }
    out
}

/// `config` once folders of this device have the names `now` gives them: a picked folder is found where
/// it is now. Its key stays, which the other devices know it by.
pub fn follow_picked_folders(
    config: &Config,
    home: &str,
    now: &dyn Fn(&str) -> Option<String>,
) -> Config {
    let all = config.get("ui").and_then(|ui| ui.get(MEMORY_KEYS)?.as_object());
    let keys = all.into_iter().flat_map(Map::values).filter_map(Value::as_array).flatten();
    let mut out = config.clone();
    for key in keys.filter_map(Value::as_str) {
        let Some(Key::Folder(path)) = Key::parse(key) else { continue };
        if let Some(new) = folders::picked_folder(config, path, home).and_then(|own| now(&own)) {
            out = set_path_link(&out, &format!("memory:{path}"), Some(&new));
        }
    }
    out
}

/// This device's memory folders as the round sees them: `trunkr_pulse::memory::sync`'s, which a
/// test can step in between.
pub trait MemoryDisk: Send + Sync {
    /// The Claude profiles whose memory can sync here: System, then the accounts of `config`.
    fn profiles(&self, config: &Config) -> Vec<Profile>;
    /// This device's home folder, for a picked folder's `~`.
    fn home(&self) -> String;
    fn find(&self, key: &str, profile: &str, config: &Config, profiles: &[Profile]) -> Found {
        folders::find(key, profile, config, profiles, &self.home())
    }
    fn read(&self, dir: &Path) -> io::Result<ReadBucket> {
        folders::read_bucket(dir)
    }
    fn put(
        &self,
        dir: &Path,
        name: &str,
        text: &str,
        row: Option<&str>,
        expect: Option<Stamp>,
    ) -> Result<Option<String>, WriteError> {
        folders::put_note(dir, name, text, row, expect)
    }
    fn remove(&self, dir: &Path, name: &str, expect: Stamp) -> Result<(), WriteError> {
        folders::remove_note(dir, name, expect)
    }
    fn sweep(&self, dir: &Path) {
        folders::sweep_parts(dir)
    }
    /// What `dir` holds now, to tell later that a note changed ([`SyncManager::memory_tick`]).
    fn signature(&self, dir: &Path) -> Signature {
        folders::signature(dir)
    }
}

/// The Claude profiles of a config, as the app's memory panel takes them.
pub type Profiles = Arc<dyn Fn(&Config) -> Vec<Profile> + Send + Sync>;

/// The app's memory folders: its profiles, and the user's home folder.
pub struct FileMemory {
    pub profiles: Profiles,
    pub home: String,
}

impl MemoryDisk for FileMemory {
    fn profiles(&self, config: &Config) -> Vec<Profile> {
        (self.profiles)(config)
    }
    fn home(&self) -> String {
        self.home.clone()
    }
}

/// Why the last memory round did not finish, or what it needs from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryProblem {
    Offline,
    Unauthorized,
    EmailUnconfirmed,
    PremiumRequired,
    /// Over the server's cap: the settings synced, the notes did not.
    TooLarge,
    /// Another device kept pushing at the same time.
    RetryExhausted,
    /// The server's notes are older than what this device last synced ("Use this device's notes":
    /// [`SyncManager::memory_use_mine`]).
    Older,
    /// The server holds none of the notes this device synced (none there, or the empty row a reset
    /// left): the same way on, "Use this device's notes".
    Gone,
    /// The server's notes are another vault's. `replace`: the settings vault is still this
    /// device's, so "Replace with this device's notes" is on offer ([`SyncManager::memory_replace`]).
    OtherVault {
        replace: bool,
    },
    /// The server's notes of this vault do not open ("Replace with this device's notes").
    Unreadable,
    /// A newer Trunkr wrote them: update this one.
    Newer,
    /// This device has no keystore: the base cannot be kept, so no notes sync.
    NoKeystore,
    /// The server has no route for the notes (#888): they did not sync, and nothing says the
    /// server lost them, so no "Use this device's notes".
    NoRoute,
    Internal,
}

/// A synced bucket as the state names it: never a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBucket {
    pub key: String,
    pub profile: String,
    /// The workspace's name, or the picked folder's.
    pub label: String,
}

/// A bucket that waits on this device: nothing is read, written or deleted there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub key: String,
    pub label: String,
    pub wait: Wait,
}

/// A workspace (or picked folder) whose memory another one syncs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Through {
    pub key: String,
    pub label: String,
    /// The label of the one that syncs it.
    pub owner: String,
    /// Its key: the switch of any of them switches the owner's ([`switch_memory_sync`]).
    pub owner_key: String,
}

/// A bucket whose memory folder is another than the one it last synced: not synced until the user
/// agrees ([`SyncManager::memory_sync_moved`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub bucket: MemoryBucket,
    /// The vault's notes of it, which a "Sync this folder" joins.
    pub notes: usize,
    /// The question was asked for its folder now ([`SyncManager::memory_asked`]).
    pub asked: bool,
}

/// Deletes of one bucket held back for the user ([`SyncManager::memory_settle_held`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub bucket: MemoryBucket,
    pub notes: Vec<String>,
}

/// What the last memory round did, for the Sync page's "Claude memory" line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryState {
    pub problem: Option<MemoryProblem>,
    /// The notes in the buckets this device synced.
    pub notes: usize,
    pub workspaces: usize,
    pub folders: usize,
    pub waits: Vec<Waiting>,
    pub through: Vec<Through>,
    pub moved: Vec<Moved>,
    pub held: Vec<Held>,
    /// The notes of a synced bucket that do not sync from here (too large, not text, a name not
    /// every system holds).
    pub unseen: Vec<String>,
    /// The notes the last round that wrote any wrote here from other devices.
    pub arrived: Vec<String>,
    /// The conflict copies of the last round that made any.
    pub copies: Vec<String>,
    /// The picked folders other devices sync and this one does not ("Sync here").
    pub offered: Vec<String>,
    /// This device's base no longer opened (a keyring reset, a data folder copied from another
    /// machine), so a round of this run joined its notes with the vault's anew (#888): nothing was
    /// deleted, and a note deleted elsewhere meanwhile may be back.
    pub rejoined: bool,
}

impl MemoryState {
    fn problem(problem: MemoryProblem) -> MemoryState {
        MemoryState { problem: Some(problem), ..MemoryState::default() }
    }
}

/// The join the user asked for, given to the one round the answer starts and to no later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryJoin {
    /// Past the server's older notes, against no base, this device's versions keeping the names.
    UseMine,
    /// The server's notes of another vault (the settings vault still this device's), or that do
    /// not open, taken for none.
    Replace,
}

enum Attempt {
    Done(MemoryState),
    Stop(MemoryProblem),
    /// Another device pushed first: its notes, to try again against.
    Retry(Option<MemoryBlob>),
    /// The vault was dropped meanwhile (a sign-out, a disable): nothing more is said.
    Gone,
}

/// A bucket this round syncs.
struct Synced {
    key: String,
    profile: String,
    folder: MemoryFolder,
    /// `None`: a join (switched on here, its folder made again, the base dropped).
    base: Option<Base>,
}

/// What [`SyncManager::plan`] found.
#[derive(Default)]
struct Plan {
    synced: Vec<Synced>,
    state: MemoryState,
}

fn problem_of(e: SyncError) -> MemoryProblem {
    match e {
        SyncError::Network | SyncError::ReauthRequired => MemoryProblem::Offline,
        SyncError::Unauthorized => MemoryProblem::Unauthorized,
        SyncError::TooLarge => MemoryProblem::TooLarge,
        SyncError::EmailUnconfirmed => MemoryProblem::EmailUnconfirmed,
        SyncError::PremiumRequired => MemoryProblem::PremiumRequired,
        SyncError::NoRoute => MemoryProblem::NoRoute,
    }
}

fn empty_payload() -> Payload {
    Payload { updated_at: 0, lineage: None, devices: BTreeMap::new(), buckets: Map::new() }
}

/// The new vault's empty notes, sealed for the reset's memory row: a making of their own.
pub(super) fn empty_notes(envelope: &Value, vmk: &Vmk, now: u64) -> Option<String> {
    let empty = Payload { lineage: Some(new_id()), ..empty_payload() };
    let plain = to_compact(&empty.to_json(i64::try_from(now).unwrap_or(i64::MAX), 0));
    vault::seal_memory(envelope, vmk, plain.as_bytes()).ok().map(|m| to_compact(&m))
}

/// The server's notes `text`, opened for this device's vault `own`.
fn open_notes(text: &str, own: &Value, vmk: &Vmk) -> Result<Payload, MemoryError> {
    let memory: Value = serde_json::from_str(text).map_err(|_| MemoryError::Malformed)?;
    let plain = vault::open_memory(&memory, own, vmk)?;
    let value: Value = serde_json::from_slice(&plain).map_err(|_| MemoryError::Malformed)?;
    Payload::parse(&value).map_err(|e| match e {
        PayloadError::Schema(_) => MemoryError::Newer,
        PayloadError::Malformed => MemoryError::Malformed,
    })
}

/// A memory folder as one key, whatever its spelling. Windows opens `C:\a` and `c:/A` as one: its
/// path with the case folded. Elsewhere the folder's identity says it: macOS's default file system
/// opens `/a/Repo` and `/a/repo` as one folder too, and one that tells case apart does not.
fn dir_key(folder: &MemoryFolder) -> String {
    if cfg!(windows) {
        folder.dir.to_string_lossy().replace('\\', "/").to_lowercase()
    } else {
        format!("{}:{}", folder.disk, folder.id)
    }
}

/// The settings vault on the server, pulled again before notes go over a row it cannot vouch for.
enum Settings {
    /// Still this device's.
    Ours,
    /// Another vault (a reset elsewhere), or none.
    Other,
    /// No answer.
    Unknown,
}

/// Two folders are one as `path_links` compares paths.
fn same_dir(a: &str, b: &Path) -> bool {
    let b = b.to_string_lossy();
    is_under(a, &b) && is_under(&b, a)
}

/// A bucket key's name on the Sync page: the workspace's, or the picked folder's own.
pub fn key_label(config: &Config, key: &str) -> String {
    match Key::parse(key) {
        Some(Key::Workspace(id)) => {
            let list = config.get("workspaces").and_then(Value::as_array);
            let ws = list
                .into_iter()
                .flatten()
                .find(|w| w.get("id").and_then(Value::as_str) == Some(id));
            let name = ws.and_then(|w| w.get("name")).and_then(Value::as_str);
            name.filter(|n| !n.is_empty()).unwrap_or("Workspace").to_owned()
        }
        Some(Key::Folder("~")) => "Home folder".to_owned(),
        Some(Key::Folder(path)) => label_from_cwd(path),
        None => String::new(),
    }
}

/// `key`'s memory is synced by `owner`.
fn through_of(config: &Config, key: &str, owner: &str) -> Through {
    Through {
        key: key.to_owned(),
        label: key_label(config, key),
        owner: key_label(config, owner),
        owner_key: owner.to_owned(),
    }
}

/// One bucket as this device read it.
fn mine_of(read: &ReadBucket) -> Mine {
    let notes = read.notes.iter().map(|n| Note {
        name: n.name.clone(),
        text: n.text.clone(),
        row: read_row(&read.index, &n.name),
        at: n.at,
    });
    Mine { notes: notes.collect(), unseen: read.unseen.iter().map(|n| note_key(n)).collect() }
}

/// Writes one bucket's merge into its memory folder: what the server has and this device has not
/// (a note, a change, a row, a delete), each only while the file is still as this round read it,
/// else left for the next round. A held delete is not written back, nor anything over a note that
/// does not sync. Answers the bucket's base after it (what the folder now holds, as this device
/// spells it; an old entry where nothing could be written) and the notes written from elsewhere.
fn write_bucket(
    disk: &dyn MemoryDisk,
    s: &Synced,
    read: &ReadBucket,
    mine: &Mine,
    merged: &Merged,
) -> (Base, Vec<String>) {
    let dir = &s.folder.dir;
    let here: BTreeMap<String, (&folders::ReadNote, &Note)> =
        read.notes.iter().zip(&mine.notes).map(|(r, n)| (note_key(&r.name), (r, n))).collect();
    let mut per_key: BTreeMap<String, usize> = BTreeMap::new();
    for name in merged.notes.keys() {
        *per_key.entry(note_key(name)).or_default() += 1;
    }
    let held: BTreeSet<String> = merged.held.iter().map(|n| note_key(n)).collect();
    let old = |key: &str| s.base.as_ref().and_then(|b| b.notes.get(key)).cloned();
    let mut next = Base::default();
    let keep = |next: &mut Base, key: &str| {
        if let Some(n) = old(key) {
            next.notes.insert(key.to_owned(), n);
        }
    };
    for key in held.iter().chain(&mine.unseen) {
        keep(&mut next, key);
    }
    let mut arrived = Vec::new();
    for (name, value) in &merged.notes {
        let key = note_key(name);
        if held.contains(&key) || mine.unseen.contains(&key) {
            continue;
        }
        // What this build cannot take, or two names of one note, passes on and is not written.
        let entry = Entry::from_json(name, value).filter(|_| per_key[&key] == 1);
        let Some(entry) = entry else {
            keep(&mut next, &key);
            continue;
        };
        let copy = merged.copies.contains(name);
        match (entry, here.get(&key)) {
            (Entry::Note(n), Some((r, m))) => {
                // Spelt as this device spells the note: its row too.
                let want = match &n.row {
                    Row::Line(row) => respelt(row, &r.name),
                    _ => None,
                };
                let row_moves = match (&m.row, &want) {
                    (Row::NotTaken, _) | (_, None) => false,
                    (Row::Line(there), Some(want)) => there != want,
                    (Row::None, Some(_)) => true,
                };
                // A row this device does not take is never replaced, nor compared.
                let base_row = |there: Row| match &m.row {
                    Row::NotTaken => want.clone().map_or(Row::None, Row::Line),
                    _ => there,
                };
                if n.text == m.text && !row_moves {
                    let row = base_row(m.row.clone());
                    let note = Note { name: r.name.clone(), text: m.text.clone(), row, at: n.at };
                    next.notes.insert(key, note);
                    continue;
                }
                let row = if m.row == Row::NotTaken { None } else { want.clone() };
                match disk.put(dir, &r.name, &n.text, row.as_deref(), Some(r.stamp)) {
                    Ok(row) => {
                        if n.text != m.text && !copy {
                            arrived.push(r.name.clone());
                        }
                        let row = base_row(row.map_or(Row::None, Row::Line));
                        let note = Note { name: r.name.clone(), text: n.text, row, at: n.at };
                        next.notes.insert(key, note);
                    }
                    Err(_) => keep(&mut next, &key),
                }
            }
            (Entry::Note(n), None) => {
                let row = match &n.row {
                    Row::Line(row) => Some(row.as_str()),
                    _ => None,
                };
                match disk.put(dir, &n.name, &n.text, row, None) {
                    Ok(row) => {
                        if !copy {
                            arrived.push(n.name.clone());
                        }
                        next.notes.insert(key, Note { row: row.map_or(Row::None, Row::Line), ..n });
                    }
                    Err(_) => keep(&mut next, &key),
                }
            }
            (Entry::Deleted(_), Some((r, _))) => {
                if disk.remove(dir, &r.name, r.stamp).is_err() {
                    keep(&mut next, &key);
                }
            }
            (Entry::Deleted(_), None) => {}
        }
    }
    // A delete made in the memory panel stays meant until its marker is out or the note is back.
    if let Some(base) = &s.base {
        for key in &base.meant {
            let marked = merged.notes.iter().any(|(n, v)| {
                note_key(n) == *key && matches!(Entry::from_json(n, v), Some(Entry::Deleted(_)))
            });
            if !marked && !here.contains_key(key) {
                next.meant.insert(key.clone());
            }
        }
    }
    (next, arrived)
}

impl SyncManager {
    /// The memory notes' round, right after a settings round that succeeded at `vmk_gen_at`.
    /// Nothing while this device syncs no bucket. Emits only where its facts changed. `join` is
    /// the user's answer this round was started with: it counts where the round meets the question
    /// it answered, and ends with the round whatever stops it.
    pub(super) fn memory_round(&self, vmk_gen_at: u64, vmk: &Vmk, join: Option<MemoryJoin>) {
        let Some(disk) = self.deps.memory.clone() else { return };
        let held =
            self.lock_if(vmk_gen_at).and_then(|i| Some((i.bound.clone()?, i.envelope.clone()?)));
        let Some((account, own)) = held else { return };
        if memory_keys(&(self.deps.read_config)(), &account).is_empty() {
            if let Some(mut inner) = self.lock_if(vmk_gen_at) {
                inner.notes_seen.clear();
            }
            return self.memory_said(vmk_gen_at, None);
        }
        // The base is sealed by the keystore: without one, nothing of the notes is kept or sent.
        if !self.deps.secrets.available() {
            let state = MemoryState::problem(MemoryProblem::NoKeystore);
            return self.memory_said(vmk_gen_at, Some(state));
        }
        let mut pulled = match self.deps.api.memory_get() {
            Ok(blob) => blob,
            Err(e) => return self.memory_stopped(vmk_gen_at, problem_of(e)),
        };
        for _ in 0..MAX_SYNC_ATTEMPTS {
            let attempt =
                self.memory_attempt(vmk_gen_at, vmk, &account, &own, pulled, join, disk.as_ref());
            match attempt {
                Attempt::Done(state) => return self.memory_said(vmk_gen_at, Some(state)),
                Attempt::Stop(problem) => return self.memory_stopped(vmk_gen_at, problem),
                Attempt::Retry(current) => pulled = current,
                Attempt::Gone => return,
            }
        }
        self.memory_stopped(vmk_gen_at, MemoryProblem::RetryExhausted)
    }

    /// The memory facts in every state from now on; emitted where they changed.
    fn memory_said(&self, vmk_gen_at: u64, state: Option<MemoryState>) {
        let Some(mut inner) = self.lock_if(vmk_gen_at) else { return };
        if inner.memory == state {
            return;
        }
        inner.memory = state;
        let current = inner.state.clone();
        self.emit(&mut inner, current);
    }

    /// A round that stopped: the last facts stand, with why.
    fn memory_stopped(&self, vmk_gen_at: u64, problem: MemoryProblem) {
        let last = self.lock().memory.clone().unwrap_or_default();
        self.memory_said(vmk_gen_at, Some(MemoryState { problem: Some(problem), ..last }));
    }

    /// Whether the server's settings vault is still this device's `own` (a fresh pull): a reset
    /// elsewhere would make a push of this device's notes one of a dead vault.
    fn settings_now(&self, own: &Value) -> Settings {
        match self.deps.api.get() {
            SyncGet::Vault { envelope, .. } => match parse_envelope(&envelope) {
                Some(e) if same_salts(&e, own) => Settings::Ours,
                _ => Settings::Other,
            },
            SyncGet::Empty => Settings::Other,
            SyncGet::Network | SyncGet::Unauthorized => Settings::Unknown,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn memory_attempt(
        &self,
        vmk_gen_at: u64,
        vmk: &Vmk,
        account: &str,
        own: &Value,
        pulled: Option<MemoryBlob>,
        join: Option<MemoryJoin>,
        disk: &dyn MemoryDisk,
    ) -> Attempt {
        let Some(vault_name) = vault::vault_name(own).map(str::to_owned) else {
            return Attempt::Stop(MemoryProblem::Internal);
        };
        // The user's answer, taken only where this round meets the question it answered.
        let (mine_asked, replace_asked) =
            (join == Some(MemoryJoin::UseMine), join == Some(MemoryJoin::Replace));
        // A base that is there but cannot be read now is never taken for none: that would bring
        // back what was deleted and join what waits for the user. One that was read and no longer
        // opens (a keyring reset, a data folder copied from another machine) will not open later
        // either (#888): it is dropped, and this round joins, which deletes nothing.
        let (loaded, dropped) = match self.deps.vaults.load_memory(account) {
            Ok(loaded) => (loaded, false),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => (None, true),
            Err(_) => return Attempt::Stop(MemoryProblem::Internal),
        };
        let mut store = loaded.clone().unwrap_or_else(|| MemoryStore {
            account: account.to_owned(),
            ..MemoryStore::default()
        });
        if store.device.is_empty() {
            store.device = new_id();
        }
        // What this device saw of this vault's notes: per making, the highest stamp.
        let seen = store.seen.as_ref().filter(|(v, _)| *v == vault_name).map(|(_, at)| at.clone());
        let rev = pulled.as_ref().map_or(0, |b| b.rev);

        // 1. What the server holds, checked in this order: no notes, another vault, a newer
        // Trunkr's, notes that do not open.
        let (mut replaced, mut use_mine) = (false, false);
        let named = pulled.as_ref().and_then(|b| b.envelope.as_deref());
        let theirs = match named {
            None => {
                // None on the server, or the empty row a reset without notes left. For a vault this
                // device synced notes under that is the server's word against its own (#280), also
                // after the server lost them (the vault removed after Premium lapsed): the user
                // goes on from this device's notes, and the others join them.
                if seen.is_some() {
                    if !mine_asked {
                        return Attempt::Stop(MemoryProblem::Gone);
                    }
                    use_mine = true;
                }
                empty_payload()
            }
            Some(text) => match open_notes(text, own, vmk) {
                Ok(p) => p,
                Err(MemoryError::Newer) => return Attempt::Stop(MemoryProblem::Newer),
                Err(MemoryError::OtherVault) => {
                    // Checked before it is offered and again before it is done: never over the
                    // notes of a vault the settings moved to.
                    let ours = match self.settings_now(own) {
                        Settings::Ours => true,
                        Settings::Other => false,
                        Settings::Unknown => return Attempt::Stop(MemoryProblem::Offline),
                    };
                    if !replace_asked || !ours {
                        return Attempt::Stop(MemoryProblem::OtherVault { replace: ours });
                    }
                    replaced = true;
                    empty_payload()
                }
                Err(MemoryError::Malformed | MemoryError::Decrypt) => {
                    if !replace_asked {
                        return Attempt::Stop(MemoryProblem::Unreadable);
                    }
                    replaced = true;
                    empty_payload()
                }
            },
        };
        let unnamed = named.is_none();

        // 2. The rollback check, as the settings round's: the revision within one lineage (a row
        // made again starts anew), and the stamp against the highest this device saw of that
        // making. A making it went on from is older also at the last stamp it saw of it: only a
        // replay serves that copy again. One it never saw (another device made the notes anew
        // after the server lost them, its clock perhaps behind) is no older copy, whatever its
        // stamp: that round joins.
        let mut base = store.base.take().unwrap_or_default();
        let lineage_same =
            base.vault == vault_name && Some(&base.lineage) == theirs.lineage.as_ref();
        if !unnamed && !replaced {
            let known = theirs.lineage.as_ref().and_then(|l| seen.as_ref()?.get(l)).copied();
            let stamp = theirs.updated_at;
            let stale = |at: i64| stamp < at || (stamp == at && !lineage_same);
            let older = (lineage_same && rev < store.rev) || known.is_some_and(stale);
            if older {
                if !mine_asked {
                    return Attempt::Stop(MemoryProblem::Older);
                }
                use_mine = true;
            }
        }
        // Then the base. This device makes the notes anew where the server holds none and where
        // the user asked to go on from this device's notes: a new lineage, which every other
        // device then joins instead of merging against its base. A base is an ancestor only of the
        // same vault's notes of the same lineage that carry every device's last push this base
        // knew of (a copy older than that, pushed onto by a device behind, is not); else each
        // bucket joins, its folder kept, so one that moved still waits for the user.
        let anew = unnamed || replaced || use_mine || theirs.lineage.is_none();
        let lineage = match (&theirs.lineage, anew) {
            (Some(l), false) => l.clone(),
            _ => new_id(),
        };
        let carries = |known: &BTreeMap<String, i64>| {
            known.iter().all(|(d, at)| theirs.devices.get(d).is_some_and(|x| x >= at))
        };
        let ancestor = !anew && lineage_same && carries(&base.devices);
        if !ancestor {
            for bucket in base.buckets.values_mut() {
                bucket.notes = None;
            }
        }
        let side = if replaced || use_mine { Join::Mine } else { Join::Theirs };

        // 3. Read and merge each bucket.
        let config = (self.deps.read_config)();
        let profiles = disk.profiles(&config);
        let Plan { synced, mut state } =
            self.plan(&config, account, &profiles, &base, &theirs, disk);
        let now = i64::try_from(self.now()).unwrap_or(i64::MAX);
        let mut out = theirs.clone();
        let mut changed = false;
        let mut merges = Vec::new();
        // Each folder as it was before this round read it: a note Claude Code changes from here
        // on is a change the next tick sees (so is what this round writes, at the price of one
        // idle round).
        let mut seen_dirs: Vec<(PathBuf, Signature)> = Vec::new();
        for s in synced {
            disk.sweep(&s.folder.dir);
            seen_dirs.push((s.folder.dir.clone(), disk.signature(&s.folder.dir)));
            // A folder that cannot be read says nothing this round: a note missed would count as
            // deleted.
            let Ok(read) = disk.read(&s.folder.dir) else {
                let (key, label) = (s.key.clone(), key_label(&config, &s.key));
                let waiting = Waiting { key, label, wait: Wait::Folder };
                if !state.waits.contains(&waiting) {
                    state.waits.push(waiting);
                }
                continue;
            };
            let mine = mine_of(&read);
            let their = theirs.notes(&s.key, &s.profile);
            let merged = merge_bucket(s.base.as_ref(), &mine, &their, side, now);
            if !merged.same_as(&their) {
                changed = true;
                out.set_notes(&s.key, &s.profile, merged.notes.clone());
            }
            merges.push((s, read, mine, merged));
        }

        // 4. Push, with the pulled revision as the lock.
        let mut rev_now = rev;
        let mut stamped = None;
        // Notes made anew go up, changed or not: so they hold, and the other devices join them.
        if changed || anew {
            // Onto a row that names no vault (a reset elsewhere left it), or over notes of another
            // vault or that do not open: only while the settings vault is still this device's.
            if unnamed || replaced {
                match self.settings_now(own) {
                    Settings::Ours => {}
                    Settings::Other => {
                        return Attempt::Stop(MemoryProblem::OtherVault { replace: false });
                    }
                    Settings::Unknown => return Attempt::Stop(MemoryProblem::Offline),
                }
            }
            // Above what was pulled and all this device saw: a device whose clock runs behind
            // never stamps two pushes alike, so an older copy is never one of the same stamp.
            let above = |at: i64| at.saturating_add(1);
            let top = seen.as_ref().and_then(|stamps| stamps.values().max().copied());
            let at = now.max(above(theirs.updated_at)).max(top.map_or(0, above));
            out.lineage = Some(lineage.clone());
            if anew {
                out.devices.clear();
            }
            out.devices.insert(store.device.clone(), at);
            let plain = Zeroizing::new(to_compact(&out.to_json(at, at)));
            let Ok(sealed) = vault::seal_memory(own, vmk, plain.as_bytes()) else {
                return Attempt::Stop(MemoryProblem::Internal);
            };
            if self.lock_if(vmk_gen_at).is_none() {
                return Attempt::Gone;
            }
            match self.deps.api.memory_put(rev, &to_compact(&sealed)) {
                Ok(MemoryPut::Stored { rev }) => {
                    rev_now = rev;
                    stamped = Some(at);
                }
                Ok(MemoryPut::Conflict(current)) => return Attempt::Retry(current),
                Err(e) => return Attempt::Stop(problem_of(e)),
            }
        }
        if self.lock_if(vmk_gen_at).is_none() {
            return Attempt::Gone;
        }

        // 5. Write into the folders, and 6. save the base: per note what this device read or
        // wrote; a bucket not synced this round keeps its old entry.
        let mut buckets = base.buckets;
        let (mut arrived, mut copies) = (Vec::new(), Vec::new());
        for (s, read, mine, merged) in &merges {
            let (notes, came) = write_bucket(disk, s, read, mine, merged);
            arrived.extend(came);
            copies.extend(merged.copies.iter().cloned());
            let label = key_label(&config, &s.key);
            if !merged.held.is_empty() {
                let bucket = MemoryBucket { key: s.key.clone(), profile: s.profile.clone(), label };
                state.held.push(Held { bucket, notes: merged.held.clone() });
            }
            state.unseen.extend(read.unseen.iter().cloned());
            state.notes += merged
                .notes
                .iter()
                .filter(|(n, v)| matches!(Entry::from_json(n, v), Some(Entry::Note(_))))
                .count();
            let path = s.folder.dir.to_string_lossy().into_owned();
            let bucket =
                BucketBase { path, id: s.folder.id.clone(), notes: Some(notes), asked: None };
            buckets.insert((s.key.clone(), s.profile.clone()), bucket);
        }
        let keys: BTreeSet<&str> = merges.iter().map(|(s, ..)| s.key.as_str()).collect();
        state.workspaces = keys.iter().filter(|k| k.starts_with("ws:")).count();
        state.folders = keys.len() - state.workspaces;
        // The last round that wrote any says them: an idle one after it changes nothing there.
        let last = self.lock().memory.clone().unwrap_or_default();
        state.arrived = if arrived.is_empty() { last.arrived } else { arrived };
        state.copies = if copies.is_empty() { last.copies } else { copies };
        state.rejoined = dropped || last.rejoined;

        // What this device saw of this vault's notes, in the making now agreed on: what it pushed,
        // or what it pulled of them.
        let mark = stamped.or((!unnamed && !replaced).then_some(theirs.updated_at));
        let mut seen = seen.unwrap_or_default();
        if let Some(at) = mark {
            let top = seen.entry(lineage.clone()).or_insert(at);
            *top = (*top).max(at);
        }
        store.rev = rev_now;
        store.seen = (!seen.is_empty()).then(|| (vault_name.clone(), seen));
        // The devices' last pushes of the copy now agreed on: the one pushed, else the one pulled.
        let devices = if stamped.is_some() { out.devices } else { theirs.devices };
        store.base = Some(MemoryBase { vault: vault_name, lineage, devices, buckets });
        // An idle round leaves the file as it is.
        if loaded.as_ref() != Some(&store) && self.deps.vaults.save_memory(&store).is_err() {
            state.problem = Some(MemoryProblem::Internal);
        }
        if let Some(mut inner) = self.lock_if(vmk_gen_at) {
            inner.notes_seen = seen_dirs;
        }
        Attempt::Done(state)
    }

    /// The buckets this round syncs, and what the others are: per profile, every saved
    /// workspace's memory folder here, so one folder that several share (a repository and its
    /// worktrees) syncs once, under its owner's key, when any of them is switched on; then the
    /// picked folders no workspace syncs. A bucket whose folder moved, or that waits, is not
    /// synced; nor a workspace another account's sync brought in and the user has not kept (#285).
    fn plan(
        &self,
        config: &Config,
        account: &str,
        profiles: &[Profile],
        base: &MemoryBase,
        theirs: &Payload,
        disk: &dyn MemoryDisk,
    ) -> Plan {
        let keys = memory_keys(config, account);
        // What Settings Sync holds back sends no notes either (#888): another account's
        // workspace, and while the marks cannot be read every unmarked one the vault lacks (#858).
        // Whatever this device's area switches say: they are about the settings, and the base a
        // settings round just left holds all the vault has.
        let foreign: Vec<String> = {
            let inner = self.lock();
            let held = self.deps.origins.held(config, account, inner.base.as_ref(), None, &[]);
            held.into_iter().filter(|(l, _)| *l == "workspaces").map(|(_, id)| id).collect()
        };
        let in_vault = |key: &str, profile: &str| {
            theirs.buckets.get(key).and_then(|b| b.get(profile)).is_some_and(Value::is_object)
        };
        let ids: Vec<&str> = config
            .get("workspaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|w| w.get("id")?.as_str())
            .filter(|id| !id.is_empty() && !foreign.iter().any(|f| f == id))
            .collect();
        let mut plan = Plan::default();
        let mut here: BTreeSet<String> = BTreeSet::new();
        let mut waits: Vec<(String, Wait)> = Vec::new();
        let sync = |plan: &mut Plan, key: &str, profile: &str, folder: MemoryFolder| {
            let bucket = base.buckets.get(&(key.to_owned(), profile.to_owned()));
            let base = match bucket {
                // Another folder than the one it last synced: not until the user agrees.
                Some(b) if !same_dir(&b.path, &folder.dir) => {
                    let asked = b.asked.as_deref().is_some_and(|a| same_dir(a, &folder.dir));
                    let label = key_label(config, key);
                    let bucket = MemoryBucket { key: key.into(), profile: profile.into(), label };
                    let notes = theirs.notes(key, profile);
                    let notes = notes.values().filter(|v| v.get("text").is_some()).count();
                    plan.state.moved.push(Moved { bucket, notes, asked });
                    return;
                }
                // The same path, made again: a join, which deletes nothing.
                Some(b) if b.id != folder.id => None,
                Some(b) => b.notes.clone(),
                None => None,
            };
            let (key, profile) = (key.to_owned(), profile.to_owned());
            plan.synced.push(Synced { key, profile, folder, base });
        };
        let through = |plan: &mut Plan, key: &str, owner: &str| {
            let through = through_of(config, key, owner);
            if !plan.state.through.contains(&through) {
                plan.state.through.push(through);
            }
        };
        for profile in profiles {
            let p = profile.id.as_str();
            let mut groups: BTreeMap<String, Vec<(String, MemoryFolder)>> = BTreeMap::new();
            for id in &ids {
                let key = format!("ws:{id}");
                match disk.find(&key, p, config, profiles) {
                    Found::Here(folder) => {
                        here.insert(key.clone());
                        groups.entry(dir_key(&folder)).or_default().push((key, folder));
                    }
                    Found::Waits(wait) if keys.contains(&key) => waits.push((key, wait)),
                    _ => {}
                }
            }
            let mut synced_dirs: BTreeMap<String, String> = BTreeMap::new();
            let mut idle: Vec<(String, Vec<String>)> = Vec::new();
            for (dir, sharers) in groups {
                if !sharers.iter().any(|(k, _)| keys.contains(k)) {
                    idle.push((dir, sharers.into_iter().map(|(k, _)| k).collect()));
                    continue;
                }
                let weighed: Vec<Sharer> = sharers
                    .iter()
                    .map(|(k, f)| Sharer {
                        id: k,
                        has_base: base
                            .buckets
                            .get(&(k.clone(), p.to_owned()))
                            .is_some_and(|b| same_dir(&b.path, &f.dir)),
                        in_vault: in_vault(k, p),
                        at_checkout: f.at_checkout(),
                    })
                    .collect();
                let Some(owner) = owner(&weighed).map(str::to_owned) else { continue };
                for (k, _) in sharers.iter().filter(|(k, _)| *k != owner) {
                    through(&mut plan, k, &owner);
                }
                let folder = sharers.into_iter().find(|(k, _)| *k == owner).map(|(_, f)| f);
                if let Some(folder) = folder {
                    synced_dirs.insert(dir, owner.clone());
                    sync(&mut plan, &owner, p, folder);
                }
            }
            for key in keys.iter().filter(|k| matches!(Key::parse(k), Some(Key::Folder(_)))) {
                match disk.find(key, p, config, profiles) {
                    Found::Here(folder) => {
                        here.insert(key.clone());
                        if let Some(owner) = synced_dirs.get(&dir_key(&folder)) {
                            through(&mut plan, key, owner);
                            continue;
                        }
                        synced_dirs.insert(dir_key(&folder), key.clone());
                        sync(&mut plan, key, p, folder);
                    }
                    Found::Waits(wait) => waits.push((key.clone(), wait)),
                    Found::Skipped => {}
                }
            }
            // A workspace none switched on in a folder a picked one syncs syncs through it: its
            // switch shows on, and off takes the picked key out too.
            for (dir, sharers) in idle {
                let Some(owner) = synced_dirs.get(&dir) else { continue };
                for k in sharers {
                    through(&mut plan, &k, owner);
                }
            }
        }
        // A bucket waits where it is here in no profile: a profile Claude Code was never used
        // with in that folder is no news.
        for (key, wait) in waits {
            let label = key_label(config, &key);
            let known = here.contains(&key);
            let waiting = Waiting { key, label, wait };
            if !known && !plan.state.waits.contains(&waiting) {
                plan.state.waits.push(waiting);
            }
        }
        plan.state.offered = theirs
            .buckets
            .keys()
            .filter(|k| matches!(Key::parse(k), Some(Key::Folder(_))) && !keys.contains(k))
            .cloned()
            .collect();
        plan
    }

    /// Edits `account`'s memory base between rounds, under the round's own lock.
    fn edit_memory(&self, edit: impl FnOnce(&mut MemoryStore, &Config, &dyn MemoryDisk)) {
        let Some(disk) = self.deps.memory.clone() else { return };
        let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
        let Some(account) = self.lock().bound.clone() else { return };
        let Ok(Some(mut store)) = self.deps.vaults.load_memory(&account) else { return };
        let config = (self.deps.read_config)();
        edit(&mut store, &config, disk.as_ref());
        let _ = self.deps.vaults.save_memory(&store);
    }

    /// "Use this device's notes", where the server's are older than this device's or gone: a round
    /// now joins against them with no base, this device's versions keeping the names. It deletes
    /// nothing anywhere. The answer is that round's alone: one that does not get to the question
    /// (offline, say) leaves it for the user to answer again.
    pub fn memory_use_mine(&self) {
        self.sync_with(Some(MemoryJoin::UseMine));
    }

    /// "Replace with this device's notes", where the server's are another vault's (the settings
    /// vault still this device's) or do not open: a round now pushes this device's notes in their
    /// place. The other devices' notes are on their disks and join again.
    pub fn memory_replace(&self) {
        self.sync_with(Some(MemoryJoin::Replace));
    }

    /// The user's answer about the deletes [`MemoryState::held`] lists for `key`'s bucket of
    /// `profile`: `delete` sends them to every device ("Delete everywhere"), else the vault's notes
    /// are written back here ("Restore").
    pub fn memory_settle_held(&self, key: &str, profile: &str, notes: &[String], delete: bool) {
        self.edit_memory(|store, _, _| {
            let slot = (key.to_owned(), profile.to_owned());
            let Some(bucket) = store.base.as_mut().and_then(|b| b.buckets.get_mut(&slot)) else {
                return;
            };
            let Some(base) = bucket.notes.as_mut() else { return };
            for key in notes.iter().map(|n| note_key(n)) {
                if delete {
                    base.meant.insert(key);
                } else {
                    base.notes.remove(&key);
                }
            }
        });
        self.sync_now();
    }

    /// "Sync this folder", for a bucket whose memory folder moved: its base goes, and the next
    /// round joins the folder's notes with the vault's, which deletes nothing.
    pub fn memory_sync_moved(&self, key: &str, profile: &str) {
        self.edit_memory(|store, _, _| {
            if let Some(base) = store.base.as_mut() {
                base.buckets.remove(&(key.to_owned(), profile.to_owned()));
            }
        });
        self.sync_now();
    }

    /// Does `work`, which moves notes, while no round runs that could take one on its way for deleted.
    /// A round that does not end within `patience` is not waited for. Blocks.
    pub fn between_rounds<T>(&self, patience: Duration, work: impl FnOnce() -> T) -> T {
        let until = Instant::now() + patience;
        let chain = loop {
            match self.chain.try_lock() {
                Ok(chain) => break Some(chain),
                Err(TryLockError::Poisoned(e)) => break Some(e.into_inner()),
                Err(TryLockError::WouldBlock) if Instant::now() >= until => break None,
                Err(TryLockError::WouldBlock) => thread::sleep(LOOK_AGAIN),
            }
        };
        let done = work();
        drop(chain);
        done
    }

    /// The app itself moved memory folders: `now` says where one is that was at a path. They still are
    /// the ones that were synced last, so nobody is asked. One that lacks a note of then joins the
    /// vault's, which deletes nothing.
    pub fn memory_went(&self, now: &dyn Fn(&str) -> Option<String>) {
        self.edit_memory(|store, config, disk| {
            let profiles = disk.profiles(config);
            let Some(base) = store.base.as_mut() else { return };
            for ((key, profile), bucket) in &mut base.buckets {
                let Some(new) = now(&bucket.path) else { continue };
                (bucket.path, bucket.asked) = (new, None);
                let Found::Here(folder) = disk.find(key, profile, config, &profiles) else {
                    continue;
                };
                let there = disk.read(&folder.dir).map(|read| read.notes).unwrap_or_default();
                let has = |note: &String| there.iter().any(|it| note_key(&it.name) == *note);
                let whole = bucket.notes.as_ref().is_none_or(|base| base.notes.keys().all(has));
                if whole && same_dir(&bucket.path, &folder.dir) {
                    bucket.id = folder.id;
                }
            }
        });
    }

    /// The moved-folder question was shown for these buckets (key, profile): not again while
    /// their folder stays where it is now.
    pub fn memory_asked(&self, buckets: &[(String, String)]) {
        self.edit_memory(|store, config, disk| {
            let profiles = disk.profiles(config);
            let Some(base) = store.base.as_mut() else { return };
            for slot in buckets {
                let found = disk.find(&slot.0, &slot.1, config, &profiles);
                if let (Found::Here(folder), Some(b)) = (found, base.buckets.get_mut(slot)) {
                    b.asked = Some(folder.dir.to_string_lossy().into_owned());
                }
            }
        });
    }

    /// A delete the user made in Trunkr's memory panel (a move out of the bucket too), of the
    /// note `name` in the memory folder `dir`: it reaches the other devices without the
    /// mass-delete question. Called once the note is gone, and never on the UI thread (#888): it
    /// waits for a running round, which holds its lock across its requests. A note this device
    /// never synced has nothing to say.
    pub fn memory_meant(&self, dir: &Path, name: &str) {
        self.edit_memory(|store, _, _| {
            let Some(base) = store.base.as_mut() else { return };
            let key = note_key(name);
            for bucket in base.buckets.values_mut().filter(|b| same_dir(&b.path, dir)) {
                if let Some(notes) = bucket.notes.as_mut().filter(|n| n.notes.contains_key(&key)) {
                    notes.meant.insert(key.clone());
                }
            }
        });
    }

    /// The app's timer, every [`MEMORY_PACE`] (#280): a round where a note changed in a synced
    /// memory folder since the last memory round read it, so notes leave a device the user walked
    /// away from. Nothing while no round synced a folder (off, locked, no memory switched on).
    pub fn memory_tick(&self) {
        let Some(disk) = self.deps.memory.clone() else { return };
        let seen = self.lock().notes_seen.clone();
        if seen.iter().any(|(dir, was)| disk.signature(dir) != *was) {
            self.sync_now();
        }
    }

    /// The key the memory panel's switch stands for, for the memory folder `dir` of the Claude
    /// profile `profile`, whose project folder the panel knows as `cwd`: a saved workspace's
    /// whose memory it is here (the smallest, as the round finds the one that syncs it anyway),
    /// else a picked folder's: one the vault already has that leads here, else a new one. `None`
    /// where no workspace has it and its folder is not known or does not lead back to this very
    /// memory folder: it cannot be picked. Looks at the disk, so never on the UI thread.
    pub fn memory_panel_key(&self, profile: &str, dir: &Path, cwd: Option<&str>) -> Option<String> {
        let disk = self.deps.memory.clone()?;
        let config = (self.deps.read_config)();
        let profiles = disk.profiles(&config);
        let leads_here = |key: &str| match disk.find(key, profile, &config, &profiles) {
            Found::Here(folder) => same_dir(&folder.dir.to_string_lossy(), dir),
            _ => false,
        };
        let list = config.get("workspaces").and_then(Value::as_array);
        let ids = list.into_iter().flatten().filter_map(|w| w.get("id")?.as_str());
        let owned = ids.map(|id| format!("ws:{id}")).filter(|key| leads_here(key)).min();
        if owned.is_some() {
            return owned;
        }
        let offered = self.lock().memory.as_ref().map(|m| m.offered.clone()).unwrap_or_default();
        if let Some(key) = offered.into_iter().find(|key| leads_here(key)) {
            return Some(key);
        }
        folders::folder_key(cwd?, &disk.home()).filter(|key| leads_here(key))
    }
}

/// The keys that share `key`'s memory folder as the last round saw them (a repository and its
/// worktrees): itself, the one that syncs it, and the others synced through that one.
fn group_of(state: Option<&MemoryState>, key: &str) -> Vec<String> {
    let through = state.map(|m| m.through.as_slice()).unwrap_or_default();
    let owner = through.iter().find(|t| t.key == key).map_or(key, |t| t.owner_key.as_str());
    let mut group = vec![key.to_owned(), owner.to_owned()];
    group.extend(through.iter().filter(|t| t.owner_key == owner).map(|t| t.key.clone()));
    group.sort();
    group.dedup();
    group
}

/// Whether `key`'s switch shows on: this device syncs it, under its own key or through another
/// that shares its memory folder.
pub fn memory_switched(
    config: &Config,
    account: &str,
    state: Option<&MemoryState>,
    key: &str,
) -> bool {
    let keys = memory_keys(config, account);
    group_of(state, key).iter().any(|k| keys.contains(k))
}

/// `config` with `key`'s switch set for `account` on this device. On adds its key. Off takes out
/// every key that shares its memory folder: the folder would sync on while one of them stays.
/// shortcut: On after Off for a workspace synced through a picked folder (or a click before this
/// run's first memory round) adds the workspace's key, which then owns the folder here while
/// another device syncs it under the picked key: the two stop sharing those notes, nothing lost.
/// Let a picked key the vault holds own the folder if that is ever seen (#888).
pub fn switch_memory_sync(
    config: &Config,
    account: &str,
    state: Option<&MemoryState>,
    key: &str,
    on: bool,
) -> Config {
    if on {
        return set_memory_sync(config, account, key, true);
    }
    let group = group_of(state, key);
    group.iter().fold(config.clone(), |c, k| set_memory_sync(&c, account, k, false))
}
