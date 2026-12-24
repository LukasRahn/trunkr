//! The real thing on KDE: KWallet against this crate. `#[ignore]`d, and refuses to run outside
//! `scripts/kwallet-test.sh`, which gives each test a throwaway D-Bus session with a wallet daemon
//! of its own (offscreen, its wallet in a temp folder): these tests write into the session's
//! wallet, and must never reach the user's. The script picks KDE 5 (kwalletd5) or KDE 6
//! (kwalletd6, which hands each call to ksecretd) and sets that desktop (`KDE_SESSION_VERSION`).
//!
//! A test named `no_wallet_…` starts without a wallet, `disabled_…` with KWallet switched off;
//! every other one with an open, empty network wallet `kdewallet`.
#![cfg(target_os = "linux")]

mod common;

use common::{STORED_HUNTER2, STORED_PASSWORD, fixtures};
use futures_lite::future::block_on;
use manifold_secrets::{SafeStorage, SecretsError, open_store_file, seal_store_file};
use std::env;
use zbus::Connection;

const FOLDER: &str = "Chromium Keys";
const KEY: &str = "Chromium Safe Storage";

/// Panics unless the script set up the throwaway wallet.
fn throwaway_wallet() {
    assert_eq!(
        env::var("MANIFOLD_TEST_KWALLET").as_deref(),
        Ok("throwaway"),
        "run these through scripts/kwallet-test.sh: they write into the session's wallet"
    );
}

/// The KDE version the script set up (`KDE_SESSION_VERSION`, as the crate reads it): `5` or `6`.
fn kde() -> &'static str {
    match env::var("KDE_SESSION_VERSION").as_deref() {
        Ok("5") => "5",
        Ok("6") => "6",
        other => {
            panic!("KDE_SESSION_VERSION is {other:?}: run these through scripts/kwallet-test.sh")
        }
    }
}

/// One call to the kwalletd Chromium talks to on this KDE, as the test (not the app) asks it.
fn kwallet<B, R>(method: &str, body: &B) -> R
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let daemon = format!("kwalletd{}", kde());
    block_on(async {
        let bus = Connection::session().await.unwrap();
        let reply = bus
            .call_method(
                Some(format!("org.kde.{daemon}").as_str()),
                format!("/modules/{daemon}").as_str(),
                Some("org.kde.KWallet"),
                method,
                body,
            )
            .await
            .unwrap_or_else(|e| panic!("{daemon} {method}: {e}"));
        reply.body().deserialize().unwrap()
    })
}

fn handle() -> i32 {
    kwallet("open", &("kdewallet", 0i64, "test"))
}

/// The password the entry holds, `None` when there is no entry.
fn stored() -> Option<String> {
    let missing: bool = kwallet("keyDoesNotExist", &("kdewallet", FOLDER, KEY));
    if missing {
        return None;
    }
    Some(kwallet("readPassword", &(handle(), FOLDER, KEY, "test")))
}

fn wallet_files() -> usize {
    let dir = env::var("XDG_DATA_HOME").unwrap() + "/kwalletd";
    std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
}

#[test]
#[ignore = "needs a throwaway wallet: scripts/kwallet-test.sh"]
fn a_first_open_stores_one_password() {
    throwaway_wallet();
    let dir = tempfile::tempdir().unwrap();
    // Nothing yet: nothing to read, and asking writes nothing.
    assert!(matches!(SafeStorage::open_read_only(dir.path()), Err(SecretsError::NoKey)));
    assert_eq!(stored(), None);

    let storage = SafeStorage::open(dir.path()).unwrap();
    let password = stored().expect("no password stored");
    // Chromium's kind: 16 random bytes, base64.
    assert_eq!(password.len(), 24, "{password}");
    let values: Vec<String> =
        fixtures().iter().map(|p| storage.encrypt_string(p).unwrap()).collect();
    for (plain, enc) in fixtures().iter().zip(&values) {
        assert!(if plain.is_empty() { enc.is_empty() } else { enc.starts_with("djEx") }, "{enc}");
    }
    let other = tempfile::tempdir().unwrap();
    for again in [SafeStorage::open(other.path()), SafeStorage::open_read_only(dir.path())] {
        let again = again.unwrap();
        for (plain, enc) in fixtures().iter().zip(&values) {
            assert_eq!(*again.decrypt_string(enc).unwrap(), *plain);
        }
    }
    assert_eq!(stored(), Some(password));
}

