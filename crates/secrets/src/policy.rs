//! Electron's rules on top of [`SafeStorage`]: what may be stored, and what may be read back.

use crate::{SafeStorage, SecretsError, Zeroizing};
use serde_json::{Value, json};

/// `encryptSecret` (`ipc-handlers.ts`), used for SSH passwords and API keys: trims the secret
/// the way JavaScript's `trim()` does, refuses an empty one with `empty_error`, and refuses
/// without a keystore. The empty check comes first, as in Electron.
pub fn encrypt_secret(
    storage: &SafeStorage,
    secret: &str,
    empty_error: &'static str,
) -> Result<String, SecretsError> {
    let secret = secret.trim_matches(is_js_whitespace);
    if secret.is_empty() {
        return Err(SecretsError::Empty(empty_error));
    }
    storage.encrypt_string(secret)
}

/// `decodeStoredKey` (`claude-accounts.ts`): a stored `passwordEnc` / `apiKeyEnc` in the clear. A
/// legacy `plain:` value is refused, never honoured; the user re-enters that secret.
pub fn decode_stored_key(
    storage: &SafeStorage,
    enc: &str,
) -> Result<Zeroizing<String>, SecretsError> {
    if enc.starts_with("plain:") {
        return Err(SecretsError::LegacyPlain);
    }
    storage.decrypt_string(enc)
}

/// The file `auth-store.json` and `sync-vaults/*.json` hold: `{"enc":true,"blob":…}` around
/// `json`, as `saveAuthStore` / `saveVaultStore` write it. Refused without a keystore, so such a
/// store is simply not written.
pub fn seal_store_file(storage: &SafeStorage, json: &str) -> Result<String, SecretsError> {
    Ok(json!({ "enc": true, "blob": storage.encrypt_string(json)? }).to_string())
}

/// The JSON inside such a file, or `None`, like `loadAuthStore` / `loadVaultStore`: a store not
/// flagged `enc: true` was not written by either app and is never read, not even its blob. Stricter
/// than Electron, whose `!raw.enc` takes any truthy flag; `true` is all either app writes. The
/// checks on what is inside (fields, the vault's account binding) are the caller's.
pub fn open_store_file(storage: &SafeStorage, content: &str) -> Option<Zeroizing<String>> {
    let file: Value = serde_json::from_str(content).ok()?;
    let blob = file.get("blob")?.as_str()?;
    if file.get("enc") != Some(&Value::Bool(true)) {
        return None;
    }
    storage.decrypt_string(blob).ok()
}

