//! An install under the app's former name, taken over at the start: the data folder, the folder in
//! the user's home and what lies in both get the names of now. What moves and in which order is
//! [`trunkr_core::rename`]'s; here are the looks at the disk and the renames.
//!
//! There is no record of how far a start came: every step is a rename that happens only while its
//! new name is free, so a start that ended anywhere leaves what the next one goes on from. Nothing
//! is copied or written over, and nothing of the user's deleted. While something cannot move (a
//! kept terminal runs from the folder, a program holds a file in it), the app works in the old
//! folder, whose config keeps its old name (the older app may be started on it again), and the next
//! start tries again.
//! [`LOG_FILE`] in the data folder says afterwards what happened when; nothing reads it.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::names;
use trunkr_core::rename::{
    Data, Home, LIBRARY, Seen, Step, aside, config_files, plan, rewrite_under, uses_old,
    uses_old_home,
};

use crate::atomic::{sweep_orphan_tmps, write_atomic};
use crate::format::{parse, to_pretty};
use crate::instance::{self, Instance};
use crate::paths;

/// The login accounts' folders and the prompt queues, in the app's folder in the home.
const PROFILES: &str = "claude-profiles";
const QUEUES: &str = "prompt-queue";
/// How often a folder's rename is tried: a virus scanner or the search indexer lets go of a file a
/// moment later, a program that works in the folder does not.
const TRIES: u32 = if cfg!(windows) { 5 } else { 1 };
const TRY_AGAIN: Duration = Duration::from_millis(100);
/// How often [`settle`] looks again because another start moved a folder between its look and its
/// step.
const LOOKS: u32 = 8;

/// What the starts did here and why they did not, for a look by hand.
const LOG_FILE: &str = "rename.json";
/// Its lines at most, the newest kept.
const LOG_LINES: usize = 100;

/// Where the app's folders are and where an older install has them.
#[derive(Clone, Debug)]
pub struct Places {
    pub data: PathBuf,
    pub old_data: PathBuf,
    pub home: PathBuf,
    pub old_home: PathBuf,
}

impl Places {
    /// This user's; `None` for a build being worked on ([`paths::is_dev`]) and a system without
    /// these folders.
    pub fn of_this_user() -> Option<Places> {
        let home = paths::home_dir()?;
        Some(Places {
            data: paths::native_dir()?,
            old_data: paths::old_native_dir()?,
            home: home.join(names::HOME_DIR),
            old_home: home.join(names::OLD_HOME_DIR),
        })
    }

    fn look(&self) -> Seen {
        Seen {
            data: data_at(&self.data),
            old_data: data_at(&self.old_data),
            home: home_at(&self.home),
            old_home: home_at(&self.old_home),
        }
    }

    /// The folders in use, for a run that moves nothing: the data folder, and whether the one in
    /// the home is the old one.
    pub fn in_use(&self) -> (PathBuf, bool) {
        let seen = self.look();
        let data = if uses_old(&seen) { &self.old_data } else { &self.data };
        (data.clone(), uses_old_home(&seen))
    }

    /// The folders that moved, from and to, in the order in which a path in one follows them.
    pub fn moved(&self) -> Vec<(PathBuf, PathBuf)> {
        let folders = [
            (self.old_data.clone(), self.data.clone()),
            (self.old_home.clone(), self.home.clone()),
        ];
        let library = LIBRARY.map(|(from, to)| (self.data.join(from), self.data.join(to)));
        folders.into_iter().chain(library).filter(|(from, to)| free(from) && !free(to)).collect()
    }
}

/// Whether nothing is at `path`. One that cannot be looked at is not free.
fn free(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
}

fn data_at(dir: &Path) -> Data {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Data::Missing,
        Err(_) => return Data::Other,
    };
    let mut any = false;
    for entry in entries {
        any = true;
        let name = entry.map(|e| e.file_name());
        if name.is_ok_and(|n| n == names::CONFIG_FILE || n == names::OLD_CONFIG_FILE) {
            return Data::Config;
        }
    }
    if any { Data::Other } else { Data::Empty }
}

