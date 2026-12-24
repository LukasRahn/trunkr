//! The real thing on Linux: a Secret Service (GNOME Keyring) against this crate. `#[ignore]`d, and
//! refuses to run outside `scripts/keyring-test.sh`, which gives each test a throwaway D-Bus
//! session with a keyring of its own: these tests write into the session's keyring, and must never
//! reach the user's.
#![cfg(target_os = "linux")]

mod common;

use common::{APP, OLD_APP, STORED_HUNTER2, STORED_PASSWORD, fixtures};
use futures_lite::future::block_on;
use std::env;
use trunkr_secrets::{SafeStorage, SecretsError, open_store_file, seal_store_file};

/// Chromium's libsecret item, as the crate stores it but for the label.
const SCHEMA: &str = "chrome_libsecret_os_crypt_password_v2";
const LABEL: &str = "Chromium Safe Storage";

/// Panics unless the script set up the throwaway keyring.
fn throwaway_keyring() {
    assert_eq!(
        env::var("TRUNKR_TEST_KEYRING").as_deref(),
        Ok("throwaway"),
        "run these through scripts/keyring-test.sh: they write into the session's keyring"
    );
}

/// The app's passwords in the keyring, over every collection.
fn passwords() -> Vec<String> {
    items(APP).into_iter().map(|(_, password)| password).collect()
}

/// `app`'s items in the keyring, over every collection: label and password.
fn items(app: &str) -> Vec<(String, String)> {
    block_on(async {
        let service = oo7::dbus::Service::new().await.unwrap();
        let mut found = Vec::new();
        for collection in service.collections().await.unwrap() {
            for item in collection.search_items(&[("application", app)]).await.unwrap() {
                let secret = item.secret().await.unwrap();
                let password = String::from_utf8(secret.as_bytes().to_vec()).unwrap();
                found.push((item.label().await.unwrap(), password));
            }
        }
        found
    })
}

/// Stores `password` for `app` as Chromium does (and an earlier start did): in the default
/// collection, with Chromium's label and schema.
fn store(app: &str, password: &str) {
    block_on(async {
        let service = oo7::dbus::Service::new().await.unwrap();
        let collection = service.default_collection().await.unwrap();
        let attributes = [("xdg:schema", SCHEMA), ("application", app)];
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
    store(APP, STORED_PASSWORD);
    let dir = tempfile::tempdir().unwrap();
    let storage = SafeStorage::open(dir.path()).unwrap();
    assert_eq!(passwords(), [STORED_PASSWORD]);
    assert_eq!(*storage.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    // A store file sealed now opens through a read-only open.
    let file = seal_store_file(&storage, &fixtures()[6]).unwrap();
    let reader = SafeStorage::open_read_only(dir.path()).unwrap();
    assert_eq!(*open_store_file(&reader, &file).unwrap(), fixtures()[6]);
}

/// An older install's item: its password goes on under today's name too, what it sealed opens, and
/// the old item stays as it was.
#[test]
#[ignore = "needs a throwaway keyring: scripts/keyring-test.sh"]
fn an_older_installs_password_is_copied_to_the_new_name() {
    throwaway_keyring();
    store(OLD_APP, STORED_PASSWORD);
    let dir = tempfile::tempdir().unwrap();
    // A read alone uses it and stores nothing.
    let reader = SafeStorage::open_read_only(dir.path()).unwrap();
    assert_eq!(*reader.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    assert!(passwords().is_empty());
    let storage = SafeStorage::open(dir.path()).unwrap();
    assert_eq!(*storage.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    let label = trunkr_core::names::KEYRING_LABEL;
    assert_eq!(items(APP), [(label.to_owned(), STORED_PASSWORD.to_owned())]);
    assert_eq!(items(OLD_APP), [(LABEL.to_owned(), STORED_PASSWORD.to_owned())]);
    // Another data folder, asked anew: the same key, and no second copy.
    let other = tempfile::tempdir().unwrap();
    let again = SafeStorage::open(other.path()).unwrap();
    assert_eq!(*again.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    assert_eq!(items(APP).len(), 1);
}

/// Both names are there with different passwords: neither is written over, and the folder's
/// secrets are under the old one unless its check says otherwise.
#[test]
#[ignore = "needs a throwaway keyring: scripts/keyring-test.sh"]
fn another_password_under_the_new_name_leaves_the_old_one_in_use() {
    throwaway_keyring();
    let other = "AAAAAAAAAAAAAAAAAAAAAA==";
    store(OLD_APP, STORED_PASSWORD);
    store(APP, other);
    let dir = tempfile::tempdir().unwrap();
    let storage = SafeStorage::open(dir.path()).unwrap();
    assert_eq!(*storage.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    assert_eq!(passwords(), [other]);
    assert_eq!(items(OLD_APP), [(LABEL.to_owned(), STORED_PASSWORD.to_owned())]);
}
