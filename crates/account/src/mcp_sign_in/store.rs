//! The sign-ins to MCP servers on disk, and the one way to a token of theirs: sealed with the
//! keystore in `mcp-sign-ins.json` in the data folder, each bound to its server's id and address,
//! never in the config and never synced. Without a keystore nothing is kept.
//!
//! A token about to end is renewed by whoever asks for it, one at a time per server: a refresh
//! token is often good for one use. What a renewal brings is kept only while the sign-in it
//! started from is still there, so a sign-out during one stays a sign-out.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use trunkr_config::atomic::{sweep_orphan_tmps, write_atomic};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::mcp_library::Access;
use trunkr_core::names::SEAL_MCP_SIGN_IN;
use trunkr_secrets::{SafeStorage, Zeroizing};

use super::{Attempt, No, Offer, SignIn};

/// The file's name in the data folder.
pub const FILE: &str = "mcp-sign-ins.json";

/// After a renewal without an answer, how long the others that want one are told the same.
const AGAIN: Duration = Duration::from_secs(5);
/// A token refused this soon after it was renewed is not renewed once more.
const FRESH: Duration = Duration::from_secs(60);

const NO_KEYSTORE: &str = "No keystore here: the sign-in can't be kept";
const NOT_KEPT: &str = "The sign-in could not be saved";

/// Brings the keystore: `true` where something new is to be sealed, for which a folder without a
/// key gets one.
type Keystore = Arc<dyn Fn(bool) -> Option<Arc<SafeStorage>> + Send + Sync>;

/// The sign-ins of this device.
pub struct SignIns {
    file: PathBuf,
    keystore: Keystore,
    /// Each server's, sealed, as the file has them.
    sealed: Mutex<BTreeMap<String, String>>,
    renewals: Mutex<HashMap<String, Arc<Mutex<Renewal>>>>,
}

/// How a server's last renewal went.
#[derive(Default)]
struct Renewal {
    done: Option<Instant>,
    failed: Option<Instant>,
}

/// A sign-in that was taken out of the store.
pub struct Taken {
    id: String,
    sealed: String,
    keystore: Keystore,
}