fn home_at(dir: &Path) -> Home {
    if free(dir) {
        Home::Missing
    } else if [PROFILES, QUEUES].iter().any(|name| dir.join(name).is_dir()) {
        Home::App
    } else {
        Home::Other
    }
}

/// What a start works on.
pub struct Settled {
    pub data_dir: PathBuf,
    /// The folder in the user's home is still the one with the old name
    /// ([`paths::use_old_home`]).
    pub old_home: bool,
    /// The data folder's lock; `None` where none was to be had (a read-only folder).
    pub instance: Option<Instance>,
}

/// The start of the run that owns the user's folders: moves what can move, and answers what the
/// run works on, or the data folder another app runs on. `wait`: for that one's end
/// ([`instance::claim`]). `held` says whether something still runs from an old data folder (kept
/// terminals), which then stays. `said` gets a line per change and per reason not to; after each
/// of them the process may end.
pub fn settle(
    places: &Places,
    mut wait: bool,
    held: &dyn Fn(&Path) -> bool,
    said: &mut dyn FnMut(String),
) -> Result<Settled, PathBuf> {
    let Places { data, old_data, .. } = places;
    'look: for _ in 0..LOOKS {
        if !uses_old(&places.look()) {
            if let Err(e) = paths::create_private_dir(data) {
                said(format!("{} is not to be had: {e}", data.display()));
            }
            let instance = claimed(instance::claim(data, std::mem::take(&mut wait)), data, said)?;
            return Ok(in_new(places, instance, said));
        }
        let mut instance = match instance::claim_existing(old_data, std::mem::take(&mut wait)) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            claim => claimed(claim, old_data, said)?,
        };
        // Again under the lock: another start may have been at it.
        let seen = places.look();
        if !uses_old(&seen) {
            continue;
        }
        if instance.is_none() {
            return Ok(in_old(places, None, said));
        }
        if seen.data == Data::Other {
            said(format!("{} is something else's: still in the old one", data.display()));
            return Ok(in_old(places, instance, said));
        }
        if held(old_data) {
            said("kept terminals run: the folders move once none does".to_owned());
            return Ok(in_old(places, instance, said));
        }
        // Before the data folder: without that one here, no later start would look at the accounts.
        let both = seen.home == Home::App && seen.old_home == Home::App;
        if both && !join_homes(places, said) {
            return Ok(in_old(places, instance, said));
        }
        for step in plan(&seen) {
            let now = epoch_now_ms();
            let (from, to) = match step {
                Step::AsideHome => (&places.home, aside(&places.home, now)),
                Step::Home => (&places.old_home, places.home.clone()),
                Step::AsideData => (data, aside(data, now)),
                Step::Data => (old_data, data.clone()),
            };
            // Windows moves no folder in which a file is open, and the lock is one.
            if cfg!(windows) && step == Step::Data {
                instance = None;
            }
            if let Err(e) = move_folder(from, &to) {
                said(format!("{} did not move: {e}", from.display()));
                if instance.is_none() {
                    instance = match instance::claim_existing(old_data, false) {
                        Err(e) if e.kind() == ErrorKind::NotFound => continue 'look,
                        claim => claimed(claim, old_data, said)?,
                    };
                }
                return Ok(in_old(places, instance, said));
            }
            said(format!("{} is now {}", from.display(), to.display()));
        }
        // Elsewhere the lock moved along.
        if instance.is_some() {
            return Ok(in_new(places, instance, said));
        }
    }
    // Others have been moving it all along: one of them has it.
    Err(data.clone())
}

/// A claim's answer: another app's folder ends the start, one without a lock to be had does not.
fn claimed(
    claim: io::Result<Option<Instance>>,
    dir: &Path,
    said: &mut dyn FnMut(String),
) -> Result<Option<Instance>, PathBuf> {
    match claim {
        Ok(None) => Err(dir.to_owned()),
        Ok(own) => Ok(own),
        Err(e) => {
            said(format!("no instance lock in {}: {e}", dir.display()));
            Ok(None)
        }
    }
}

