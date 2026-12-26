//! The sign-ins to MCP servers on disk, and the one way to a token of theirs: sealed with the
//! keystore in `mcp-sign-ins.json` in the data folder, each bound to its server's id and address,
//! never in the config and never synced. Without a keystore nothing is kept, and nothing is written
//! over a file that could not be read.
//!
//! A token about to end is renewed by whoever asks for it, one at a time per server: a refresh
//! token is often good for one use. What a renewal brings is kept only while the sign-in it
//! started from is still there, so a sign-out during one stays a sign-out.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, io};

use trunkr_config::atomic::{sweep_orphan_tmps, write_atomic};
use trunkr_config::store::backup_path;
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
const NOT_READ: &str = "The stored sign-ins can't be read right now";

/// Brings the keystore: `true` where something new is to be sealed, for which a folder without a
/// key gets one.
type Keystore = Arc<dyn Fn(bool) -> Option<Arc<SafeStorage>> + Send + Sync>;

/// Each server's sign-in, sealed.
type Sealed = BTreeMap<String, String>;

/// The sign-ins of this device.
pub struct SignIns {
    file: PathBuf,
    keystore: Keystore,
    /// As the file has them; `None`: it could not be read yet ([`SignIns::all`]).
    sealed: Mutex<Option<Sealed>>,
    renewals: Mutex<HashMap<String, Arc<Mutex<Renewal>>>>,
}

/// How a server's last renewal went.
#[derive(Default)]
struct Renewal {
    done: Option<Instant>,
    failed: Option<(Instant, No)>,
}

/// No keystore opens now: whether a sign-in is good cannot be said.
struct Locked;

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

/// The sign-ins `file` has. One that is damaged is moved aside, so that nothing is written over it; an
/// error: it cannot be read now, or not be moved.
fn read(file: &Path) -> io::Result<Sealed> {
    let text = match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Sealed::new()),
        read => read?,
    };
    if let Ok(all) = serde_json::from_slice(&text) {
        return Ok(all);
    }
    log::error!("mcp sign-ins: the file is damaged and is moved aside");
    fs::rename(file, backup_path(file, "")).map(|()| Sealed::new())
}

impl SignIns {
    /// The ones in `file`. None of them is opened yet.
    pub fn new(
        file: PathBuf,
        keystore: impl Fn(bool) -> Option<Arc<SafeStorage>> + Send + Sync + 'static,
    ) -> SignIns {
        sweep_orphan_tmps(&file);
        let sealed = read(&file).map_err(|e| log::warn!("mcp sign-ins: not read: {e}")).ok();
        SignIns {
            file,
            keystore: Arc::new(keystore),
            sealed: Mutex::new(sealed),
            renewals: Mutex::default(),
        }
    }

    /// As the file has them. One that could not be read before is read now; `None`: it still cannot,
    /// and is not to be written.
    fn all(&self) -> MutexGuard<'_, Option<Sealed>> {
        let mut all = lock(&self.sealed);
        if all.is_none() {
            *all = read(&self.file).ok();
        }
        all
    }

    /// Whether server `id` has one, which may be over by now. Opens nothing.
    pub fn has(&self, id: &str) -> bool {
        self.all().as_ref().is_some_and(|all| all.contains_key(id))
    }

    /// Keeps `sign_in` as server `id`'s at `url`; an error is the line that says why it could not.
    pub(super) fn put(&self, id: &str, url: &str, sign_in: &SignIn) -> Result<(), String> {
        let keystore = (self.keystore)(true).filter(|keystore| keystore.is_available());
        let sealed = keystore.and_then(|keystore| seal(&keystore, id, url, sign_in));
        let sealed = sealed.ok_or(NO_KEYSTORE)?;
        let mut all = self.all();
        let all = all.as_mut().ok_or(NOT_READ)?;
        let before = all.insert(id.to_owned(), sealed);
        self.write(all).map_err(|_| {
            match before {
                Some(before) => all.insert(id.to_owned(), before),
                None => all.remove(id),
            };
            NOT_KEPT.to_owned()
        })
    }

    /// Takes server `id`'s out: from now on it is signed out.
    pub fn take(&self, id: &str) -> Option<Taken> {
        let mut all = self.all();
        let own = all.as_mut()?;
        let sealed = own.remove(id)?;
        // A file that cannot be written now is without it at the next change.
        let _ = self.write(own);
        drop(all);
        Some(Taken { id: id.to_owned(), sealed, keystore: self.keystore.clone() })
    }

    /// Server `id`'s at `url`, for a sign-in that takes its place.
    pub(super) fn of(&self, id: &str, url: &str) -> Option<SignIn> {
        self.open(id, url).ok()?.map(|(_, sign_in)| sign_in)
    }

    /// Server `id`'s registration was of no use: the next sign-in gets one of its own.
    fn forget_client(&self, id: &str, url: &str) {
        if let Ok(Some((sealed, sign_in))) = self.open(id, url) {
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
        if self.all().is_none() {
            return Err(NOT_READ.into());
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
        let (sealed, sign_in) = match self.open(id, url) {
            Ok(Some(own)) => own,
            Ok(None) => return Access::Over,
            Err(Locked) => return Access::Locked,
        };
        let Some(token) = &sign_in.access else { return Access::Over };
        let refused = refused == Some(token.as_str());
        let ended = sign_in.access_until.is_some_and(|until| until <= epoch_now_ms());
        if !refused && !ended {
            return given(&sign_in);
        }
        if refused && renewal.done.is_some_and(|at| at.elapsed() < FRESH) {
            return Access::Over;
        }
        let unanswered = |no: No| match no {
            No::Refused(status) => Access::Refused(status),
            _ => Access::Unreached,
        };
        if let Some((at, no)) = renewal.failed
            && at.elapsed() < AGAIN
        {
            return unanswered(no);
        }
        let next = match sign_in.renewed() {
            Ok(next) => next,
            Err(no @ (No::Answer | No::Refused(_))) => {
                renewal.failed = Some((Instant::now(), no));
                return unanswered(no);
            }
            Err(no @ (No::Grant | No::Client)) => sign_in.over(no),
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
    fn open(&self, id: &str, url: &str) -> Result<Option<(String, SignIn)>, Locked> {
        let sealed = self.all().as_ref().and_then(|all| all.get(id).cloned());
        let Some(sealed) = sealed else { return Ok(None) };
        let keystore = (self.keystore)(false).ok_or(Locked)?;
        let own = open(&keystore, id, &sealed).filter(|(own, _)| own == url);
        Ok(own.map(|(_, sign_in)| (sealed, sign_in)))
    }

    /// `next` in the place of `sealed`, if that is still server `id`'s.
    fn swap(&self, id: &str, url: &str, sealed: &str, next: &SignIn) -> bool {
        let next = (self.keystore)(false).and_then(|keystore| seal(&keystore, id, url, next));
        let mut all = self.all();
        let Some(all) = all.as_mut().filter(|all| all.get(id).is_some_and(|own| own == sealed))
        else {
            return false;
        };
        if let Some(next) = next {
            all.insert(id.to_owned(), next);
            // Not saved, it is at the next change.
            let _ = self.write(all);
        }
        true
    }

    fn write(&self, all: &Sealed) -> io::Result<()> {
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
