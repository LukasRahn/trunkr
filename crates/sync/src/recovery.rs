//! The recovery key and the passphrase rule (Electron's `generateRecoveryKey` /
//! `normalizeRecoveryKey` in `src/main/vault-store.ts` and `vaultPassphraseError` in
//! `src/shared/vault-crypto.ts` at 1d9af70f).

use aes_gcm::aead::OsRng;
use aes_gcm::aead::rand_core::RngCore;
use zeroize::Zeroizing;

/// Crockford base32: digits and capitals without I, L, O, U (confusable with 1, 1, 0, V).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 20 symbols of 5 bits: 100 bits.
const CHARS: usize = 20;
const GROUP: usize = 5;

/// A new recovery key, `XXXXX-XXXXX-XXXXX-XXXXX`. Shown to the user once; never stored. It opens
/// the vault like the passphrase, so it is wiped on drop.
pub fn generate_recovery_key() -> Zeroizing<String> {
    let mut bytes = Zeroizing::new([0; 13]);
    OsRng.fill_bytes(bytes.as_mut());
    recovery_key_from(&bytes)
}

/// The first 100 bits of `bytes`, 5 at a time from the top.
fn recovery_key_from(bytes: &[u8; 13]) -> Zeroizing<String> {
    let (mut bits, mut value) = (0, 0u32);
    // Sized up front here and below: a string that grows leaves its old buffer unwiped.
    let mut out = Zeroizing::new(String::with_capacity(CHARS));
    for &byte in bytes {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= GROUP && out.len() < CHARS {
            out.push(ALPHABET[((value >> (bits - GROUP)) & 0x1f) as usize].into());
            bits -= GROUP;
            value &= (1 << bits) - 1;
        }
    }
    group(&out)
}

/// `XXXXX-XXXXX-...`: the one grouping both functions use, or a re-typed key would derive another
/// scrypt key.
fn group(chars: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(chars.len() + chars.len() / GROUP));
    for (i, c) in chars.chars().enumerate() {
        if i > 0 && i % GROUP == 0 {
            out.push('-');
        }
        out.push(c);
    }
    out
}

/// A typed or pasted recovery key back in the exact form it was generated in: the unlock is
/// scrypt over that literal string, so a lowercase letter, a dropped dash or an `O` for `0` would
/// read as the wrong key (#774). Anything else passes through: a wrong key stays wrong.
pub fn normalize_recovery_key(input: &str) -> Zeroizing<String> {
    let mut compact = Zeroizing::new(String::with_capacity(input.len()));
    compact.extend(input.chars().filter(char::is_ascii_alphanumeric).map(intended));
    group(&compact)
}

/// The symbol a typed letter stands for: I and L read as 1, O as 0, which is why the alphabet
/// leaves them out.
fn intended(c: char) -> char {
    match c.to_ascii_uppercase() {
        'I' | 'L' => '1',
        'O' => '0',
        c => c,
    }
}

/// The shortest passphrase a NEW vault takes: never below the account password's minimum.
pub const PASSPHRASE_MIN: usize = 10;

/// Passphrases a dictionary attack tries first, matched as the whole passphrase, lowercased.
const TRIVIAL: [&str; 25] = [
    "password",
    "password1",
    "password12",
    "password123",
    "password1234",
    "1234567890",
    "12345678901",
    "123456789012",
    "qwertyuiop",
    "qwerty123456",
    "letmein123",
    "iloveyou123",
    "administrator",
    "passw0rd123",
    "welcome123",
    "abcdefghij",
    "aaaaaaaaaa",
    "0000000000",
    "manifoldapp",
    "manifold123",
    "passphrase",
    "passphrase1",
    "secretsecret",
    "changeme123",
    "trustno1234",
];

/// Why a passphrase cannot make a new vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassphraseError {
    TooShort,
    TooCommon,
}

