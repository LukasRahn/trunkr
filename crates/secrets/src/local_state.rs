//! The data folder's `Local State`, Chromium's preferences file. Of it only `os_crypt` matters
//! here: `encrypted_key` = base64 of `DPAPI` + the DPAPI-wrapped AES key, and `audit_enabled`.
//!
//! Unlike Chromium, a key that cannot be unwrapped is never replaced by a fresh one: that would
//! make every secret stored under the old key unreadable for good. Such a folder stays without
//! secrets until the user resolves it.

use crate::atomic::{tmp_writer_pid, write_atomic};
use crate::gcm::Key;
use crate::{SecretsError, dpapi};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const FILE_NAME: &str = "Local State";
const DPAPI_PREFIX: &[u8] = b"DPAPI";

/// The key in `dir`'s `Local State`. `Ok(None)` when there is no file or it holds no key; never
/// writes anything.
pub(crate) fn read_key(dir: &Path) -> Result<Option<Key>, SecretsError> {
    let Some(state) = load(dir)? else { return Ok(None) };
    wrapped_key(&state)?.map(unwrap_key).transpose()
}

/// The key in `dir`'s `Local State`, created there first if it holds none. Never writes over a
/// key, readable or not.
pub(crate) fn read_or_create_key(dir: &Path) -> Result<Key, SecretsError> {
    if let Some(key) = read_key(dir)? {
        return Ok(key);
    }
    let wrapped = wrap_key(&Key::generate())?;
    // `audit_enabled` as Chromium writes it (Chromium re-wraps a key without it at its next start).
    install(dir, &wrapped, Some(Value::Bool(true)))
}

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

/// The file's JSON object; `None` when there is no file. Anything but an object is unreadable.
fn load(dir: &Path) -> Result<Option<Map<String, Value>>, SecretsError> {
    let bytes = match fs::read(path(dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(state)) => Ok(Some(state)),
        _ => Err(SecretsError::KeyUnreadable),
    }
}

/// `os_crypt.encrypted_key`, if the file has one. Present but not a string counts as unreadable,
/// so that nothing is ever written over it.
fn wrapped_key(state: &Map<String, Value>) -> Result<Option<&str>, SecretsError> {
    match state.get("os_crypt") {
        None => Ok(None),
        Some(Value::Object(os_crypt)) => match os_crypt.get("encrypted_key") {
            None => Ok(None),
            Some(Value::String(wrapped)) => Ok(Some(wrapped)),
            Some(_) => Err(SecretsError::KeyUnreadable),
        },
        Some(_) => Err(SecretsError::KeyUnreadable),
    }
}

fn unwrap_key(wrapped: &str) -> Result<Key, SecretsError> {
    let raw = STANDARD.decode(wrapped).map_err(|_| SecretsError::KeyUnreadable)?;
    let blob = raw.strip_prefix(DPAPI_PREFIX).ok_or(SecretsError::KeyUnreadable)?;
    let bytes = dpapi::unprotect(blob).map_err(|_| SecretsError::KeyUnreadable)?;
    Key::from_bytes(&bytes).ok_or(SecretsError::KeyUnreadable)
}

fn wrap_key(key: &Key) -> Result<String, SecretsError> {
    let blob = dpapi::protect(key.as_bytes())?;
    Ok(STANDARD.encode([DPAPI_PREFIX, &blob].concat()))
}

