//! The session on disk: the session token and the offline ticket, `safeStorage`-sealed, in
//! `auth-store.json` beside the config, never in it. Without a keystore nothing is written: "stay
//! signed in" then degrades to off.

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};
use trunkr_config::atomic::{sweep_orphan_tmps, write_atomic};
use trunkr_secrets::{SafeStorage, Zeroizing, open_store_file, seal_store_file};

/// The file's name in the data folder.
pub const FILE: &str = "auth-store.json";

pub fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// A remembered session.
#[derive(Clone, PartialEq)]
pub struct StoredAuth {
    pub email: String,
    /// The bearer token. Wiped on drop.
    pub session_token: Zeroizing<String>,
    pub ticket: String,
    /// When the server last confirmed the session (ms).
    pub last_refresh_ok_at: i64,
    /// The latest time ever seen (ms), read back as a floor so winding the clock back cannot
    /// bring back what an expired ticket no longer shows. Older stores lack it.
    pub max_seen_at: Option<i64>,
    /// The provider the session signed in through (`oauth::PROVIDERS`), so a re-proof goes the same
    /// way; `None` = the password. Older stores lack it.
    pub provider: Option<String>,
    /// The leaderboard name as the server last said it, so a start without the server still shows
    /// who is signed in; `None` = none chosen, or an older store.
    pub username: Option<String>,
}

/// Never the token.
impl fmt::Debug for StoredAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredAuth")
            .field("email", &self.email)
            .field("last_refresh_ok_at", &self.last_refresh_ok_at)
            .field("max_seen_at", &self.max_seen_at)
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

impl StoredAuth {
    /// The JSON inside the sealed file, in its key order.
    fn to_json(&self) -> Zeroizing<String> {
        let mut v = Map::new();
        v.insert("email".into(), self.email.clone().into());
        v.insert("sessionToken".into(), self.session_token.as_str().into());
        v.insert("ticket".into(), self.ticket.clone().into());
        v.insert("lastRefreshOkAt".into(), self.last_refresh_ok_at.into());
        if let Some(at) = self.max_seen_at {
            v.insert("maxSeenAt".into(), at.into());
        }
        if let Some(p) = &self.provider {
            v.insert("provider".into(), p.clone().into());
        }
        if let Some(name) = &self.username {
            v.insert("username".into(), name.clone().into());
        }
        let v = Value::Object(v);
        let text = Zeroizing::new(v.to_string());
        // The token's copy inside `v` goes unwiped with it: serde_json cannot zeroize.
        drop(v);
        text
    }

    fn from_json(json: &str) -> Option<StoredAuth> {
        let v: Value = serde_json::from_str(json).ok()?;
        let ms = |key: &str| v.get(key).and_then(Value::as_f64).map(|f| f as i64);
        Some(StoredAuth {
            email: v.get("email")?.as_str()?.into(),
            session_token: Zeroizing::new(v.get("sessionToken")?.as_str()?.into()),
            ticket: v.get("ticket")?.as_str()?.into(),
            last_refresh_ok_at: ms("lastRefreshOkAt")?,
            max_seen_at: ms("maxSeenAt"),
            provider: v.get("provider").and_then(Value::as_str).map(Into::into),
            username: v.get("username").and_then(Value::as_str).map(Into::into),
        })
    }
}

/// The session at `path`, or `None`: missing, corrupt, the wrong shape, without a keystore, or
/// not sealed (a store flagged cleartext was not written by us and is never read). Sweeps a crashed
/// save's tmp first, whether or not the store is still there.
pub fn load(path: &Path, storage: &SafeStorage) -> Option<StoredAuth> {
    sweep_orphan_tmps(path);
    let content = fs::read_to_string(path).ok()?;
    StoredAuth::from_json(&open_store_file(storage, &content)?)
}

/// Writes `auth` sealed and atomically. `Ok(false)` without a keystore: nothing is written, and a
/// store already there stays (the keystore can be gone for one call only; dropping a store that
/// must not survive is the caller's call, it alone knows whether the account changed).
pub fn save(path: &Path, storage: &SafeStorage, auth: &StoredAuth) -> io::Result<bool> {
    if !storage.is_available() {
        return Ok(false);
    }
    let Ok(file) = seal_store_file(storage, &auth.to_json()) else { return Ok(false) };
    write_atomic(path, file.as_bytes())?;
    Ok(true)
}