/// JavaScript's `WhiteSpace` and `LineTerminator`, which `String.prototype.trim` strips. Not
/// Rust's `char::is_whitespace`: that strips U+0085 and keeps U+FEFF, the other way round.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c as u32,
        0x09..=0x0D
            | 0x20
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcm::Key;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    fn storage() -> SafeStorage {
        SafeStorage::with_key(crate::Key::Gcm(Key::generate()))
    }

    fn ch(code: u32) -> String {
        char::from_u32(code).unwrap().to_string()
    }

    #[test]
    fn encrypt_secret_trims_like_electron() {
        let s = storage();
        let enc = encrypt_secret(&s, "  pw \n", "Password is empty").unwrap();
        assert_eq!(*s.decrypt_string(&enc).unwrap(), "pw");
        let result = encrypt_secret(&s, " \t ", "Password is empty");
        assert!(matches!(result, Err(SecretsError::Empty("Password is empty"))), "{result:?}");
        assert_eq!(result.unwrap_err().to_string(), "Password is empty");
    }

    #[test]
    fn trim_is_javascripts_not_rusts() {
        let s = storage();
        // U+FEFF and U+3000 are trimmed by JS; U+0085 is not (Rust would trim it).
        let padded = format!("{}{}pw{}", ch(0xFEFF), ch(0x3000), ch(0x85));
        let enc = encrypt_secret(&s, &padded, "Password is empty").unwrap();
        assert_eq!(*s.decrypt_string(&enc).unwrap(), format!("pw{}", ch(0x85)));
        let only_bom = ch(0xFEFF);
        assert!(matches!(encrypt_secret(&s, &only_bom, "x"), Err(SecretsError::Empty("x"))));
    }

    #[test]
    fn encrypt_secret_refuses_without_keystore() {
        let none = SafeStorage::unavailable();
        let result = encrypt_secret(&none, "pw", "API key is empty");
        assert!(matches!(result, Err(SecretsError::NoKeystore)), "{result:?}");
        assert_eq!(
            result.unwrap_err().to_string(),
            "No OS keystore available, so this secret cannot be stored securely"
        );
        // Empty is checked first, as in Electron.
        let result = encrypt_secret(&none, " ", "API key is empty");
        assert!(matches!(result, Err(SecretsError::Empty("API key is empty"))), "{result:?}");
    }

    #[test]
    fn everything_refuses_without_keystore() {
        let none = SafeStorage::unavailable();
        let enc = storage().encrypt_string("x").unwrap();
        assert!(!none.is_available());
        assert!(matches!(none.encrypt_string("x"), Err(SecretsError::NoKeystore)));
        assert!(matches!(none.decrypt_string(&enc), Err(SecretsError::NoKeystore)));
        assert!(matches!(decode_stored_key(&none, &enc), Err(SecretsError::NoKeystore)));
        assert!(matches!(seal_store_file(&none, "{}"), Err(SecretsError::NoKeystore)));
        let sealed = seal_store_file(&storage(), "{}").unwrap();
        assert!(open_store_file(&none, &sealed).is_none());
    }

    #[test]
    fn decode_stored_key_rejects_plain() {
        let s = storage();
        let result = decode_stored_key(&s, "plain:hunter2");
        assert!(matches!(result, Err(SecretsError::LegacyPlain)), "{result:?}");
        assert_eq!(
            result.unwrap_err().to_string(),
            "Legacy plain-text secret is no longer supported. Please re-enter it"
        );
        let enc = s.encrypt_string("hunter2").unwrap();
        assert_eq!(*decode_stored_key(&s, &enc).unwrap(), "hunter2");
    }

    #[test]
    fn decrypt_string_rejects_junk() {
        let s = storage();
        assert!(matches!(s.decrypt_string("!!"), Err(SecretsError::Format)));
        assert!(matches!(s.decrypt_string(""), Err(SecretsError::Format)));
        let forged = STANDARD.encode([&b"v10"[..], &[0; 12 + 16]].concat());
        assert!(matches!(s.decrypt_string(&forged), Err(SecretsError::Decrypt)));
        let other = storage().encrypt_string("x").unwrap();
        assert!(matches!(s.decrypt_string(&other), Err(SecretsError::Decrypt)));
    }

    #[test]
    fn decrypt_string_rejects_non_utf8() {
        let key = Key::generate();
        let enc = STANDARD.encode(crate::gcm::seal(&key, &[0xff, 0xfe]));
        assert!(matches!(
            SafeStorage::with_key(crate::Key::Gcm(key)).decrypt_string(&enc),
            Err(SecretsError::Format)
        ));
    }

    #[test]
    fn store_file_round_trip() {
        let s = storage();
        let json = r#"{"email":"a@b.c","sessionToken":"secret-token"}"#;
        let sealed = seal_store_file(&s, json).unwrap();
        assert!(sealed.starts_with(r#"{"enc":true,"blob":""#), "{sealed}");
        assert!(!sealed.contains("secret-token"));
        assert_eq!(*open_store_file(&s, &sealed).unwrap(), json);
    }

    #[test]
    fn store_file_never_reads_cleartext() {
        let s = storage();
        let valid = s.encrypt_string(r#"{"email":"a"}"#).unwrap();
        let foreign = storage().encrypt_string(r#"{"email":"a"}"#).unwrap();
        let cases = [
            r#"{"enc":false,"blob":"{\"email\":\"a\"}"}"#.to_string(),
            format!(r#"{{"enc":false,"blob":"{valid}"}}"#),
            // Electron would take these truthy flags; native, deliberately, does not.
            format!(r#"{{"enc":"true","blob":"{valid}"}}"#),
            format!(r#"{{"enc":1,"blob":"{valid}"}}"#),
            format!(r#"{{"blob":"{valid}"}}"#),
            r#"{"enc":true}"#.to_string(),
            r#"{"enc":true,"blob":5}"#.to_string(),
            format!(r#"{{"enc":true,"blob":"{foreign}"}}"#),
            "not json".to_string(),
            "null".to_string(),
        ];
        for case in cases {
            assert!(open_store_file(&s, &case).is_none(), "{case}");
        }
        assert!(open_store_file(&s, &format!(r#"{{"enc":true,"blob":"{valid}"}}"#)).is_some());
    }

    #[test]
    fn debug_never_shows_the_key() {
        let key = Key::generate();
        let (hex, b64): (String, String) = (
            key.as_bytes().iter().map(|b| format!("{b:02x}")).collect(),
            STANDARD.encode(key.as_bytes()),
        );
        let shown = format!(
            "{:?} {:?}",
            SafeStorage::with_key(crate::Key::Gcm(key)),
            SafeStorage::unavailable()
        );
        assert_eq!(shown, "SafeStorage { available: true } SafeStorage { available: false }");
        assert!(!shown.contains(&hex) && !shown.contains(&b64));
    }

    #[cfg(windows)]
    #[test]
    fn open_round_trips_through_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let enc = SafeStorage::open(dir.path()).unwrap().encrypt_string("hunter2").unwrap();
        let reader = SafeStorage::open_read_only(dir.path()).unwrap();
        assert_eq!(*reader.decrypt_string(&enc).unwrap(), "hunter2");
        let empty = tempfile::tempdir().unwrap();
        assert!(matches!(SafeStorage::open_read_only(empty.path()), Err(SecretsError::NoKey)));
        assert_eq!(std::fs::read_dir(empty.path()).unwrap().count(), 0);
    }
}