/// Writes `wrapped` (and `audit_enabled`, if given) into `dir`'s `Local State` unless it already
/// holds a key, keeping every other field, and returns the key the file holds afterwards.
///
/// All of it runs under an exclusive lock on [`LOCK_NAME`]: of several instances creating a key
/// at once, exactly one writes, and the others find its key when their turn comes. Without the
/// lock, each would rename its own file over the other's and keep a key that is no longer on
/// disk. Reading needs no lock: the file is only ever replaced whole.
fn install(dir: &Path, wrapped: &str, audit: Option<Value>) -> Result<Key, SecretsError> {
    let _lock = lock(dir)?;
    sweep_orphan_tmps(dir);
    let mut state = load(dir)?.unwrap_or_default();
    if wrapped_key(&state)?.is_none() {
        let os_crypt = state.entry("os_crypt").or_insert_with(|| Value::Object(Map::new()));
        // `wrapped_key` accepted it, so it is an object.
        let Value::Object(os_crypt) = os_crypt else { return Err(SecretsError::KeyUnreadable) };
        if let Some(audit) = audit {
            os_crypt.insert("audit_enabled".into(), audit);
        }
        os_crypt.insert("encrypted_key".into(), Value::String(wrapped.into()));
        let text = serde_json::to_string(&state).expect("a JSON map always serializes");
        write_atomic(&path(dir), text.as_bytes())?;
    }
    // Read back, so that a write which does not read back is an error, not a key nobody finds.
    read_key(dir)?.ok_or(SecretsError::NoKey)
}

/// The lock file next to `Local State`. It stays (empty) after use: a lock file that is deleted
/// and created anew no longer excludes the instance holding the old one.
pub(crate) const LOCK_NAME: &str = "Local State.lock";

/// Blocks until this handle holds the folder's lock, without a timeout (the work under it is a
/// few file operations and DPAPI calls). Released when it drops, and by Windows if the process
/// dies. Opened without `FILE_SHARE_DELETE`, so nobody can delete the file while it is open.
fn lock(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(dir.join(LOCK_NAME))?;
    file.lock()?;
    Ok(file)
}

