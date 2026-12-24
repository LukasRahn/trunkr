//! One stored value as Chromium's os_crypt writes it on Linux and macOS (`os_crypt_linux.cc`,
//! `os_crypt_mac.mm`): a version prefix + AES-128-CBC ciphertext (PKCS#7, an IV of 16 spaces),
//! under a key PBKDF2-HMAC-SHA1 derives from the keystore's password with the salt `saltysalt`.
//! Linux: `v11` and 1 iteration; macOS: `v10` and 1003. No tag: a wrong key shows only as bad
//! padding, or as garbage that the UTF-8 check above usually catches.

use crate::SecretsError;
use aes::Aes128;
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use zeroize::Zeroizing;

const SALT: &[u8] = b"saltysalt";
const IV: [u8; 16] = [b' '; 16];
const KEY_LEN: usize = 16;
const BLOCK: usize = 16;

/// How one platform derives its key and marks its values.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Scheme {
    prefix: &'static [u8; 3],
    iterations: u32,
}

/// Chromium's `v11` on Linux: the password from the Secret Service. (Its `v10` there is the
/// hard-coded "peanuts" password, as good as cleartext: never read, never written.)
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const LINUX: Scheme = Scheme { prefix: b"v11", iterations: 1 };
/// Chromium's `v10` on macOS: the password from the Keychain.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const MAC: Scheme = Scheme { prefix: b"v10", iterations: 1003 };

/// The derived AES-128 key and the prefix it writes. Wiped on drop; `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    bytes: Zeroizing<[u8; KEY_LEN]>,
    prefix: &'static [u8; 3],
}

#[cfg_attr(windows, allow(dead_code))]
impl Key {
    /// The key os_crypt derives from the keystore's `password` (the base64 text as stored).
    pub(crate) fn derive(password: &[u8], scheme: Scheme) -> Key {
        let mut bytes = Zeroizing::new([0; KEY_LEN]);
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, SALT, scheme.iterations, bytes.as_mut());
        Key { bytes, prefix: scheme.prefix }
    }

    #[cfg(test)]
    pub(crate) fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// An empty `plain` gives an empty value, without prefix: Chromium's shortcut on these platforms
/// (Electron 43's `encryptString('')` is a 0-byte buffer there).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn seal(key: &Key, plain: &[u8]) -> Vec<u8> {
    if plain.is_empty() {
        return Vec::new();
    }
    let cipher = cbc::Encryptor::<Aes128>::new(key.bytes.as_ref().into(), &IV.into());
    [key.prefix.as_slice(), &cipher.encrypt_padded_vec_mut::<Pkcs7>(plain)].concat()
}

/// Decrypts what [`seal`] (or Electron) produced: `Format` for a value without the key's prefix
/// or not whole blocks, `Decrypt` for bad padding. An empty value is the empty string, as in
/// Chromium.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn open(key: &Key, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
    if data.is_empty() {
        return Ok(Zeroizing::new(Vec::new()));
    }
    let rest = data.strip_prefix(key.prefix.as_slice()).ok_or(SecretsError::Format)?;
    if rest.is_empty() || !rest.len().is_multiple_of(BLOCK) {
        return Err(SecretsError::Format);
    }
    let cipher = cbc::Decryptor::<Aes128>::new(key.bytes.as_ref().into(), &IV.into());
    // In place, so the plaintext only ever lands in a buffer that is wiped.
    let mut buf = Zeroizing::new(rest.to_vec());
    let len =
        cipher.decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(|_| SecretsError::Decrypt)?.len();
    buf.truncate(len);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    /// Electron 43's `safeStorage` on Linux (GNOME Keyring), `encryptString("hunter2")`, with the
    /// password it stored in the keyring.
    const LINUX_PASSWORD: &str = "B2hiCAbqxtEpg2IpM+pfag==";
    const LINUX_HUNTER2: &str = "djExhMXOAXPsi4oNSrcQOrYx9Q==";

    #[test]
    fn electron_linux_vector_decrypts() {
        let key = Key::derive(LINUX_PASSWORD.as_bytes(), LINUX);
        let raw = STANDARD.decode(LINUX_HUNTER2).unwrap();
        assert_eq!(*open(&key, &raw).unwrap(), b"hunter2");
        // Deterministic (fixed IV, no nonce): sealing gives back Electron's bytes.
        assert_eq!(seal(&key, b"hunter2"), raw);
    }

    #[test]
    fn derivation_follows_the_scheme() {
        // PBKDF2-HMAC-SHA1("peanuts", "saltysalt", 1, 16): Chromium's well-known Linux v10 key.
        let peanuts = Key::derive(b"peanuts", LINUX);
        let hex: String = peanuts.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "fd621fe5a2b402539dfa147ca9272778");
        // macOS iterates 1003 times and writes v10.
        let mac = Key::derive(b"peanuts", MAC);
        assert_ne!(mac.as_bytes(), peanuts.as_bytes());
        assert!(seal(&mac, b"x").starts_with(b"v10"));
        assert!(seal(&peanuts, b"x").starts_with(b"v11"));
    }

    #[test]
    fn round_trip_and_block_layout() {
        let key = Key::derive(b"pw", LINUX);
        for plain in [&b"x"[..], &[7; 15], &[7; 16], &[7; 17], "Pässwört 😀".as_bytes()] {
            let sealed = seal(&key, plain);
            // PKCS#7 always pads: a whole block more for a whole-block input.
            assert_eq!(sealed.len(), 3 + (plain.len() / BLOCK + 1) * BLOCK);
            assert_eq!(*open(&key, &sealed).unwrap(), plain);
        }
        // The empty string both ways is empty, under any key.
        assert!(seal(&key, b"").is_empty());
        assert!(open(&Key::derive(b"other", MAC), b"").unwrap().is_empty());
    }

    #[test]
    fn a_value_of_the_other_platform_or_shape_is_format() {
        let (linux, mac) = (Key::derive(b"pw", LINUX), Key::derive(b"pw", MAC));
        assert!(matches!(open(&mac, &seal(&linux, b"x")), Err(SecretsError::Format)));
        assert!(matches!(open(&linux, &seal(&mac, b"x")), Err(SecretsError::Format)));
        let sealed = seal(&linux, b"hunter2");
        for bad in [&b"v11"[..], b"v1", &sealed[..sealed.len() - 1], &sealed[3..]] {
            assert!(matches!(open(&linux, bad), Err(SecretsError::Format)), "{bad:?}");
        }
    }

    #[test]
    fn a_wrong_key_does_not_give_the_secret() {
        let sealed = seal(&Key::derive(b"right", LINUX), b"hunter2");
        match open(&Key::derive(b"wrong", LINUX), &sealed) {
            Err(SecretsError::Decrypt) => {}
            Ok(plain) => assert_ne!(*plain, b"hunter2"),
            Err(e) => panic!("{e:?}"),
        }
    }

    #[test]
    fn debug_hides_the_key() {
        assert_eq!(format!("{:?}", Key::derive(b"pw", MAC)), "Key(..)");
    }
}
