//! The vault's local copy: one file per Trunkr account in `<data folder>/sync-vaults/`, named by
//! a hash of the account's email, never the email. It holds the envelope, the merge base (the last
//! synced payload, its secrets in the clear), the server's last revision and, on a trusted device,
//! the VMK wrapped for this device. So the whole file is `safeStorage`-sealed
//! ([`seal_store_file`]), and without a keystore nothing is written at all.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};
use trunkr_config::atomic::{sweep_orphan_tmps, write_atomic};
use trunkr_secrets::{SafeStorage, Zeroizing, is_js_whitespace, open_store_file, seal_store_file};

/// The folder of the stores, in the data folder.
pub const DIR: &str = trunkr_config::paths::SYNC_VAULTS_DIR;

/// One account's store.
#[derive(Clone, PartialEq)]
pub struct VaultStore {
    /// The account (the email it signed in with) the vault belongs to: a store is never adopted
    /// for another one. Empty = bound to none yet.
    pub account: String,
    /// The vault's envelope, as [`crate::vault`] reads and writes it.
    pub envelope: Value,
    /// `JSON.stringify` of the merge base, the payload last synced (`"null"` for none). Its
    /// secrets are in the clear, so it is wiped on drop.
    pub base: Zeroizing<String>,
    /// The server's revision of the vault this device last saw.
    pub last_rev: u64,
    /// The VMK sealed by this device's `safeStorage`, when the device is trusted.
    pub wrap_device: Option<String>,
    /// This device in the vault's [`crate::lineage`]; none before its first push.
    pub device: Option<String>,
}

/// Never the base: it holds the synced secrets.
impl fmt::Debug for VaultStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultStore")
            .field("account", &self.account)
            .field("last_rev", &self.last_rev)
            .field("trusted", &self.wrap_device.is_some())
            .finish_non_exhaustive()
    }
}

impl VaultStore {
    /// The JSON inside the sealed file, in its key order.
    fn to_json(&self) -> Zeroizing<String> {
        let mut v = Map::new();
        v.insert("account".into(), self.account.clone().into());
        v.insert("envelope".into(), self.envelope.clone());
        v.insert("base".into(), self.base.as_str().into());
        v.insert("lastRev".into(), self.last_rev.into());
        if let Some(wrap) = &self.wrap_device {
            v.insert("wrapDevice".into(), wrap.clone().into());
        }
        if let Some(device) = &self.device {
            v.insert("device".into(), device.clone().into());
        }
        let v = Value::Object(v);
        let text = Zeroizing::new(v.to_string());
        // The copy of the base inside `v` goes unwiped with it: serde_json cannot zeroize.
        drop(v);
        text
    }

    /// The shape check: an object envelope, a string base and account, a numeric revision. Anything
    /// else is a store this device cannot trust.
    fn from_json(json: &str) -> Option<VaultStore> {
        let v: Value = serde_json::from_str(json).ok()?;
        let envelope = v.get("envelope").filter(|e| e.is_object())?.clone();
        Some(VaultStore {
            account: v.get("account")?.as_str()?.into(),
            envelope,
            base: Zeroizing::new(v.get("base")?.as_str()?.into()),
            last_rev: v.get("lastRev")?.as_u64()?,
            wrap_device: v.get("wrapDevice").and_then(Value::as_str).map(Into::into),
            device: v.get("device").and_then(Value::as_str).map(Into::into),
        })
    }
}

/// `email` normalized: trimmed as JavaScript trims, lower-cased.
pub fn normalize_email(raw: &str) -> String {
    raw.trim_matches(is_js_whitespace).to_lowercase()
}

