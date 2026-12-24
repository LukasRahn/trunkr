//! The memory notes' base on this device (#280): per synced bucket, what this device last read from
//! its memory folder and the server agreed on, with the folder it was read from, and what guards a
//! round against an older copy. One file per Manifold account beside the vault's store,
//! `sync-vaults/<account key>.memory` (not `.json`: every `*.json` there is read as a vault store),
//! sealed by `safeStorage` as that one is. Without a keystore nothing is written, and there is no
//! memory sync. Notes may hold secrets: no text of them is ever printed.

use crate::memory::{Base, Note, Row, note_key};
use crate::store::{DIR, account_key, normalize_email};
use manifold_config::atomic::{sweep_orphan_tmps, write_atomic};
use manifold_secrets::{SafeStorage, Zeroizing, open_store_file, seal_store_file};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

/// The file's ending, beside the vault store's `.json`.
pub const EXT: &str = "memory";

/// One account's memory base and what guards it.
#[derive(Clone, Default, PartialEq)]
pub struct MemoryStore {
    /// The account (the email it signed in with) it belongs to: never adopted for another one.
    pub account: String,
    /// This device's id among the ones that push the notes ([`crate::memory::Payload::devices`]);
    /// made at its first round.
    pub device: String,
    /// The server's revision of the notes this device last saw: a lower one is an older copy.
    pub rev: u64,
    /// The vault this device last synced notes under, with the highest `updatedAt` it saw of each
    /// making of its notes ([`crate::memory::Payload::lineage`]). Kept apart from the base: a base
    /// dropped (a 404, an empty row) lets no older copy of a making this device knows back in. A
    /// making it never saw (another device's, after the server lost the notes) is no older copy,
    /// whatever its stamp.
    pub seen: Option<(String, BTreeMap<String, i64>)>,
    /// `None`: no base anywhere, the next round joins.
    pub base: Option<MemoryBase>,
}

/// What this device and the server last agreed on, under one vault.
#[derive(Clone, Default, PartialEq)]
pub struct MemoryBase {
    /// The vault it was made under: another vault's base is no ancestor.
    pub vault: String,
    /// The making of the notes it was agreed on ([`crate::memory::Payload::lineage`]): notes made
    /// anew elsewhere are no descendant of it.
    pub lineage: String,
    /// The devices' last pushes of the copy it was agreed on ([`crate::memory::Payload::devices`]):
    /// a copy that lacks one of them, or has an older one, is no descendant of this base.
    pub devices: BTreeMap<String, i64>,
    /// By bucket key and profile id.
    pub buckets: BTreeMap<(String, String), BucketBase>,
}

/// One bucket and profile's base.
#[derive(Clone, Default, PartialEq)]
pub struct BucketBase {
    /// The memory folder it was read from: its path, and its identity (another folder made again
    /// at the same path has another one). Kept where the notes' base is dropped: a folder that
    /// moved still waits for the user.
    pub path: String,
    pub id: String,
    /// `None`: no base for its notes (dropped, or made under other notes): the next round joins.
    pub notes: Option<Base>,
    /// The memory folder moved to this path, and the user was asked about it there.
    pub asked: Option<String>,
}

/// Counts only: never a note's text.
impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buckets = self.base.as_ref().map(|b| b.buckets.len());
        f.debug_struct("MemoryStore")
            .field("account", &self.account)
            .field("rev", &self.rev)
            .field("buckets", &buckets)
            .finish_non_exhaustive()
    }
}

fn note_json(n: &Note) -> Value {
    let mut o = Map::new();
    o.insert("name".into(), n.name.clone().into());
    o.insert("text".into(), n.text.clone().into());
    if let Row::Line(r) = &n.row {
        o.insert("row".into(), r.clone().into());
    }
    o.insert("at".into(), n.at.into());
    Value::Object(o)
}