/// Checked only where a vault is made, never on unlock: a vault made under an older, shorter
/// minimum has to keep opening. Length in UTF-16 units, as JavaScript counts.
pub fn passphrase_error(passphrase: &str) -> Option<PassphraseError> {
    if passphrase.encode_utf16().count() < PASSPHRASE_MIN {
        return Some(PassphraseError::TooShort);
    }
    TRIVIAL.contains(&passphrase.to_lowercase().as_str()).then_some(PassphraseError::TooCommon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(bytes: &[u8; 13]) -> String {
        recovery_key_from(bytes).to_string()
    }

    fn n(input: &str) -> String {
        normalize_recovery_key(input).to_string()
    }

    #[test]
    fn a_key_is_the_first_100_bits_in_crockford_base32() {
        assert_eq!(key(&[0; 13]), "00000-00000-00000-00000");
        assert_eq!(key(&[0xff; 13]), "ZZZZZ-ZZZZZ-ZZZZZ-ZZZZZ");
        // 0x08 0x86 0x42 0x98 0xe8 = 00001 00010 00011 00100 00101 00110 00111 01000: 1..8.
        let mut bytes = [0; 13];
        bytes[..5].copy_from_slice(&[0x08, 0x86, 0x42, 0x98, 0xe8]);
        assert_eq!(key(&bytes), "12345-67800-00000-00000");
        // The last 4 bits are never used.
        let mut tail = [0; 13];
        tail[12] = 0x0f;
        assert_eq!(key(&tail), "00000-00000-00000-00000");
        tail[12] = 0x10;
        assert_eq!(key(&tail), "00000-00000-00000-00001");
    }

    #[test]
    fn keys_come_out_as_in_electron() {
        let fixture = include_str!("../tests/fixtures/vault-electron.json");
        let f: serde_json::Value = serde_json::from_str(fixture).unwrap();
        for v in f["recovery"].as_array().unwrap() {
            let bytes: Vec<u8> =
                v["bytes"].as_array().unwrap().iter().map(|b| b.as_u64().unwrap() as u8).collect();
            assert_eq!(key(&bytes.try_into().unwrap()), v["key"]);
        }
        for v in f["normalize"].as_array().unwrap() {
            assert_eq!(n(v["input"].as_str().unwrap()), v["key"], "{v}");
        }
    }

    #[test]
    fn a_generated_key_has_the_shape_and_normalizes_to_itself() {
        let a = generate_recovery_key();
        assert_eq!(a.len(), 23);
        for (i, c) in a.bytes().enumerate() {
            assert!(if i % 6 == 5 { c == b'-' } else { ALPHABET.contains(&c) }, "{}", a.as_str());
        }
        assert_eq!(n(&a), *a);
        assert_ne!(generate_recovery_key(), a);
    }

    #[test]
    fn transcription_slips_come_back_to_the_key() {
        let canonical = "0123A-BCDEF-GHJKM-NPQRS";
        assert_eq!(n(&canonical.to_lowercase()), canonical);
        assert_eq!(n(&canonical.replace('-', "")), canonical);
        assert_eq!(n("0123A BCDEF\tGHJKM\nNPQRS"), canonical);
        assert_eq!(n(&format!("  {canonical}  ")), canonical);
        assert_eq!(n("01234-56789-01234-5678O"), "01234-56789-01234-56780");
        assert_eq!(n("01234-56789-01234-5678I"), "01234-56789-01234-56781");
        assert_eq!(n("01234-56789-01234-5678l"), "01234-56789-01234-56781");
        assert_eq!(n("0123A\u{a0}BCDEF\u{200b}GHJKM-NPQRS"), canonical);
        let once = n("abcde fghjk-mnpqr stvwx");
        assert_eq!(n(&once), once);
    }

    #[test]
    fn a_wrong_key_stays_wrong() {
        assert_eq!(n("nope"), "N0PE");
        assert_eq!(n(""), "");
        assert_eq!(n("UUUUU"), "UUUUU");
        assert_eq!(n("ABCDEFGHJKMN"), "ABCDE-FGHJK-MN");
        // Only ASCII letters and digits count, as in `[^0-9A-Za-z]`.
        assert_eq!(n("0123\u{e9}A\u{660}"), "0123A");
    }

    #[test]
    fn a_new_passphrase_needs_ten_characters_and_no_trivial_one() {
        let (short, common) = (Some(PassphraseError::TooShort), Some(PassphraseError::TooCommon));
        assert_eq!(passphrase_error(&"x".repeat(9)), short);
        assert_eq!(passphrase_error(&"x".repeat(10)), None);
        // UTF-16 units: an emoji counts twice, an umlaut once.
        assert_eq!(passphrase_error("\u{1f600}\u{1f600}\u{1f600}\u{1f600}xx"), None);
        assert_eq!(passphrase_error("\u{e4}\u{e4}\u{e4}\u{e4}\u{e4}xxxx"), short);
        assert_eq!(passphrase_error("password123"), common);
        assert_eq!(passphrase_error("PassWord123"), common);
        assert_eq!(passphrase_error("Manifold123"), common);
        assert_eq!(passphrase_error("correct-horse-password-42"), None);
        assert_eq!(passphrase_error("my-manifold-vault-key"), None);
        // Too short wins when both apply.
        assert_eq!(passphrase_error("password"), short);
    }
}
