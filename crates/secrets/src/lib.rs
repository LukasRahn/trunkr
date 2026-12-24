//! Secrets in the Electron app's format: what Electron's `safeStorage` does, which is Chromium's
//! os_crypt. UI-free.
//!
//! - **Windows:** a random AES-256 key lives DPAPI-wrapped in the data folder's `Local State`;
//!   each secret is base64 of `v10` + nonce + AES-GCM ciphertext + tag.
//! - **Linux and macOS:** a random password lives in the OS keystore (the Secret Service, or
//!   KWallet on KDE; the Keychain) where Electron keeps it, so one entry serves both apps and
//!   every data folder; each secret is base64 of `v11` (Linux) / `v10` (macOS) + AES-128-CBC
//!   ciphertext.
//!
//! Never a secret in the clear on disk: without a key nothing encrypts, and there is no fallback.

pub mod atomic;
mod cbc;
#[cfg(windows)]
mod dpapi;
mod gcm;
#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "linux")]
mod keyring;
#[cfg(target_os = "linux")]
mod kwallet;
#[cfg(windows)]
mod local_state;
mod policy;

pub use policy::{
    decode_stored_key, encrypt_secret, is_js_whitespace, open_store_file, seal_store_file,
};
pub use zeroize::Zeroizing;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::fmt;
use std::io;
use std::path::Path;

/// Electron's app name, its `package.json` `name` (it has no `productName`): it names Electron's
/// data folder and its keystore entry on Linux and macOS. Measured with Electron 43 on Linux.
#[cfg(not(windows))]
const ELECTRON_APP: &str = "manifold";

/// The key one platform encrypts with.
#[derive(Clone, PartialEq, Eq)]
enum Key {
    /// Windows' AES-256-GCM key (and the tests' random key everywhere).
    #[cfg_attr(not(windows), allow(dead_code))]
    Gcm(gcm::Key),
    /// The key derived from the keystore's password on Linux and macOS.
    #[cfg_attr(windows, allow(dead_code))]
    Cbc(cbc::Key),
}

/// Electron's `safeStorage` for one data folder: strings in and out, encrypted with the key in
/// that folder's `Local State` (Windows) or the OS keystore's one (Linux, macOS).
pub struct SafeStorage {
    /// `None` = no keystore: everything is refused.
    key: Option<Key>,
}

impl SafeStorage {
    /// The data folder's storage. Creates the key if there is none: on Windows in `dir`'s
    /// `Local State` (`dir` must exist), elsewhere in the OS keystore (`dir` is not used). A key
    /// created here is kept for good.
    pub fn open(dir: &Path) -> Result<SafeStorage, SecretsError> {
        #[cfg(windows)]
        return Ok(SafeStorage::with_key(Key::Gcm(local_state::read_or_create_key(dir)?)));
        #[cfg(not(windows))]
        {
            let _ = dir;
            os_keystore::open(true)
        }
    }

    /// The data folder's storage for reading: reads the key, never writes one.
    pub fn open_read_only(dir: &Path) -> Result<SafeStorage, SecretsError> {
        #[cfg(windows)]
        return match local_state::read_key(dir)? {
            Some(key) => Ok(SafeStorage::with_key(Key::Gcm(key))),
            None => Err(SecretsError::NoKey),
        };
        #[cfg(not(windows))]
        {
            let _ = dir;
            os_keystore::open(false)
        }
    }

    /// One that refuses everything, for when opening failed: Electron's `safeStorage` without a
    /// keystore.
    pub fn unavailable() -> SafeStorage {
        SafeStorage { key: None }
    }

    fn with_key(key: Key) -> SafeStorage {
        SafeStorage { key: Some(key) }
    }

