//! Where a synced entry came from (#285). A sync writes one account's vault into this device's
//! config, where its entries then look like the device's own: signed in with another account, the
//! next push would carry them into that account's vault and onto all of its devices. So each entry
//! a sync brings in is marked with the account it ran for, and a push under another account holds
//! it back ([`Origins::foreign`]) until the user keeps it (it becomes that account's) or removes it.
//!
//! The marks are device-local and never in the config: `<data folder>/sync-origins.json`, per list
//! (the payload's lists and the port forwards in the settings) the entry's key (its `id`, a
//! favorite's `path`) and the account as [`account_key`], never the email. An entry without a mark
//! was made here, or came before marks were kept: it is this device's own and never held back. A
//! mark lives as long as its entry is in the config ([`Origins::prune`]). A file that is there but
//! cannot be read or parsed at the start (#858) leaves the marks unknown: it is never written over,
//! and a push holds back every entry the account's vault lacks that no sync marked as its own
//! ([`Origins::held`]). Each save reads it again: once it reads, the session's marks go over its
//! own; until then they wait in [`PENDING`], which the next start that reads the file lays over it.
//! A [`PENDING`] that does not read leaves the marks unknown too, and stays until a save reads it.

use crate::report::Area;
use crate::store::account_key;
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use trunkr_config::atomic::write_atomic;

type Config = Map<String, Value>;

/// The marks' file in the data folder.
pub const FILE: &str = "sync-origins.json";

/// The marks made while [`FILE`] could not be read, kept for the first time it can (#858).
pub const PENDING: &str = "sync-origins.pending.json";

/// Reads of [`FILE`] at a start while the system refuses it (a scanner holding it), 50 ms apart.
const TRIES: u32 = 4;

/// The port forwards (#387): a list inside the settings, entries of their own all the same.
const FORWARDS: &str = "portForwards";

/// The theme files (#943): a list only the sync manager's view of the config has, never the file.
const THEMES: &str = crate::themes::FIELD;

/// The lists whose entries are marked: the payload's, and the port forwards.
const TRACKED: [&str; 7] =
    ["claudeAccounts", "sshProfiles", "sshGroups", "workspaces", "favorites", FORWARDS, THEMES];

/// The workspaces' Abouts (#1091): never marked themselves, each goes with its workspace.
const ABOUT: &str = trunkr_core::workspace_about::KEY;

/// The lists [`without`] and [`put_back`] go through: the marked ones and the Abouts.
fn held_lists() -> impl Iterator<Item = &'static str> {
    TRACKED.into_iter().chain([ABOUT])
}

/// An entry: its list and its key.
pub type Entry = (&'static str, String);

/// The marks, `{list: {key: account_key}}`.
#[derive(Default)]
pub struct Origins {
    /// `None`: in memory only.
    file: Option<PathBuf>,
    marks: Mutex<Map<String, Value>>,
    /// What a sync's write marked that no config has shown yet: the app lays that write over its
    /// config a moment later, and a change it saves in between is no deletion of these.
    unseen: Mutex<Vec<Entry>>,
    /// The config this session runs on is not the file's (it could not be read, or did not
    /// parse): an entry it lacks may still be in the file, so no mark is dropped.
    keep_gone: bool,
    /// The file is there but could not be read or parsed (#858): its marks are unknown, so it is
    /// not written over and [`Origins::held`] holds back what may be another account's. Cleared
    /// only under the marks' lock, by the save that reads the file and [`PENDING`] again.
    unknown: AtomicBool,
}

fn key<'a>(l: &str, entry: &'a Value) -> Option<&'a str> {
    let field = if l == "favorites" { "path" } else { "id" };
    entry.get(field)?.as_str().filter(|k| !k.is_empty())
}

/// List `l` of a config or a payload; the port forwards live in its settings.
fn slot<'a>(c: &'a Config, l: &str) -> &'a [Value] {
    let owner = if l == FORWARDS { c.get("settings").and_then(Value::as_object) } else { Some(c) };
    owner.and_then(|o| o.get(l)).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// [`slot`] to change, made empty first when `create`.
fn slot_mut<'a>(c: &'a mut Config, l: &str, create: bool) -> Option<&'a mut Vec<Value>> {
    let owner = if l == FORWARDS { c.get_mut("settings")?.as_object_mut()? } else { c };
    if create && !owner.contains_key(l) {
        owner.insert(l.into(), Value::Array(Vec::new()));
    }
    owner.get_mut(l)?.as_array_mut()
}

