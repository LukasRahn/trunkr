//! A mod's store (#941): JSON values in `<data>/mod-data/<id>.json` that stay across starts.
//!
//! One store per file for the whole process (#1022): a mod's own instance and its copies on the
//! panes each run on a thread of their own, and [`open`] gives them all the same one, so none
//! writes back the file as it read it before another's change.
//!
//! What a call sets stays with its instance ([`Sets`]) until the call ended well: then
//! [`Store::commit`] puts it in and [`Store::save`] writes the file. A call that took too long,
//! or of a runner the watch gave up on, leaves nothing here for another instance to write.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use serde_json::{Map, Value};

use crate::io;

/// The stores open in this process, by their file. One that nothing holds any more is read from
/// its file again.
static OPEN: Mutex<BTreeMap<PathBuf, Weak<Store>>> = Mutex::new(BTreeMap::new());

const TOO_LARGE: &str = "the store would hold more than 256 KB";

/// A mod's store, shared by every instance of the mod in this process.
pub struct Store {
    path: PathBuf,
    held: Mutex<Held>,
    /// Held over a write of the file, never over a `get`: a slow disk holds up no other instance.
    writing: Mutex<()>,
}

struct Held {
    map: Map<String, Value>,
    /// The map's length as JSON, kept as it changes.
    len: usize,
    /// Changed since the file was last written.
    dirty: bool,
}

/// What one instance set in its call in progress, seen by that instance only; `None`: removed.
#[derive(Default)]
pub struct Sets {
    keys: BTreeMap<String, Option<Value>>,
    /// How much longer than the store they make the JSON.
    grown: isize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An entry's length in the JSON: its key, its value, the colon and a comma; 0 without a value.
fn entry(key: &str, value: Option<&Value>) -> isize {
    value.map_or(0, |v| (Value::from(key).to_string().len() + v.to_string().len() + 2) as isize)
}

fn fits(len: usize, grown: isize) -> Result<usize, String> {
    let len = len.saturating_add_signed(grown);
    if len > io::MAX_STORE { Err(TOO_LARGE.into()) } else { Ok(len) }
}

/// The store of the file `path`: the one open already, else read from the file (an empty one
/// where there is none or it does not read).
pub fn open(path: &Path) -> Arc<Store> {
    let mut open = lock(&OPEN);
    if let Some(store) = open.get(path).and_then(Weak::upgrade) {
        return store;
    }
    open.retain(|_, store| store.strong_count() > 0);
    let map = io::load_store(path);
    let len = serde_json::to_string(&map).map_or(0, |text| text.len());
    let held = Mutex::new(Held { map, len, dirty: false });
    let store = Arc::new(Store { path: path.to_owned(), held, writing: Mutex::new(()) });
    open.insert(path.to_owned(), Arc::downgrade(&store));
    store
}

impl Store {
    /// What `key` holds for the instance whose call set `sets`; `None` without it.
    pub fn get(&self, sets: &Sets, key: &str) -> Option<Value> {
        match sets.keys.get(key) {
            Some(set) => set.clone(),
            None => lock(&self.held).map.get(key).cloned(),
        }
    }

    /// Sets `key` in `sets`, or removes it (`None`). Refused where the store would be larger than
    /// [`io::MAX_STORE`].
    pub fn set(&self, sets: &mut Sets, key: String, value: Option<Value>) -> Result<(), String> {
        let stored = self.get(sets, &key);
        if stored == value {
            return Ok(());
        }
        let grown = sets.grown + entry(&key, value.as_ref()) - entry(&key, stored.as_ref());
        fits(lock(&self.held).len, grown)?;
        sets.grown = grown;
        sets.keys.insert(key, value);
        Ok(())
    }

