//! The sync manager: it holds the unlocked vault key (VMK) and drives each round as pull, 3-way
//! merge, apply, push, with the server's revision as an optimistic lock. The crypto, the merge and
//! the report are the pure modules next to this one; here they are only sequenced, against injected
//! seams (the API, the config, the vault files, the keystore), so the whole flow runs in tests
//! without a server.
//!
//! The calls block (the network, scrypt) and may come from several threads. `sync_now`, `disable`,
//! `reset_vault` and `unlock` run one at a time (unlock too, because it takes a scrypt and a pull:
//! a round started in the middle of a first unlock would merge the vault against the config before
//! the union and push every vault-only entry as deleted). The state lock is never held across a
//! request or a key derivation, so after every one of them the manager checks that the world it
//! started in still stands, in the same locked step as the change it guards:
//! - the signed-in account (`account`), for setup, unlock and reset;
//! - the VMK generation (`vmk_gen`, bumped whenever the key is set or dropped), for a round.
//!
//! A round that finds either moved changes nothing and says nothing.
//!
//! Beside the rounds:
//! - A reset re-wraps this device's trust onto the new key (the old wrap would boot into a vault it
//!   cannot open).
//! - The idle check ignores order ([`same_content`]): else two devices that each added an entry
//!   never settle.
//! - The button clears what a failed unlock left ([`SyncManager::try_again`]), and a device locked
//!   by a reset stays locked through an offline unlock.
//! - A key file is probed as a launch reads it (`~`, a `.pub` beside it), not as written.
//! - Entries another account's sync brought in stay out of this account's vault until the user
//!   keeps or removes them (#285, [`crate::origin`]).

use crate::lineage::{self, Lineage, Revision};
use crate::memory_store::{self, MemoryStore};
use crate::origin::{self, Entry, Origins};
use crate::payload::{self, Conflict, js_string};
use crate::recovery::{
    PassphraseError, generate_recovery_key, normalize_recovery_key, passphrase_error,
};
use crate::report::{self, Area, AreaFact, AreaFacts, FactsInput, Status};
use crate::store::{self, VaultStore};
use crate::themes::{self, Failed, KeptHere, Offer, ThemeDisk};
use crate::vault::{self, VaultError, Vmk};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use trunkr_account::manager::{MemoryBlob, MemoryPut, SyncBlob, SyncError};
use trunkr_account::{AuthManager, Reproof as Proof};
use trunkr_config::format::to_compact;
use trunkr_core::path_links::{effective_path, fav_link_key, ws_link_key};
use trunkr_core::picker::label_from_cwd;
use trunkr_core::ssh::{identity_file_on_disk, with_device_key};
use trunkr_secrets::{SafeStorage, Zeroizing, decode_stored_key};

type Config = Map<String, Value>;

/// Pull-merge-push tries per sync: one lost race needs one re-pull; more and a churning server
/// could spin this device forever.
pub const MAX_SYNC_ATTEMPTS: usize = 2;
/// The app collapses a burst of config saves into one sync after this long.
pub const SYNC_DEBOUNCE: Duration = Duration::from_millis(1500);
/// A focus sync within this long of the last one is skipped.
pub const FOCUS_COALESCE_MS: u64 = 60_000;
/// How long a round waits, after its PUT, for the app to save the config it wrote.
const SAVE_WAIT: Duration = Duration::from_secs(2);

/// The vault on the server. `trunkr_account::AuthManager` is the real one.
pub trait SyncApi: Send + Sync {
    fn get(&self) -> SyncGet;
    fn put(&self, base_rev: u64, envelope: &str) -> SyncPut;
    /// Replaces the vault outright (the reset): no base revision, the caller cannot read it. With
    /// `memory`, the notes' row too (#280: the new vault's empty notes).
    fn reset(&self, envelope: &str, memory: Option<&str>) -> SyncReset;
    /// Claude Code's memory notes beside the vault (#280): `None` while there are none.
    fn memory_get(&self) -> Result<Option<MemoryBlob>, SyncError>;
    fn memory_put(&self, base_rev: u64, envelope: &str) -> Result<MemoryPut, SyncError>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncGet {
    Vault {
        envelope: String,
        rev: u64,
    },
    /// The account has no vault on the server yet.
    Empty,
    Network,
    Unauthorized,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncPut {
    Stored {
        rev: u64,
    },
    /// Another device won the race: its vault, to merge against.
    Conflict {
        envelope: String,
        rev: u64,
    },
    Network,
    Unauthorized,
    /// Over the server's 640 KB cap: no retry helps.
    TooLarge,
    /// The account's address is not confirmed yet (#635).
    EmailUnconfirmed,
    /// The account has no Premium, or none any more.
    PremiumRequired,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncReset {
    Stored {
        rev: u64,
    },
    /// The server wants the password proven again first (`AuthManager::reauthenticate`).
    ReauthRequired,
    Network,
    Unauthorized,
    TooLarge,
    EmailUnconfirmed,
    PremiumRequired,
}

impl SyncApi for AuthManager {
    fn get(&self) -> SyncGet {
        match self.sync_get() {
            Ok(Some(SyncBlob { envelope, rev })) => SyncGet::Vault { envelope, rev },
            Ok(None) => SyncGet::Empty,
            Err(SyncError::Unauthorized) => SyncGet::Unauthorized,
            Err(_) => SyncGet::Network,
        }
    }
    fn put(&self, base_rev: u64, envelope: &str) -> SyncPut {
        use trunkr_account::manager::SyncPut as Put;
        match self.sync_put(base_rev, envelope) {
            Ok(Put::Stored { rev }) => SyncPut::Stored { rev },
            Ok(Put::Conflict(SyncBlob { envelope, rev })) => SyncPut::Conflict { envelope, rev },
            Err(SyncError::Unauthorized) => SyncPut::Unauthorized,
            Err(SyncError::TooLarge) => SyncPut::TooLarge,
            Err(SyncError::EmailUnconfirmed) => SyncPut::EmailUnconfirmed,
            Err(SyncError::PremiumRequired) => SyncPut::PremiumRequired,
            // `NoRoute` is the memory route's alone: the vault's 404 is "no vault".
            Err(SyncError::Network | SyncError::ReauthRequired | SyncError::NoRoute) => {
                SyncPut::Network
            }
        }
    }
    fn reset(&self, envelope: &str, memory: Option<&str>) -> SyncReset {
        match self.sync_reset(envelope, memory) {
            Ok(rev) => SyncReset::Stored { rev },
            Err(SyncError::ReauthRequired) => SyncReset::ReauthRequired,
            Err(SyncError::Unauthorized) => SyncReset::Unauthorized,
            Err(SyncError::TooLarge) => SyncReset::TooLarge,
            Err(SyncError::Network | SyncError::NoRoute) => SyncReset::Network,
            Err(SyncError::EmailUnconfirmed) => SyncReset::EmailUnconfirmed,
            Err(SyncError::PremiumRequired) => SyncReset::PremiumRequired,
        }
    }
    fn memory_get(&self) -> Result<Option<MemoryBlob>, SyncError> {
        self.sync_memory_get()
    }
    fn memory_put(&self, base_rev: u64, envelope: &str) -> Result<MemoryPut, SyncError> {
        self.sync_memory_put(base_rev, envelope)
    }
}

/// This device's keystore: the secrets in the config and the device wrap.
pub trait Secrets: Send + Sync {
    fn available(&self) -> bool;
    fn encrypt(&self, plain: &str) -> Option<String>;
    /// A stored secret in the clear; a legacy `plain:` value is refused, never honoured.
    fn decrypt(&self, enc: &str) -> Option<Zeroizing<String>>;
}

impl Secrets for SafeStorage {
    fn available(&self) -> bool {
        self.is_available()
    }
    fn encrypt(&self, plain: &str) -> Option<String> {
        self.encrypt_string(plain).ok()
    }
    fn decrypt(&self, enc: &str) -> Option<Zeroizing<String>> {
        decode_stored_key(self, enc).ok()
    }
}

/// The per-account vault stores on this device.
pub trait VaultFiles: Send + Sync {
    /// `account`'s store, only if it is bound to that account.
    fn load(&self, account: &str) -> Option<VaultStore>;
    /// A store of `account` lies on disk, readable or not.
    fn present(&self, account: &str) -> bool;
    /// Writes the store of `store.account`. Without a keystore nothing is written and that is
    /// `Ok`; a failed write is an error.
    fn save(&self, store: &VaultStore) -> io::Result<()>;
    /// Deletes `account`'s store, and its memory notes' base with it.
    fn clear(&self, account: &str);
    /// `account`'s memory notes' base (#280): `Ok(None)` when there is none, an error when one is
    /// there but does not load (never taken for none: a round would write over it); `InvalidData`
    /// where it was read and does not open, which the round drops (#888).
    fn load_memory(&self, account: &str) -> io::Result<Option<MemoryStore>>;
    /// Writes the memory base of `store.account`, as [`VaultFiles::save`] a store.
    fn save_memory(&self, store: &MemoryStore) -> io::Result<()>;
    /// Rewrites the merge base of every store but `except`'s with `edit`; `true` once each has it.
    /// One that cannot be read or written makes it `false` (the others are rewritten still); one
    /// without a base has nothing to rewrite.
    fn edit_bases(&self, except: &str, edit: &dyn Fn(Value) -> Value) -> bool;
}

/// The stores in `<data folder>/sync-vaults/`, sealed by the data folder's `safeStorage`.
pub struct FileVaults {
    pub data_dir: PathBuf,
    pub storage: Arc<SafeStorage>,
}

impl VaultFiles for FileVaults {
    fn load(&self, account: &str) -> Option<VaultStore> {
        store::load(&store::store_path(&self.data_dir, account), &self.storage, Some(account))
    }
    fn present(&self, account: &str) -> bool {
        store::store_path(&self.data_dir, account).exists()
    }
    fn save(&self, s: &VaultStore) -> io::Result<()> {
        store::save(&store::store_path(&self.data_dir, &s.account), &self.storage, s).map(|_| ())
    }
    fn clear(&self, account: &str) {
        store::clear(&store::store_path(&self.data_dir, account));
        store::clear(&memory_store::memory_path(&self.data_dir, account));
    }
    fn load_memory(&self, account: &str) -> io::Result<Option<MemoryStore>> {
        let path = memory_store::memory_path(&self.data_dir, account);
        memory_store::load(&path, &self.storage, account)
    }
    fn save_memory(&self, s: &MemoryStore) -> io::Result<()> {
        let path = memory_store::memory_path(&self.data_dir, &s.account);
        memory_store::save(&path, &self.storage, s).map(|_| ())
    }
    fn edit_bases(&self, except: &str, edit: &dyn Fn(Value) -> Value) -> bool {
        let skip = store::store_path(&self.data_dir, except);
        let dir = match std::fs::read_dir(self.data_dir.join(store::DIR)) {
            Ok(dir) => dir,
            Err(e) => return e.kind() == io::ErrorKind::NotFound,
        };
        let mut all = true;
        let paths = dir.flatten().map(|e| e.path());
        for path in paths.filter(|p| *p != skip && p.extension().is_some_and(|x| x == "json")) {
            let Some(mut s) = store::load(&path, &self.storage, None) else {
                all = false;
                continue;
            };
            // A base that does not validate is dropped when the store is adopted anyway.
            let Some(base) = serde_json::from_str::<Value>(&s.base).ok().filter(Value::is_object)
            else {
                continue;
            };
            let next = edit(base.clone());
            // A base without the entries is not written again.
            if next != base {
                s.base = Zeroizing::new(to_compact(&next));
                all &= matches!(store::save(&path, &self.storage, &s), Ok(true));
            }
        }
        all
    }
}

/// This device's config fell back to defaults, so for `account` it is no opinion of the user's.
/// While `pending`, a round merges as a union (nothing deleted, settings from the vault) instead of
/// pushing "everything was deleted" to every device.
pub trait ConfigReset: Send + Sync {
    fn pending(&self, account: &str) -> bool;
    fn reconciled(&self, account: &str);
}

/// `read_session`: a login account's session text by its id.
pub type ReadSession = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// `seed_session`: an account id and the session to seed for it.
pub type SeedSession = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// The app's answer to a synced config ([`SyncDeps::write_config`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    /// It is on disk.
    Saved,
    /// Not applied: a synced field changed after the round read the config (#896). The base goes
    /// back to the one before the write, and the round runs again over the change.
    Changed,
}

/// `write_config`'s answer, once there is one. A sender dropped without one is a save that did
/// not happen.
pub type Saved = std::sync::mpsc::Receiver<Written>;
/// `write_config`: the config a round read, and the synced config made from it.
pub type WriteConfig = Arc<dyn Fn(&Config, Config) -> Saved + Send + Sync>;

/// What the manager needs from its surroundings. Every callback runs on the calling thread, and
/// any of them may run with the manager's lock held: none may call back into the manager.
#[derive(Clone)]
pub struct SyncDeps {
    pub api: Arc<dyn SyncApi>,
    pub vaults: Arc<dyn VaultFiles>,
    pub secrets: Arc<dyn Secrets>,
    pub exists_path: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Milliseconds since the epoch.
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub read_config: Arc<dyn Fn() -> Config + Send + Sync>,
    /// Writes a synced config made from `before`, the config the round read; only while the
    /// config's synced fields are still `before`'s ([`Written::Changed`]). Until the app took it,
    /// `read_config` reads it back, whatever the user changes meanwhile: the base holds what it
    /// brought (#896). The app redacts what it then pushes to its views. It must not block: the
    /// answer comes on the [`Saved`] it returns.
    pub write_config: WriteConfig,
    /// A login account's `.credentials.json` text on this device.
    pub read_session: ReadSession,
    /// Writes an incoming session for a login account, ONLY if it has none here: never clobber
    /// an active login.
    pub seed_session: SeedSession,
    /// Re-proves the account password ([`AuthManager::reauthenticate`]); only the reset uses it.
    pub reauthenticate: Arc<dyn Fn(&str) -> Proof + Send + Sync>,
    pub on_state: Arc<dyn Fn(&SyncState) + Send + Sync>,
    pub config_reset: Option<Arc<dyn ConfigReset>>,
    /// Which account's sync brought each entry in.
    pub origins: Arc<Origins>,
    /// Claude Code's memory folders (#280); `None`: no memory sync on this device.
    pub memory: Option<Arc<dyn MemoryDisk>>,
    /// The theme files (#943); `None`: this device syncs none, as with the area kept off.
    pub themes: Option<Arc<dyn ThemeDisk>>,
}

/// The qualifier of a state: codes only, never an error's text (a parse error can quote the
/// decrypted payload, and the status line is copied into bug reports).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Rollback,
    BadPayload,
    Unauthorized,
    RetryExhausted,
    PayloadTooLarge,
    Internal,
    /// On a synced state: secrets were not synced, this device has no keystore.
    NoKeystore,
    /// On a locked state: sync was reset on another device.
    VaultReset,
    /// This device has a store and cannot read it (the keystore is not up, or it is damaged).
    StoreUnreadable,
    /// The server takes no push before the account's address is confirmed (#635).
    EmailUnconfirmed,
    /// Nor one of an account without Premium.
    PremiumRequired,
}

impl Note {
    pub const ALL: [Note; 11] = [
        Note::Rollback,
        Note::BadPayload,
        Note::Unauthorized,
        Note::RetryExhausted,
        Note::PayloadTooLarge,
        Note::Internal,
        Note::NoKeystore,
        Note::VaultReset,
        Note::StoreUnreadable,
        Note::EmailUnconfirmed,
        Note::PremiumRequired,
    ];