/// Deletes every `Local State.<pid>.<random>.tmp`. Only called under the lock, and every writer
/// holds the lock until its tmp is renamed or removed, so any such file left is a crashed
/// writer's. Best effort; names of other shapes are not ours and stay.
fn sweep_orphan_tmps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_str().and_then(|n| tmp_writer_pid(n, FILE_NAME)).is_some() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::time::SystemTime;

    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, SystemTime)> {
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let meta = e.metadata().unwrap();
                let bytes = if meta.is_file() { fs::read(e.path()).unwrap() } else { Vec::new() };
                (e.file_name().into_string().unwrap(), bytes, meta.modified().unwrap())
            })
            .collect();
        files.sort();
        files
    }

    fn file_names(dir: &Path) -> Vec<String> {
        snapshot(dir).into_iter().map(|(name, _, _)| name).collect()
    }

    /// No tmp stayed, and the lock file holds nothing.
    fn assert_only_state_and_lock(dir: &Path) {
        assert_eq!(file_names(dir), [FILE_NAME, LOCK_NAME]);
        assert_eq!(fs::metadata(dir.join(LOCK_NAME)).unwrap().len(), 0);
    }

    fn state_json(dir: &Path) -> Value {
        serde_json::from_slice(&fs::read(path(dir)).unwrap()).unwrap()
    }

    fn wrapped_with(prefix: &[u8], data: &[u8]) -> String {
        STANDARD.encode([prefix, &dpapi::protect(data).unwrap()].concat())
    }

    #[test]
    fn a_held_lock_file_cannot_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let held = lock(dir.path()).unwrap();
        assert!(fs::remove_file(dir.path().join(LOCK_NAME)).is_err());
        drop(held);
        assert!(fs::remove_file(dir.path().join(LOCK_NAME)).is_ok());
    }

    #[test]
    fn create_then_read_returns_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let created = read_or_create_key(dir.path()).unwrap();
        assert_eq!(read_key(dir.path()).unwrap(), Some(created.clone()));
        assert_eq!(read_or_create_key(dir.path()).unwrap(), created);
    }

    #[test]
    fn local_state_holds_only_the_wrapped_key() {
        let dir = tempfile::tempdir().unwrap();
        let key = read_or_create_key(dir.path()).unwrap();
        let bytes = fs::read(path(dir.path())).unwrap();
        let state = state_json(dir.path());
        assert_eq!(state["os_crypt"]["audit_enabled"], Value::Bool(true));
        let wrapped =
            STANDARD.decode(state["os_crypt"]["encrypted_key"].as_str().unwrap()).unwrap();
        assert!(wrapped.starts_with(b"DPAPI"));
        assert!(!bytes.windows(32).any(|w| w == key.as_bytes()));
        let encoded = STANDARD.encode(key.as_bytes());
        assert!(!String::from_utf8_lossy(&bytes).contains(&encoded));
        assert_only_state_and_lock(dir.path());
    }

    #[test]
    fn existing_fields_survive_key_creation() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(path(dir.path()), r#"{"browser":{"x":1},"os_crypt":{"other":2}}"#).unwrap();
        let key = read_or_create_key(dir.path()).unwrap();
        let state = state_json(dir.path());
        assert_eq!(state["browser"]["x"], 1);
        assert_eq!(state["os_crypt"]["other"], 2);
        assert_eq!(state["os_crypt"]["audit_enabled"], true);
        assert_eq!(read_key(dir.path()).unwrap(), Some(key));
        assert_only_state_and_lock(dir.path());
    }

    #[test]
    fn unreadable_local_state_is_refused_and_left_untouched() {
        let key_blob = |prefix: &[u8], data: &[u8]| {
            format!(r#"{{"os_crypt":{{"encrypted_key":"{}"}}}}"#, wrapped_with(prefix, data))
        };
        let junk = STANDARD.encode([&b"DPAPI"[..], &[7; 40]].concat());
        let cases = [
            "not json".to_string(),
            "[]".to_string(),
            r#"{"os_crypt":5}"#.to_string(),
            r#"{"os_crypt":{"encrypted_key":5}}"#.to_string(),
            r#"{"os_crypt":{"encrypted_key":""}}"#.to_string(),
            r#"{"os_crypt":{"encrypted_key":"%%%"}}"#.to_string(),
            format!(r#"{{"os_crypt":{{"encrypted_key":"{junk}"}}}}"#),
            key_blob(b"XXXXX", &[1; 32]),
            key_blob(b"DPAPI", &[1; 16]),
        ];
        for case in cases {
            let dir = tempfile::tempdir().unwrap();
            fs::write(path(dir.path()), &case).unwrap();
            let before = snapshot(dir.path());
            let result = read_or_create_key(dir.path());
            assert!(matches!(result, Err(SecretsError::KeyUnreadable)), "{case}: {result:?}");
            assert!(matches!(read_key(dir.path()), Err(SecretsError::KeyUnreadable)), "{case}");
            assert_eq!(snapshot(dir.path()), before, "{case}");
        }
    }

    #[test]
    fn read_only_open_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_key(dir.path()).unwrap().is_none());
        assert!(file_names(dir.path()).is_empty());

        fs::write(path(dir.path()), r#"{"browser":{}}"#).unwrap();
        let before = snapshot(dir.path());
        assert!(read_key(dir.path()).unwrap().is_none());
        assert_eq!(snapshot(dir.path()), before);

        read_or_create_key(dir.path()).unwrap();
        let before = snapshot(dir.path());
        assert!(read_key(dir.path()).unwrap().is_some());
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn concurrent_opens_agree_on_one_key() {
        const THREADS: usize = 8;
        for round in 0..20 {
            let dir = Arc::new(tempfile::tempdir().unwrap());
            let barrier = Arc::new(Barrier::new(THREADS));
            let keys: Vec<Key> = (0..THREADS)
                .map(|_| {
                    let (dir, barrier) = (dir.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        read_or_create_key(dir.path()).unwrap()
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|t| t.join().unwrap())
                .collect();
            let on_disk = read_key(dir.path()).unwrap().unwrap();
            assert!(keys.iter().all(|k| *k == on_disk), "round {round}");
            assert_only_state_and_lock(dir.path());
        }
    }

    /// Runs `f(i)` on `threads` threads released at once; the results in thread order.
    fn race<T: Send + 'static>(
        threads: usize,
        f: impl Fn(usize) -> T + Send + Sync + 'static,
    ) -> Vec<T> {
        let (f, barrier) = (Arc::new(f), Arc::new(Barrier::new(threads)));
        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let (f, barrier) = (f.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    f(i)
                })
            })
            .collect();
        handles.into_iter().map(|t| t.join().unwrap()).collect()
    }

    #[test]
    fn concurrent_opens_on_a_keyless_local_state_agree() {
        for round in 0..20 {
            let dir = Arc::new(tempfile::tempdir().unwrap());
            fs::write(path(dir.path()), r#"{"browser":{"x":1}}"#).unwrap();
            let d = dir.clone();
            let keys = race(8, move |_| read_or_create_key(d.path()).unwrap());
            let on_disk = read_key(dir.path()).unwrap().unwrap();
            assert!(keys.iter().all(|k| *k == on_disk), "round {round}");
            assert_eq!(state_json(dir.path())["browser"]["x"], 1, "round {round}");
        }
    }

    #[test]
    fn a_briefly_held_local_state_is_still_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(path(dir.path()), r#"{"browser":{}}"#).unwrap();
        // Like a virus scanner: open without FILE_SHARE_DELETE, so a rename over it fails until
        // the handle closes.
        let held = File::options().read(true).share_mode(1).open(path(dir.path())).unwrap();
        let release = std::thread::spawn(move || {
            // Well past the first rename (a few ms in), well inside the retries' 100 ms.
            std::thread::sleep(std::time::Duration::from_millis(20));
            drop(held);
        });
        let key = read_or_create_key(dir.path()).unwrap();
        release.join().unwrap();
        assert_eq!(read_key(dir.path()).unwrap(), Some(key));
    }

    #[test]
    fn stale_tmps_neither_block_nor_stay() {
        let dir = tempfile::tempdir().unwrap();
        // Orphans a crashed writer left: one of a dead pid, one of this process's.
        let own = format!("{FILE_NAME}.{}.1.tmp", std::process::id());
        let orphans = [format!("{FILE_NAME}.4000000.1.tmp"), own];
        // Not ours: never touched.
        let foreign = [format!("{FILE_NAME}~RF1a2b.TMP"), format!("{FILE_NAME}.x.1.tmp")];
        for name in orphans.iter().chain(&foreign) {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        read_or_create_key(dir.path()).unwrap();
        let names = file_names(dir.path());
        for orphan in &orphans {
            assert!(!names.contains(orphan), "{orphan} stayed");
        }
        for name in &foreign {
            assert!(names.contains(name), "{name} was removed");
        }
        assert!(read_key(dir.path()).unwrap().is_some());
    }

    #[test]
    fn a_machine_scope_key_is_refused_and_left_untouched() {
        // Every user of this machine could unwrap it (#511).
        use windows_sys::Win32::Security::Cryptography::{
            CRYPTPROTECT_AUDIT, CRYPTPROTECT_LOCAL_MACHINE,
        };
        let dir = tempfile::tempdir().unwrap();
        let flags = CRYPTPROTECT_AUDIT | CRYPTPROTECT_LOCAL_MACHINE;
        let blob = dpapi::protect_as(Key::generate().as_bytes(), flags).unwrap();
        let wrapped = STANDARD.encode([DPAPI_PREFIX, &blob].concat());
        let state = format!(r#"{{"os_crypt":{{"encrypted_key":"{wrapped}"}}}}"#);
        fs::write(path(dir.path()), state).unwrap();
        let before = snapshot(dir.path());
        assert!(matches!(read_key(dir.path()), Err(SecretsError::KeyUnreadable)));
        let result = read_or_create_key(dir.path());
        assert!(matches!(result, Err(SecretsError::KeyUnreadable)), "{result:?}");
        assert_eq!(snapshot(dir.path()), before);
    }
}
