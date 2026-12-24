//! The real thing on Linux: a Secret Service (GNOME Keyring) against this crate. `#[ignore]`d, and
//! refuses to run outside `scripts/keyring-test.sh`, which gives each test a throwaway D-Bus
//! session with a keyring of its own: these tests write into the session's keyring, and must never
//! reach the user's.
#![cfg(target_os = "linux")]

mod common;

use common::{APP, STORED_HUNTER2, STORED_PASSWORD, fixtures};
use futures_lite::future::block_on;
use manifold_secrets::{SafeStorage, SecretsError, open_store_file, seal_store_file};
use std::env;

/// Chromium's libsecret item, as the crate stores it.
const SCHEMA: &str = "chrome_libsecret_os_crypt_password_v2";
const LABEL: &str = "Chromium Safe Storage";

/// Panics unless the script set up the throwaway keyring.
fn throwaway_keyring() {
    assert_eq!(
        env::var("MANIFOLD_TEST_KEYRING").as_deref(),
        Ok("throwaway"),
        "run these through scripts/keyring-test.sh: they write into the session's keyring"
    );
}

/// The app's passwords in the keyring, over every collection.
fn passwords() -> Vec<String> {
    block_on(async {
        let service = oo7::dbus::Service::new().await.unwrap();
        let mut found = Vec::new();
        for collection in service.collections().await.unwrap() {
            for item in collection.search_items(&[("application", APP)]).await.unwrap() {
                let secret = item.secret().await.unwrap();
                found.push(String::from_utf8(secret.as_bytes().to_vec()).unwrap());
            }
        }
        found
    })
}

/// Stores `password` as Chromium does (and an earlier start did): in the default collection, with
/// Chromium's label and schema.
fn store(password: &str) {
    block_on(async {
        let service = oo7::dbus::Service::new().await.unwrap();
        let collection = service.default_collection().await.unwrap();
        let attributes = [("xdg:schema", SCHEMA), ("application", APP)];
        collection.create_item(LABEL, &attributes, password, false, None).await.unwrap();
    })
}

#[test]
#[ignore = "needs a throwaway keyring: scripts/keyring-test.sh"]
fn a_first_open_stores_one_password() {
    throwaway_keyring();
    let dir = tempfile::tempdir().unwrap();
    // Nothing yet: nothing to read, and asking writes nothing.
    assert!(matches!(SafeStorage::open_read_only(dir.path()), Err(SecretsError::NoKey)));
    assert!(passwords().is_empty());

    let storage = SafeStorage::open(dir.path()).unwrap();
    let stored = passwords();
    assert_eq!(stored.len(), 1);
    // Chromium's kind: 16 random bytes, base64.
    assert_eq!(stored[0].len(), 24);
    let values: Vec<String> =
        fixtures().iter().map(|p| storage.encrypt_string(p).unwrap()).collect();
    // `v11`, and the empty string as an empty value, like Chromium.
    for (plain, enc) in fixtures().iter().zip(&values) {
        assert!(if plain.is_empty() { enc.is_empty() } else { enc.starts_with("djEx") }, "{enc}");
    }

    // Every later open, and every folder, has the same key; none stores a second password.
    let other = tempfile::tempdir().unwrap();
    for again in [SafeStorage::open(other.path()), SafeStorage::open_read_only(dir.path())] {
        let again = again.unwrap();
        for (plain, enc) in fixtures().iter().zip(&values) {
            assert_eq!(*again.decrypt_string(enc).unwrap(), *plain);
        }
    }
    assert_eq!(passwords(), stored);
}

/// `open` as the process's first read, so before anything is cached (`keyring-test.sh` gives each
/// test a process of its own): it takes the password an earlier start stored rather than storing
/// one of its own, and reads what was sealed under it.
#[test]
#[ignore = "needs a throwaway keyring: scripts/keyring-test.sh"]
fn a_first_open_takes_the_stored_password() {
    throwaway_keyring();
    store(STORED_PASSWORD);
    let dir = tempfile::tempdir().unwrap();
    let storage = SafeStorage::open(dir.path()).unwrap();
    assert_eq!(passwords(), [STORED_PASSWORD]);
    assert_eq!(*storage.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    // A store file sealed now opens through a read-only open.
    let file = seal_store_file(&storage, &fixtures()[6]).unwrap();
    let reader = SafeStorage::open_read_only(dir.path()).unwrap();
    assert_eq!(*open_store_file(&reader, &file).unwrap(), fixtures()[6]);
}