/// An account's name on disk, the first 32 hex digits of the SHA-256 of its normalized email. Never
/// the email itself.
pub fn account_key(email: &str) -> String {
    let digest = Sha256::digest(normalize_email(email).as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The store of `email`'s vault in the data folder `data_dir`.
pub fn store_path(data_dir: &Path, email: &str) -> PathBuf {
    data_dir.join(DIR).join(format!("{}.json", account_key(email)))
}

/// The store at `path`, or `None`: missing, unreadable, without a keystore, not sealed, the wrong
/// shape, or bound to another account than `account`. Sweeps a crashed save's tmp first.
pub fn load(path: &Path, storage: &SafeStorage, account: Option<&str>) -> Option<VaultStore> {
    sweep_orphan_tmps(path);
    let content = fs::read_to_string(path).ok()?;
    let store = VaultStore::from_json(&open_store_file(storage, &content)?)?;
    // A store copied or renamed on disk is never adopted for an account that does not own it.
    let owner = |a: &str| normalize_email(a) == normalize_email(&store.account);
    account.is_none_or(owner).then_some(store)
}

/// Writes `store` to `path` sealed, atomically, creating the folder. `Ok(false)` without a
/// keystore: nothing is written, and a store already there stays (the keystore may be gone for a
/// moment only, and the trust, base and revision in that file are worth keeping). A failed write
/// is returned; no tmp is left behind.
pub fn save(path: &Path, storage: &SafeStorage, store: &VaultStore) -> io::Result<bool> {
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

/// Deletes the store at `path`; one already gone is fine.
pub fn clear(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize_email_trims_and_lowercases() {
        assert_eq!(normalize_email("  A@B.DE \n"), "a@b.de");
        assert_eq!(normalize_email("\u{feff}X@Y.de\u{a0}"), "x@y.de");
    }

    fn envelope() -> Value {
        json!({
            "schema": 1,
            "saltPass": "sp",
            "saltRecovery": "sr",
            "wrapPass": {"nonce": "n1", "ct": "c1", "tag": "t1"},
            "wrapRecovery": {"nonce": "n2", "ct": "c2", "tag": "t2"},
            "payload": {"nonce": "n3", "ct": "c3", "tag": "t3"},
        })
    }

    fn store() -> VaultStore {
        VaultStore {
            account: "user@example.com".into(),
            envelope: envelope(),
            base: Zeroizing::new(r#"{"x":1}"#.into()),
            last_rev: 3,
            wrap_device: None,
            device: None,
        }
    }

    fn path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync-store.json");
        (dir, path)
    }

    fn sealed(storage: &SafeStorage, inner: &Value) -> String {
        json!({"enc": true, "blob": storage.encrypt_string(&inner.to_string()).unwrap()})
            .to_string()
    }

    #[test]
    fn a_store_round_trips_sealed() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        assert!(save(&p, &s, &store()).unwrap());
        assert_eq!(load(&p, &s, None), Some(store()));
        let trusted = VaultStore {
            wrap_device: Some("E:wrapped-vmk".into()),
            device: Some("d1".into()),
            ..store()
        };
        assert!(save(&p, &s, &trusted).unwrap());
        assert_eq!(load(&p, &s, None), Some(trusted));
    }

    #[test]
    fn without_a_keystore_nothing_is_written_and_nothing_read() {
        let (_d, p) = path();
        let none = SafeStorage::unavailable();
        assert!(!save(&p, &none, &store()).unwrap());
        assert!(!p.exists());
        assert_eq!(load(&p, &none, None), None);
    }

    #[test]
    fn a_keystore_gone_for_a_moment_leaves_the_store_on_disk() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &store()).unwrap();
        let newer = VaultStore { last_rev: 99, ..store() };
        assert!(!save(&p, &SafeStorage::unavailable(), &newer).unwrap());
        assert_eq!(load(&p, &s, None), Some(store()));
    }

    #[test]
    fn missing_corrupt_or_foreign_files_read_as_none() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        assert_eq!(load(&p, &s, None), None);
        fs::write(&p, "{not json").unwrap();
        assert_eq!(load(&p, &s, None), None);
        // Sealed by another key, so it does not open here.
        save(&p, &SafeStorage::with_random_key(), &store()).unwrap();
        assert_eq!(load(&p, &s, None), None);
        // Flagged plain, as no app writes it: never read, with or without a keystore.
        let plain = json!({"enc": false, "blob": store().to_json().as_str()}).to_string();
        fs::write(&p, plain).unwrap();
        assert_eq!(load(&p, &s, None), None);
        assert_eq!(load(&p, &SafeStorage::unavailable(), None), None);
        let blob_not_string = json!({"enc": true, "blob": {"not": "a string"}}).to_string();
        fs::write(&p, blob_not_string).unwrap();
        assert_eq!(load(&p, &s, None), None);
    }

    #[test]
    fn every_field_of_the_shape_is_checked() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        let good = json!({"envelope": envelope(), "base": "{}", "lastRev": 1, "account": "u@x"});
        fs::write(&p, sealed(&s, &good)).unwrap();
        assert!(load(&p, &s, None).is_some(), "the control is accepted");
        for (key, bad) in [
            ("envelope", Value::Null),
            ("envelope", json!("nope")),
            ("base", json!({"x": 1})),
            ("lastRev", json!("1")),
            ("account", json!(42)),
        ] {
            let mut shape = good.clone();
            shape[key] = bad.clone();
            fs::write(&p, sealed(&s, &shape)).unwrap();
            assert_eq!(load(&p, &s, None), None, "{key} = {bad}");
        }
        for key in ["envelope", "base", "lastRev", "account"] {
            let mut shape = good.clone();
            shape.as_object_mut().unwrap().remove(key);
            fs::write(&p, sealed(&s, &shape)).unwrap();
            assert_eq!(load(&p, &s, None), None, "{key} missing");
        }
    }

    #[test]
    fn the_file_on_disk_is_ciphertext_only() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        let marked = VaultStore {
            account: "secret-user@example.com".into(),
            base: Zeroizing::new(r#"{"marker":"PLAINTEXT-BASE"}"#.into()),
            ..store()
        };
        save(&p, &s, &marked).unwrap();
        let on_disk = fs::read_to_string(&p).unwrap();
        assert!(!on_disk.contains("secret-user@example.com"), "{on_disk}");
        assert!(!on_disk.contains("PLAINTEXT-BASE"), "{on_disk}");
        assert_eq!(serde_json::from_str::<Value>(&on_disk).unwrap()["enc"], true);
        assert_eq!(load(&p, &s, None), Some(marked), "the markers were in there");
    }

    #[test]
    fn a_store_bound_to_another_account_is_not_adopted() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &store()).unwrap();
        assert_eq!(load(&p, &s, Some("user@example.com")), Some(store()));
        assert_eq!(load(&p, &s, Some(" USER@example.com ")), Some(store()));
        assert_eq!(load(&p, &s, Some("other@example.com")), None);
    }

    #[test]
    fn clear_deletes_and_may_run_twice() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &store()).unwrap();
        clear(&p);
        clear(&p);
        assert_eq!(load(&p, &s, None), None);
    }

    #[test]
    fn save_makes_the_folder_and_leaves_no_tmp() {
        let s = SafeStorage::with_random_key();
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path(), "user@example.com");
        assert!(save(&p, &s, &store()).unwrap());
        assert_eq!(load(&p, &s, None), Some(store()));
        let names: Vec<_> = fs::read_dir(p.parent().unwrap()).unwrap().flatten().collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn a_failed_write_is_returned_and_leaves_no_tmp() {
        let s = SafeStorage::with_random_key();
        let (d, p) = path();
        // The target is a folder, so the rename onto it fails.
        fs::create_dir(&p).unwrap();
        assert!(save(&p, &s, &store()).is_err());
        let tmps = fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(tmps, 0);
    }

    #[test]
    fn load_sweeps_the_tmp_of_a_crashed_save() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &store()).unwrap();
        // Pid 0 is never a live writer.
        let orphan = p.with_file_name("sync-store.json.0.7.tmp");
        fs::write(&orphan, "stale sealed snapshot").unwrap();
        assert!(load(&p, &s, None).is_some());
        assert!(!orphan.exists());
        assert!(p.exists());
    }

    #[test]
    fn the_file_name_is_a_hash_of_the_normalized_email() {
        let dir = Path::new("data");
        let p = store_path(dir, " User@Example.com ");
        assert_eq!(p, store_path(dir, "user@example.com"));
        assert_ne!(p, store_path(dir, "other@example.com"));
        let name = p.file_name().unwrap().to_str().unwrap();
        assert_eq!(name.len(), 32 + ".json".len());
        assert!(name.strip_suffix(".json").unwrap().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(p.parent().unwrap(), dir.join("sync-vaults"));
        // Node: createHash('sha256').update('user@example.com').digest('hex').slice(0, 32)
        assert_eq!(account_key("\u{feff} user@example.com\n"), "b4c9a289323b21a01c3e940f150eb9b8");
    }
}
