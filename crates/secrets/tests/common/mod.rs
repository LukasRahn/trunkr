//! What `real_keyring.rs` and `real_kwallet.rs` share: the keystore entry's app name, the values
//! sealed in both directions, and a password with a value Chromium sealed under it.
#![allow(dead_code)] // each test file uses part of it

/// The app name the keystore entry carries, and an older install's.
pub const APP: &str = trunkr_core::names::KEYSTORE_APP;
pub const OLD_APP: &str = trunkr_core::names::OLD_KEYSTORE_APP;

/// A password as Chromium stores one, and `encryptString("hunter2")` under it on Linux: Electron
/// 43's on GNOME Keyring (`cbc.rs` holds the same pair). What an earlier start left in the
/// keystore.
pub const STORED_PASSWORD: &str = "B2hiCAbqxtEpg2IpM+pfag==";
pub const STORED_HUNTER2: &str = "djExhMXOAXPsi4oNSrcQOrYx9Q==";

pub fn fixtures() -> Vec<String> {
    vec![
        "hunter2".into(),
        "  padded  ".into(),
        "Pässwört € 😀 中文".into(),
        String::new(),
        "x".repeat(10_000),
        String::from_utf8(vec![b'a', 0, b'b']).unwrap(),
        r#"{"email":"a@b.c","sessionToken":"t","ticket":"k","lastRefreshOkAt":1}"#.into(),
    ]
}