fn keys<'a>(c: &'a Config, l: &str) -> Vec<&'a str> {
    slot(c, l).iter().filter_map(|e| key(l, e)).collect()
}

/// The area a list goes up with.
fn area(l: &str) -> &str {
    if l == FORWARDS { "settings" } else { l }
}

fn held(entries: &[Entry], l: &str, k: &str) -> bool {
    entries.iter().any(|(el, ek)| *el == l && ek == k)
}

/// [`held`], where an About is held with its workspace (#1091).
fn held_with(entries: &[Entry], l: &str, k: &str) -> bool {
    held(entries, if l == ABOUT { "workspaces" } else { l }, k)
}

/// The marks `read` found: none for a missing file, `None` for one that cannot be read or parsed.
fn marks_of(read: io::Result<Vec<u8>>) -> Option<Map<String, Value>> {
    match read {
        Ok(bytes) => serde_json::from_slice(&bytes).ok(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Map::new()),
        Err(_) => None,
    }
}

/// `read`, again up to [`TRIES`] times while it fails for another reason than a missing file.
fn retrying(mut read: impl FnMut() -> io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
    let mut got = read();
    for _ in 1..TRIES {
        match &got {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(50));
                got = read();
            }
            _ => break,
        }
    }
    got
}

/// `over`'s marks laid over `under`'s, list by list.
fn lay_over(under: &mut Map<String, Value>, over: &Map<String, Value>) {
    for (l, of) in over {
        let Some(of) = of.as_object() else { continue };
        match under.get_mut(l).and_then(Value::as_object_mut) {
            Some(into) => into.extend(of.clone()),
            None => drop(under.insert(l.clone(), Value::Object(of.clone()))),
        }
    }
}

/// Best effort, `true` once written.
fn write(file: &Path, marks: &Map<String, Value>) -> bool {
    let text = Value::Object(marks.clone()).to_string();
    let res = write_atomic(file, text.as_bytes());
    if let Err(e) = &res {
        log::warn!("sync: the origins of synced entries were not written: {e}");
    }
    res.is_ok()
}

/// `marks` without the marks of entries `config` does not have, but those `spare`d. A config
/// without the theme files (the app's, a round that did not read them) drops none of theirs.
fn drop_gone(marks: &mut Map<String, Value>, config: &Config, spare: &[Entry]) {
    for l in TRACKED.into_iter().filter(|&l| l != THEMES || config.contains_key(THEMES)) {
        let now = keys(config, l);
        let mut of = marks.get(l).and_then(Value::as_object).cloned().unwrap_or_default();
        of.retain(|k, _| now.contains(&k.as_str()) || held(spare, l, k));
        if of.is_empty() {
            marks.shift_remove(l);
        } else {
            marks.insert(l.into(), of.into());
        }
    }
}

impl Origins {
    /// The marks kept in the data folder `data_dir`. `keep_gone`: this session's config is not the
    /// file's (unreadable or corrupt at the start), so no mark is dropped for what it lacks.
    pub fn open(data_dir: &Path, keep_gone: bool) -> Origins {
        let file = data_dir.join(FILE);
        let read = retrying(|| std::fs::read(&file));
        Origins::load(Some(file), read, keep_gone)
    }

    /// The marks of `file` as `read` found it (missing is none, anything else that is no marks
    /// leaves them unknown), with [`PENDING`]'s laid over them.
    pub(crate) fn load(
        file: Option<PathBuf>,
        read: io::Result<Vec<u8>>,
        keep_gone: bool,
    ) -> Origins {
        // A waiting file there that does not read leaves the marks unknown as well: it is kept
        // until a save can read it.
        let waiting = match &file {
            Some(f) => marks_of(retrying(|| std::fs::read(f.with_file_name(PENDING)))),
            None => Some(Map::new()),
        };
        let found = marks_of(read);
        let unknown = found.is_none() || waiting.is_none();
        if unknown {
            // Settings Sync counts what this holds back (`SyncState::held_back`, #858).
            log::warn!("sync: the origins of synced entries could not be read; holding back");
        }
        let mut marks = found.unwrap_or_default();
        if let Some(waiting) = &waiting {
            lay_over(&mut marks, waiting);
        }
        let waiting = waiting.is_some_and(|w| !w.is_empty());
        let o = Origins {
            file,
            marks: Mutex::new(marks),
            unseen: Mutex::default(),
            keep_gone,
            unknown: AtomicBool::new(unknown),
        };
        if waiting && !unknown {
            o.save(&mut o.lock());
        }
        o
    }