/// Drops the stored session, and every tmp a crash left of it: an orphan is a full earlier
/// snapshot, and after a sign-out none may stay.
pub fn clear(path: &Path) {
    let _ = fs::remove_file(path);
    sweep_orphan_tmps(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> StoredAuth {
        StoredAuth {
            email: "a@b.de".into(),
            session_token: Zeroizing::new("t".into()),
            ticket: "x.y".into(),
            last_refresh_ok_at: 5,
            max_seen_at: None,
            provider: None,
            username: None,
        }
    }

    fn path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = store_path(dir.path());
        (dir, p)
    }

    #[test]
    fn round_trips_sealed() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        assert!(save(&p, &s, &auth()).unwrap());
        assert_eq!(load(&p, &s), Some(auth()));
        let on_disk = fs::read_to_string(&p).unwrap();
        assert!(on_disk.starts_with(r#"{"enc":true,"blob":""#), "{on_disk}");
        assert!(!on_disk.contains("a@b.de"), "nothing in the clear");
    }

    #[test]
    fn max_seen_at_round_trips() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        let a = StoredAuth { max_seen_at: Some(99), ..auth() };
        save(&p, &s, &a).unwrap();
        assert_eq!(load(&p, &s).unwrap().max_seen_at, Some(99));
    }

    #[test]
    fn the_sign_in_provider_round_trips() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        let a = StoredAuth { provider: Some("google".into()), ..auth() };
        save(&p, &s, &a).unwrap();
        assert_eq!(load(&p, &s).unwrap().provider.as_deref(), Some("google"));
    }

    #[test]
    fn refuses_to_persist_without_a_keystore() {
        let (_d, p) = path();
        assert!(!save(&p, &SafeStorage::unavailable(), &auth()).unwrap());
        assert!(!p.exists());
    }

    #[test]
    fn a_store_survives_a_refused_persist() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &auth()).unwrap();
        assert!(
            !save(&p, &SafeStorage::unavailable(), &StoredAuth { ticket: "new".into(), ..auth() })
                .unwrap()
        );
        assert_eq!(load(&p, &s), Some(auth()));
        // Without a keystore it reads as signed out, and comes back with it.
        assert_eq!(load(&p, &SafeStorage::unavailable()), None);
    }

    #[test]
    fn missing_corrupt_or_wrong_shape_is_none() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        assert_eq!(load(&p, &s), None);
        fs::write(&p, "{not json").unwrap();
        assert_eq!(load(&p, &s), None);
        let sealed = |json: &str| seal_store_file(&s, json).unwrap();
        fs::write(&p, sealed(r#"{"email":"a@b.de","sessionToken":"t","ticket":"x.y"}"#)).unwrap();
        assert_eq!(load(&p, &s), None);
        fs::write(
            &p,
            sealed(r#"{"email":1,"sessionToken":"t","ticket":"x.y","lastRefreshOkAt":5}"#),
        )
        .unwrap();
        assert_eq!(load(&p, &s), None);
        // Another key's store does not open.
        save(&p, &SafeStorage::with_random_key(), &auth()).unwrap();
        assert_eq!(load(&p, &s), None);
    }

    #[test]
    fn never_reads_a_cleartext_store() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        let plain = r#"{"email":"a@b.de","sessionToken":"t","ticket":"x.y","lastRefreshOkAt":5}"#;
        let file = serde_json::json!({ "enc": false, "blob": plain }).to_string();
        fs::write(&p, file).unwrap();
        assert_eq!(load(&p, &s), None);
        assert_eq!(load(&p, &SafeStorage::unavailable()), None);
    }

    #[test]
    fn clear_removes_and_is_idempotent() {
        let s = SafeStorage::with_random_key();
        let (_d, p) = path();
        save(&p, &s, &auth()).unwrap();
        clear(&p);
        assert!(!p.exists());
        clear(&p);
    }

    #[test]
    fn load_and_clear_sweep_orphans_of_this_file_only() {
        let s = SafeStorage::with_random_key();
        let (dir, p) = path();
        save(&p, &s, &auth()).unwrap();
        // This process's own pid: it has no save in flight while it loads, so the sweep takes it.
        let pid = std::process::id();
        let orphan = dir.path().join(format!("{FILE}.{pid}.7.tmp"));
        let other = dir.path().join(format!("other.json.{pid}.1.tmp"));
        let notes = dir.path().join("notes.tmp");
        for f in [&orphan, &other, &notes] {
            fs::write(f, "stale").unwrap();
        }
        assert_eq!(load(&p, &s), Some(auth()));
        assert!(!orphan.exists(), "load sweeps");
        assert!(other.exists() && notes.exists(), "not ours");

        fs::write(&orphan, "stale").unwrap();
        clear(&p);
        assert!(!orphan.exists(), "clear sweeps");

        // With the store already gone, load still sweeps.
        fs::write(&orphan, "stale").unwrap();
        assert_eq!(load(&p, &s), None);
        assert!(!orphan.exists());
    }

    #[test]
    fn debug_never_prints_the_token() {
        let a = StoredAuth { session_token: Zeroizing::new("SECRET-TOKEN".into()), ..auth() };
        assert!(!format!("{a:?}").contains("SECRET-TOKEN"));
    }
}