fn note_from(v: &Value) -> Option<Note> {
    let row = match v.get("row") {
        None => Row::None,
        Some(r) => Row::Line(r.as_str()?.into()),
    };
    let name = v.get("name")?.as_str()?.to_owned();
    let text = v.get("text")?.as_str()?.to_owned();
    Some(Note { name, text, row, at: v.get("at")?.as_i64()? })
}

fn bucket_json((key, profile): &(String, String), b: &BucketBase) -> Value {
    let notes = b.notes.as_ref().map(|n| {
        json!({ "notes": n.notes.values().map(note_json).collect::<Vec<_>>(), "meant": n.meant })
    });
    json!({
        "key": key,
        "profile": profile,
        "path": b.path,
        "id": b.id,
        "asked": b.asked,
        "base": notes,
    })
}

fn bucket_from(v: &Value) -> Option<((String, String), BucketBase)> {
    let s = |k: &str| v.get(k)?.as_str().map(str::to_owned);
    let asked = match v.get("asked")? {
        Value::Null => None,
        a => Some(a.as_str()?.to_owned()),
    };
    let notes = match v.get("base")? {
        Value::Null => None,
        b => {
            let mut notes = Base::default();
            for n in b.get("notes")?.as_array()? {
                let n = note_from(n)?;
                notes.notes.insert(note_key(&n.name), n);
            }
            for m in b.get("meant")?.as_array()? {
                notes.meant.insert(m.as_str()?.to_owned());
            }
            Some(notes)
        }
    };
    let bucket = BucketBase { path: s("path")?, id: s("id")?, notes, asked };
    Some(((s("key")?, s("profile")?), bucket))
}

impl MemoryStore {
    /// The JSON inside the sealed file.
    fn to_json(&self) -> Zeroizing<String> {
        let seen = self.seen.as_ref().map(|(vault, at)| json!({ "vault": vault, "lineages": at }));
        let base = self.base.as_ref().map(|b| {
            let buckets: Vec<Value> = b.buckets.iter().map(|(k, v)| bucket_json(k, v)).collect();
            json!({ "vault": b.vault, "lineage": b.lineage, "devices": b.devices, "buckets": buckets })
        });
        let v = json!({
            "account": self.account,
            "device": self.device,
            "rev": self.rev,
            "seen": seen,
            "base": base,
        });
        let text = Zeroizing::new(v.to_string());
        // The copies of the texts inside `v` go unwiped with it: serde_json cannot zeroize.
        drop(v);
        text
    }

    /// Every field checked: a store of any other shape is one this device cannot trust.
    fn from_json(json: &str) -> Option<MemoryStore> {
        let v: Value = serde_json::from_str(json).ok()?;
        let stamps = |v: &Value| {
            let mut out = BTreeMap::new();
            for (id, at) in v.as_object()? {
                out.insert(id.clone(), at.as_i64()?);
            }
            Some(out)
        };
        let seen = match v.get("seen")? {
            Value::Null => None,
            s => Some((s.get("vault")?.as_str()?.to_owned(), stamps(s.get("lineages")?)?)),
        };
        let base = match v.get("base")? {
            Value::Null => None,
            b => {
                let mut buckets = BTreeMap::new();
                for bucket in b.get("buckets")?.as_array()? {
                    let (key, bucket) = bucket_from(bucket)?;
                    buckets.insert(key, bucket);
                }
                let vault = b.get("vault")?.as_str()?.to_owned();
                let lineage = b.get("lineage")?.as_str()?.to_owned();
                let devices = stamps(b.get("devices")?)?;
                Some(MemoryBase { vault, lineage, devices, buckets })
            }
        };
        let account = v.get("account")?.as_str()?.to_owned();
        let device = v.get("device")?.as_str()?.to_owned();
        Some(MemoryStore { account, device, rev: v.get("rev")?.as_u64()?, seen, base })
    }
}

/// The memory base of `email` in the data folder `data_dir`.
pub fn memory_path(data_dir: &Path, email: &str) -> PathBuf {
    data_dir.join(DIR).join(format!("{}.{EXT}", account_key(email)))
}

