//! One stored value: `v10` + 12-byte nonce + AES-256-GCM ciphertext + 16-byte tag, the layout of
//! Chromium's os_crypt on Windows (`os_crypt_win.cc`), which Electron's `safeStorage` uses.

use crate::SecretsError;
use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Nonce};
use zeroize::Zeroizing;

pub(crate) const PREFIX: &[u8] = b"v10";
pub(crate) const NONCE_LEN: usize = 12;
pub(crate) const TAG_LEN: usize = 16;
pub(crate) const KEY_LEN: usize = 32;

/// The AES-256 key. Wiped on drop, as is each cipher's key schedule (`aes/zeroize`); moved-from
/// copies on the stack are beyond reach. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key(Zeroizing<[u8; KEY_LEN]>);

// Off Windows only the tests make one (the OS keystore's key is `cbc`'s).
#[cfg_attr(not(windows), allow(dead_code))]
impl Key {
    pub(crate) fn generate() -> Key {
        let mut bytes = Zeroizing::new([0; KEY_LEN]);
        OsRng.fill_bytes(bytes.as_mut());
        Key(bytes)
    }

    /// `None` unless `bytes` is exactly [`KEY_LEN`] long.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Key> {
        let array: [u8; KEY_LEN] = bytes.try_into().ok()?;
        Some(Key(Zeroizing::new(array)))
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(self.0.as_ref().into())
    }

    pub(crate) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Encrypts `plain` under a fresh random nonce.
pub(crate) fn seal(key: &Key, plain: &[u8]) -> Vec<u8> {
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    // `aes-gcm` returns ciphertext + tag, the order Chromium stores them in. It only fails for
    // inputs of 64 GiB and more.
    let sealed = key.cipher().encrypt(&nonce, plain).expect("secret too large for AES-GCM");
    [PREFIX, nonce.as_slice(), &sealed].concat()
}

/// Decrypts what [`seal`] (or Electron) produced: `Format` for a value that is not shaped like
/// one, `Decrypt` when the tag does not verify.
pub(crate) fn open(key: &Key, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
    let rest = data.strip_prefix(PREFIX).ok_or(SecretsError::Format)?;
    if rest.len() < NONCE_LEN + TAG_LEN {
        return Err(SecretsError::Format);
    }
    let (nonce, sealed) = rest.split_at(NONCE_LEN);
    key.cipher()
        .decrypt(Nonce::from_slice(nonce), sealed)
        .map(Zeroizing::new)
        .map_err(|_| SecretsError::Decrypt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key::generate()
    }

    #[test]
    fn seal_layout_is_v10_nonce_ciphertext_tag() {
        let sealed = seal(&key(), b"hunter2");
        assert!(sealed.starts_with(b"v10"));
        assert_eq!(sealed.len(), PREFIX.len() + NONCE_LEN + 7 + TAG_LEN);
    }

    #[test]
    fn seal_uses_a_fresh_nonce() {
        let k = key();
        let (a, b) = (seal(&k, b"same"), seal(&k, b"same"));
        assert_ne!(a[3..15], b[3..15]);
        assert_ne!(a, b);
    }

    #[test]
    fn round_trip() {
        let k = key();
        let long = vec![b'x'; 10_000];
        for plain in [&b""[..], "Pässwört € 😀".as_bytes(), &long] {
            assert_eq!(&open(&k, &seal(&k, plain)).unwrap()[..], plain);
        }
    }

    #[test]
    fn generated_keys_differ() {
        assert_ne!(key(), key());
    }

    #[test]
    fn from_bytes_wants_exactly_32() {
        assert!(Key::from_bytes(&[7; 32]).is_some());
        assert!(Key::from_bytes(&[7; 31]).is_none());
        assert!(Key::from_bytes(&[7; 33]).is_none());
        assert_eq!(Key::from_bytes(&[7; 32]).unwrap().as_bytes(), &[7; 32]);
    }

    #[test]
    fn wrong_key_is_decrypt_error() {
        let sealed = seal(&key(), b"hunter2");
        assert!(matches!(open(&key(), &sealed), Err(SecretsError::Decrypt)));
    }

    #[test]
    fn flipped_byte_is_decrypt_error() {
        let k = key();
        let sealed = seal(&k, b"hunter2");
        // One byte each of the nonce, the ciphertext and the tag.
        for at in [3, 15, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[at] ^= 1;
            assert!(matches!(open(&k, &bad), Err(SecretsError::Decrypt)), "byte {at}");
        }
    }

    #[test]
    fn short_or_unprefixed_is_format_error() {
        let k = key();
        let mut too_short = b"v10".to_vec();
        too_short.extend([0; NONCE_LEN + TAG_LEN - 1]);
        let mut v11 = b"v11".to_vec();
        v11.extend([0; 40]);
        for data in [&b""[..], &too_short, &v11] {
            assert!(matches!(open(&k, data), Err(SecretsError::Format)), "{data:?}");
        }
    }

    /// A value Electron 43's `safeStorage.encryptString` wrote, with the key of the THROWAWAY
    /// profile it came from (that key protects nothing else). Pins the byte layout to Electron's,
    /// which round trips through this module alone cannot.
    #[test]
    fn electron_vector_decrypts() {
        use base64::Engine;
        const KEY_HEX: &str = "91a4b5a41f9ff791759a57eb0be2e72c94971991f3139e54cb687c943eb70fa7";
        const ENC: &str =
            "djEwc9iU3gYNVmJ3eoY0V3jgIrIfSN2zyMEvzZyHtPI1F6RPnocT1TMtuhHiaE5Fr1Wi8+I=";
        let key_bytes: Vec<u8> = (0..64)
            .step_by(2)
            .map(|i| u8::from_str_radix(&KEY_HEX[i..i + 2], 16).unwrap())
            .collect();
        let key = Key::from_bytes(&key_bytes).unwrap();
        let data = base64::engine::general_purpose::STANDARD.decode(ENC).unwrap();
        let plain = format!("manifold-native #6 {}", char::from_u32(0x2713).unwrap());
        assert_eq!(&open(&key, &data).unwrap()[..], plain.as_bytes());
    }

    #[test]
    fn debug_hides_the_key() {
        let k = Key::from_bytes(&[0xab; 32]).unwrap();
        assert_eq!(format!("{k:?}"), "Key(..)");
    }
}