/// A start that stays in the old data folder. Nothing in there gets its new name yet: the older app
/// started on it again would find no config, run on defaults and sync those. The accounts may have
/// moved all the same, before the data folder could not: then their plugins follow them.
fn in_old(places: &Places, instance: Option<Instance>, said: &mut dyn FnMut(String)) -> Settled {
    let old_home = uses_old_home(&places.look());
    if instance.is_some() && !old_home {
        plugin_paths(&places.old_home.join(PROFILES), &places.home.join(PROFILES), said);
    }
    Settled { data_dir: places.old_data.clone(), old_home, instance }
}

/// The rest, inside the folders that have their names of now.
fn in_new(places: &Places, instance: Option<Instance>, said: &mut dyn FnMut(String)) -> Settled {
    let data = &places.data;
    // Without the lock another app may be at work here.
    if instance.is_some() {
        config_names(data, said);
        for (old, new) in LIBRARY {
            move_if_free(&data.join(old), &data.join(new), said);
        }
        let queues = places.home.join(QUEUES);
        let key = |dir: &Path| queues.join(paths::instance_key(dir));
        move_queues(&key(&places.old_data), &key(data), said);
        plugin_paths(&places.old_home.join(PROFILES), &places.home.join(PROFILES), said);
        // Only the app's own files, which it writes anew at each start, under the names of now.
        for old in [names::OLD_TOOLS_DIR, names::OLD_TOOLS_SETS_DIR] {
            remove_unused(&data.join(old), said);
        }
    }
    Settled { data_dir: data.clone(), old_home: false, instance }
}

/// Folder `dir`, which only the former app used, goes with all that is in it (a link in it is not
/// followed). What cannot go now, a later start takes.
pub fn remove_unused(dir: &Path, said: &mut dyn FnMut(String)) {
    if free(dir) {
        return;
    }
    match fs::remove_dir_all(dir) {
        Ok(()) => said(format!("{} is gone, nothing uses it", dir.display())),
        Err(e) => said(format!("{} did not go: {e}", dir.display())),
    }
}

/// The config file and what belongs to it in data folder `dir` get the names of now, the sync reset
/// marker first. For a folder this run holds the lock of, or that no app runs on.
pub fn config_names(dir: &Path, said: &mut dyn FnMut(String)) {
    // The tmps a crashed save left know the config by its old name: once that is gone, nothing
    // would sweep them.
    if !free(&dir.join(names::OLD_CONFIG_FILE)) {
        sweep_orphan_tmps(&dir.join(names::OLD_CONFIG_FILE));
    }
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let there: Vec<String> = entries.filter_map(|e| e.file_name().into_string().ok()).collect();
    for (from, to) in config_files(&there) {
        // A marker that stays leaves the config too: the two are never apart the wrong way round.
        if !move_if_free(&dir.join(from), &dir.join(to), said) {
            return;
        }
    }
}

/// The config file in data folder `dir`: under the name of now, unless only the old one is there
/// (the folder has not moved, the file's rename failed, or this run moves nothing).
pub fn config_path(dir: &Path) -> PathBuf {
    let (new, old) = (dir.join(names::CONFIG_FILE), dir.join(names::OLD_CONFIG_FILE));
    if free(&new) && !free(&old) { old } else { new }
}

/// `from` renamed to `to` while that is free; `false` only when the rename failed.
fn move_if_free(from: &Path, to: &Path, said: &mut dyn FnMut(String)) -> bool {
    if free(from) || !free(to) {
        return true;
    }
    match rename(from, to) {
        Ok(()) => said(format!("{} is now {}", from.display(), to.display())),
        Err(e) => {
            said(format!("{} did not move: {e}", from.display()));
            return false;
        }
    }
    true
}

/// A folder's rename, onto a free name only.
fn move_folder(from: &Path, to: &Path) -> io::Result<()> {
    if !free(to) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    rename(from, to)
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 1;
    loop {
        match fs::rename(from, to) {
            Err(e) if tries < TRIES && e.kind() != ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(TRY_AGAIN);
            }
            done => return done,
        }
    }
}