/// The store at `path`: `Ok(None)` when there is none or no keystore (nothing is saved then
/// either), an error when one is there and does not load. One that cannot be read now keeps the
/// error's own kind: a round must not take that for "no base" and write over it. One that was
/// read and does not open, does not parse or is another account's than `account` is
/// [`io::ErrorKind::InvalidData`]: it will not open later either (a keyring reset, a data folder
/// copied from another machine), so a round drops it and joins anew (#888). Sweeps a crashed
/// save's tmp first.
pub fn load(path: &Path, storage: &SafeStorage, account: &str) -> io::Result<Option<MemoryStore>> {
    sweep_orphan_tmps(path);
    if !storage.is_available() {
        return Ok(None);
    }
    let content = match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        r => r?,
    };
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "memory base does not open");
    let store = open_store_file(storage, &content)
        .and_then(|json| MemoryStore::from_json(&json))
        .ok_or_else(bad)?;
    if normalize_email(account) != normalize_email(&store.account) {
        return Err(bad());
    }
    Ok(Some(store))
}

/// Writes `store` to `path` sealed, atomically, creating the folder. `Ok(false)` without a
/// keystore: nothing is written. A failed write is returned; no tmp is left behind.
pub fn save(path: &Path, storage: &SafeStorage, store: &MemoryStore) -> io::Result<bool> {
    if !storage.is_available() {
        return Ok(false);
    }
    let Ok(file) = seal_store_file(storage, &store.to_json()) else { return Ok(false) };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    write_atomic(path, file.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn store() -> MemoryStore {
        let note =
            |name: &str, row: Row| Note { name: name.into(), text: "secret".into(), row, at: 7 };
        let mut notes = Base::default();
        notes.notes.insert("a.md".into(), note("A.md", Row::Line("- [A](A.md) — a".into())));
        notes.notes.insert("b.md".into(), note("b.md", Row::None));
        notes.meant = BTreeSet::from(["gone.md".to_owned()]);
        let bucket =
            BucketBase { path: "/m".into(), id: "1:2".into(), notes: Some(notes), asked: None };
        // Its notes' base dropped, its folder kept.
        let moved =
            BucketBase { asked: Some("/new".into()), path: "/old".into(), ..BucketBase::default() };
        let buckets = BTreeMap::from([
            (("ws:w1".to_owned(), "default".to_owned()), bucket),
            (("folder:~".to_owned(), "acc".to_owned()), moved),
        ]);
        // A making this device went on from, and the one it is in.
        let seen = BTreeMap::from([("l0".to_owned(), 5), ("l1".to_owned(), 9)]);
        MemoryStore {
            account: "User@Example.com".into(),
            device: "d1".into(),
            rev: 4,
            seen: Some(("vault".into(), seen)),
            base: Some(MemoryBase {
                vault: "vault".into(),
                lineage: "l1".into(),
                devices: BTreeMap::from([("d1".to_owned(), 9)]),
                buckets,
            }),
        }
    }

    #[test]
    fn a_store_round_trips_sealed_and_holds_no_text_in_the_clear() {
        let s = SafeStorage::with_random_key();
        let dir = tempfile::tempdir().unwrap();
        let p = memory_path(dir.path(), "user@example.com");
        assert!(save(&p, &s, &store()).unwrap());
        assert_eq!(load(&p, &s, " user@example.COM").unwrap(), Some(store()));
        let bare = MemoryStore { account: "user@example.com".into(), ..MemoryStore::default() };
        assert!(save(&p, &s, &bare).unwrap());
        assert_eq!(load(&p, &s, "user@example.com").unwrap(), Some(bare));
        assert!(save(&p, &s, &store()).unwrap());
        let on_disk = fs::read_to_string(&p).unwrap();
        assert!(!on_disk.contains("secret") && !on_disk.contains("example"), "{on_disk}");
        assert!(!format!("{:?}", store()).contains("secret"));
    }

    #[test]
    fn its_name_is_the_vault_stores_hash_with_another_ending() {
        let dir = tempfile::tempdir().unwrap();
        let p = memory_path(dir.path(), "User@Example.com ");
        let vault = crate::store::store_path(dir.path(), "user@example.com");
        assert_eq!(p.with_extension("json"), vault);
        assert_eq!(p.extension().unwrap(), "memory");
    }

    #[test]
    fn without_a_keystore_nothing_is_written_and_nothing_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = memory_path(dir.path(), "user@example.com");
        let none = SafeStorage::unavailable();
        assert!(!save(&p, &none, &store()).unwrap());
        assert!(!p.exists());
        assert!(save(&p, &SafeStorage::with_random_key(), &store()).unwrap());
        assert_eq!(load(&p, &none, "user@example.com").unwrap(), None);
    }

    /// #888: a base that was read and does not open says so apart from one that cannot be read now.
    #[test]
    fn a_base_that_does_not_open_is_told_apart_from_one_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = memory_path(dir.path(), "user@example.com");
        assert!(save(&p, &SafeStorage::with_random_key(), &store()).unwrap());
        // Another keystore key: a keyring reset, a data folder copied from another machine.
        let other = SafeStorage::with_random_key();
        let kind = load(&p, &other, "user@example.com").unwrap_err().kind();
        assert_eq!(kind, io::ErrorKind::InvalidData);
        // A folder in its place cannot be read as a file.
        fs::remove_file(&p).unwrap();
        fs::create_dir(&p).unwrap();
        let kind = load(&p, &other, "user@example.com").unwrap_err().kind();
        assert_ne!(kind, io::ErrorKind::InvalidData);
    }

    #[test]
    fn another_accounts_store_another_key_or_another_shape_is_an_error_not_none() {
        let dir0 = tempfile::tempdir().unwrap();
        let missing = memory_path(dir0.path(), "user@example.com");
        assert_eq!(
            load(&missing, &SafeStorage::with_random_key(), "user@example.com").unwrap(),
            None
        );
        let s = SafeStorage::with_random_key();
        let dir = tempfile::tempdir().unwrap();
        let p = memory_path(dir.path(), "user@example.com");
        assert!(save(&p, &s, &store()).unwrap());
        assert!(load(&p, &s, "other@example.com").is_err());
        assert!(load(&p, &SafeStorage::with_random_key(), "user@example.com").is_err());
        let good: Value = serde_json::from_str(&store().to_json()).unwrap();
        let broken = [
            ("rev", json!(-1)),
            ("seen", json!({ "vault": "v" })),
            ("seen", json!({ "vault": "v", "lineages": { "l": "x" } })),
            ("base", json!({ "vault": "v", "lineage": "l", "devices": {} })),
            (
                "base",
                json!({ "vault": "v", "lineage": "l", "devices": { "d": "x" }, "buckets": [] }),
            ),
            ("device", json!(5)),
            ("base", json!({ "vault": "v", "buckets": [] })),
            ("base", json!({ "vault": "v", "lineage": "l", "buckets": [{ "key": "k" }] })),
        ];
        for (field, value) in broken {
            let mut v = good.clone();
            v[field] = value.clone();
            let file = seal_store_file(&s, &v.to_string()).unwrap();
            fs::write(&p, file).unwrap();
            assert!(load(&p, &s, "user@example.com").is_err(), "{field}: {value}");
        }
        let mut no_row = good.clone();
        no_row["base"]["buckets"][1]["base"]["notes"][0]["row"] = json!(5);
        fs::write(&p, seal_store_file(&s, &no_row.to_string()).unwrap()).unwrap();
        assert!(load(&p, &s, "user@example.com").is_err());
        // Not sealed: never read.
        fs::write(&p, good.to_string()).unwrap();
        assert!(load(&p, &s, "user@example.com").is_err());
    }
}