impl Taken {
    /// Tells the sign-in that it is over, once.
    pub fn revoke(self) {
        let open = (self.keystore)(false).and_then(|key| open(&key, &self.id, &self.sealed));
        if let Some((_, sign_in)) = open {
            sign_in.revoke();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sign-in sealed for server `id`, and the address it is for.
fn open(keystore: &SafeStorage, id: &str, sealed: &str) -> Option<(String, SignIn)> {
    let text = keystore.decrypt_string(sealed).ok()?;
    let (own, rest) = text.strip_prefix(SEAL_MCP_SIGN_IN)?.split_once('\n')?;
    let (url, json) = rest.split_once('\n')?;
    (own == id).then_some((url.to_owned(), SignIn::from_json(json)?))
}

fn seal(keystore: &SafeStorage, id: &str, url: &str, sign_in: &SignIn) -> Option<String> {
    let text = format!("{SEAL_MCP_SIGN_IN}{id}\n{url}\n{}", sign_in.to_json().as_str());
    keystore.encrypt_string(&Zeroizing::new(text)).ok()
}

impl SignIns {
    /// The ones in `file`. None of them is opened yet.
    pub fn new(
        file: PathBuf,
        keystore: impl Fn(bool) -> Option<Arc<SafeStorage>> + Send + Sync + 'static,
    ) -> SignIns {
        sweep_orphan_tmps(&file);
        let sealed = fs::read_to_string(&file).ok();
        let sealed = sealed.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        SignIns {
            file,
            keystore: Arc::new(keystore),
            sealed: Mutex::new(sealed),
            renewals: Mutex::default(),
        }
    }

    /// Whether server `id` has one, which may be over by now. Opens nothing.
    pub fn has(&self, id: &str) -> bool {
        lock(&self.sealed).contains_key(id)
    }

    /// Keeps `sign_in` as server `id`'s at `url`; an error is the line that says why it could not.
    pub(super) fn put(&self, id: &str, url: &str, sign_in: &SignIn) -> Result<(), String> {
        let keystore = (self.keystore)(true).filter(|keystore| keystore.is_available());
        let sealed = keystore.and_then(|keystore| seal(&keystore, id, url, sign_in));
        let mut all = lock(&self.sealed);
        let before = all.insert(id.to_owned(), sealed.ok_or(NO_KEYSTORE)?);
        self.write(&all).map_err(|_| {
            match before {
                Some(before) => all.insert(id.to_owned(), before),
                None => all.remove(id),
            };
            NOT_KEPT.to_owned()
        })
    }

    /// Takes server `id`'s out: from now on it is signed out.
    pub fn take(&self, id: &str) -> Option<Taken> {
        let mut all = lock(&self.sealed);
        let sealed = all.remove(id)?;
        // A file that cannot be written now is without it at the next change.
        let _ = self.write(&all);
        drop(all);
        Some(Taken { id: id.to_owned(), sealed, keystore: self.keystore.clone() })
    }

    /// Server `id`'s at `url`, for a sign-in that takes its place.
    pub(super) fn of(&self, id: &str, url: &str) -> Option<SignIn> {
        self.open(id, url).map(|(_, sign_in)| sign_in)
    }

    /// Server `id`'s registration was of no use: the next sign-in gets one of its own.
    fn forget_client(&self, id: &str, url: &str) {
        if let Some((sealed, sign_in)) = self.open(id, url) {
            self.swap(id, url, &sealed, &SignIn { client: None, ..sign_in });
        }
    }

    /// Signs in to server `id` at `url` by its `offer`: `open` gets the page for the browser, and
    /// what that brings back is kept. An error is the line that says why there is no sign-in.
    pub fn sign_in(
        &self,
        id: &str,
        url: &str,
        offer: Offer,
        cancel: &AtomicBool,
        open: impl FnOnce(&str),
    ) -> Result<(), String> {
        // Known before the user goes to the browser for nothing.
        if !(self.keystore)(true).is_some_and(|keystore| keystore.is_available()) {
            return Err(NO_KEYSTORE.into());
        }
        let attempt = Attempt::begin(offer, self.of(id, url).as_ref())?;
        open(&attempt.link);
        let signed = attempt.finish(cancel);
        if signed.is_err() && attempt.again {
            // Its page may have refused it where only the user could see that.
            self.forget_client(id, url);
        }
        let signed = signed?;
        let kept = match cancel.load(Ordering::SeqCst) {
            true => Err(NOT_KEPT.into()),
            false => self.put(id, url, &signed),
        };
        if kept.is_err() {
            signed.revoke();
        }
        kept
    }

    /// What server `id` at `url` gets: its token, renewed where it is about to end or is the one
    /// the server has just `refused`. Asks the sign-in then: never on the window's thread.
    pub fn access(&self, id: &str, url: &str, refused: Option<&str>) -> Access {
        if !self.has(id) {
            return Access::Without;
        }
        let renewal = lock(&self.renewals).entry(id.to_owned()).or_default().clone();
        // Whoever waited here finds the token of the one before.
        let mut renewal = lock(&renewal);
        let Some((sealed, sign_in)) = self.open(id, url) else { return Access::Over };
        let Some(token) = &sign_in.access else { return Access::Over };
        let refused = refused == Some(token.as_str());
        let ended = sign_in.access_until.is_some_and(|until| until <= epoch_now_ms());
        if !refused && !ended {
            return given(&sign_in);
        }
        let within = |at: Option<Instant>, time| at.is_some_and(|at| at.elapsed() < time);
        if refused && within(renewal.done, FRESH) {
            return Access::Over;
        }
        if within(renewal.failed, AGAIN) {
            return Access::Unreached;
        }
        let next = match sign_in.renewed() {
            Ok(next) => next,
            Err(No::Answer) => {
                renewal.failed = Some(Instant::now());
                return Access::Unreached;
            }
            Err(no) => sign_in.over(no),
        };
        *renewal = Renewal { done: Some(Instant::now()), failed: None };
        if self.swap(id, url, &sealed, &next) {
            return given(&next);
        }
        // The user signed out, or in anew, meanwhile.
        if next.access.is_some() {
            next.revoke();
        }
        self.of(id, url).map_or(Access::Without, |now| given(&now))
    }

    /// Server `id`'s at `url` as the file has it, and opened. One that is for another address, or
    /// that this device's key does not open, is none.
    fn open(&self, id: &str, url: &str) -> Option<(String, SignIn)> {
        let sealed = lock(&self.sealed).get(id)?.clone();
        let (own, sign_in) = open(&*(self.keystore)(false)?, id, &sealed)?;
        (own == url).then_some((sealed, sign_in))
    }

    /// `next` in the place of `sealed`, if that is still server `id`'s.
    fn swap(&self, id: &str, url: &str, sealed: &str, next: &SignIn) -> bool {
        let next = (self.keystore)(false).and_then(|keystore| seal(&keystore, id, url, next));
        let mut all = lock(&self.sealed);
        let Some(own) = all.get_mut(id).filter(|own| *own == sealed) else { return false };
        if let Some(next) = next {
            *own = next;
            // Not saved, it is at the next change.
            let _ = self.write(&all);
        }
        true
    }

    fn write(&self, all: &BTreeMap<String, String>) -> std::io::Result<()> {
        write_atomic(&self.file, serde_json::to_string_pretty(all).unwrap_or_default().as_bytes())
    }
}

fn given(sign_in: &SignIn) -> Access {
    match &sign_in.access {
        Some(token) => {
            Access::Token { token: token.as_str().to_owned(), until: sign_in.access_until }
        }
        None => Access::Over,
    }
}