    /// One with a random key that lives as long as it does, for the tests of crates that seal
    /// files with it. Nothing it encrypts can be read after the process ends.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_random_key() -> SafeStorage {
        SafeStorage::with_key(Key::Gcm(gcm::Key::generate()))
    }

    /// `safeStorage.isEncryptionAvailable()`.
    pub fn is_available(&self) -> bool {
        self.key.is_some()
    }

    /// `safeStorage.encryptString(plain).toString('base64')`.
    pub fn encrypt_string(&self, plain: &str) -> Result<String, SecretsError> {
        let sealed = match self.key.as_ref().ok_or(SecretsError::NoKeystore)? {
            Key::Gcm(key) => gcm::seal(key, plain.as_bytes()),
            Key::Cbc(key) => cbc::seal(key, plain.as_bytes()),
        };
        Ok(STANDARD.encode(sealed))
    }

    /// `safeStorage.decryptString(Buffer.from(enc, 'base64'))`, but stricter on what it accepts:
    /// only padded standard base64 (Node also takes whitespace, missing padding and the URL-safe
    /// alphabet), only this platform's prefix (`v10`; `v11` on Linux), and only UTF-8 inside
    /// (Electron decodes lossily). Each of these is all either app ever writes; anything else
    /// fails as `Format`. Off Windows an empty value is the empty string, as Chromium writes it.
    pub fn decrypt_string(&self, enc: &str) -> Result<Zeroizing<String>, SecretsError> {
        let key = self.key.as_ref().ok_or(SecretsError::NoKeystore)?;
        let raw = STANDARD.decode(enc).map_err(|_| SecretsError::Format)?;
        let plain = match key {
            Key::Gcm(key) => gcm::open(key, &raw)?,
            Key::Cbc(key) => cbc::open(key, &raw)?,
        };
        let text = std::str::from_utf8(&plain).map_err(|_| SecretsError::Format)?;
        Ok(Zeroizing::new(text.to_owned()))
    }
}

impl fmt::Debug for SafeStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SafeStorage").field("available", &self.is_available()).finish()
    }
}

/// The OS keystore off Windows: one password, Electron's, for every data folder.
#[cfg(not(windows))]
mod os_keystore {
    use super::{ELECTRON_APP, Key, SafeStorage, SecretsError, Zeroizing, cbc};
    use std::sync::{Mutex, PoisonError};

    /// The key for the rest of the process once the keystore gave it: every read is a new D-Bus
    /// connection or Keychain call, and a locked keyring prompts on the UI thread.
    static OPENED: Mutex<Option<cbc::Key>> = Mutex::new(None);

    /// `create`: store a fresh password when there is none (else that is `NoKey`).
    pub(super) fn open(create: bool) -> Result<SafeStorage, SecretsError> {
        let key = cached(&OPENED, || {
            let (password, scheme) = password(create)?;
            Ok(cbc::Key::derive(password.as_bytes(), scheme))
        })?;
        Ok(SafeStorage::with_key(Key::Cbc(key)))
    }

    /// `slot`'s key, else `read`'s, kept. A failure is not kept: the keyring may be running or
    /// unlocked at the next open. The lock spans `read`, so two opens at once prompt only once.
    fn cached(
        slot: &Mutex<Option<cbc::Key>>,
        read: impl FnOnce() -> Result<cbc::Key, SecretsError>,
    ) -> Result<cbc::Key, SecretsError> {
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = slot.as_ref() {
            return Ok(key.clone());
        }
        let key = read()?;
        *slot = Some(key.clone());
        Ok(key)
    }

    #[test]
    fn the_keystore_is_read_once_and_a_failure_is_not_kept() {
        let slot = Mutex::new(None);
        let key = || cbc::Key::derive(b"password", cbc::LINUX);
        let failed = cached(&slot, || Err(SecretsError::NoKeystore));
        assert!(matches!(failed, Err(SecretsError::NoKeystore)));
        assert!(cached(&slot, || Ok(key())).unwrap() == key());
        assert!(cached(&slot, || panic!("read a second time")).unwrap() == key());
    }

