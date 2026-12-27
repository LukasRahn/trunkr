//! Secrets in the format of Electron's `safeStorage`, which is Chromium's os_crypt. UI-free.
//!
//! - **Windows:** a random AES-256 key lives DPAPI-wrapped in the data folder's `Local State`;
//!   each secret is base64 of `v10` + nonce + AES-GCM ciphertext + tag.
//! - **Linux and macOS:** a random password lives in the OS keystore (the Secret Service, or
//!   KWallet on KDE; the Keychain), one entry for every data folder; each secret is base64 of `v11`
//!   (Linux) / `v10` (macOS) + AES-128-CBC ciphertext. Which entry, where an older install left
//!   one under the app's former name, is [`takeover`]'s.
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
#[cfg(any(test, not(windows)))]
mod takeover;

pub use policy::{
    decode_stored_key, encrypt_secret, is_js_whitespace, open_store_file, seal_store_file,
};
pub use zeroize::Zeroizing;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::fmt;
use std::io;
use std::path::Path;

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

/// The secrets of one data folder: strings in and out, encrypted with the key in that folder's
/// `Local State` (Windows) or the OS keystore's one (Linux, macOS).
pub struct SafeStorage {
    /// `None` = no keystore: everything is refused.
    key: Option<Key>,
}

impl SafeStorage {
    /// The data folder's storage. Creates the key if there is none: on Windows in `dir`'s
    /// `Local State` (`dir` must exist), elsewhere in the OS keystore, with a check in `dir` of
    /// which password that is. A key created here is kept for good.
    pub fn open(dir: &Path) -> Result<SafeStorage, SecretsError> {
        #[cfg(windows)]
        return Ok(SafeStorage::with_key(Key::Gcm(local_state::read_or_create_key(dir)?)));
        #[cfg(not(windows))]
        os_keystore::open(dir, true)
    }

    /// The data folder's storage for reading: reads the key, never writes one.
    pub fn open_read_only(dir: &Path) -> Result<SafeStorage, SecretsError> {
        #[cfg(windows)]
        return match local_state::read_key(dir)? {
            Some(key) => Ok(SafeStorage::with_key(Key::Gcm(key))),
            None => Err(SecretsError::NoKey),
        };
        #[cfg(not(windows))]
        os_keystore::open(dir, false)
    }

    /// One that refuses everything, for when opening failed.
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

    /// The secret in `enc`. Strict on what it accepts: only padded standard base64 (Node also takes
    /// whitespace, missing padding and the URL-safe alphabet), only this platform's prefix (`v10`;
    /// `v11` on Linux), and only UTF-8 inside. Each of these is all the app ever writes; anything
    /// else fails as `Format`. Off Windows an empty value is the empty string, as Chromium writes
    /// it.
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

/// The OS keystore off Windows: one password for every data folder.
#[cfg(not(windows))]
mod os_keystore {
    use super::takeover::{CHECK_FILE, CHECK_TEXT, Items, choose};
    use super::{Key, SafeStorage, SecretsError, Zeroizing, cbc};
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use trunkr_core::names;

    const SCHEME: cbc::Scheme = if cfg!(target_os = "macos") { cbc::MAC } else { cbc::LINUX };

    /// What the keystore said in this process.
    struct Asked {
        opened: Vec<Opened>,
        /// The user closed its question ([`SecretsError::Refused`]): not asked again.
        refused: bool,
    }

    impl Asked {
        const fn nothing() -> Asked {
            Asked { opened: Vec::new(), refused: false }
        }
    }

    /// A data folder's key, once the keystore gave it.
    struct Opened {
        dir: PathBuf,
        key: cbc::Key,
        /// Opened to create, too: what an older install's item needed was done.
        created: bool,
    }

    /// The answers for the rest of the process: every read is a new D-Bus connection or Keychain
    /// call, and a locked keyring prompts on the UI thread.
    static ASKED: Mutex<Asked> = Mutex::new(Asked::nothing());