    fn lock(&self) -> MutexGuard<'_, Map<String, Value>> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unknown(&self) -> bool {
        self.unknown.load(Ordering::SeqCst)
    }

    /// Best effort: the marks in memory still hold this session. While the marks are unknown the
    /// file and [`PENDING`] are read again: both read, the session's go over theirs, into `marks`
    /// and the file; the file alone unread, they wait in [`PENDING`]; [`PENDING`] alone unread, it
    /// stays as it is and the file takes them. Called under the marks' lock.
    fn save(&self, marks: &mut Map<String, Value>) {
        let Some(file) = &self.file else { return };
        let pending = file.with_file_name(PENDING);
        if self.unknown() {
            let read = |f: &Path| marks_of(std::fs::read(f));
            match (read(file), read(&pending)) {
                (Some(mut all), Some(waiting)) => {
                    lay_over(&mut all, &waiting);
                    lay_over(&mut all, marks);
                    *marks = all;
                    self.unknown.store(false, Ordering::SeqCst);
                }
                (None, Some(mut waiting)) => {
                    lay_over(&mut waiting, marks);
                    *marks = waiting;
                    write(&pending, marks);
                    return;
                }
                (Some(mut all), None) => {
                    lay_over(&mut all, marks);
                    *marks = all;
                    write(file, marks);
                    return;
                }
                (None, None) => return,
            }
        }
        if write(file, marks)
            && let Err(e) = std::fs::remove_file(&pending)
            && e.kind() != io::ErrorKind::NotFound
        {
            log::warn!("sync: the pending origins of synced entries were not removed: {e}");
        }
    }

    /// The entries of `config` another account's sync brought in that `vault` (`account`'s last
    /// synced payload) lacks; none of an area kept `off`, which never goes up from here.
    pub fn foreign(
        &self,
        config: &Config,
        account: &str,
        vault: Option<&Value>,
        off: &[Area],
    ) -> Vec<Entry> {
        let me = account_key(account);
        let marks = self.lock();
        let mut out = Vec::new();
        for l in TRACKED.into_iter().filter(|l| !off.iter().any(|a| a.key() == area(l))) {
            let Some(of) = marks.get(l).and_then(Value::as_object) else { continue };
            let known = vault.and_then(Value::as_object).map(|v| keys(v, l)).unwrap_or_default();
            for k in keys(config, l) {
                let other = of.get(k).and_then(Value::as_str).is_some_and(|a| a != me);
                if other && !known.contains(&k) {
                    out.push((l, k.to_owned()));
                }
            }
        }
        out
    }

    /// Whether another account's sync than `account`'s brought in the entry `k` of list `l`, not
    /// marked `account`'s since (#1091): what [`Origins::foreign`] holds back, known before a
    /// round says so. An entry no sync brought in is this device's own.
    pub fn brought_by_other(&self, l: &str, k: &str, account: &str) -> bool {
        let marks = self.lock();
        let mark = marks.get(l).and_then(|of| of.get(k)).and_then(Value::as_str);
        mark.is_some_and(|a| a != account_key(account))
    }

    /// What a push for `account` leaves out: [`Origins::foreign`], and while the marks are unknown
    /// every entry that neither `vault` nor `pulled` (the account's vault a round merges with)
    /// has and no sync marked as `account`'s, as one of them may be another account's. Only the
    /// push holds these: the question about another account's entries names only what is marked
    /// so (its Remove would delete this device's own).
    pub fn held(
        &self,
        config: &Config,
        account: &str,
        vault: Option<&Value>,
        pulled: Option<&Value>,
        off: &[Area],
    ) -> Vec<Entry> {
        let mut out = self.foreign(config, account, vault, off);
        let me = account_key(account);
        let marks = self.lock();
        if !self.unknown() {
            return out;
        }
        for l in TRACKED.into_iter().filter(|l| !off.iter().any(|a| a.key() == area(l))) {
            let of = marks.get(l).and_then(Value::as_object);
            let known: Vec<&str> = [vault, pulled]
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .flat_map(|v| keys(v, l))
                .collect();
            for k in keys(config, l) {
                let mine = of.and_then(|o| o.get(k)).and_then(Value::as_str) == Some(me.as_str());
                if !mine && !known.contains(&k) && !held(&out, l, k) {
                    out.push((l, k.to_owned()));
                }
            }
        }
        out
    }

    /// A sync for `account` turned `before` into `after`: what it brought in is that account's,
    /// and the marks of entries it dropped are gone. One that `before` had not either is
    /// [`Origins::prune`]'s: it may be back in the config since ([`Origins::mark_again`]).
    pub fn record(&self, before: &Config, after: &Config, account: &str) {
        let me = Value::from(account_key(account));
        let mut marks = self.lock();
        let mut unseen = self.unseen.lock().unwrap_or_else(|e| e.into_inner());
        let was = marks.clone();
        if !self.keep_gone {
            let mut unsaid = Vec::new();
            for l in TRACKED.into_iter().filter(|&l| l != THEMES) {
                let had = keys(before, l);
                let of = marks.get(l).and_then(Value::as_object).into_iter().flat_map(Map::keys);
                let lacked = of.filter(|k| !had.contains(&k.as_str()) && !held(&unseen, l, k));
                unsaid.extend(lacked.map(|k| (l, k.clone())));
            }
            drop_gone(&mut marks, after, &unsaid);
        }
        for l in TRACKED {
            let had = keys(before, l);
            let new: Vec<&str> = keys(after, l).into_iter().filter(|k| !had.contains(k)).collect();
            if new.is_empty() {
                continue;
            }
            let of = marks.entry(l).or_insert_with(|| Value::Object(Map::new()));
            if let Some(of) = of.as_object_mut() {
                for k in new {
                    of.insert(k.into(), me.clone());
                    // No config the app saves has the theme files: none would ever be seen.
                    if l != THEMES {
                        unseen.push((l, k.into()));
                    }
                }
            }
        }
        if *marks != was {
            self.save(&mut marks);
        }
    }

    /// The config changed: an entry gone from it loses its mark, so one made again under the
    /// same key (a favorite's path) is this device's own.
    pub fn prune(&self, config: &Config) {
        if self.keep_gone {
            return;
        }
        let mut marks = self.lock();
        let mut unseen = self.unseen.lock().unwrap_or_else(|e| e.into_inner());
        unseen.retain(|(l, k)| !keys(config, l).contains(&k.as_str()));
        let was = marks.clone();
        drop_gone(&mut marks, config, &unseen);
        if *marks != was {
            self.save(&mut marks);
        }
    }

    /// The marks that the entries `ids` of list `l` have, for [`Origins::mark_again`].
    pub fn marks(&self, l: &str, ids: &[String]) -> Map<String, Value> {
        let marks = self.lock();
        let of = marks.get(l).and_then(Value::as_object).into_iter().flatten();
        of.filter(|(k, _)| ids.contains(k)).map(|(k, a)| (k.clone(), a.clone())).collect()
    }

    /// Entries of list `l` that were taken out of the config come back into it (an Undo) with the
    /// marks `of` they had: an Undo is no "Keep". One a sync brought back meanwhile has a newer mark.
    pub fn mark_again(&self, l: &str, of: &Map<String, Value>) {
        if of.is_empty() {
            return;
        }
        let mut marks = self.lock();
        let now = marks.entry(l).or_insert_with(|| Value::Object(Map::new()));
        if let Some(now) = now.as_object_mut() {
            for (k, account) in of {
                now.entry(k.clone()).or_insert_with(|| account.clone());
            }
        }
        self.save(&mut marks);
    }

    /// `entries` are `account`'s from now on.
    pub fn claim(&self, entries: &[Entry], account: &str) {
        let me = Value::from(account_key(account));
        let mut marks = self.lock();
        for (l, k) in entries {
            if let Some(of) = marks.get_mut(*l).and_then(Value::as_object_mut) {
                of.insert(k.clone(), me.clone());
            }
        }
        self.save(&mut marks);
    }
}