    /// The code [`report::note_label`] renders.
    pub fn as_str(self) -> &'static str {
        match self {
            Note::Rollback => "rollback",
            Note::BadPayload => "bad-payload",
            Note::Unauthorized => "unauthorized",
            Note::RetryExhausted => "retry-exhausted",
            Note::PayloadTooLarge => "payload-too-large",
            Note::Internal => "internal",
            Note::NoKeystore => "no-keystore",
            Note::VaultReset => "vault-reset",
            Note::StoreUnreadable => "store-unreadable",
            Note::EmailUnconfirmed => "email-unconfirmed",
            Note::PremiumRequired => "premium-required",
        }
    }
}

/// Where sync stands, for the Settings page and the title bar.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncState {
    pub status: Status,
    pub last_synced_at: Option<u64>,
    pub conflicts: Vec<Conflict>,
    /// Labels of synced entries whose folder is not on this device.
    pub unavailable: Vec<String>,
    /// This device keeps the VMK wrapped by its keystore and starts unlocked.
    pub trusted: bool,
    pub note: Option<Note>,
    /// Per area, of the last completed round; `None` while off or locked, and after a round that
    /// failed before any area was reconciled.
    pub areas: Option<AreaFacts>,
    /// Entries another account's sync brought in, held back from this vault until the user keeps
    /// or removes them ([`SyncManager::settle_foreign`]); none while off or locked, nor of an area
    /// kept off.
    pub foreign: Vec<Entry>,
    /// Claude Code's memory notes (#280), as of the last memory round; `None` while this device
    /// syncs no memory.
    pub memory: Option<MemoryState>,
    /// Entries made here that a push holds back besides [`SyncState::foreign`] while the origins
    /// file cannot be read (#858): one of them may be another account's. Settings Sync says so.
    pub held_back: usize,
}

impl SyncState {
    pub(crate) fn of(status: Status) -> SyncState {
        SyncState {
            status,
            last_synced_at: None,
            conflicts: Vec::new(),
            unavailable: Vec::new(),
            trusted: false,
            note: None,
            areas: None,
            foreign: Vec::new(),
            memory: None,
            held_back: 0,
        }
    }

    fn noted(status: Status, note: Note) -> SyncState {
        SyncState { note: Some(note), ..SyncState::of(status) }
    }
}

/// Why setup or a reset did not make a vault. `as_str` is the code the dialogs' words go by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupError {
    NotSignedIn,
    /// This device holds a vault already: disable first, never re-key silently.
    AlreadySetup,
    Passphrase(PassphraseError),
    /// The reset's new passphrase is the account password, which the server sees at each login.
    PassphraseIsPassword,
    AccountChanged,
    Network,
    /// The server holds a vault for the account: unlock it instead.
    VaultExists,
    PersistFailed,
    /// The reset's password proof.
    BadCredentials,
    TotpRequired,
    ReauthRequired,
    TooLarge,
    /// The account's address is not confirmed yet (#635).
    EmailUnconfirmed,
    PremiumRequired,
}

impl SetupError {
    pub fn as_str(self) -> &'static str {
        match self {
            SetupError::NotSignedIn => "not-signed-in",
            SetupError::AlreadySetup => "already-setup",
            SetupError::Passphrase(PassphraseError::TooShort) => "passphrase-too-short",
            SetupError::Passphrase(PassphraseError::TooCommon) => "passphrase-too-common",
            SetupError::PassphraseIsPassword => "passphrase-is-password",
            SetupError::AccountChanged => "account-changed",
            SetupError::Network => "network",
            SetupError::VaultExists => "vault-exists",
            SetupError::PersistFailed => "persist-failed",
            SetupError::BadCredentials => "bad-credentials",
            SetupError::TotpRequired => "totp-required",
            SetupError::ReauthRequired => "reauth-required",
            SetupError::TooLarge => "too-large",
            SetupError::EmailUnconfirmed => "email-unconfirmed",
            SetupError::PremiumRequired => "premium-required",
        }
    }
}

/// Why an unlock did not open the vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockError {
    /// The secret opens nothing here, or a later change took the unlock's place.
    Refused,
    /// This device holds no vault and the server could not be asked: the secret may be right.
    Unreachable,
    /// This device is not signed in, or no longer: the server ended its session when asked. The
    /// secret may be right.
    SignedOut,
}

/// Which secret an unlock tries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secret {
    Passphrase,
    /// Normalized before deriving (#774): case, dashes and confusable letters.
    Recovery,
}

struct Inner {
    vmk: Option<Vmk>,
    /// Bumped whenever `vmk` is set or dropped: a round compares it, never the key.
    vmk_gen: u64,
    envelope: Option<Value>,
    /// The last synced payload: the merge's common ancestor and the anti-rollback reference.
    base: Option<Value>,
    /// A config written for this vault that the app has not said is saved.
    unsaved: Option<Unsaved>,
    last_rev: u64,
    /// The VMK sealed by this device's keystore, when trusted.
    device_wrap: Option<String>,
    /// This device in the vault's lineage, from its first push there.
    device: Option<String>,
    /// The signed-in account.
    account: Option<String>,
    /// The account the vault in memory belongs to.
    bound: Option<String>,
    state: SyncState,
    last_focus_sync_at: Option<u64>,
    /// The clashes the user has not looked at yet ([`SyncManager::conflicts_seen`]): the base
    /// moved past them, so the next merge sees none, and every round's state still says them.
    unseen: Vec<Conflict>,
    /// What the last memory round said, carried into every state.
    memory: Option<MemoryState>,
    /// The memory folders the last memory round synced, each as it was when that round read it
    /// ([`MemoryDisk::signature`]): what [`SyncManager::memory_tick`] compares.
    notes_seen: Vec<(PathBuf, trunkr_pulse::memory::sync::Signature)>,
    /// The theme files whose write failed (#943): a round offers them as written until they are.
    theme_failed: Failed,
}

impl Inner {
    fn set_vmk(&mut self, vmk: Option<Vmk>) {
        self.vmk = vmk;
        self.vmk_gen += 1;
    }