/// Both folders in the home have accounts or prompt queues: what is only in the old one goes to the
/// new one, account by account. One that is in both stays where it is. `false` once something could
/// not move, for the next start to go on.
fn join_homes(places: &Places, said: &mut dyn FnMut(String)) -> bool {
    for name in [PROFILES, QUEUES] {
        let (from, to) = (places.old_home.join(name), places.home.join(name));
        if !from.is_dir() {
            continue;
        }
        if let Err(e) = paths::create_private_dir(&to) {
            said(format!("{} is not to be had: {e}", to.display()));
            return false;
        }
        // Taken for empty, its accounts would stay behind for good.
        let entries = match fs::read_dir(&from) {
            Ok(entries) => entries,
            Err(e) => {
                said(format!("{} cannot be read: {e}", from.display()));
                return false;
            }
        };
        for entry in entries.flatten() {
            let (old, new) = (entry.path(), to.join(entry.file_name()));
            // A start that stayed in the old data folder went on without this account and made its
            // folder here anew: in its way, the login would stay behind for good.
            let anew = name == PROFILES && !free(&new) && signed_in(&old) && !signed_in(&new);
            if anew && !move_if_free(&new, &aside(&new, epoch_now_ms()), said) {
                return false;
            }
            if name == QUEUES {
                move_queues(&old, &new, said);
            } else if !free(&new) {
                said(format!("{} stays: there is {} already", old.display(), new.display()));
            } else if !move_if_free(&old, &new, said) {
                return false;
            }
        }
        // Only once it is empty.
        let _ = fs::remove_dir(&from);
    }
    let _ = fs::remove_dir(&places.old_home);
    true
}

/// Whether account folder `dir` has a login: its file, or the account Claude Code noted, as on macOS
/// the keychain has the login.
fn signed_in(dir: &Path) -> bool {
    let noted = fs::read_to_string(dir.join(".claude.json"));
    !free(&dir.join(".credentials.json"))
        || noted.is_ok_and(|text| text.contains("\"oauthAccount\""))
}

/// The prompt queues of the instance with the old data folder's key go to the new one's: whole, or
/// pane by pane where a start that could not move them made the new folder already, or prompt by
/// prompt where the pane has a folder there too.
fn move_queues(from: &Path, to: &Path, said: &mut dyn FnMut(String)) {
    if !move_if_free(from, to, said) {
        return;
    }
    let left = fs::read_dir(from).into_iter().flatten().flatten();
    for pane in left {
        let (old, new) = (pane.path(), to.join(pane.file_name()));
        if move_if_free(&old, &new, said) {
            move_prompts(&old, &new, said);
            let _ = fs::remove_dir(&old);
        }
    }
    // Only once it is empty.
    let _ = fs::remove_dir(from);
}

/// The prompts in the pane's folder `from` go to the one at `to`, ahead of those queued there since:
/// these get higher numbers first. Both from the last one down, so a start that ends in between
/// leaves an order the next one goes on from. What else is in `from` is about an agent that is gone,
/// and stays there.
fn move_prompts(from: &Path, to: &Path, said: &mut dyn FnMut(String)) {
    let before = prompts(from);
    let Some(&(last, _)) = before.last() else { return };
    let since = prompts(to);
    if since.first().is_some_and(|&(first, _)| first <= last) {
        for (number, name) in since.iter().rev() {
            let later = format!("{:010}{}", number + last, &name[10..]);
            if !move_if_free(&to.join(name), &to.join(later), said) {
                break;
            }
        }
    }
    for (_, name) in before.iter().rev() {
        move_if_free(&from.join(name), &to.join(name), said);
    }
}

/// The prompts in a pane's queue folder in the order they are delivered in, each by its number and
/// its file name, `<10 digits>-<6 letters or digits>.txt` (`trunkr_pulse::queue`).
fn prompts(dir: &Path) -> Vec<(u64, String)> {
    let numbered = |name: String| {
        let (number, _) = name.strip_suffix(".txt")?.split_once('-')?;
        let digits = number.len() == 10 && number.bytes().all(|b| b.is_ascii_digit());
        let number = number.parse::<u64>().ok().filter(|_| digits && name.len() == 21)?;
        Some((number, name))
    };
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let names = entries.filter_map(|entry| entry.file_name().into_string().ok());
    let mut found: Vec<(u64, String)> = names.filter_map(numbered).collect();
    found.sort();
    found
}