    /// Electron's name, then the bundle's. Electron makes `manifold Safe Storage`, account
    /// `manifold Key`: measured with stock Electron on CI and with the released app on a Mac (#35).
    /// The bundle's name costs one lookup and stays as the fallback. A new entry gets the first.
    #[cfg(target_os = "macos")]
    const MAC_APPS: [&str; 2] = [ELECTRON_APP, "Manifold"];

    #[allow(unreachable_code)]
    fn password(create: bool) -> Result<(Zeroizing<String>, cbc::Scheme), SecretsError> {
        #[cfg(target_os = "linux")]
        {
            let found = if create {
                super::keyring::read_or_create(ELECTRON_APP, fresh()).map(Some)
            } else {
                super::keyring::read(ELECTRON_APP)
            };
            return found?.map(|p| (p, cbc::LINUX)).ok_or(SecretsError::NoKey);
        }
        #[cfg(target_os = "macos")]
        {
            let found = if create {
                super::keychain::read_or_create(&MAC_APPS, fresh()).map(Some)
            } else {
                super::keychain::read(&MAC_APPS)
            };
            return found?.map(|p| (p, cbc::MAC)).ok_or(SecretsError::NoKey);
        }
        let _ = create;
        Err(SecretsError::NoKeystore)
    }

    /// Chromium's new keystore password: 16 random bytes, base64.
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
    fn fresh() -> Zeroizing<String> {
        use aes_gcm::aead::OsRng;
        use aes_gcm::aead::rand_core::RngCore;
        use base64::Engine;
        let mut bytes = Zeroizing::new([0u8; 16]);
        OsRng.fill_bytes(bytes.as_mut());
        Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(bytes.as_ref()))
    }
}

/// Why a secret could not be encrypted or decrypted.
#[derive(Debug)]
pub enum SecretsError {
    /// No OS keystore: none answers (Linux without a Secret Service, KDE without KWallet or KDE 3),
    /// or a [`SafeStorage::unavailable`].
    NoKeystore,
    /// The secret was empty after trimming; carries the caller's message.
    Empty(&'static str),
    /// A legacy `plain:` value from before Electron refused cleartext. Never honoured.
    LegacyPlain,
    /// Not base64, not this platform's prefix, too short, or not UTF-8 inside.
    Format,
    /// The tag (padding, off Windows) did not verify: another key encrypted it, or it was changed.
    Decrypt,
    /// The folder's `Local State` (the OS keystore) holds no key.
    NoKey,
    /// The key is there, but cannot be read: a broken `Local State`, a keystore entry access to
    /// which was denied.
    KeyUnreadable,
    Io(io::Error),
}

/// Where the key lives, for the error texts.
const KEY_HOME: &str = if cfg!(windows) {
    "Local State"
} else if cfg!(target_os = "macos") {
    "the keychain"
} else {
    "the keyring"
};

impl fmt::Display for SecretsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Electron's texts (`encryptSecret`, `decodeStoredKey`), word for word.
            SecretsError::NoKeystore => {
                f.write_str("No OS keystore available, so this secret cannot be stored securely")
            }
            SecretsError::Empty(message) => f.write_str(message),
            SecretsError::LegacyPlain => {
                f.write_str("Legacy plain-text secret is no longer supported. Please re-enter it")
            }
            SecretsError::Format => f.write_str("Stored secret is not in the expected format"),
            SecretsError::Decrypt => f.write_str("Stored secret could not be decrypted"),
            SecretsError::NoKey => write!(f, "No encryption key in {KEY_HOME}"),
            SecretsError::KeyUnreadable => write!(f, "Encryption key in {KEY_HOME} is unreadable"),
            SecretsError::Io(e) => write!(f, "{KEY_HOME}: {e}"),
        }
    }
}

impl std::error::Error for SecretsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SecretsError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for SecretsError {
    fn from(e: io::Error) -> Self {
        SecretsError::Io(e)
    }
}