    /// Puts what an ended call set into the store: all of it, or none where another instance's
    /// keys left no room meanwhile.
    pub fn commit(&self, sets: Sets) -> Result<(), String> {
        let mut held = lock(&self.held);
        let grown = sets
            .keys
            .iter()
            .map(|(key, value)| entry(key, value.as_ref()) - entry(key, held.map.get(key)));
        held.len = fits(held.len, grown.sum())?;
        for (key, value) in sets.keys {
            match value {
                Some(value) => held.map.insert(key, value),
                None => held.map.remove(&key),
            };
        }
        held.dirty = true;
        Ok(())
    }

    /// Writes the file if the store changed since it was last written. Writes take turns, each of
    /// the store as it is when its turn comes: no older state is written over a newer.
    pub fn save(&self) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let map = {
            let mut held = lock(&self.held);
            if !std::mem::take(&mut held.dirty) {
                return Ok(());
            }
            held.map.clone()
        };
        let saved = io::save_store(&self.path, &map);
        if saved.is_err() {
            // Still to be written: the next save tries again.
            lock(&self.held).dirty = true;
        }
        saved
    }
}

impl Sets {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn put(store: &Store, key: &str, value: Value) -> Result<(), String> {
        let mut sets = Sets::default();
        store.set(&mut sets, key.into(), Some(value))?;
        store.commit(sets)
    }

    /// #1022: every instance of a mod has the one store; what a call set is its own until the
    /// call ended.
    #[test]
    fn a_file_has_one_store_and_a_calls_sets_are_its_own_until_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod-data").join("m.json");
        let (tab, copy) = (open(&path), open(&path));
        assert!(Arc::ptr_eq(&tab, &copy));
        let (mut sets, none) = (Sets::default(), Sets::default());
        tab.set(&mut sets, "n".into(), Some(json!(1))).unwrap();
        assert_eq!((tab.get(&sets, "n"), copy.get(&none, "n")), (Some(json!(1)), None));
        tab.commit(sets).unwrap();
        assert_eq!(copy.get(&none, "n"), Some(json!(1)));
        copy.save().unwrap();
        assert_eq!(file(&path), json!({ "n": 1 }));
        // Once nothing holds it, the file is read again.
        drop((tab, copy));
        std::fs::write(&path, r#"{"n":2}"#).unwrap();
        assert_eq!(open(&path).get(&none, "n"), Some(json!(2)));
    }

    /// Two calls at once that fit alone but not together: the later one is refused whole.
    #[test]
    fn a_commit_that_no_longer_fits_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = open(&dir.path().join("m.json"));
        let big = || Some(Value::from("x".repeat(150 * 1024)));
        let (mut a, mut b) = (Sets::default(), Sets::default());
        store.set(&mut a, "a".into(), big()).unwrap();
        store.set(&mut b, "small".into(), Some(json!(1))).unwrap();
        store.set(&mut b, "b".into(), big()).unwrap();
        store.commit(a).unwrap();
        assert_eq!(store.commit(b), Err(TOO_LARGE.into()));
        assert_eq!(store.get(&Sets::default(), "small"), None, "half of it was kept");
    }

    #[test]
    fn writes_at_the_same_time_lose_nothing() {
        const KEYS: usize = 50;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod-data").join("m.json");
        let writer = |name: &'static str| {
            let store = open(&path);
            std::thread::spawn(move || {
                for i in 0..KEYS {
                    put(&store, &format!("{name}{i}"), json!(i)).unwrap();
                    store.save().unwrap();
                }
            })
        };
        let (a, b) = (writer("a"), writer("b"));
        a.join().unwrap();
        b.join().unwrap();
        assert_eq!(file(&path).as_object().unwrap().len(), 2 * KEYS, "a write took keys away");
    }

    #[test]
    fn a_failed_write_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        // The store's folder is a file: nothing can be written there.
        std::fs::write(dir.path().join("mod-data"), "").unwrap();
        let path = dir.path().join("mod-data").join("m.json");
        let store = open(&path);
        put(&store, "a", json!(1)).unwrap();
        assert!(store.save().is_err());
        std::fs::remove_file(dir.path().join("mod-data")).unwrap();
        store.save().unwrap();
        assert_eq!(file(&path), json!({ "a": 1 }));
    }
}