/// An entry that is there but holds no password is never written over: values sealed with what
/// it held would be lost.
#[test]
#[ignore = "needs a throwaway wallet: scripts/kwallet-test.sh"]
fn an_entry_of_another_kind_is_not_written_over() {
    throwaway_wallet();
    let h = handle();
    let made: bool = kwallet("createFolder", &(h, FOLDER, "test"));
    assert!(made);
    // KWallet's entry type 3 is a map, 2 a stream: anything but a password (1).
    let written: i32 =
        kwallet("writeEntry", &(h, FOLDER, KEY, b"\x00\x00\x00\x00".to_vec(), 3, "test"));
    assert_eq!(written, 0);

    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(SafeStorage::open(dir.path()), Err(SecretsError::KeyUnreadable)));
    assert!(matches!(SafeStorage::open_read_only(dir.path()), Err(SecretsError::KeyUnreadable)));
    let kind: i32 = kwallet("entryType", &(handle(), FOLDER, KEY, "test"));
    assert_eq!(kind, 3);
}

/// Without a wallet, a lookup neither prompts nor creates one: only `open` makes it.
#[test]
#[ignore = "needs a throwaway wallet: scripts/kwallet-test.sh"]
fn no_wallet_lookups_create_nothing() {
    throwaway_wallet();
    assert_eq!(wallet_files(), 0);
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(SafeStorage::open_read_only(dir.path()), Err(SecretsError::NoKey)));
    assert_eq!(wallet_files(), 0);
}

/// KWallet switched off counts as no keystore, as in Chromium: no Secret Service either. kwalletd5
/// (and on KDE 6 kwalletd6 and ksecretd) ends at the first call then, so this does not reach the
/// `isEnabled` check, which is for a daemon that answers it.
#[test]
#[ignore = "needs a throwaway wallet: scripts/kwallet-test.sh"]
fn disabled_kwallet_is_no_keystore() {
    throwaway_wallet();
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(SafeStorage::open(dir.path()), Err(SecretsError::NoKeystore)));
    assert!(matches!(SafeStorage::open_read_only(dir.path()), Err(SecretsError::NoKeystore)));
}

/// `open` as the process's first read, so before anything is cached: it takes the password an
/// earlier start stored rather than storing one of its own, and reads what was sealed under it.
#[test]
#[ignore = "needs a throwaway wallet: scripts/kwallet-test.sh"]
fn a_first_open_takes_the_stored_password() {
    throwaway_wallet();
    let h = handle();
    let made: bool = kwallet("createFolder", &(h, FOLDER, "test"));
    assert!(made);
    let written: i32 = kwallet("writePassword", &(h, FOLDER, KEY, STORED_PASSWORD, "test"));
    assert_eq!(written, 0);

    let dir = tempfile::tempdir().unwrap();
    let storage = SafeStorage::open(dir.path()).unwrap();
    assert_eq!(*storage.decrypt_string(STORED_HUNTER2).unwrap(), "hunter2");
    assert_eq!(stored().as_deref(), Some(STORED_PASSWORD));
    // A store file sealed now opens through a read-only open.
    let file = seal_store_file(&storage, &fixtures()[6]).unwrap();
    let reader = SafeStorage::open_read_only(dir.path()).unwrap();
    assert_eq!(*open_store_file(&reader, &file).unwrap(), fixtures()[6]);
}