    /// The key of data folder `dir`. `create`: store a fresh password when there is none (else
    /// that is `NoKey`), and write the check.
    pub(super) fn open(dir: &Path, create: bool) -> Result<SafeStorage, SecretsError> {
        let key = cached(&ASKED, dir, create, || key_of(&Os, dir, create))?;
        Ok(SafeStorage::with_key(Key::Cbc(key)))
    }

    fn key_of(items: &dyn Items, dir: &Path, create: bool) -> Result<cbc::Key, SecretsError> {
        let file = dir.join(CHECK_FILE);
        let check = std::fs::read_to_string(&file).ok();
        let check = check.and_then(|text| STANDARD.decode(text.trim()).ok());
        let key = |password: &str| cbc::Key::derive(password.as_bytes(), SCHEME);
        let opens = |password: &str| {
            let plain = check.as_deref().map(|sealed| cbc::open(&key(password), sealed));
            matches!(plain, Some(Ok(text)) if *text == CHECK_TEXT.as_bytes())
        };
        let password = choose(items, &opens, create, fresh)?;
        let key = key(&password);
        if create && !opens(&password) {
            let sealed = STANDARD.encode(cbc::seal(&key, CHECK_TEXT.as_bytes()));
            // Without it the next start asks for both items again.
            if let Err(e) = crate::atomic::write_atomic(&file, sealed.as_bytes()) {
                log::warn!("{}: {e}", file.display());
            }
        }
        Ok(key)
    }

    /// `dir`'s key in `slot`, else `read`'s, kept. A failure is not kept: the keyring may be
    /// running or unlocked at the next open. A refusal is, for every folder: it is one keystore,
    /// and each open would ask the user again. One read without `create` is read again to create.
    /// The lock spans `read`, so two opens at once prompt only once.
    fn cached(
        slot: &Mutex<Asked>,
        dir: &Path,
        create: bool,
        read: impl FnOnce() -> Result<cbc::Key, SecretsError>,
    ) -> Result<cbc::Key, SecretsError> {
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let found = slot.opened.iter().position(|o| o.dir == dir);
        if let Some(opened) = found.map(|at| &slot.opened[at]).filter(|o| o.created || !create) {
            return Ok(opened.key.clone());
        }
        if slot.refused {
            return Err(SecretsError::Refused);
        }
        let key = read().inspect_err(|e| slot.refused = matches!(e, SecretsError::Refused))?;
        if let Some(at) = found {
            slot.opened.remove(at);
        }
        slot.opened.push(Opened { dir: dir.to_owned(), key: key.clone(), created: create });
        Ok(key)
    }

    /// This system's keystore.
    struct Os;