/// The absolute paths Claude Code keeps of a login account's plugins, from under `from` (the
/// accounts' folder before) to under `to`.
fn plugin_paths(from: &Path, to: &Path, said: &mut dyn FnMut(String)) {
    fn texts(v: &mut Value, change: &dyn Fn(&str) -> String) {
        match v {
            Value::String(s) => *s = change(s),
            Value::Array(list) => list.iter_mut().for_each(|v| texts(v, change)),
            Value::Object(map) => map.values_mut().for_each(|v| texts(v, change)),
            _ => {}
        }
    }
    for profile in fs::read_dir(to).into_iter().flatten().flatten() {
        let old = from.join(profile.file_name());
        for file in ["installed_plugins.json", "known_marketplaces.json"] {
            let file = profile.path().join("plugins").join(file);
            // What a start that ended in the middle of the write below left.
            sweep_orphan_tmps(&file);
            let Ok(text) = fs::read_to_string(&file) else { continue };
            if !text.contains(names::OLD_HOME_DIR) {
                continue;
            }
            let Ok(before) = parse(&text) else { continue };
            let mut after = before.clone();
            texts(&mut after, &|p| rewrite_under(p, &old, &profile.path()));
            let Some(map) = after.as_object().filter(|_| after != before) else { continue };
            match write_atomic(&file, to_pretty(map).as_bytes()) {
                Ok(()) => said(format!("{} names its new folder", file.display())),
                Err(e) => said(format!("{} was not changed: {e}", file.display())),
            }
        }
    }
}

/// macOS keeps a web page's store by its id in a folder of the bundle's: those whose ids data folder
/// `panes` keeps go from `webkit`'s folder of the bundle before to `bundle`'s, so what the user is
/// signed in to in a browser pane stays. Before a web view opens.
pub fn move_page_stores(webkit: &Path, bundle: &str, panes: &Path, said: &mut dyn FnMut(String)) {
    let stores = |bundle: &str| webkit.join(bundle).join("WebsiteDataStore");
    let (from, to) = (stores(names::OLD_BUNDLE_ID), stores(bundle));
    let there = |dir: &Path| -> Vec<fs::DirEntry> {
        fs::read_dir(dir).into_iter().flatten().flatten().collect()
    };
    let ids: Vec<String> = there(panes)
        .iter()
        .filter(|file| file.file_name().to_string_lossy().ends_with("-store-id"))
        .filter_map(|file| fs::read_to_string(file.path()).ok())
        .map(|id| id.trim().to_owned())
        .collect();
    for store in there(&from) {
        let name = store.file_name();
        // The system writes an id in its own case.
        if !ids.iter().any(|id| name.to_string_lossy().eq_ignore_ascii_case(id)) {
            continue;
        }
        if let Err(e) = fs::create_dir_all(&to) {
            said(format!("{} was not made: {e}", to.display()));
            return;
        }
        move_if_free(&store.path(), &to.join(name), said);
    }
}

/// Adds `said` to [`LOG_FILE`] in data folder `dir`: not a line that says again what the last one
/// did, as a start does whose move still waits. Best effort.
pub fn keep_log(dir: &Path, said: &[String]) {
    let file = dir.join(LOG_FILE);
    let before = fs::read_to_string(&file).ok().and_then(|text| parse(&text).ok());
    let mut lines = before.and_then(|v| v["lines"].as_array().cloned()).unwrap_or_default();
    let count = lines.len();
    for what in said {
        if lines.last().is_none_or(|last| last["what"] != what.as_str()) {
            lines.push(json!({ "at": crate::log::iso_time(SystemTime::now()), "what": what }));
        }
    }
    if lines.len() == count {
        return;
    }
    lines.drain(..lines.len().saturating_sub(LOG_LINES));
    let text = to_pretty(json!({ "lines": lines }).as_object().expect("an object"));
    sweep_orphan_tmps(&file);
    // Not worth a word more than what it would say.
    let _ = write_atomic(&file, text.as_bytes());
}

#[cfg(test)]
mod tests;