    /// Drops every piece of the vault in memory (the key is wiped on drop); the disk is the
    /// caller's.
    fn wipe(&mut self) {
        self.set_vmk(None);
        self.envelope = None;
        self.base = None;
        self.unsaved = None;
        self.last_rev = 0;
        self.device_wrap = None;
        self.device = None;
        self.bound = None;
        self.unseen.clear();
        self.memory = None;
        self.notes_seen.clear();
        self.theme_failed.clear();
    }

    /// The base the store may hold.
    fn stored_base(&self) -> Option<&Value> {
        match &self.unsaved {
            Some(u) => u.base.as_ref(),
            None => self.base.as_ref(),
        }
    }

    /// The answer to the last write. Saved: nothing is unsaved any more. Changed: the config never
    /// got it, so the base goes back to the one before (it holds what the write brought in, which
    /// the config lacks: a merge against it would read that as deleted here).
    fn answered(&mut self, answer: Written) {
        let unsaved = self.unsaved.take();
        if answer == Written::Changed
            && let Some(u) = unsaved
        {
            self.base = u.base;
        }
    }

    /// Takes in an answer to the last write that came after its wait, if one did.
    fn take_late(&mut self) -> Option<Written> {
        let late = self.unsaved.as_ref().and_then(|u| u.late.as_ref());
        let answer = late.and_then(|s| s.try_recv().ok())?;
        self.answered(answer);
        Some(answer)
    }

    /// After the wait for a write's `saved`: its `answer`, or none yet, which may still come.
    fn settle(&mut self, saved: Saved, answer: Option<Written>) {
        match answer {
            Some(answer) => self.answered(answer),
            None => {
                if let Some(u) = &mut self.unsaved {
                    u.late = Some(saved);
                }
            }
        }
    }
}

/// See [`Inner::unsaved`].
struct Unsaved {
    /// The base before the oldest such write: what the store holds meanwhile. The base in memory
    /// would, after a quit, read what the config on disk lacks as deletions.
    base: Option<Value>,
    /// The last write's answer, once its wait ran out.
    late: Option<Saved>,
}

pub struct SyncManager {
    deps: SyncDeps,
    inner: Mutex<Inner>,
    /// Serializes `sync_now`, `disable` and `reset_vault`.
    chain: Mutex<()>,
}

/// A vault a secret has just opened. `foreign` = not the one in the local store (a reset elsewhere
/// replaced it, #771).
struct Opened {
    vmk: Vmk,
    envelope: Value,
    rev: u64,
    foreign: bool,
}

/// What a reconciled round publishes and reports.
struct Round {
    merged: Value,
    conflicts: Vec<Conflict>,
    areas: AreaFacts,
    unavailable: Vec<String>,
    /// What the pushed payload says of where it comes from, but for this push itself.
    lineage: Lineage,
    /// The areas this round kept off: their base stays as it was.
    off: Vec<Area>,
    /// A union round (a config reset): the base it replaces is no ancestor of this config.
    union: bool,
    /// The save of the config this round wrote; `None` when it wrote none.
    saved: Option<Saved>,
    /// The themes folder could not be read: the base keeps its theme files as they were (#943).
    themes_unread: bool,
    /// The theme files whose write failed here, or that this device refuses: each keeps its base
    /// entry (#943).
    themes_failed: BTreeSet<String>,
}

impl Round {
    /// `next` as the base after this round, each area kept off keeping `prev`'s (after a union
    /// an empty one: as an ancestor, the old one would read the reset config as deletions), and
    /// only the fields this build knows: a later build finds no base for its own and merges them
    /// as adds, never as deletes (#943).
    /// The theme files of a folder this round could not read, or whose write failed, keep
    /// `prev`'s entries: the next round sees the vault's change again and never reads the older
    /// file here as an edit (#943).
    fn base(&self, next: Value, prev: Option<&Value>) -> Value {
        let prev = prev.filter(|_| !self.union);
        let mut next = payload::known_only(payload::freeze_off(next, prev, &self.off));
        let was = prev.and_then(|p| p.get(themes::FIELD));
        let kept = if self.themes_unread {
            was.cloned()
        } else if self.themes_failed.is_empty() {
            return next;
        } else {
            let now = theme_list(Some(&next));
            Some(themes::next_base(theme_list(prev), now, &self.themes_failed).into())
        };
        if let Some(o) = next.as_object_mut() {
            match kept {
                Some(list) => o.insert(themes::FIELD.into(), list),
                None => o.shift_remove(themes::FIELD),
            };
        }
        next
    }
}

/// The theme files of a payload, or none.
fn theme_list(p: Option<&Value>) -> &[Value] {
    p.map(|p| payload::list(p, themes::FIELD)).unwrap_or_default()
}

/// The Themes row's count of files that stay on this device (#943).
fn kept_here(areas: &mut AreaFacts, read: Option<&ThemeRead>) {
    if let Some(read) = read {
        areas[Area::Themes as usize].kept_here = read.kept.total();
    }
}

/// What a round read of this device's theme files (#943).
struct ThemeRead {
    /// The folder's files; `None`: it could not be read, so nothing is written.
    offers: Option<Vec<Offer>>,
    /// The writes that failed before and are still to do.
    retry: Vec<String>,
    kept: KeptHere,
    /// The vault's entries this device refuses ([`themes::passed`]): like a failed write, each
    /// keeps its base entry, as it was never written here.
    passed: BTreeSet<String>,
}

impl ThemeRead {
    /// The ids whose base entry stays as it was after this round, `failed` the writes that did.
    fn unsynced(&self, failed: &Failed) -> BTreeSet<String> {
        failed.keys().chain(&self.passed).cloned().collect()
    }
}

enum Step {
    Done,
    Retry,
}

/// A step that failed in a way only a bug or a corrupt blob produces; reported as `internal`.
struct Internal;