    #[cfg(target_os = "linux")]
    impl Items for Os {
        fn new_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            super::keyring::read(names::KEYSTORE_APP)
        }
        fn old_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            super::keyring::read_old(names::OLD_KEYSTORE_APP)
        }
        fn unlock(&self) -> Result<(), SecretsError> {
            super::keyring::unlock_default()
        }
        fn create(&self, password: Zeroizing<String>) -> Result<Zeroizing<String>, SecretsError> {
            super::keyring::read_or_create(names::KEYSTORE_APP, password)
        }
    }

    #[cfg(target_os = "macos")]
    impl Items for Os {
        fn new_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            super::keychain::read(&[names::KEYCHAIN_APP])
        }
        fn old_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            super::keychain::read(&names::OLD_KEYCHAIN_APPS)
        }
        /// A locked keychain asks at the read itself.
        fn unlock(&self) -> Result<(), SecretsError> {
            Ok(())
        }
        fn create(&self, password: Zeroizing<String>) -> Result<Zeroizing<String>, SecretsError> {
            super::keychain::read_or_create(names::KEYCHAIN_APP, password)
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    impl Items for Os {
        fn new_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            Err(SecretsError::NoKeystore)
        }
        fn old_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
            Err(SecretsError::NoKeystore)
        }
        fn unlock(&self) -> Result<(), SecretsError> {
            Err(SecretsError::NoKeystore)
        }
        fn create(&self, _: Zeroizing<String>) -> Result<Zeroizing<String>, SecretsError> {
            Err(SecretsError::NoKeystore)
        }
    }

    /// Chromium's new keystore password: 16 random bytes, base64.
    fn fresh() -> Zeroizing<String> {
        use aes_gcm::aead::OsRng;
        use aes_gcm::aead::rand_core::RngCore;
        let mut bytes = Zeroizing::new([0u8; 16]);
        OsRng.fill_bytes(bytes.as_mut());
        Zeroizing::new(STANDARD.encode(bytes.as_ref()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_keystore_is_read_once_and_a_failure_is_not_kept() {
            let slot = Mutex::new(Asked::nothing());
            let key = |of: &str| cbc::Key::derive(of.as_bytes(), SCHEME);
            let (dir, other) = (Path::new("/data"), Path::new("/other"));
            let failed = cached(&slot, dir, true, || Err(SecretsError::NoKeystore));
            assert!(matches!(failed, Err(SecretsError::NoKeystore)));
            assert!(cached(&slot, dir, false, || Ok(key("a"))).unwrap() == key("a"));
            assert!(cached(&slot, dir, false, || panic!("read again")).unwrap() == key("a"));
            // The first one that may create asks once more, and is the last.
            assert!(cached(&slot, dir, true, || Ok(key("b"))).unwrap() == key("b"));
            for create in [true, false] {
                assert!(cached(&slot, dir, create, || panic!("again")).unwrap() == key("b"));
            }
            assert!(cached(&slot, other, false, || Ok(key("c"))).unwrap() == key("c"));
        }

        /// One Cancel is enough: no later open of the run asks, for whichever folder. A key read
        /// before stays.
        #[test]
        fn a_refused_keystore_is_not_asked_again() {
            let slot = Mutex::new(Asked::nothing());
            let key = || cbc::Key::derive(b"a", SCHEME);
            let (dir, other) = (Path::new("/data"), Path::new("/other"));
            assert!(cached(&slot, dir, true, || Ok(key())).is_ok());
            let refused = |dir, create, read: fn() -> Result<cbc::Key, SecretsError>| {
                matches!(cached(&slot, dir, create, read), Err(SecretsError::Refused))
            };
            assert!(refused(other, false, || Err(SecretsError::Refused)));
            for create in [true, false] {
                assert!(refused(other, create, || panic!("asked again")));
            }
            assert!(cached(&slot, dir, true, || panic!("read again")).unwrap() == key());
        }

        /// Two items that differ, as a copy to the new name that another program came before.
        struct Two;
        impl Items for Two {
            fn new_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
                Ok(Some(Zeroizing::new("newer".into())))
            }
            fn old_item(&self) -> Result<Option<Zeroizing<String>>, SecretsError> {
                Ok(Some(Zeroizing::new("older".into())))
            }
            fn unlock(&self) -> Result<(), SecretsError> {
                Ok(())
            }
            fn create(&self, _: Zeroizing<String>) -> Result<Zeroizing<String>, SecretsError> {
                panic!("an item was written over")
            }
        }

        #[test]
        fn the_check_in_the_folder_says_which_password_it_is_under() {
            let dir = tempfile::tempdir().unwrap();
            let key = |of: &str| cbc::Key::derive(of.as_bytes(), SCHEME);
            assert!(key_of(&Two, dir.path(), false).unwrap() == key("older"));
            assert!(!dir.path().join(CHECK_FILE).exists(), "a read writes nothing");
            assert!(key_of(&Two, dir.path(), true).unwrap() == key("older"));
            assert!(dir.path().join(CHECK_FILE).is_file());
            assert!(key_of(&Two, dir.path(), false).unwrap() == key("older"));
            let newer = cbc::seal(&key("newer"), CHECK_TEXT.as_bytes());
            std::fs::write(dir.path().join(CHECK_FILE), STANDARD.encode(newer)).unwrap();
            assert!(key_of(&Two, dir.path(), true).unwrap() == key("newer"));
        }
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
    /// A legacy `plain:` value, cleartext. Never honoured.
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
    /// The user closed the question the OS keystore asks before it opens, or denied the access.
    Refused,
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
            SecretsError::Refused => write!(f, "Access to {KEY_HOME} was refused"),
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