/// `config` (or a payload) without `held_back`.
pub fn without(config: &Config, held_back: &[Entry]) -> Config {
    let mut out = config.clone();
    for l in held_lists() {
        if let Some(kept) = slot_mut(&mut out, l, false) {
            kept.retain(|e| !key(l, e).is_some_and(|k| held_with(held_back, l, k)));
        }
    }
    out
}

/// `applied` (a sync's config) with each of `held_back` that `config` has and `applied` lacks put
/// back where it stood: it was kept out of the vault the sync applied, not deleted.
pub fn put_back(mut applied: Config, config: &Config, held_back: &[Entry]) -> Config {
    for l in held_lists() {
        let old = slot(config, l);
        if !old.iter().any(|e| key(l, e).is_some_and(|k| held_with(held_back, l, k))) {
            continue;
        }
        let Some(new) = slot_mut(&mut applied, l, true) else { continue };
        let mut at = 0;
        for e in old {
            let k = key(l, e);
            match k.and_then(|k| new.iter().position(|n| key(l, n) == Some(k))) {
                Some(i) => at = i + 1,
                None if k.is_some_and(|k| held_with(held_back, l, k)) => {
                    new.insert(at, e.clone());
                    at += 1;
                }
                None => {}
            }
        }
    }
    applied
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "ann@x.de";
    const B: &str = "bob@x.de";

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }

    fn ids(c: &Config, l: &str) -> Vec<String> {
        keys(c, l).into_iter().map(Into::into).collect()
    }

    #[test]
    fn a_sync_marks_what_it_brought_in_and_only_another_accounts_push_holds_it() {
        let o = Origins::default();
        let before = cfg(json!({"workspaces": [{"id": "local"}], "favorites": []}));
        let after = cfg(json!({
            "workspaces": [{"id": "local"}, {"id": "w-a"}],
            "favorites": [{"path": "/p", "label": "p"}],
            "sshProfiles": [{"name": "no id"}]
        }));
        o.record(&before, &after, A);
        let mut foreign = o.foreign(&after, B, None, &[]);
        foreign.sort();
        let expected = [("favorites", "/p".to_string()), ("workspaces", "w-a".to_string())];
        assert_eq!(foreign, expected);
        // The email as it is normalized: the same account, nothing foreign.
        assert!(o.foreign(&after, " ANN@x.de", None, &[]).is_empty());
        // What the account's vault has is its own, and an area kept off never goes up.
        let vault = json!({"workspaces": [{"id": "w-a"}], "favorites": []});
        assert!(o.foreign(&after, B, Some(&vault), &[Area::Favorites]).is_empty());
        // Claimed, it is the new account's.
        o.claim(&foreign, B);
        assert!(o.foreign(&after, B, None, &[]).is_empty());
        assert_eq!(o.foreign(&after, A, None, &[]).len(), 2);
    }

    #[test]
    fn an_entry_gone_loses_its_mark_and_coming_back_here_is_this_devices_own() {
        let o = Origins::default();
        let empty = cfg(json!({"workspaces": [], "favorites": []}));
        let one = cfg(json!({"workspaces": [{"id": "w"}], "favorites": [{"path": "/p"}]}));
        o.record(&empty, &one, A);
        assert_eq!(o.foreign(&one, B, None, &[]).len(), 2);
        // A config saved before the app laid the sync's write over it deletes nothing.
        o.prune(&empty);
        assert_eq!(o.foreign(&one, B, None, &[]).len(), 2);
        // Deleted here once the config had it (no sync writes anything for that), then added
        // again by hand under the same path: this device's own.
        o.prune(&one);
        let no_fav = cfg(json!({"workspaces": [{"id": "w"}], "favorites": []}));
        o.prune(&no_fav);
        assert_eq!(o.foreign(&one, B, None, &[]), [("workspaces", "w".to_string())]);
        // A sync's write that drops an entry drops its mark too.
        o.record(&one, &empty, A);
        assert!(o.foreign(&one, B, None, &[]).is_empty());
    }

    /// An Undo of the removal brings an entry back with its mark, and a round that began while it was
    /// gone does not take the mark again.
    #[test]
    fn an_entry_an_undo_brings_back_is_still_the_other_accounts() {
        let o = Origins::default();
        let empty = cfg(json!({"workspaces": []}));
        let one = cfg(json!({"workspaces": [{"id": "w"}]}));
        o.record(&empty, &one, A);
        o.prune(&one);
        let ids = ["w".to_string(), "mine".to_string()];
        let marks = o.marks("workspaces", &ids);
        o.prune(&empty);
        assert!(o.foreign(&one, B, None, &[]).is_empty());
        o.mark_again("workspaces", &marks);
        o.record(&empty, &empty, B);
        o.prune(&one);
        assert_eq!(o.foreign(&one, B, None, &[]), [("workspaces", "w".to_string())]);
        assert!(!o.brought_by_other("workspaces", "mine", B));
        // B's own sync brought it back first.
        o.prune(&empty);
        o.record(&empty, &one, B);
        o.mark_again("workspaces", &marks);
        assert!(o.foreign(&one, B, None, &[]).is_empty());
    }

    #[test]
    fn port_forwards_in_the_settings_are_marked_held_and_put_back() {
        let o = Origins::default();
        let fwd = json!({"id": "pf", "name": "db", "kind": "local", "port": 5432});
        let before = cfg(json!({"settings": {"theme": "x"}}));
        let after = cfg(json!({"settings": {"theme": "x", "portForwards": [fwd.clone()]}}));
        o.record(&before, &after, A);
        let held_back = o.foreign(&after, B, None, &[]);
        assert_eq!(held_back, [("portForwards", "pf".to_string())]);
        // They go up with the settings: kept off, nothing is held.
        assert!(o.foreign(&after, B, None, &[Area::Settings]).is_empty());
        let picked = without(&after, &held_back);
        assert_eq!(picked["settings"]["portForwards"], json!([]));
        // A sync's settings without the list get it back, holding only the held one.
        let applied = cfg(json!({"settings": {"theme": "y"}}));
        let back = put_back(applied.clone(), &after, &held_back);
        assert_eq!(back["settings"]["portForwards"], json!([fwd]));
        assert_eq!(put_back(applied.clone(), &after, &[]), applied, "no list made for nothing");
    }

    /// #1091: WHEN a workspace came in through another account's sync and the user has not kept
    /// it THEN its About stays out of this account's vault with it, and stays on this device.
    #[test]
    fn a_held_back_workspace_holds_back_its_about() {
        let o = Origins::default();
        let before = cfg(json!({"workspaces": [{"id": "mine"}]}));
        let abouts = json!([{"id": "mine", "text": "M"}, {"id": "w-a", "text": "A"}]);
        let after = cfg(json!({"workspaces": [{"id": "mine"}, {"id": "w-a"}], ABOUT: abouts}));
        o.record(&before, &after, A);
        let held_back = o.foreign(&after, B, None, &[]);
        assert_eq!(held_back, [("workspaces", "w-a".to_string())], "no mark of its own");
        // Known before any round: no agent of B's gets that About.
        assert!(
            o.brought_by_other("workspaces", "w-a", B)
                && !o.brought_by_other("workspaces", "w-a", A)
        );
        assert!(!o.brought_by_other("workspaces", "mine", B), "this device's own");
        let picked = without(&after, &held_back);
        assert_eq!(picked[ABOUT], json!([{"id": "mine", "text": "M"}]));
        let applied =
            cfg(json!({"workspaces": [{"id": "mine"}], ABOUT: [{"id": "mine", "text": "M2"}]}));
        let back = put_back(applied, &after, &held_back);
        let want = json!([{"id": "mine", "text": "M2"}, {"id": "w-a", "text": "A"}]);
        assert_eq!(back[ABOUT], want);
    }

    #[test]
    fn a_theme_another_accounts_sync_brought_in_is_held_back() {
        let o = Origins::default();
        let before = cfg(json!({"themes": []}));
        let after = cfg(json!({"themes": [{"id": "forest", "text": "{}"}]}));
        o.record(&before, &after, A);
        assert_eq!(o.foreign(&after, B, None, &[]), [("themes", "forest".to_string())]);
        assert!(o.foreign(&after, B, None, &[Area::Themes]).is_empty(), "kept off: none held");
        // The app's config never has the theme files: its prune drops no mark of theirs.
        o.prune(&cfg(json!({"workspaces": []})));
        assert_eq!(o.foreign(&after, B, None, &[]).len(), 1);
        // A round's view without the file: its mark goes.
        o.prune(&cfg(json!({"themes": []})));
        assert!(o.foreign(&after, B, None, &[]).is_empty());
    }

    #[test]
    fn the_marks_survive_a_restart_without_the_email_and_a_torn_file_holds_back() {
        let dir = tempfile::tempdir().unwrap();
        let o = Origins::open(dir.path(), false);
        let empty = cfg(json!({"workspaces": []}));
        let one = cfg(json!({"workspaces": [{"id": "w"}]}));
        o.record(&empty, &one, A);
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("ann"), "never the email on disk: {text}");
        assert_eq!(Origins::open(dir.path(), false).foreign(&one, B, None, &[]).len(), 1);
        std::fs::write(dir.path().join(FILE), "{torn").unwrap();
        let torn = Origins::open(dir.path(), false);
        assert!(torn.foreign(&one, B, None, &[]).is_empty(), "nothing named as another's");
        assert_eq!(torn.held(&one, B, None, None, &[]), [("workspaces", "w".to_string())]);
        // A missing file is no marks: nothing is held.
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        assert!(Origins::open(dir.path(), false).held(&one, B, None, None, &[]).is_empty());
    }

    #[test]
    fn unknown_marks_hold_back_all_but_the_vaults_and_this_sessions_own() {
        let o = Origins::load(None, Err(io::Error::other("locked")), false);
        let empty = cfg(json!({"workspaces": [], "favorites": []}));
        let config = cfg(json!({
            "workspaces": [{"id": "w-a"}, {"id": "in-vault"}],
            "favorites": [{"path": "/p"}]
        }));
        let vault = json!({"workspaces": [{"id": "in-vault"}]});
        let mut held = o.held(&config, B, Some(&vault), None, &[Area::Favorites]);
        held.sort();
        assert_eq!(held, [("workspaces", "w-a".to_string())]);
        // The vault a round merges with is the account's as much as its last synced one.
        let pulled = o.held(&config, B, None, Some(&vault), &[Area::Favorites]);
        assert_eq!(pulled, held);
        // What this session's sync for the account brought in is its own; another's stays held.
        let synced = cfg(json!({"workspaces": [{"id": "b-new"}, {"id": "a-new"}]}));
        let b_only = cfg(json!({"workspaces": [{"id": "b-new"}]}));
        o.record(&empty, &b_only, B);
        o.record(&b_only, &synced, A);
        assert_eq!(o.held(&synced, B, None, None, &[]), [("workspaces", "a-new".to_string())]);
        // Without unknown marks the same calls hold only what is marked another's.
        let known = Origins::default();
        assert!(known.held(&config, B, Some(&vault), None, &[]).is_empty());
    }

    #[test]
    fn a_file_unreadable_at_the_start_keeps_its_marks_and_takes_the_sessions_once_it_reads() {
        let dir = tempfile::tempdir().unwrap();
        let empty = cfg(json!({"workspaces": []}));
        let one = cfg(json!({"workspaces": [{"id": "w"}]}));
        let two = cfg(json!({"workspaces": [{"id": "w"}, {"id": "new"}]}));
        Origins::open(dir.path(), false).record(&empty, &one, A);
        // The file is there, but a scanner holds it at this start: its marks are unknown.
        let file = Some(dir.path().join(FILE));
        let o = Origins::load(file, Err(io::Error::other("locked")), false);
        assert_eq!(o.held(&one, A, None, None, &[]), [("workspaces", "w".to_string())]);
        // A's sync brings in another entry: the save reads the file again, now that it can, and
        // keeps both marks.
        o.record(&one, &two, A);
        let mut foreign = o.foreign(&two, B, None, &[]);
        foreign.sort();
        assert_eq!(foreign, [("workspaces", "new".to_string()), ("workspaces", "w".to_string())]);
        assert!(o.held(&one, A, None, None, &[]).is_empty(), "known again");
        let mut again = Origins::open(dir.path(), false).foreign(&two, B, None, &[]);
        again.sort();
        assert_eq!(again, foreign);
    }

    #[test]
    fn marks_made_while_the_file_cannot_be_read_wait_beside_it_until_it_can() {
        let dir = tempfile::tempdir().unwrap();
        let empty = cfg(json!({"workspaces": []}));
        let one = cfg(json!({"workspaces": [{"id": "w-a2"}]}));
        std::fs::write(dir.path().join(FILE), "{torn").unwrap();
        // Signed in as A, whose sync brings in w-a2 while the file stays corrupt.
        Origins::open(dir.path(), false).record(&empty, &one, A);
        assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), b"{torn", "never written over");
        // The next start, signed in as B, still cannot read it: w-a2 is A's all the same.
        let torn = Origins::open(dir.path(), false);
        assert_eq!(torn.foreign(&one, B, None, &[]), [("workspaces", "w-a2".to_string())]);
        assert!(torn.held(&one, A, None, None, &[]).is_empty(), "A's own goes up to A");
        // Once the file reads (deleted here), the waiting marks go into it.
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        let read = Origins::open(dir.path(), false);
        assert_eq!(read.foreign(&one, B, None, &[]), [("workspaces", "w-a2".to_string())]);
        assert!(!dir.path().join(PENDING).exists());
        let fresh = Origins::open(dir.path(), false);
        assert_eq!(fresh.foreign(&one, B, None, &[]), [("workspaces", "w-a2".to_string())]);
    }

    /// #867.
    #[test]
    fn a_waiting_file_that_does_not_read_at_a_start_is_kept_until_it_does() {
        let dir = tempfile::tempdir().unwrap();
        let pending = dir.path().join(PENDING);
        let one = cfg(json!({"workspaces": [{"id": "w-a2"}]}));
        let two = cfg(json!({"workspaces": [{"id": "w-a2"}, {"id": "w-b"}]}));
        // A's mark of w-a2 waits, and a scanner holds that file at this start (stood in for by
        // text that does not parse): its marks are unknown, so w-a2 is held back from B.
        std::fs::write(&pending, "{torn").unwrap();
        let o = Origins::open(dir.path(), false);
        assert_eq!(o.held(&one, B, None, None, &[]), [("workspaces", "w-a2".to_string())]);
        // A save keeps it as it is; the session's marks go into the main file.
        o.record(&one, &two, B);
        assert_eq!(std::fs::read(&pending).unwrap(), b"{torn");
        assert_eq!(o.held(&two, B, None, None, &[]), [("workspaces", "w-a2".to_string())]);
        // Once it reads, its marks join the file's.
        std::fs::write(&pending, json!({"workspaces": {"w-a2": account_key(A)}}).to_string())
            .unwrap();
        let read = Origins::open(dir.path(), false);
        assert_eq!(read.foreign(&two, B, None, &[]), [("workspaces", "w-a2".to_string())]);
        assert!(!pending.exists());
    }

    #[test]
    fn a_read_the_system_refuses_is_tried_again_a_few_times() {
        let calls = std::cell::Cell::new(0);
        let failing_twice = || {
            calls.set(calls.get() + 1);
            match calls.get() {
                1 | 2 => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                _ => Ok(b"{}".to_vec()),
            }
        };
        assert!(retrying(failing_twice).is_ok());
        assert_eq!(calls.get(), 3);
        calls.set(0);
        let missing = || {
            calls.set(calls.get() + 1);
            Err(io::Error::from(io::ErrorKind::NotFound))
        };
        assert!(retrying(missing).is_err());
        assert_eq!(calls.get(), 1, "a missing file is no refusal");
        calls.set(0);
        let refused = || {
            calls.set(calls.get() + 1);
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };
        assert!(retrying(refused).is_err());
        assert_eq!(calls.get(), TRIES);
    }

    #[test]
    fn a_session_on_a_config_that_is_not_the_files_drops_no_mark() {
        let dir = tempfile::tempdir().unwrap();
        let empty = cfg(json!({"workspaces": []}));
        let one = cfg(json!({"workspaces": [{"id": "w"}]}));
        Origins::open(dir.path(), false).record(&empty, &one, A);
        // The file could not be read at the start: the session runs on defaults.
        let o = Origins::open(dir.path(), true);
        o.prune(&empty);
        o.record(&empty, &cfg(json!({"workspaces": [{"id": "new"}]})), A);
        // The next start reads the file again: its entry is still another account's.
        let again = Origins::open(dir.path(), false);
        assert_eq!(again.foreign(&one, B, None, &[]), [("workspaces", "w".to_string())]);
    }

    #[test]
    fn held_entries_leave_the_push_and_come_back_where_they_stood() {
        let config = cfg(json!({
            "workspaces": [{"id": "w1"}, {"id": "x"}, {"id": "w2"}, {"id": "y"}],
            "sshGroups": [{"id": "g", "memberIds": ["x"]}]
        }));
        let held_back = [("workspaces", "x".to_string()), ("workspaces", "y".to_string())];
        let picked = without(&config, &held_back);
        assert_eq!(ids(&picked, "workspaces"), ["w1", "w2"]);
        // A group naming a held profile is left as it is.
        assert_eq!(picked["sshGroups"], config["sshGroups"]);
        // The sync's config: w2 changed elsewhere, a new one came in, w1 is first still.
        let applied = cfg(json!({
            "workspaces": [{"id": "w1"}, {"id": "w2", "name": "new"}, {"id": "z"}],
            "sshGroups": []
        }));
        let back = put_back(applied, &config, &held_back);
        assert_eq!(ids(&back, "workspaces"), ["w1", "x", "w2", "y", "z"]);
        assert_eq!(back["workspaces"][2]["name"], "new");
        // Only what was held: a deletion from elsewhere stays one.
        let gone = put_back(cfg(json!({"workspaces": []})), &config, &held_back[..1]);
        assert_eq!(ids(&gone, "workspaces"), ["x"]);
    }
}