fn updated_at(p: &Value) -> f64 {
    p.get("updatedAt").and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// Equal apart from the stamps, with the sessions compared by WHICH accounts have one (a token
/// refresh changes the content and must not cause a push). Order does not count either: a merge
/// keeps each device's own, so two devices that each added an entry would otherwise push their
/// order at each other on every round, for ever. Can only under-report equality of what entries
/// hold, never equate two that differ.
fn same_content(a: &Value, b: &Value) -> bool {
    let norm = |p: &Value| {
        // A later build's field passes on unread: it changes nothing here (#943).
        let mut p = payload::known_only(p.clone());
        if let Some(o) = p.as_object_mut() {
            let mut ids: Vec<String> = o
                .get("claudeSessions")
                .and_then(Value::as_object)
                .map(|s| s.keys().cloned().collect())
                .unwrap_or_default();
            // JavaScript's default sort: by UTF-16 code units.
            ids.sort_by(|x, y| x.encode_utf16().cmp(y.encode_utf16()));
            o.insert("updatedAt".into(), 0.into());
            o.insert("schema".into(), 0.into());
            o.insert("claudeSessions".into(), ids.into());
            if let Some(settings) = o.get_mut("settings").and_then(Value::as_object_mut) {
                settings.sort_keys();
            }
            for list in payload::LISTS {
                if let Some(entries) = o.get_mut(list).and_then(Value::as_array_mut) {
                    entries.sort_by_cached_key(to_compact::<Value>);
                }
            }
            o.sort_keys();
        }
        to_compact(&p)
    };
    norm(a) == norm(b)
}

/// The app's answer, if it came within [`SAVE_WAIT`].
fn answer_in_time(saved: &Saved) -> Option<Written> {
    saved.recv_timeout(SAVE_WAIT).ok()
}

fn parse_envelope(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// The decrypted, parsed payload; `Err` on a failed decrypt or a body that is not JSON.
fn open_payload(envelope: &Value, vmk: &Vmk) -> Result<Value, VaultError> {
    let plain = vault::decrypt_payload(envelope, vmk)?;
    serde_json::from_slice(&plain).map_err(|_| VaultError::Malformed)
}

fn same_salts(a: &Value, b: &Value) -> bool {
    a.get("saltPass") == b.get("saltPass") && a.get("saltRecovery") == b.get("saltRecovery")
}

/// `remote` with `own`'s key wraps. No client changes a wrap without new salts, and the payload's
/// seal does not cover them: wraps swapped under the same salts (a server, a damaged blob) must
/// neither reach this device's store nor be pushed back as its own.
fn with_own_wraps(mut remote: Value, own: &Value) -> Value {
    if let Some(r) = remote.as_object_mut() {
        for key in ["wrapPass", "wrapRecovery"] {
            if let Some(wrap) = own.get(key) {
                r.insert(key.into(), wrap.clone());
            }
        }
    }
    remote
}

impl SyncManager {
    /// Adopts nothing: the account is not known yet. [`SyncManager::set_account`] adopts its store.
    pub fn new(deps: SyncDeps) -> SyncManager {
        SyncManager {
            deps,
            inner: Mutex::new(Inner {
                vmk: None,
                vmk_gen: 0,
                envelope: None,
                base: None,
                unsaved: None,
                last_rev: 0,
                device_wrap: None,
                device: None,
                account: None,
                bound: None,
                state: SyncState::of(Status::Off),
                last_focus_sync_at: None,
                unseen: Vec::new(),
                memory: None,
                notes_seen: Vec::new(),
                theme_failed: Failed::new(),
            }),
            chain: Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> u64 {
        (self.deps.now)()
    }

    pub fn state(&self) -> SyncState {
        self.lock().state.clone()
    }

    fn emit(&self, inner: &mut Inner, mut next: SyncState) {
        next.trusted = inner.device_wrap.is_some();
        next.memory = inner.memory.clone();
        if inner.vmk.is_some() {
            let config = self.marks_view((self.deps.read_config)(), inner);
            next.foreign = self.foreign_in(inner, &config);
            next.held_back = self.held_back_in(inner, &config, next.foreign.len());
        }
        inner.state = next;
        (self.deps.on_state)(&inner.state);
    }

    /// The lock, while the round that started at `vmk_gen` still owns the vault.
    fn lock_if(&self, vmk_gen: u64) -> Option<MutexGuard<'_, Inner>> {
        let inner = self.lock();
        (inner.vmk_gen == vmk_gen).then_some(inner)
    }

    /// The lock, while `owner` is still the signed-in account.
    fn lock_for(&self, owner: &str) -> Option<MutexGuard<'_, Inner>> {
        let inner = self.lock();
        (inner.account.as_deref() == Some(owner)).then_some(inner)
    }

    /// `config` with the theme files a round lays in (#943): of them too, those another account's
    /// sync brought in are held back and asked about.
    fn marks_view(&self, config: Config, inner: &Inner) -> Config {
        self.view(config, inner.base.as_ref(), None, &inner.theme_failed).0
    }

    /// The entries of `config` held back from the signed-in account's vault: another account's
    /// sync brought them in, and its last synced payload does not have them. None of an area kept
    /// off, as the app leaves that area of a written config as it is (Remove could not take them
    /// out).
    fn foreign_in(&self, inner: &Inner, config: &Config) -> Vec<Entry> {
        let Some(account) = &inner.account else { return Vec::new() };
        let off = report::off_areas(config);
        self.deps.origins.foreign(config, account, inner.base.as_ref(), &off)
    }

    /// How many entries a push holds back besides the `foreign` ones [`SyncManager::foreign_in`]
    /// found: none unless the marks are unknown ([`Origins::held`], #858).
    fn held_back_in(&self, inner: &Inner, config: &Config, foreign: usize) -> usize {
        let Some(account) = &inner.account else { return 0 };
        let off = report::off_areas(config);
        let held = self.deps.origins.held(config, account, inner.base.as_ref(), None, &off);
        held.len().saturating_sub(foreign)
    }

    /// What the pick leaves out: [`SyncManager::foreign_in`], but Settings kept off still go into
    /// a new vault, so their port forwards are held all the same; while the marks are unknown,
    /// more ([`Origins::held`], #858), but nothing `pulled` has, the vault this round merges with.
    fn held(&self, config: &Config, pulled: Option<&Value>) -> Vec<Entry> {
        let inner = self.lock();
        let Some(account) = &inner.account else { return Vec::new() };
        let mut off = report::off_areas(config);
        off.retain(|&a| a != Area::Settings);
        self.deps.origins.held(config, account, inner.base.as_ref(), pulled, &off)
    }

    /// Takes a store into memory: envelope, base, revision, owner, and on a trusted device with a
    /// keystore the unwrapped VMK, so it starts unlocked. A base that does not validate is dropped
    /// (as an ancestor it would read missing lists as deletions, and the rollback check would
    /// compare against nothing); the next round makes a new one.
    fn adopt_store(&self, inner: &mut Inner, s: VaultStore) {
        inner.envelope = Some(s.envelope);
        inner.base = serde_json::from_str::<Value>(&s.base).ok().filter(payload::validate);
        inner.last_rev = s.last_rev;
        inner.device = s.device;
        inner.bound = Some(s.account).filter(|a| !a.is_empty());
        inner.device_wrap = None;
        inner.set_vmk(None);
        if let Some(wrap) = s.wrap_device
            && self.deps.secrets.available()
            && let Some(vmk) = self.unwrap_device(&wrap)
        {
            inner.set_vmk(Some(vmk));
            inner.device_wrap = Some(wrap);
            inner.state = SyncState { trusted: true, ..SyncState::of(Status::Synced) };
            return;
        }
        // No wrap, or one this keystore cannot open (rotated, corrupt): the user unlocks.
        inner.state = SyncState::of(Status::Locked);
    }

    fn unwrap_device(&self, wrap: &str) -> Option<Vmk> {
        let b64 = self.deps.secrets.decrypt(wrap)?;
        let bytes = Zeroizing::new(STANDARD.decode(b64.as_bytes()).ok()?);
        Vmk::from_bytes(&bytes)
    }

    fn wrap_device(&self, vmk: &Vmk) -> Option<String> {
        let b64 = Zeroizing::new(STANDARD.encode(vmk.as_bytes()));
        self.deps.secrets.encrypt(&b64)
    }

    /// A trusted device stays trusted, on the new key `vmk`; without a keystore it no longer is.
    fn rewrap_device(&self, inner: &mut Inner, vmk: &Vmk) {
        if inner.device_wrap.is_some() {
            inner.device_wrap =
                if self.deps.secrets.available() { self.wrap_device(vmk) } else { None };
        }
    }

    /// Binds sync to the signed-in account (`None` = signed out). Another account's vault is
    /// dropped from memory and never synced as this one; this account's own store is adopted, and
    /// without one sync is simply off for it. Signing out keeps the store for the account's
    /// return. The same account again changes nothing (a re-proof re-emits the auth state).
    pub fn set_account(&self, email: Option<&str>) {
        let mut inner = self.lock();
        if inner.account.as_deref() == email {
            return;
        }
        inner.account = email.map(Into::into);
        let Some(email) = email else {
            let held = inner.envelope.is_some() || inner.vmk.is_some();
            inner.wipe();
            if held || inner.state.status != Status::Off {
                self.emit(&mut inner, SyncState::of(Status::Off));
            }
            return;
        };
        if inner.envelope.is_some() && inner.bound.as_deref().is_some_and(|b| b != email) {
            inner.wipe();
        }
        if inner.envelope.is_none() {
            match self.deps.vaults.load(email) {
                Some(s) => {
                    self.adopt_store(&mut inner, s);
                    (self.deps.on_state)(&inner.state);
                }
                // Not "no vault": off would offer the first unlock, whose union has no base and
                // brings back everything deleted elsewhere (#257). A restart or a new sign-in
                // reads it again; disabling gives it up.
                None if self.deps.vaults.present(email) => {
                    let unreadable = SyncState::noted(Status::Error, Note::StoreUnreadable);
                    self.emit(&mut inner, unreadable);
                }
                None => self.emit(&mut inner, SyncState::of(Status::Off)),
            }
        }
    }

    /// Writes the vault in memory into its OWNER's store (never the signed-in account's). An
    /// unbound vault is never written.
    fn persist(&self, inner: &mut Inner) -> io::Result<()> {
        inner.take_late();
        let (Some(envelope), Some(bound)) = (&inner.envelope, &inner.bound) else { return Ok(()) };
        let base = to_compact(inner.stored_base().unwrap_or(&Value::Null));
        self.deps.vaults.save(&VaultStore {
            account: bound.clone(),
            envelope: envelope.clone(),
            base: Zeroizing::new(base),
            last_rev: inner.last_rev,
            wrap_device: inner.device_wrap.clone(),
            device: inner.device.clone(),
        })
    }

    /// `config` with this device's theme files laid in as the payload's `themes` (#943), while it
    /// syncs them, and what it read of them: a list only the round sees, never the config file.
    /// `base` and `theirs` settle what cannot be offered (`themes::mine`), `failed` the writes
    /// still to do. An unreadable folder has no say: the vault's list as it is, or none.
    fn view(
        &self,
        mut config: Config,
        base: Option<&Value>,
        theirs: Option<&Value>,
        failed: &Failed,
    ) -> (Config, Option<ThemeRead>) {
        let Some(disk) = &self.deps.themes else { return (config, None) };
        if report::off_areas(&config).contains(&Area::Themes) {
            return (config, None);
        }
        // A folder that cannot be listed gets nothing written either; the app makes it at start.
        let offers = disk.offer();
        let (shown, retry) = match &offers {
            Some(o) => themes::as_written(o, theme_list(theirs), failed),
            None => (Vec::new(), Vec::new()),
        };
        let passed = match &offers {
            Some(_) => themes::passed(&shown, theme_list(theirs)),
            None => BTreeSet::new(),
        };
        let shown = offers.is_some().then_some(&shown[..]);
        let (mine, kept) = themes::mine(shown, theme_list(base), theme_list(theirs));
        if offers.is_some() || theirs.is_some_and(|t| t.get(themes::FIELD).is_some()) {
            config.insert(themes::FIELD.into(), mine.into());
        }
        (config, Some(ThemeRead { offers, retry, kept, passed }))
    }

    /// Writes `merged`'s theme files here (#943): what `mine` lacks of them and the writes still
    /// to do. What fails is kept with its file as it was; a folder that could not be read gets
    /// nothing.
    fn write_themes(&self, read: &ThemeRead, mine: &Value, merged: &Value) -> Failed {
        let mut failed = Failed::new();
        let (Some(disk), Some(offers)) = (&self.deps.themes, &read.offers) else { return failed };
        let todo = themes::writes(theme_list(Some(mine)), theme_list(Some(merged)), &read.retry);
        for (id, text) in todo {
            if let Err(e) = disk.write(&id, text.as_deref()) {
                log::warn!("sync: a theme file was not written: {e}");
                let was = offers.iter().find(|o| o.id == id).cloned();
                failed.insert(id, was);
            }
        }
        failed
    }

    /// What this device syncs: each secret decrypted by the keystore, left out where it cannot
    /// be read (no keystore, another device's, a legacy `plain:` value). A list or the logins the
    /// config keeps off are left out unread, so their secrets are never decrypted. Its settings
    /// stay in: they hold no secret, and a new vault needs settings, or every device that unlocks
    /// it would take empty ones; a round holds them back (`hold_off`). Another account's entries
    /// are left out too ([`SyncManager::held`]); `pulled` is the vault the pick is merged with.
    fn pick(&self, config: &Config, pulled: Option<&Value>) -> Value {
        let off = report::off_areas(config);
        let mut kept = origin::without(config, &self.held(config, pulled));
        for key in off.iter().filter(|&&a| a != Area::Settings).flat_map(|a| a.fields()) {
            kept.shift_remove(key);
        }
        // With Claude accounts off, `payload::pick` finds no login to read a session for, and
        // `seed_sessions` seeds none: the logins neither go out nor come in (#395).
        let logins = !off.contains(&Area::ClaudeSessions);
        let secrets = &self.deps.secrets;
        let unwrap = |enc: &str| {
            if !secrets.available() {
                return None;
            }
            secrets.decrypt(enc).map(|s| s.to_string())
        };
        let session = |id: &str| if logins { (self.deps.read_session)(id) } else { None };
        payload::pick(&kept, self.now(), unwrap, session)
    }

    /// `config` with `payload` applied, each secret encrypted for THIS device; the areas `config`
    /// keeps off, and the entries the pick held back, stay as they are. Without a keystore nothing
    /// is re-wrapped and no secret in the clear reaches the config.
    fn apply(&self, config: &Config, payload: &Value) -> (Config, bool) {
        let available = self.deps.secrets.available();
        let rewrap = |plain: &str| if available { self.deps.secrets.encrypt(plain) } else { None };
        let mut applied = payload::apply(config, payload, rewrap);
        // A view's theme files become the merge's, as the round writes them (#943).
        if config.contains_key(themes::FIELD)
            && let Some(merged) = payload.get(themes::FIELD)
        {
            applied.insert(themes::FIELD.into(), merged.clone());
        }
        // What the pick held is what `payload` lacks of it: what the pulled vault had, it has.
        let applied = origin::put_back(applied, config, &self.held(config, Some(payload)));
        (payload::keep_off(applied, config, &report::off_areas(config)), !available)
    }

    /// Seeds the payload's logins of the login accounts in `applied`, the config this round
    /// writes, unless this round keeps them `off`, or Claude accounts with them: the logins sit
    /// under the accounts (#395), so with those off no login comes in, as none goes out.
    fn seed_sessions(&self, payload: &Value, applied: &Config, off: &[Area]) {
        if off.contains(&Area::ClaudeSessions) || off.contains(&Area::ClaudeAccounts) {
            return;
        }
        let Some(sessions) = payload.get("claudeSessions").and_then(Value::as_object) else {
            return;
        };
        let accounts = applied.get("claudeAccounts").and_then(Value::as_array);
        let login = |id: &str| {
            accounts
                .into_iter()
                .flatten()
                .any(|a| a["kind"] == "login" && a["id"].as_str() == Some(id))
        };
        for (id, content) in sessions {
            if let Some(content) = content.as_str()
                && login(id.as_str())
            {
                (self.deps.seed_session)(id, content);
            }
        }
    }

    /// Hands `applied`, made from `before`, to the app; until it says the config is saved, the
    /// store keeps the base `prev` (or an older one still unsaved), and the base goes back to that
    /// one if it says the config changed instead. An earlier write still unanswered keeps its own,
    /// older base, safe whatever its answer says (taken in here, a "changed" would leave `prev` as
    /// this write's, and the config may lack what `prev` holds). What it brings in is marked as
    /// the account's.
    fn write(
        &self,
        inner: &mut Inner,
        before: &Config,
        mut applied: Config,
        prev: Option<Value>,
    ) -> Saved {
        if let Some(account) = &inner.account {
            self.deps.origins.record(before, &applied, account);
        }
        // The theme files a view laid in are the round's own writes, never the config's (#943).
        let mut before = before.clone();
        before.shift_remove(themes::FIELD);
        applied.shift_remove(themes::FIELD);
        let base = inner.unsaved.take().map_or(prev, |u| u.base);
        inner.unsaved = Some(Unsaved { base, late: None });
        (self.deps.write_config)(&before, applied)
    }

    /// The per-area facts of a round, and the labels of entries whose folder this device lacks. A
    /// folder re-linked here is probed where it lives here.
    fn area_facts(
        &self,
        merged: &Value,
        mine: &Value,
        conflicts: &[Conflict],
    ) -> (AreaFacts, Vec<String>) {
        let config = (self.deps.read_config)();
        // An area kept off holds the vault's entries, not this device's: nothing to say about it,
        // and no folder to probe (a dead mapped drive blocks each probe for seconds).
        let off = report::off_areas(&config);
        let exists = &self.deps.exists_path;
        let label = |v: Option<&Value>| {
            v.map(|v| v.as_str().map_or_else(|| js_string(v), Into::into)).unwrap_or_default()
        };
        let mut missing: Vec<(Area, String)> = Vec::new();
        let mut check = |area: Area, path: Option<&str>, key: String, name: String| {
            let Some(path) = path.filter(|p| !p.is_empty() && !off.contains(&area)) else { return };
            if !exists(effective_path(&config, path, &key)) {
                missing.push((area, name));
            }
        };
        for w in payload::list(merged, "workspaces") {
            let id = w.get("id").and_then(Value::as_str).unwrap_or_default();
            check(
                Area::Workspaces,
                w.get("rootCwd").and_then(Value::as_str),
                ws_link_key(id),
                label(w.get("name")),
            );
        }
        for f in payload::list(merged, "favorites") {
            let path = f.get("path").and_then(Value::as_str);
            // A legacy favorite's label IS its path: the folder's name instead, so no path ever
            // reaches the report.
            let name = match (f.get("label").and_then(Value::as_str), path) {
                (Some(l), Some(p)) if l == p => label_from_cwd(p),
                _ => label(f.get("label")),
            };
            check(Area::Favorites, path, fav_link_key(path.unwrap_or_default()), name);
        }
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        let ssh: &[Value] = if off.contains(&Area::SshProfiles) {
            &[]
        } else {
            payload::list(merged, "sshProfiles")
        };
        for s in ssh {
            // As a launch reads it: this device's own key file where it has one (#569), `~` is
            // this device's home, a `.pub` is an agent-held key.
            let s = &with_device_key(s, config.get("settings"));
            let file = s.get("identityFile").and_then(Value::as_str).filter(|f| !f.is_empty());
            let there = |f: &str| {
                identity_file_on_disk(f, &home, |p| p.to_str().is_some_and(|p| exists(p)))
            };
            if file.is_some_and(|f| !there(f)) {
                missing.push((Area::SshProfiles, label(s.get("name"))));
            }
        }
        let unavailable = missing.iter().map(|(_, l)| l.clone()).collect();
        let mut areas = report::facts(&FactsInput {
            merged,
            mine,
            config: &config,
            conflicts,
            missing_paths: &missing,
            keystore: self.deps.secrets.available(),
        });
        // The logins sit under the accounts (#395): with those off, they do not sync either.
        let accounts_off = off.contains(&Area::ClaudeAccounts);
        for area in off.iter().copied().chain(accounts_off.then_some(Area::ClaudeSessions)) {
            areas[area as usize] = AreaFact { off: true, ..AreaFact::default() };
        }
        (areas, unavailable)
    }

    fn new_vault(&self, passphrase: &str, payload: &Value) -> (Zeroizing<String>, Value, Vmk) {
        let recovery = generate_recovery_key();
        let plain = Zeroizing::new(to_compact(payload));
        let (envelope, vmk) = vault::create(passphrase, &recovery, plain.as_bytes());
        (recovery, envelope, vmk)
    }

    /// Turns sync on for this device: a fresh vault sealed under the passphrase and a one-time
    /// recovery key (returned once, never stored), then the first upload. Refused signed out, on
    /// a device that has a vault (disable first), for a weak passphrase (only here and in the
    /// reset, never on unlock), and when the server holds a vault already or cannot be asked.
    pub fn setup(&self, passphrase: &str) -> Result<Zeroizing<String>, SetupError> {
        let owner = {
            let inner = self.lock();
            let owner = inner.account.clone().ok_or(SetupError::NotSignedIn)?;
            if inner.envelope.is_some() {
                return Err(SetupError::AlreadySetup);
            }
            owner
        };
        if let Some(e) = passphrase_error(passphrase) {
            return Err(SetupError::Passphrase(e));
        }
        // A fresh device does not know of a vault another device made: minting a second one
        // would orphan the server's and leave this device unable to sync forever.
        let existing = self.deps.api.get();
        if self.lock_for(&owner).is_none() {
            return Err(SetupError::AccountChanged);
        }
        match existing {
            SyncGet::Empty => {}
            SyncGet::Vault { .. } => return Err(SetupError::VaultExists),
            SyncGet::Network | SyncGet::Unauthorized => return Err(SetupError::Network),
        }
        let payload = self.pick(&(self.deps.read_config)(), None);
        let (recovery, envelope, vmk) = self.new_vault(passphrase, &payload);
        {
            let Some(mut inner) = self.lock_for(&owner) else {
                return Err(SetupError::AccountChanged);
            };
            // An unlock or a second setup that landed meanwhile keeps its vault.
            if inner.envelope.is_some() {
                return Err(SetupError::AlreadySetup);
            }
            inner.set_vmk(Some(vmk));
            inner.envelope = Some(envelope);
            inner.base = Some(payload);
            inner.last_rev = 0;
            inner.bound = Some(owner.clone());
            // A vault that cannot be stored is no vault: its recovery key was never shown.
            if self.persist(&mut inner).is_err() {
                inner.wipe();
                self.emit(&mut inner, SyncState::of(Status::Off));
                return Err(SetupError::PersistFailed);
            }
        }
        self.sync_now();
        let Some(mut inner) = self.lock_for(&owner) else { return Err(SetupError::AccountChanged) };
        // Another device of this account set up between our pull and our push (#233): our key
        // cannot open the server's vault. Roll the orphan back and send the user to unlock.
        let lost = inner.state.status == Status::Error
            || (inner.state.status == Status::Locked && inner.state.note == Some(Note::VaultReset));
        if lost {
            // Not every failed first upload is that race: the server may have refused this one.
            // (A 401 ended the session, so it is `AccountChanged` above; this is a 403, which can
            // be infrastructure, and reads as the same 403 on the pull does.)
            let error = match inner.state.note {
                Some(Note::PayloadTooLarge) => SetupError::TooLarge,
                Some(Note::Unauthorized) => SetupError::Network,
                Some(Note::EmailUnconfirmed) => SetupError::EmailUnconfirmed,
                Some(Note::PremiumRequired) => SetupError::PremiumRequired,
                _ => SetupError::VaultExists,
            };
            inner.wipe();
            self.deps.vaults.clear(&owner);
            self.emit(&mut inner, SyncState::of(Status::Off));
            return Err(error);
        }
        Ok(recovery)
    }

    /// The way out for a user who lost both the passphrase and the recovery key (#605): proves the
    /// account password, then publishes a brand-new vault from this device's config. Recovers
    /// nothing; it restores the ability to sync, and works from a locked vault. Publishes BEFORE
    /// adopting: a failed push changes nothing anywhere.
    pub fn reset_vault(
        &self,
        password: &str,
        passphrase: &str,
    ) -> Result<Zeroizing<String>, SetupError> {
        let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
        let owner = self.lock().account.clone().ok_or(SetupError::NotSignedIn)?;
        if let Some(e) = passphrase_error(passphrase) {
            return Err(SetupError::Passphrase(e));
        }
        // Only here is the password known (setup runs on a session): a vault under it is no
        // secret from the server.
        if passphrase == password {
            return Err(SetupError::PassphraseIsPassword);
        }
        match (self.deps.reauthenticate)(password) {
            Proof::Ok => {}
            Proof::TotpRequired => return Err(SetupError::TotpRequired),
            Proof::BadCredentials => return Err(SetupError::BadCredentials),
            Proof::Network | Proof::ServerError => return Err(SetupError::Network),
        }
        if self.lock_for(&owner).is_none() {
            return Err(SetupError::AccountChanged);
        }
        let payload = self.pick(&(self.deps.read_config)(), None);
        let (recovery, envelope, vmk) = self.new_vault(passphrase, &payload);
        // The new vault's notes are empty, so no device takes the old vault's for its own; each
        // keeps what it has and joins it under the new vault.
        let memory =
            self.deps.memory.as_ref().and_then(|_| empty_notes(&envelope, &vmk, self.now()));
        let res = self.deps.api.reset(&to_compact(&envelope), memory.as_deref());
        let Some(mut inner) = self.lock_for(&owner) else { return Err(SetupError::AccountChanged) };
        let rev = match res {
            SyncReset::Stored { rev } => rev,
            SyncReset::ReauthRequired => return Err(SetupError::ReauthRequired),
            SyncReset::Network => return Err(SetupError::Network),
            SyncReset::Unauthorized => return Err(SetupError::NotSignedIn),
            SyncReset::TooLarge => return Err(SetupError::TooLarge),
            SyncReset::EmailUnconfirmed => return Err(SetupError::EmailUnconfirmed),
            SyncReset::PremiumRequired => return Err(SetupError::PremiumRequired),
        };
        self.rewrap_device(&mut inner, &vmk);
        inner.set_vmk(Some(vmk));
        inner.envelope = Some(envelope);
        // Picked from the config, so no write is waited for; one of the old vault is no ancestor.
        inner.base = Some(payload);
        inner.unsaved = None;
        // A write the old vault asked for is none of the new one's: tried again, it would delete.
        inner.theme_failed.clear();
        inner.last_rev = rev;
        inner.bound = Some(owner);
        // The server holds the new vault already and the other devices lock onto it: a store that
        // cannot be written costs only this reset's survival across a restart, as in `unlock`,
        // and the new recovery key must still reach the user.
        let _ = self.persist(&mut inner);
        let synced =
            SyncState { last_synced_at: Some(self.now()), ..SyncState::of(Status::Synced) };
        self.emit(&mut inner, synced);
        Ok(recovery)
    }

    /// Unlocks the vault with the passphrase or the recovery key: the local envelope when this
    /// device has one, else the server's. A first unlock (no merge base) unions this device's
    /// config with the vault: nothing local is deleted, settings come from the vault. `false` on
    /// a wrong secret, with nothing changed; never a passphrase rule here (old vaults must open).
    pub fn unlock(&self, secret: &str, kind: Secret) -> bool {
        self.try_unlock(secret, kind).is_ok()
    }

    /// [`SyncManager::unlock`], with why it did not.
    pub fn try_unlock(&self, secret: &str, kind: Secret) -> Result<(), UnlockError> {
        use UnlockError::{Refused, SignedOut};
        let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
        let owner = self.lock().account.clone().ok_or(SignedOut)?;
        if self.lock().state.note == Some(Note::StoreUnreadable) {
            return Err(Refused);
        }
        let proof = match kind {
            Secret::Recovery => normalize_recovery_key(secret),
            Secret::Passphrase => Zeroizing::new(secret.to_owned()),
        };
        let derive = |e: &Value| match kind {
            Secret::Passphrase => vault::unlock_with_passphrase(e, &proof),
            Secret::Recovery => vault::unlock_with_recovery(e, &proof),
        };
        // A 401 signs this device out before the answer is here.
        let ended = |why| if self.lock().account.is_none() { SignedOut } else { why };
        let opened = self.open_vault(&owner, &derive).map_err(ended)?;
        let mut inner = self.lock_for(&owner).ok_or(Refused)?;
        let payload = match open_payload(&opened.envelope, &opened.vmk) {
            Ok(p) if payload::validate(&p) => p,
            // Decrypted but not a payload this version can read: say so, not "wrong secret".
            Ok(_) => {
                self.emit(&mut inner, SyncState::noted(Status::Error, Note::BadPayload));
                return Err(Refused);
            }
            Err(_) => return Err(Refused),
        };
        self.adopt_opened(&mut inner, opened);
        let mut areas = None;
        let mut no_keystore = false;
        if inner.base.is_none() {
            // Set before the config is written, as the ancestor of the next round.
            inner.base = Some(payload::known_only(payload.clone()));
            let vmk_gen_at = inner.vmk_gen;
            drop(inner);
            let (a, n, saved) =
                self.merge_first_unlock(&owner, vmk_gen_at, &payload).ok_or(Refused)?;
            areas = Some(a);
            no_keystore = n;
            // Changed: the base goes back to none, so the next round joins again.
            let answer = answer_in_time(&saved);
            inner = self.lock_for(&owner).ok_or(Refused)?;
            if inner.vmk_gen != vmk_gen_at {
                return Err(Refused);
            }
            inner.settle(saved, answer);
        }
        // A store that cannot be written loses only this unlock's survival across a restart: the
        // unlock itself stands, and the next round that persists reports the failure.
        let _ = self.persist(&mut inner);
        let state = SyncState {
            last_synced_at: Some(self.now()),
            areas,
            note: no_keystore.then_some(Note::NoKeystore),
            ..SyncState::of(Status::Synced)
        };
        self.emit(&mut inner, state);
        Ok(())
    }

    /// The envelope `derive` opens: the local one, else the server's. On a local envelope that
    /// the secret does not open, the server's is tried once: a reset elsewhere may have replaced
    /// it, and a locked device never pulls to notice (#771).
    fn open_vault(
        &self,
        owner: &str,
        derive: &dyn Fn(&Value) -> Result<Vmk, VaultError>,
    ) -> Result<Opened, UnlockError> {
        use UnlockError::Refused;
        let (local, rev) = {
            let inner = self.lock();
            (inner.envelope.clone(), inner.last_rev)
        };
        let Some(local) = local else {
            let (envelope, rev) = self.pull_for_unlock(owner)?;
            let vmk = derive(&envelope).map_err(|_| Refused)?;
            return Ok(Opened { vmk, envelope, rev, foreign: false });
        };
        if let Ok(vmk) = derive(&local) {
            return Ok(Opened { vmk, envelope: local, rev, foreign: false });
        }
        // Offline, no vault, a blob that is not one, or the same vault (same salts: the secret
        // really is wrong): a plain refusal, nothing said, nothing touched. Saying "offline" here
        // would take the Unlock button away from a user who mistyped while offline.
        let SyncGet::Vault { envelope, rev } = self.deps.api.get() else { return Err(Refused) };
        // Only a check: the caller adopts under its own lock, after checking again.
        drop(self.lock_for(owner).ok_or(Refused)?);
        let fresh = parse_envelope(&envelope).ok_or(Refused)?;
        if same_salts(&fresh, &local) {
            return Err(Refused);
        }
        let vmk = derive(&fresh).map_err(|_| Refused)?;
        Ok(Opened { vmk, envelope: fresh, rev, foreign: true })
    }

    /// The first pull of a device without a local envelope; `Refused` = nothing to unlock (the
    /// state says why where the user needs to know: offline, or a blob that is no envelope).
    fn pull_for_unlock(&self, owner: &str) -> Result<(Value, u64), UnlockError> {
        let pulled = self.deps.api.get();
        let mut inner = self.lock_for(owner).ok_or(UnlockError::Refused)?;
        match pulled {
            SyncGet::Network | SyncGet::Unauthorized => {
                // A device locked by a reset elsewhere has no envelope either: it stays locked,
                // with its reason and its Unlock.
                if inner.state.status != Status::Locked {
                    self.emit(&mut inner, SyncState::of(Status::Offline));
                }
                Err(UnlockError::Unreachable)
            }
            SyncGet::Empty => Err(UnlockError::Refused),
            SyncGet::Vault { envelope, rev } => match parse_envelope(&envelope) {
                Some(e) => Ok((e, rev)),
                None => {
                    self.emit(&mut inner, SyncState::noted(Status::Error, Note::BadPayload));
                    Err(UnlockError::Refused)
                }
            },
        }
    }

    fn adopt_opened(&self, inner: &mut Inner, opened: Opened) {
        if opened.foreign {
            // The base and the trust belonged to the vault that was reset away: as an ancestor the
            // base would read the new vault's missing entries as deletions, and the old wrap would
            // boot into a key that opens nothing. Union-merge instead, and re-wrap the new key.
            inner.base = None;
            inner.unsaved = None;
            self.rewrap_device(inner, &opened.vmk);
        }
        inner.set_vmk(Some(opened.vmk));
        inner.envelope = Some(opened.envelope);
        inner.last_rev = opened.rev;
        inner.bound = inner.account.clone();
    }

    /// A first unlock: this device's config unioned with the vault, settings from the vault, the
    /// vault itself as the new ancestor (so local-only entries go up as additions on the next
    /// round, never come back as deletions). The areas kept off stay as they are on both sides.
    /// `None` when the vault moved meanwhile; else the facts, no keystore, and the save.
    fn merge_first_unlock(
        &self,
        owner: &str,
        vmk_gen_at: u64,
        vault_payload: &Value,
    ) -> Option<(AreaFacts, bool, Saved)> {
        let config = (self.deps.read_config)();
        // Theme files wait for the round after this join (#943): as an area kept off, they pass
        // as the vault has them and their base starts empty, so that round reads none as deleted.
        let mut off = report::off_areas(&config);
        if !off.contains(&Area::Themes) {
            off.push(Area::Themes);
        }
        let mine = self.pick(&config, Some(vault_payload));
        // A secret this device cannot read is no deletion of it (#770), repaired on this side.
        let held = payload::keep_unreadable_secrets(
            &mine,
            &mine,
            vault_payload,
            &config,
            self.deps.secrets.available(),
        );
        let held = payload::hold_off(&held, vault_payload, &off);
        let merged = payload::merge_union(&held, vault_payload, updated_at(&held) as u64)?;
        let (applied, no_keystore) = self.apply(&config, &merged.payload);
        // Held to the end, the write included: a switch must not land between this check and
        // what follows.
        let mut inner = self.lock_for(owner)?;
        if inner.vmk_gen != vmk_gen_at {
            return None;
        }
        // An area kept off was never merged here: its base starts empty, so turned on it reads
        // nothing as deleted.
        inner.base = inner.base.take().map(|b| payload::freeze_off(b, None, &off));
        self.seed_sessions(&merged.payload, &applied, &off);
        // Until it is saved, the store keeps no base, as before this unlock.
        let saved = self.write(&mut inner, &config, applied, None);
        // This union is the round a config reset waits for (#1334).
        if let Some(r) = &self.deps.config_reset {
            r.reconciled(owner);
        }
        drop(inner);
        // Not under the lock: it probes folders, and a dead mapped drive blocks each probe for
        // seconds, which a sign-out or a switch would wait for (#896).
        let (areas, _) = self.area_facts(&merged.payload, &mine, &merged.conflicts);
        Some((areas, no_keystore, saved))
    }

    /// The user's answer about `shown`, the entries [`SyncState::foreign`] listed for `owner`; of
    /// them, only those still held count, and nothing once `owner` is no longer signed in. Kept,
    /// they are this account's from now on and go up with the round that follows. Removed, they
    /// are deleted from this device only: every other account's merge base here forgets them, so
    /// that account's vault brings them back as additions instead of reading a deletion. `false`:
    /// Remove refused, as a store here could not forget them; they stay, held.
    pub fn settle_foreign(&self, owner: &str, shown: &[Entry], keep: bool) -> bool {
        {
            // Between rounds: one that read the config before would put the removed entries back.
            let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
            let raw = (self.deps.read_config)();
            // Held to the end: an account signed in meanwhile would load a base edited only after.
            let Some(inner) = self.lock_for(owner) else { return true };
            let config = self.marks_view(raw.clone(), &inner);
            let held = self.foreign_in(&inner, &config);
            let held: Vec<Entry> = held.into_iter().filter(|e| shown.contains(e)).collect();
            if held.is_empty() {
                return true;
            }
            if keep {
                self.deps.origins.claim(&held, owner);
            } else {
                let forgotten = self.deps.vaults.edit_bases(owner, &|base| match base {
                    Value::Object(b) => Value::Object(origin::without(&b, &held)),
                    other => other,
                });
                if !forgotten {
                    return false;
                }
                // A theme file is no part of the config: it goes from the folder (#943).
                let files = held.iter().filter(|(l, _)| *l == themes::FIELD);
                for (_, id) in files {
                    let Some(disk) = &self.deps.themes else { break };
                    if let Err(e) = disk.write(id, None) {
                        log::warn!("sync: a theme file from another account was not removed: {e}");
                        return false;
                    }
                }
                // Not a merge: this account's base stays, so no save is waited for.
                drop((self.deps.write_config)(&raw, origin::without(&raw, &held)));
            }
        }
        self.sync_now();
        true
    }

    /// Remembers the VMK on this device, sealed by its keystore, so it starts unlocked. Nothing
    /// without an unlocked vault or a keystore. The write is the whole point, so a failed one
    /// takes the trust back and is returned.
    pub fn trust_device(&self) -> io::Result<()> {
        let mut inner = self.lock();
        if !self.deps.secrets.available() {
            return Ok(());
        }
        let Some(vmk) = &inner.vmk else { return Ok(()) };
        let previous = inner.device_wrap.clone();
        inner.device_wrap = self.wrap_device(vmk);
        if let Err(e) = self.persist(&mut inner) {
            inner.device_wrap = previous;
            return Err(e);
        }
        let state = inner.state.clone();
        self.emit(&mut inner, state);
        Ok(())
    }

    /// Turns sync off on this device: drops the vault and deletes this account's store (with no
    /// vault in memory, the signed-in account's: one it could not read). The server's vault stays;
    /// other devices keep syncing.
    pub fn disable(&self) {
        let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = self.lock();
        let owner = inner.bound.clone().or_else(|| inner.account.clone());
        inner.wipe();
        if let Some(owner) = owner {
            self.deps.vaults.clear(&owner);
        }
        self.emit(&mut inner, SyncState::of(Status::Off));
    }

    /// The window got focus: syncs, unless the last focus sync started under
    /// [`FOCUS_COALESCE_MS`] ago, or the vault was refused for its size (focus changes nothing
    /// about that; a config change or the explicit retry still try).
    pub fn sync_on_focus(&self) {
        {
            let mut inner = self.lock();
            if inner.state.status == Status::Error
                && inner.state.note == Some(Note::PayloadTooLarge)
            {
                return;
            }
            let t = self.now();
            // A clock set back since does not hold the next one off.
            if inner.last_focus_sync_at.is_some_and(|at| t >= at && t - at < FOCUS_COALESCE_MS) {
                return;
            }
            inner.last_focus_sync_at = Some(t);
        }
        self.sync_now();
    }

    /// The user looked at the clashes the state says: the next round's says them no more.
    pub fn conflicts_seen(&self) {
        self.lock().unseen.clear();
    }

    /// The Sync now / Try again button: a round, or, where a failed unlock left a state with no
    /// key behind it (offline, a payload it cannot read), back to where Unlock is on offer: no
    /// round ever ends those. Only the button does this: a focus or a save must not take away
    /// the one thing that says what is wrong.
    pub fn try_again(&self) {
        {
            let mut inner = self.lock();
            let stuck =
                inner.state.status == Status::Offline || inner.state.note == Some(Note::BadPayload);
            if inner.vmk.is_none() && stuck {
                let status = if inner.envelope.is_some() { Status::Locked } else { Status::Off };
                self.emit(&mut inner, SyncState::of(status));
                return;
            }
        }
        self.sync_now();
    }

    /// One round: pull, merge, apply, push, retried once on a lost race, then the memory notes'
    /// round where it succeeded. Nothing without an unlocked vault. Emits one state for the
    /// settings, and one more where the memory notes' facts changed.
    pub fn sync_now(&self) {
        self.sync_with(None);
    }

    /// [`SyncManager::sync_now`], its memory round with the user's answer `join`. The answer is
    /// this round's alone: whatever stops the round, none is left for a later one.
    fn sync_with(&self, join: Option<MemoryJoin>) {
        let _chain = self.chain.lock().unwrap_or_else(|e| e.into_inner());
        let (vmk_gen_at, vmk) = {
            let inner = self.lock();
            match (&inner.vmk, &inner.envelope) {
                (Some(vmk), Some(_)) => (inner.vmk_gen, vmk.clone()),
                _ => return,
            }
        };
        for _ in 0..MAX_SYNC_ATTEMPTS {
            let pulled = self.deps.api.get();
            let Some(mut inner) = self.lock_if(vmk_gen_at) else { return };
            let pulled = match pulled {
                // An expired session reads as offline here: the next sign-in syncs again.
                SyncGet::Network | SyncGet::Unauthorized => {
                    self.emit(&mut inner, SyncState::of(Status::Offline));
                    return;
                }
                SyncGet::Empty => None,
                SyncGet::Vault { envelope, rev } => Some((envelope, rev)),
            };
            drop(inner);
            match self.round(pulled, vmk_gen_at, &vmk) {
                Ok(Step::Done) => {
                    let synced = self.lock_if(vmk_gen_at).is_some_and(|i| {
                        matches!(i.state.status, Status::Synced | Status::Conflict)
                    });
                    if synced {
                        self.memory_round(vmk_gen_at, &vmk, join);
                    }
                    return;
                }
                Ok(Step::Retry) => continue,
                Err(Internal) => {
                    // A code only: the cause may quote decrypted payload text.
                    if let Some(mut inner) = self.lock_if(vmk_gen_at) {
                        self.emit(&mut inner, SyncState::noted(Status::Error, Note::Internal));
                    }
                    return;
                }
            }
        }
        if let Some(mut inner) = self.lock_if(vmk_gen_at) {
            self.emit(&mut inner, SyncState::noted(Status::Error, Note::RetryExhausted));
        }
    }

    /// One pull-to-push attempt. The order is load-bearing: foreign-vault check, decrypt and
    /// validate, anti-rollback, the vault's lineage, the #770 repair of `mine`, merge, the idle
    /// short-circuit (against the repaired `mine`), apply, reseal and push.
    fn round(
        &self,
        pulled: Option<(String, u64)>,
        vmk_gen_at: u64,
        vmk: &Vmk,
    ) -> Result<Step, Internal> {
        let (own, base, last_rev) = {
            let Some(inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
            (inner.envelope.clone().ok_or(Internal)?, inner.base.clone(), inner.last_rev)
        };
        // The vault as this device last had it.
        let copy = open_payload(&own, vmk).ok().filter(payload::validate);
        let had = copy.as_ref().map(|p| Revision::of(p, last_rev));
        let empty = pulled.is_none();
        // An empty server: the first upload, or it lost the vault. This device's own copy stands in
        // for that, at revision 0: a config that fell back to defaults, or never got all of the
        // last round, takes nothing away then either.
        let (remote, envelope, rev) = match pulled {
            None => (copy.clone(), own, 0),
            Some((text, rev)) => {
                let env = parse_envelope(&text).ok_or(Internal)?;
                // Other salts = another vault: sync was reset on another device. Checked before
                // any decrypt, so this key is never tried on it; the user unlocks the new one.
                if !same_salts(&env, &own) {
                    if let Some(mut inner) = self.lock_if(vmk_gen_at) {
                        inner.wipe();
                        self.emit(&mut inner, SyncState::noted(Status::Locked, Note::VaultReset));
                    }
                    return Ok(Step::Done);
                }
                let p = open_payload(&env, vmk).map_err(|_| Internal)?;
                if !payload::validate(&p) {
                    // Authentic but not a payload this version reads: merging it would delete.
                    if let Some(mut inner) = self.lock_if(vmk_gen_at) {
                        self.emit(&mut inner, SyncState::noted(Status::Error, Note::BadPayload));
                    }
                    return Ok(Step::Done);
                }
                (Some(p), with_own_wraps(env, &own), rev)
            }
        };
        // Anti-rollback: a vault older than our last synced one is a stale or replayed blob, whose
        // missing entries would merge as deletions. `updatedAt` is inside the authenticated
        // payload. shortcut: only older than OUR last base is caught. A hostile server can serve a
        // device long offline an authentic vault newer than that but older than its latest (#511):
        // what others added since comes back only with their next round, which finds their pushes
        // gone (the lineage below).
        // A stop even where this device's own copy came of that vault (a restored backup): another
        // device may be ahead of that copy, and an app that knows no lineage would take what a push
        // of it lacks for deleted. Once none of those syncs any more, such a vault can pass for an
        // empty server, which this device answers from its copy.
        if let (Some(r), Some(b)) = (&remote, &base)
            && updated_at(r) < updated_at(b)
        {
            if let Some(mut inner) = self.lock_if(vmk_gen_at) {
                self.emit(&mut inner, SyncState::noted(Status::Error, Note::Rollback));
            }
            return Ok(Step::Done);
        }
        // The server lost pushes this device knew of, and another one went on from there or made the
        // vault anew: against the whole base, what is missing there would go here too, for good.
        let vault = remote.as_ref().filter(|_| !empty).map(|r| Revision::of(r, rev));
        let follows = |v: &Revision| had.as_ref().is_some_and(|had| v.follows(had));
        let lost_some = vault.as_ref().is_some_and(|v| !follows(v));
        let base = match (&remote, base) {
            (Some(r), Some(b)) if lost_some => {
                let shared = payload::shared_base(&b, r);
                let Some(mut inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
                inner.base = Some(shared.clone());
                // The older one the store keeps while a config is not saved is no ancestor either.
                if let Some(kept) = inner.unsaved.as_mut().and_then(|u| u.base.as_mut()) {
                    *kept = payload::shared_base(kept, r);
                }
                Some(shared)
            }
            (_, base) => base,
        };
        // A theme write still to do is one this vault asked for: an empty server asks for none.
        let failed = self.lock_if(vmk_gen_at).map(|i| i.theme_failed.clone()).unwrap_or_default();
        let failed = if empty { Failed::new() } else { failed };
        let (config, read) =
            self.view((self.deps.read_config)(), base.as_ref(), remote.as_ref(), &failed);
        let off = report::off_areas(&config);
        let mine = self.pick(&config, remote.as_ref());
        let themes_unread = read.as_ref().is_some_and(|r| r.offers.is_none());
        // With the accounts kept off the pick reads no login: the logins pass as the vault has
        // them too, or no round would ever be idle.
        let mut held_off = off.clone();
        if off.contains(&Area::ClaudeAccounts) && !off.contains(&Area::ClaudeSessions) {
            held_off.push(Area::ClaudeSessions);
        }
        let unseen = self.lock_if(vmk_gen_at).map(|i| i.unseen.clone()).unwrap_or_default();
        let Some(remote) = remote else {
            // No copy of its own that this build reads: the live config alone.
            let (mut areas, unavailable) = self.area_facts(&mine, &mine, &unseen);
            kept_here(&mut areas, read.as_ref());
            let round = Round {
                merged: mine,
                conflicts: unseen,
                areas,
                unavailable,
                lineage: Lineage::anew(None),
                off,
                union: false,
                saved: None,
                themes_unread,
                themes_failed: BTreeSet::new(),
            };
            return self.push(envelope, rev, round, vmk_gen_at, vmk, false);
        };
        let keystore = self.deps.secrets.available();
        let held = payload::keep_unreadable_secrets(&mine, &mine, &remote, &config, keystore);
        let held = payload::hold_off(&held, &remote, &held_off);
        let owner = self.lock_if(vmk_gen_at).and_then(|i| i.bound.clone()).unwrap_or_default();
        let reset = self.deps.config_reset.as_ref().is_some_and(|r| r.pending(&owner));
        // No base (a store whose union was never saved, or one dropped): as at a first unlock,
        // or every setting would clash and go to this device.
        let union = reset || base.is_none();
        let lineage = vault.map_or_else(|| Lineage::anew(had.as_ref()), |vault| vault.next());
        // The pick's own stamp: a later reading would put `mine` behind a remote in the future.
        let stamp = updated_at(&held) as u64;
        // What such a vault lost is still in this device's copy alone, where the config is no
        // opinion of the user's.
        let kept = copy.filter(|_| union && lost_some);
        let kept = kept.map(|copy| payload::hold_off(&copy, &remote, &held_off));
        let kept = match &kept {
            // Both were a vault once: their stamps count as they are, however this clock runs.
            Some(copy) => Some(payload::merge_union(copy, &remote, u64::MAX).ok_or(Internal)?),
            None => None,
        };
        let merged = if union {
            let theirs = kept.as_ref().map_or(&remote, |k| &k.payload);
            payload::merge_union(&held, theirs, stamp)
        } else {
            payload::merge_round(base.as_ref(), &held, &remote, stamp)
        }
        .ok_or(Internal)?;
        let mut conflicts = merged.conflicts;
        for clash in kept.into_iter().flat_map(|k| k.conflicts).chain(unseen) {
            if !conflicts.contains(&clash) {
                conflicts.push(clash);
            }
        }
        let (mut areas, unavailable) = self.area_facts(&merged.payload, &mine, &conflicts);
        kept_here(&mut areas, read.as_ref());
        let mut round = Round {
            merged: merged.payload,
            conflicts,
            areas,
            unavailable,
            lineage,
            off,
            union,
            saved: None,
            themes_unread,
            themes_failed: BTreeSet::new(),
        };
        // Nothing to apply or push: a bare focus must not reseal and PUT (that inflates the
        // revision, and two idle devices would trade 409s forever).
        if !empty && same_content(&round.merged, &remote) && same_content(&round.merged, &held) {
            let Some(mut inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
            // A config the app said is saved only after its round's wait: its base goes to disk.
            // One it did not apply put the base back: this round merged against the wrong one.
            let late = inner.take_late();
            if late == Some(Written::Changed) {
                return Ok(Step::Retry);
            }
            // Only a theme write that failed before is left: tried again, and nothing to push.
            if let Some(read) = &read {
                inner.theme_failed = self.write_themes(read, &mine, &round.merged);
                round.themes_failed = read.unsynced(&inner.theme_failed);
            }
            let next = round.base(remote, inner.base.as_ref());
            // A union's store goes to disk before the reset counts as reconciled: its own
            // round's write may have failed (#895).
            let redundant = late.is_none()
                && !round.union
                && rev == inner.last_rev
                && inner.envelope.as_ref() == Some(&envelope)
                && inner.base.as_ref() == Some(&next);
            inner.envelope = Some(envelope);
            inner.base = Some(next);
            inner.last_rev = rev;
            if !redundant {
                self.persist(&mut inner).map_err(|_| Internal)?;
            }
            self.emit_synced(&mut inner, round, false);
            return Ok(Step::Done);
        }
        // The user changed a synced field while this round merged (`area_facts` can be slow): the
        // merge lacks it and would replace it, and the write's fingerprint would keep it unpushed.
        // So did a switch of an area (the pick does not show every one): the base and the write
        // must follow the same.
        let (fresh, fresh_read) =
            self.view((self.deps.read_config)(), base.as_ref(), Some(&remote), &failed);
        if report::off_areas(&fresh) != round.off
            || !same_content(&self.pick(&fresh, Some(&remote)), &mine)
        {
            return Ok(Step::Retry);
        }
        let (applied, no_keystore) = self.apply(&fresh, &round.merged);
        // The config holds this remote now, pushed or not, so it is the common ancestor: against
        // the old base a retry would read its entries as this device's edits and undo what the
        // server did since (#259). `push` stores it once the app saved the config. Written under
        // the lock: a sign-out or a switch meanwhile gets neither this account's config nor its
        // sessions.
        {
            let Some(mut inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
            // As above: a late "changed" means this round merged against a base now gone (the
            // one that holds what the config never got).
            if inner.take_late() == Some(Written::Changed) {
                return Ok(Step::Retry);
            }
            self.seed_sessions(&round.merged, &applied, &round.off);
            let (mut fresh, mut applied) = (fresh, applied);
            if let Some(read) = &fresh_read {
                inner.theme_failed = self.write_themes(read, &mine, &round.merged);
                round.themes_failed = read.unsynced(&inner.theme_failed);
                // A folder that was not listed has no say over its files' marks (#285): with no
                // theme list, the origins drop none of them.
                if read.offers.is_none() {
                    fresh.shift_remove(themes::FIELD);
                    applied.shift_remove(themes::FIELD);
                }
            }
            // A union's config on disk matches no base (a reset's defaults): until it is saved
            // the store keeps none, as after a first unlock, so a restart unions again (#895).
            let prev = if round.union {
                inner.unsaved = None;
                None
            } else {
                inner.base.clone()
            };
            round.saved = Some(self.write(&mut inner, &fresh, applied, prev));
            inner.envelope = Some(envelope.clone());
            let next = round.base(remote, inner.base.as_ref());
            inner.base = Some(next);
            // Of an empty server it is none: what this device had keeps its own until the push.
            if !empty {
                inner.last_rev = rev;
            }
            inner.unseen = round.conflicts.clone();
        }
        self.push(envelope, rev, round, vmk_gen_at, vmk, no_keystore)
    }

    /// Reseals the merge over the remote's envelope (its wraps and salts kept) and pushes it.
    fn push(
        &self,
        base_envelope: Value,
        base_rev: u64,
        mut round: Round,
        vmk_gen_at: u64,
        vmk: &Vmk,
        no_keystore: bool,
    ) -> Result<Step, Internal> {
        {
            let Some(mut inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
            let device = inner.device.get_or_insert_with(lineage::new_id);
            round.lineage.pushed(device, self.now());
        }
        round.merged[lineage::FIELD] = round.lineage.to_json();
        let plain = Zeroizing::new(to_compact(&round.merged));
        let sealed =
            vault::reseal_payload(&base_envelope, vmk, plain.as_bytes()).map_err(|_| Internal)?;
        let put = self.deps.api.put(base_rev, &to_compact(&sealed));
        // The app saves the config during the PUT, mostly. A store ahead of the config on disk
        // would, after a quit or a crash, read the entries still missing there as deletions: a
        // base this round moved goes to disk only once the app said the config is saved.
        let answer = round.saved.as_ref().and_then(answer_in_time);
        let Some(mut inner) = self.lock_if(vmk_gen_at) else { return Ok(Step::Done) };
        if let Some(saved) = round.saved.take() {
            inner.settle(saved, answer);
        }
        // The user changed a synced field before the app applied this round: the base went back
        // with the config, and the round runs again over the change. What this push stored comes
        // back with that round's pull.
        if answer == Some(Written::Changed) {
            self.persist(&mut inner).map_err(|_| Internal)?;
            return Ok(Step::Retry);
        }
        // No push landed: the base `round` moved goes to disk now. With it a config reset is over:
        // joined again at each round while the server takes no push, the config would get back
        // what the user deletes. While that config is not saved the store holds no base, so the
        // next start joins all the same.
        if !matches!(put, SyncPut::Stored { .. }) {
            self.persist(&mut inner).map_err(|_| Internal)?;
            if round.union {
                self.reset_over(&inner);
            }
        }
        let state = match put {
            SyncPut::Stored { rev } => {
                inner.envelope = Some(sealed);
                let next = round.base(round.merged.clone(), inner.base.as_ref());
                inner.base = Some(next);
                inner.last_rev = rev;
                self.persist(&mut inner).map_err(|_| Internal)?;
                self.emit_synced(&mut inner, round, no_keystore);
                return Ok(Step::Done);
            }
            SyncPut::Conflict { .. } => return Ok(Step::Retry),
            // None is retried: the next trigger retries a lost connection, an expired session
            // needs a sign-in, and the same bytes stay too large.
            SyncPut::Network => SyncState::of(Status::Offline),
            SyncPut::Unauthorized => SyncState::noted(Status::Error, Note::Unauthorized),
            SyncPut::TooLarge => SyncState::noted(Status::Error, Note::PayloadTooLarge),
            SyncPut::EmailUnconfirmed => SyncState::noted(Status::Error, Note::EmailUnconfirmed),
            SyncPut::PremiumRequired => SyncState::noted(Status::Error, Note::PremiumRequired),
        };
        self.emit(&mut inner, state);
        Ok(Step::Done)
    }

    /// A round joined the config with the vault and stored its base: a config that fell back to
    /// defaults counts as reconciled.
    fn reset_over(&self, inner: &Inner) {
        if let Some(r) = &self.deps.config_reset {
            r.reconciled(inner.bound.as_deref().unwrap_or_default());
        }
    }

    /// The state of a completed round.
    fn emit_synced(&self, inner: &mut Inner, round: Round, no_keystore: bool) {
        self.reset_over(inner);
        let status = if round.conflicts.is_empty() { Status::Synced } else { Status::Conflict };
        let state = SyncState {
            last_synced_at: Some(self.now()),
            conflicts: round.conflicts,
            unavailable: round.unavailable,
            areas: Some(round.areas),
            note: no_keystore.then_some(Note::NoKeystore),
            ..SyncState::of(status)
        };
        self.emit(inner, state);
    }
}

mod memory;
pub use memory::{
    FileMemory, Held, MEMORY_KEYS, MEMORY_PACE, MemoryBucket, MemoryDisk, MemoryProblem,
    MemoryState, Moved, Profiles, Through, Waiting, follow_picked_folders, key_label, memory_keys,
    memory_switched, set_memory_sync, switch_memory_sync,
};
use memory::{MemoryJoin, empty_notes};

#[cfg(test)]
mod tests;
