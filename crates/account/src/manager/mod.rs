//! The account's lifecycle: talks to the API, keeps the sealed store, checks the session's ticket.
//! The UI only ever sees an [`AuthState`], never a token.
//!
//! Every call blocks (the app runs them off the UI thread) and several may run at once. The state
//! lives behind one lock that is never held across a request or a store write (the writes go in the
//! order decided, `DiskWrite`): a call takes what it needs, sends, and then applies the answer only
//! if it still belongs to the session it was sent for. So a sign-out makes a late refresh or
//! sign-in answer void (`epoch`), and a newer sign-in makes an older one's answer void
//! (`cred_gen`).
//!
//! An answer about a session (a 401 that ends it, a refresh that renews it) is applied only while
//! that session's token is still the one held: by the generation alone, a 401 of the session left
//! behind could end the one signed into meanwhile.
//!
//! A server that cannot be reached never signs out (#547): a held session stays signed in, offline,
//! until the server itself answers 401 or the user signs out.

use crate::contract::{
    ADMIN_INVITE_CREATE_MAX, Code, TOTP_PENDING_MAX_ATTEMPTS, TOTP_PENDING_TTL_MS,
};
use crate::oauth::{self, Flow};
use crate::state::{AuthState, AuthStatus, Premium, compute_auth_state};
use crate::store::{self, StoredAuth};
use crate::ticket::{TicketKey, TicketPayload, verify_ticket};
use crate::transport::{Method, Request, Response, Transport};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use trunkr_secrets::{SafeStorage, Zeroizing};

/// How often the app re-validates the session: the heartbeat, and the window in which a disabled
/// session is locked out online.
pub const REFRESH_EVERY_MS: i64 = 15 * 60_000;
/// The waits after a refresh the server did not answer, in order; the last repeats until it
/// answers. The beat alone would leave the account offline for up to [`REFRESH_EVERY_MS`] after
/// the network is back (#547).
const RETRY_AFTER_MS: [i64; 3] = [60_000, 2 * 60_000, 5 * 60_000];
/// How often the app re-reads the time-derived state, so online → offline (and an admin claim that
/// ran out) reaches the UI while nothing answers ([`AuthManager::tick_state`]).
pub const STATE_TICK_MS: i64 = 60_000;
/// A focus refresh is skipped within this long of the last confirmed one.
pub const FOCUS_COALESCE_MS: i64 = 60_000;
/// How long a re-authentication finished through the second factor answers the follow-up
/// [`AuthManager::reauthenticate`] without another sign-in. Well inside the server's 5 minutes.
pub const REAUTH_PROOF_REUSE_MS: i64 = 60_000;

/// How far the clock floor may run ahead of the one on disk before [`AuthManager::tick_state`]
/// writes it.
const FLOOR_SAVE_EVERY_MS: i64 = 60 * 60_000;

/// The largest id the server can hand out and JavaScript can name exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// The wait before the next refresh, after `misses` in a row the server did not answer.
pub fn refresh_delay_ms(misses: u32) -> i64 {
    match misses.checked_sub(1) {
        None => REFRESH_EVERY_MS,
        Some(i) => RETRY_AFTER_MS[(i as usize).min(RETRY_AFTER_MS.len() - 1)],
    }
}

pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The wall clock in ms since the epoch.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    })
}

pub struct AuthOptions {
    /// `auth-store.json` in the data folder.
    pub store_path: PathBuf,
    /// [`crate::PROD_API_URL`], or a debug build's other one; no trailing slash.
    pub api_url: String,
    /// The key tickets are checked with. `None` = no ticket is ever valid: always signed out.
    pub key: Option<TicketKey>,
    pub storage: Arc<SafeStorage>,
    /// Development only: signed in as `dev@bypass` with no server. A shipped build passes false.
    pub bypass: bool,
    pub transport: Arc<dyn Transport>,
    pub clock: Clock,
    /// This device's name in the account's device list (#634), "Windows · Trunkr 0.63.0": sent
    /// with every sign-in and refresh. Empty sends none.
    pub device: String,
    /// Told every state change. It runs under the emit lock, so it must not call any method of the
    /// manager but [`AuthManager::state`] (most of them can tell a state): hand the state on, to a
    /// channel or the UI, and act on it there.
    pub on_state: Box<dyn Fn(&AuthState) + Send + Sync>,
}

/// A sign-in that went through.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LoginOk {
    SignedIn,
    /// The password was right and the account wants its second factor: the proof is held here,
    /// and the UI asks for the code ([`AuthManager::submit_totp`]).
    TotpRequired,
    /// A provider sign-in found the address of a password account: its password, once, links the
    /// provider ([`AuthManager::submit_link`]). With the address, so the UI names it (#654).
    LinkRequired(Option<String>),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LoginError {
    pub code: Code,
    /// Only on a failed [`AuthManager::submit_totp`]: the proof is still held, so the code field
    /// stays and the user retypes the code, not the password.
    pub retry: bool,
    /// Only with [`Code::AccountExists`] from a provider sign-in (#653): the providers that
    /// account signs in through, the ones this build knows.
    pub providers: Vec<&'static str>,
}

pub type LoginResult = Result<LoginOk, LoginError>;

fn login_err(code: Code) -> LoginResult {
    Err(LoginError { code, retry: false, providers: Vec::new() })
}

fn retry_err(code: Code) -> LoginResult {
    Err(LoginError { code, retry: true, providers: Vec::new() })
}

/// What a re-proof of the password reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reproof {
    Ok,
    TotpRequired,
    BadCredentials,
    Network,
    /// The server answered, in trouble ([`Code::ServerError`]): not the connection, not the
    /// password.
    ServerError,
}

/// `/v1/totp/setup`: a pending secret and the URI an authenticator scans (it holds the secret
/// too). `Debug` prints neither.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpSetup {
    pub secret: String,
    pub uri: String,
}

impl std::fmt::Debug for TotpSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpSetup").finish_non_exhaustive()
    }
}

/// The vault as `/v1/sync` holds it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SyncBlob {
    pub envelope: String,
    pub rev: u64,
}

/// A failed sync call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyncError {
    /// No answer, or one that makes no sense: a transient failure, retried later.
    Network,
    Unauthorized,
    /// Over the server's 640 KB cap: no retry can help.
    TooLarge,
    /// The reset wants the password proven again.
    ReauthRequired,
    /// A push or reset before the address is confirmed (#635).
    EmailUnconfirmed,
    /// A push or reset without Premium, which may have ended since. A pull still answers.
    PremiumRequired,
    /// The server has no route for the memory notes (#888): an older server, or something in
    /// front of it. Never "no notes stored".
    NoRoute,
}

/// The memory route's own word for "this account has no notes stored yet", in its 404 (#888). Any
/// other 404 is a server without the route ([`SyncError::NoRoute`]): read as "no notes", it would
/// offer a device to go on from its own notes on a server that cannot take them.
pub const NO_NOTES: &str = "no-notes";

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncPut {
    Stored {
        rev: u64,
    },
    /// Another device won the race: its vault, to merge against.
    Conflict(SyncBlob),
}

/// How long a call of the memory notes' route may take: up to 4 MiB each way, more than the
/// transport's 10 s carry on a slow line (#280).
pub const MEMORY_TIMEOUT: Duration = Duration::from_secs(60);

/// Claude Code's memory notes as `/v1/sync/memory` holds them (#280). `envelope` is `None` on the
/// empty row a reset without notes leaves: it names no vault.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MemoryBlob {
    pub envelope: Option<String>,
    pub rev: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MemoryPut {
    Stored {
        rev: u64,
    },
    /// Another device won the race: its notes, or `None` while the server holds none at all.
    Conflict(Option<MemoryBlob>),
}

/// The account's ways in (#634).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Methods {
    pub password: bool,
    /// The linked providers and when each was linked, oldest first.
    pub providers: Vec<(String, i64)>,
}

/// A signed-in device of the account (#634).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Device {
    pub id: i64,
    /// The name its app sent; `None` from an older one.
    pub name: Option<String>,
    pub last_used_at: i64,
    /// The device this app runs on.
    pub current: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AdminInvite {
    pub id: i64,
    /// The first 8 hex digits of the stored hash: for telling rows apart, not redeemable.
    pub prefix: String,
    pub created_at: i64,
    pub used_at: Option<i64>,
    pub used_by_email: Option<String>,
    /// Absent from a server before invites expired.
    pub expires_at: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AdminUser {
    pub id: i64,
    pub email: String,
    pub created_at: i64,
    pub disabled: bool,
    pub is_admin: bool,
    pub sessions: i64,
    /// `None` = never seen, or a server before the field.
    pub last_seen_at: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Profile {
    username: Option<String>,
    leaderboard_hidden: bool,
}

#[derive(Default)]
struct Inner {
    stored: Option<StoredAuth>,
    /// The user's "stay signed in" choice (not a health flag: a failed write leaves it set, so the
    /// next refresh simply writes again).
    persist: bool,
    /// The status and the admin claim last told: what the clock alone can change.
    last_emitted: Option<(AuthStatus, bool)>,
    /// Bumped by every sign-out and every ended session.
    epoch: u64,
    /// The epoch of the refresh in flight, so a burst of triggers sends one request.
    refresh_in_flight: Option<u64>,
    /// Refreshes in a row the server did not answer; 0 = it answered the last one.
    misses: u32,
    /// Bumped by every sign-in and by a sign-out.
    cred_gen: u64,
    /// The leaderboard profile from the last answer. RAM only: `None` reads as unknown.
    profile: Option<Profile>,
    /// Premium from the last answer (#636). RAM only: `None` reads as unknown.
    premium: Option<Premium>,
    totp_enabled: Option<bool>,
    /// The address is confirmed (#635); `None` = unknown.
    email_confirmed: Option<bool>,
    has_password: Option<bool>,
    /// The pending proof of a two-step sign-in. RAM only, never written anywhere.
    pending_totp: Option<Zeroizing<String>>,
    /// A provider sign-in waiting for the password of the account it found. RAM only.
    pending_link: Option<PendingLink>,
    /// The provider the sign-in in flight goes through; `None` = the password. What the session
    /// it lands is stored with.
    via: Option<String>,
    pending_attempts: u32,
    pending_at: i64,
    /// The pending proof was minted by [`AuthManager::reauthenticate`].
    reauth_challenge: bool,
    /// When such a re-authentication finished, not yet used; 0 = none.
    reauth_proof_at: i64,
    /// A re-proof is under way: the session held when its new one lands is logged out (the one
    /// held THEN, so a refresh that rotated the token meanwhile retires the rotated one).
    retire_on_accept: bool,
    /// The clock floor last handed to the disk.
    floor_saved: i64,
    /// Numbers the store writes in the order decided.
    disk_seq: u64,
}

impl Inner {
    fn disk(&mut self, op: DiskOp) -> DiskWrite {
        self.disk_seq += 1;
        DiskWrite { seq: self.disk_seq, op }
    }

    /// The store with the floor raised, once that is `every` ms ahead of the one on disk.
    fn floor_write(&mut self, every: i64) -> Option<DiskWrite> {
        let seen = self.stored.as_ref().and_then(|s| s.max_seen_at).filter(|_| self.persist)?;
        if seen - self.floor_saved < every {
            return None;
        }
        self.floor_saved = seen;
        let auth = self.stored.clone()?;
        Some(self.disk(DiskOp::Save { auth, clear_on_fail: false }))
    }

    fn drop_pending(&mut self) {
        self.pending_totp = None;
        self.pending_link = None;
        self.pending_attempts = 0;
        self.pending_at = 0;
        self.reauth_challenge = false;
    }

    fn token(&self) -> Option<Zeroizing<String>> {
        self.stored.as_ref().map(|s| s.session_token.clone())
    }

    /// Is `token` still the session held? An answer about another one is not applied.
    fn holds(&self, token: &str) -> bool {
        self.stored.as_ref().is_some_and(|s| s.session_token.as_str() == token)
    }
}

/// A provider's one-time code and the verifier that redeems it, held for the link's password.
#[derive(Clone)]
struct PendingLink {
    code: Zeroizing<String>,
    verifier: Zeroizing<String>,
}

/// A refresh's in-flight marker (only its own: a refresh of a later session has its own). Cleared
/// by [`Self::settle`] in the hold that applies the answer, or when dropped (a panic in the
/// transport), with the lock released.
struct InFlight<'a> {
    m: &'a AuthManager,
    generation: u64,
}

impl InFlight<'_> {
    fn clear(&self, inner: &mut Inner) {
        if inner.refresh_in_flight == Some(self.generation) {
            inner.refresh_in_flight = None;
        }
    }

    /// Clears the marker under the lock that stores the answer (#918): cleared any earlier, a
    /// refresh asked for in between would send the token this one rotated out, which the server
    /// takes for a stolen one and answers by revoking the session that replaced it.
    fn settle(self, inner: &mut Inner) {
        self.clear(inner);
        // Its `Drop` would take the lock the caller holds.
        std::mem::forget(self);
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.clear(&mut lock(&self.m.inner));
    }
}

/// What a call leaves to do once the lock is released.
#[derive(Default)]
#[must_use]
struct After {
    emit: bool,
    /// A replaced session to log out, best effort.
    retire: Option<Zeroizing<String>>,
    disk: Option<DiskWrite>,
}

/// A store write, decided under the lock and done after it: a slow disk (an fsync, a virus
/// scanner holding the file) must not hold up [`AuthManager::state`].
struct DiskWrite {
    seq: u64,
    op: DiskOp,
}

enum DiskOp {
    /// `clear_on_fail`: a sign-in's store, which must not leave an earlier account behind.
    Save {
        auth: StoredAuth,
        clear_on_fail: bool,
    },
    Clear,
}

#[cfg(test)]
type RefreshAnswered = Box<dyn FnOnce(&AuthManager) + Send>;

pub struct AuthManager {
    opts: AuthOptions,
    #[cfg(test)]
    storage_override: Mutex<Option<Arc<SafeStorage>>>,
    /// Runs once when a refresh's answer is back but not yet stored.
    #[cfg(test)]
    refresh_answered: Mutex<Option<RefreshAnswered>>,
    inner: Mutex<Inner>,
    /// Keeps the states told in the order they were computed.
    emit_lock: Mutex<()>,
    /// The number of the last store write done: one at a time, and an older one never lands over
    /// a newer.
    disk_done: Mutex<u64>,
    /// The server answered the last request.
    reached: AtomicBool,
}

/// A poisoned lock still holds consistent state here (every change is a few assignments), so a
/// panic elsewhere must not take the account down with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AuthManager {
    pub fn new(opts: AuthOptions) -> AuthManager {
        let stored = store::load(&opts.store_path, &opts.storage);
        // A store on disk means the user chose to stay signed in last time: keep writing it.
        let persist = stored.is_some();
        let floor_saved = stored.as_ref().and_then(|s| s.max_seen_at).unwrap_or(0);
        AuthManager {
            inner: Mutex::new(Inner { stored, persist, floor_saved, ..Inner::default() }),
            opts,
            #[cfg(test)]
            storage_override: Mutex::new(None),
            #[cfg(test)]
            refresh_answered: Mutex::new(None),
            emit_lock: Mutex::new(()),
            disk_done: Mutex::new(0),
            reached: AtomicBool::new(true),
        }
    }

    fn storage(&self) -> Arc<SafeStorage> {
        #[cfg(test)]
        if let Some(s) = lock(&self.storage_override).clone() {
            return s;
        }
        self.opts.storage.clone()
    }

    /// Swaps the keystore, for a test of a keystore that comes and goes.
    #[cfg(test)]
    pub(crate) fn set_storage(&self, storage: Arc<SafeStorage>) {
        *lock(&self.storage_override) = Some(storage);
    }

    /// Runs `answered` once, when the next refresh's answer is back but not yet stored.
    #[cfg(test)]
    pub(crate) fn on_refresh_answered(&self, answered: RefreshAnswered) {
        *lock(&self.refresh_answered) = Some(answered);
    }

    /// The clock, never earlier than the latest time seen ([`Self::see_now`]): winding the clock
    /// back cannot revive an expired ticket's admin claim or keep the session counted as online.
    // shortcut: while the clock stays behind the floor, time stands still at it, so a ticket that
    // has not run out yet keeps; an `Instant` offset on the floor would keep it running.
    fn mono_now(&self, inner: &Inner) -> i64 {
        let floor = inner.stored.as_ref().and_then(|s| s.max_seen_at).unwrap_or(0);
        (self.opts.clock)().max(floor)
    }

    /// Raises the floor to now. Every look at the status does, not only a server answer: offline
    /// past the ticket's end, winding the clock back must not bring the ticket back.
    fn see_now(&self, inner: &mut Inner) {
        let now = self.mono_now(inner);
        if let Some(s) = inner.stored.as_mut() {
            s.max_seen_at = Some(now);
        }
    }

    /// The held session's ticket if the server signed it, expired or not: an expiry is no
    /// sign-out ([`compute_auth_state`]).
    fn ticket(&self, inner: &Inner) -> Option<TicketPayload> {
        let (stored, key) = (inner.stored.as_ref()?, self.opts.key.as_ref()?);
        verify_ticket(&stored.ticket, key)
    }

    fn state_of(&self, inner: &mut Inner) -> AuthState {
        if self.opts.bypass {
            return AuthState {
                status: AuthStatus::LoggedIn,
                email: Some("dev@bypass".into()),
                ..AuthState::logged_out()
            };
        }
        self.see_now(inner);
        let last = inner.stored.as_ref().map(|s| s.last_refresh_ok_at);
        let mut s = compute_auth_state(self.ticket(inner).as_ref(), last, self.mono_now(inner));
        // Server-owned extras decorate only a state that has a session.
        if s.status != AuthStatus::LoggedOut {
            if let Some(p) = &inner.profile {
                s.username = Some(p.username.clone());
                s.leaderboard_hidden = Some(p.leaderboard_hidden);
            } else {
                s.last_username = inner.stored.as_ref().and_then(|st| st.username.clone());
            }
            s.totp_enabled = inner.totp_enabled;
            s.email_confirmed = inner.email_confirmed;
            s.has_password = inner.has_password;
            s.provider = inner.stored.as_ref().and_then(|st| st.provider.clone());
            s.premium = inner.premium.clone();
        }
        s
    }

    pub fn state(&self) -> AuthState {
        self.state_of(&mut lock(&self.inner))
    }

    fn emit(&self) {
        let _order = lock(&self.emit_lock);
        let s = {
            let mut inner = lock(&self.inner);
            let s = self.state_of(&mut inner);
            inner.last_emitted = Some((s.status, s.is_admin));
            s
        };
        (self.opts.on_state)(&s);
    }

    fn finish(&self, after: After) {
        self.write(after.disk);
        if after.emit {
            self.emit();
        }
        if let Some(old) = after.retire {
            self.post("/v1/logout", None, Some(&old));
        }
    }

    /// Does a store write decided under the lock, unless a later one is done already.
    fn write(&self, write: Option<DiskWrite>) {
        let Some(DiskWrite { seq, op }) = write else { return };
        let mut done = lock(&self.disk_done);
        if seq <= *done {
            return;
        }
        *done = seq;
        let path = &self.opts.store_path;
        match op {
            DiskOp::Clear => store::clear(path),
            DiskOp::Save { auth, clear_on_fail } => {
                if !store::save(path, &self.storage(), &auth).unwrap_or(false) && clear_on_fail {
                    store::clear(path);
                }
            }
        }
    }

    /// Tells the UI what the clock alone changed (online → offline, an admin claim that ran out),
    /// which no answer would report, and writes the clock floor about hourly. The app calls it
    /// every [`STATE_TICK_MS`].
    pub fn tick_state(&self) {
        if self.opts.bypass {
            return;
        }
        let (changed, write) = {
            let mut inner = lock(&self.inner);
            let s = self.state_of(&mut inner);
            let changed = Some((s.status, s.is_admin)) != inner.last_emitted;
            (changed, inner.floor_write(FLOOR_SAVE_EVERY_MS))
        };
        self.write(write);
        if changed {
            self.emit();
        }
    }

    /// Writes the clock floor as it is now, so the next start sees it (the app's quit).
    pub fn save_clock_floor(&self) {
        if self.opts.bypass {
            return;
        }
        let write = {
            let mut inner = lock(&self.inner);
            self.see_now(&mut inner);
            inner.floor_write(1)
        };
        self.write(write);
    }

    /// Drops the session: in RAM, on disk, and any answer still in flight for it.
    fn wipe(&self, inner: &mut Inner) -> After {
        inner.epoch += 1;
        inner.stored = None;
        inner.misses = 0;
        inner.profile = None;
        inner.premium = None;
        inner.totp_enabled = None;
        inner.email_confirmed = None;
        inner.has_password = None;
        inner.drop_pending();
        inner.retire_on_accept = false;
        inner.reauth_proof_at = 0;
        After { emit: true, retire: None, disk: Some(inner.disk(DiskOp::Clear)) }
    }

    /// Ends the session `token` named, if it is still the one held (a 401 for it).
    /// A 403 `email-unconfirmed` (#635): the account settings show "Confirm your address" from now.
    fn unconfirmed(&self, token: &str) {
        {
            let mut inner = lock(&self.inner);
            if !inner.holds(token) {
                return;
            }
            inner.email_confirmed = Some(false);
        }
        self.emit();
    }

    fn wipe_if_held(&self, token: &str) {
        let after = {
            let mut inner = lock(&self.inner);
            if !inner.holds(token) {
                return;
            }
            self.wipe(&mut inner)
        };
        self.finish(after);
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        self.send(&Request {
            method,
            url: format!("{}{path}", self.opts.api_url),
            token: token.map(|t| Zeroizing::new(t.to_string())),
            body,
            timeout: None,
        })
    }

    /// The one way out; what is in front of a server that is down answers with a 5xx.
    fn send(&self, request: &Request) -> Response {
        let r = self.opts.transport.send(request);
        self.reached.store(r.status != 0 && r.status < 500, Ordering::SeqCst);
        r
    }

    /// The server answered the last request, whichever it was (or none went out yet).
    pub fn reached(&self) -> bool {
        self.reached.load(Ordering::SeqCst)
    }

    /// [`Self::request`] with the session's `token` and a `timeout` of its own.
    fn request_for(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Response {
        self.send(&Request {
            method,
            url: format!("{}{path}", self.opts.api_url),
            token: Some(Zeroizing::new(token.to_string())),
            body,
            timeout: Some(timeout),
        })
    }

    fn post(&self, path: &str, body: Option<Value>, token: Option<&str>) -> Response {
        self.request(Method::Post, path, token, body)
    }

    /// A sign-in's or refresh's body with this device's name in it (#634).
    fn named(&self, mut body: Value) -> Value {
        if !self.opts.device.is_empty() {
            body["device"] = self.opts.device.as_str().into();
        }
        body
    }

    /// Takes a session from a sign-in, a second factor or a refresh. `false` = the body is not a
    /// session (nothing stored). `identity_change`: the sign-in path, which may replace another
    /// account's session.
    fn accept(&self, inner: &mut Inner, body: &Value, identity_change: bool) -> Option<After> {
        let success = AuthSuccess::parse(body)?;
        // Absent (an older server): the last word stands.
        if let Some(premium) = success.premium.clone() {
            inner.premium = Some(premium);
        }
        // Absent or mistyped = unknown, left as it is; an explicit null = none chosen yet.
        if let Some(username) = success.username {
            inner.profile =
                Some(Profile { username, leaderboard_hidden: success.leaderboard_hidden });
        }
        if let Some(on) = success.totp_enabled {
            inner.totp_enabled = Some(on);
        }
        if let Some(confirmed) = success.email_confirmed {
            inner.email_confirmed = Some(confirmed);
        }
        if let Some(has) = success.has_password {
            inner.has_password = Some(has);
        }
        let mut after = After { emit: true, retire: None, disk: None };
        // A re-proof replaced the session: end the one it replaced. Never on a refresh, whose
        // predecessor belongs to the server's rotation.
        if identity_change && std::mem::take(&mut inner.retire_on_accept) {
            after.retire = inner.token().filter(|old| **old != *success.token);
        }
        let mut now = self.mono_now(inner);
        // A floor past the new ticket's end is a clock that ran ahead and was put right (a VM
        // resume, a date set for a test). The server's signature outranks it: kept, every fresh
        // ticket would arrive expired, and only deleting the store would end that.
        let key = self.opts.key.as_ref();
        let signed = key.and_then(|k| verify_ticket(&success.ticket, k));
        if let Some(t) = signed.filter(|t| !t.live_at(now)) {
            now = (self.opts.clock)().max(t.iat as i64);
            // Stamped by the wrong clock: it would read as younger than it is.
            inner.reauth_proof_at = 0;
        }
        // A sign-in stores how it signed in; a refresh keeps what the session had.
        let provider = if identity_change {
            inner.via.clone()
        } else {
            inner.stored.as_ref().and_then(|s| s.provider.clone())
        };
        // The name as last heard; an answer without one keeps this account's.
        let username = match &inner.profile {
            Some(p) => p.username.clone(),
            None => {
                let held = inner.stored.as_ref().filter(|s| s.email == success.email);
                held.and_then(|s| s.username.clone())
            }
        };
        // The server answered: the next refresh is the usual beat again.
        inner.misses = 0;
        inner.stored = Some(StoredAuth {
            provider,
            username,
            email: success.email,
            session_token: success.token,
            ticket: success.ticket,
            last_refresh_ok_at: now,
            max_seen_at: Some(now),
        });
        let op = if inner.persist {
            inner.floor_saved = now;
            let auth = inner.stored.clone().expect("just set");
            // Not written (no keystore for a moment, a full disk): on a sign-in the store may still
            // hold ANOTHER account, which the next start would boot into, so it goes. On a refresh
            // it holds this same account; keep it, the next beat writes again.
            DiskOp::Save { auth, clear_on_fail: identity_change }
        } else {
            DiskOp::Clear
        };
        after.disk = Some(inner.disk(op));
        Some(after)
    }

    /// One sign-in request. `prelude` runs under the lock before it is sent.
    fn credential_call(
        &self,
        path: &str,
        body: Value,
        prelude: impl FnOnce(&mut Inner),
    ) -> (LoginResult, u64) {
        let generation = {
            let mut inner = lock(&self.inner);
            prelude(&mut inner);
            inner.cred_gen += 1;
            // A new sign-in abandons the proof of an earlier one, which could otherwise sign THAT
            // account in with a later code.
            inner.drop_pending();
            inner.cred_gen
        };
        let r = self.post(path, Some(self.named(body)), None);
        let mut inner = lock(&self.inner);
        if generation != inner.cred_gen {
            return (login_err(Code::Superseded), generation);
        }
        if r.status == 0 {
            return (login_err(Code::Network), generation);
        }
        if r.status == 200 {
            // A 200 on /v1/login is a session or a challenge; the challenge is told by its own
            // marker, so a malformed body is neither.
            // Only a provider sign-in's redeem answers this; the grant stays with the caller.
            if r.json.get("linkRequired") == Some(&Value::Bool(true)) {
                return (Ok(LoginOk::LinkRequired(str_field(&r.json, "email"))), generation);
            }
            if let Some(pending) = totp_challenge(&r.json) {
                inner.pending_totp = Some(pending);
                inner.pending_attempts = 0;
                inner.pending_at = self.mono_now(&inner);
                return (Ok(LoginOk::TotpRequired), generation);
            }
            let Some(after) = self.accept(&mut inner, &r.json, true) else {
                return (login_err(Code::InvalidRequest), generation);
            };
            drop(inner);
            self.finish(after);
            return (Ok(LoginOk::SignedIn), generation);
        }
        let providers = known_providers(r.json.get("providers"));
        (Err(LoginError { code: error_code(&r), retry: false, providers }), generation)
    }

    pub fn login(&self, email: &str, password: &str, remember: bool) -> LoginResult {
        let body = json!({ "email": email, "password": password });
        self.credential_call("/v1/login", body, |inner| {
            inner.retire_on_accept = false;
            inner.persist = remember;
            inner.via = None;
        })
        .0
    }

    /// A browser sign-in through `provider` against this manager's server, its loopback listening.
    /// `None`: an unknown provider, or no port to listen on.
    pub fn oauth_flow(&self, provider: &str) -> Option<Flow> {
        Flow::begin(&self.opts.api_url, provider)
    }

    /// The providers the server offers a sign-in through, in this build's order. Empty when it
    /// offers none, is an older server or cannot be reached: the card then shows no buttons.
    pub fn oauth_providers(&self) -> Vec<&'static str> {
        if self.opts.bypass {
            return Vec::new();
        }
        let r = self.request(Method::Get, "/v1/oauth/providers", None, None);
        if r.status != 200 {
            return Vec::new();
        }
        known_providers(r.json.get("providers"))
    }

    /// A sign-in through a provider: waits for the browser to come back to `flow` (or `cancel`),
    /// then redeems the code as a password sign-in would. `LinkRequired`: the address belongs to a
    /// password account, whose password [`Self::submit_link`] takes.
    pub fn oauth_sign_in(&self, flow: &Flow, remember: bool, cancel: &AtomicBool) -> LoginResult {
        let code = match flow.wait(cancel, oauth::WAIT) {
            Ok(code) => code,
            Err(code) => return login_err(code),
        };
        let body = json!({ "code": *code, "verifier": **flow.verifier() });
        let provider = flow.provider.to_string();
        let (r, generation) = self.credential_call("/v1/oauth/redeem", body, |inner| {
            inner.retire_on_accept = false;
            inner.persist = remember;
            inner.via = Some(provider);
        });
        if matches!(r, Ok(LoginOk::LinkRequired(_))) {
            let mut inner = lock(&self.inner);
            if generation == inner.cred_gen {
                inner.pending_link = Some(PendingLink { code, verifier: flow.verifier().clone() });
            }
        }
        r
    }

    /// The password of the account a provider sign-in found: right, the provider is linked and the
    /// sign-in goes on (perhaps to its second factor); wrong, too many tries (#654) or unanswered,
    /// the link is kept for another try, as the server keeps it.
    pub fn submit_link(&self, password: &str) -> LoginResult {
        let Some(link) = lock(&self.inner).pending_link.clone() else {
            return login_err(Code::Unauthorized);
        };
        let body = json!({ "code": *link.code, "verifier": *link.verifier, "password": password });
        // Remember and the provider stay as the redeem set them.
        let (r, generation) = self.credential_call("/v1/oauth/link", body, |_| {});
        if matches!(&r, Err(e) if link_kept(&e.code)) {
            let mut inner = lock(&self.inner);
            if generation == inner.cred_gen {
                inner.pending_link = Some(link);
            }
        }
        r
    }

    /// A provider sign-in is waiting for a password.
    pub fn has_pending_link(&self) -> bool {
        lock(&self.inner).pending_link.is_some()
    }

    /// [`Self::reauthenticate`] for a session that signed in through a provider: a fresh browser
    /// sign-in, which the server refuses unless it is this same account. Through, the next
    /// `reauthenticate` answers `Ok` once without a password; with two-factor on it answers
    /// `TotpRequired` first, as the password path does.
    pub fn oauth_reauthenticate(&self, flow: &Flow, cancel: &AtomicBool) -> LoginResult {
        let Some(email) = lock(&self.inner).stored.as_ref().map(|s| s.email.clone()) else {
            return login_err(Code::Unauthorized);
        };
        let code = match flow.wait(cancel, oauth::WAIT) {
            Ok(code) => code,
            Err(code) => return login_err(code),
        };
        let body = json!({ "code": *code, "verifier": **flow.verifier(), "email": email });
        let provider = flow.provider.to_string();
        let (r, generation) = self.credential_call("/v1/oauth/redeem", body, |inner| {
            inner.retire_on_accept = true;
            inner.via = Some(provider);
        });
        let mut inner = lock(&self.inner);
        if generation == inner.cred_gen {
            match &r {
                Ok(LoginOk::SignedIn) => inner.reauth_proof_at = self.mono_now(&inner),
                Ok(LoginOk::TotpRequired) => inner.reauth_challenge = true,
                _ => inner.retire_on_accept = false,
            }
        }
        r
    }

    /// "Forgot password?" (#632): the server mails a reset code to `email` if it is a password
    /// account's. The answer is the same for every address.
    pub fn request_password_reset(&self, email: &str) -> Result<(), Code> {
        let r = self.post("/v1/password/forgot", Some(json!({ "email": email })), None);
        match r.status {
            0 => Err(Code::Network),
            200 => Ok(()),
            _ => Err(error_code(&r)),
        }
    }

    /// The mailed reset code with the new password: the password is set, every other session of
    /// the account ends, and this one signs in as [`Self::login`] would (the second factor too).
    pub fn reset_password(
        &self,
        email: &str,
        code: &str,
        password: &str,
        remember: bool,
    ) -> LoginResult {
        let body = json!({ "email": email, "code": code, "password": password });
        self.credential_call("/v1/password/reset", body, |inner| {
            inner.retire_on_accept = false;
            inner.persist = remember;
            inner.via = None;
        })
        .0
    }

    /// A new account from the address and the password, at once (#635): no code, and the address
    /// unconfirmed until the user clicks the mailed link. A `None` username is left out of the body
    /// (the server validates a field that is there).
    pub fn register(
        &self,
        email: &str,
        password: &str,
        username: Option<&str>,
        remember: bool,
    ) -> LoginResult {
        let mut body = json!({ "email": email, "password": password });
        if let Some(u) = username {
            body["username"] = u.into();
        }
        self.credential_call("/v1/register", body, |inner| {
            inner.retire_on_accept = false;
            inner.persist = remember;
            inner.via = None;
        })
        .0
    }

    /// Step two of a two-step sign-in: the code (or a backup code) for the proof held here. The
    /// proof never leaves this type. A wrong code keeps it while the server still would (the same
    /// attempt ceiling and lifetime); no answer keeps it uncounted; anything else spends it.
    pub fn submit_totp(&self, code: &str) -> LoginResult {
        let (pending, generation) = {
            let mut inner = lock(&self.inner);
            let Some(pending) = inner.pending_totp.clone() else {
                return login_err(Code::Unauthorized);
            };
            inner.cred_gen += 1;
            (pending, inner.cred_gen)
        };
        let body = self.named(json!({ "pending": *pending, "code": code }));
        let r = self.post("/v1/login/totp", Some(body), None);
        let mut inner = lock(&self.inner);
        if generation != inner.cred_gen {
            return login_err(Code::Superseded);
        }
        if r.status == 0 {
            return retry_err(Code::Network);
        }
        if r.status == 200 {
            let reauth = inner.reauth_challenge;
            inner.drop_pending();
            let Some(after) = self.accept(&mut inner, &r.json, true) else {
                return login_err(Code::InvalidRequest);
            };
            if reauth {
                inner.reauth_proof_at = self.mono_now(&inner);
            }
            drop(inner);
            self.finish(after);
            return Ok(LoginOk::SignedIn);
        }
        let code = error_code(&r);
        // The server in trouble decided nothing about the code either.
        if code == Code::ServerError {
            return retry_err(code);
        }
        if code == Code::InvalidCode {
            inner.pending_attempts += 1;
            let alive = inner.pending_attempts < TOTP_PENDING_MAX_ATTEMPTS
                && self.mono_now(&inner) - inner.pending_at < TOTP_PENDING_TTL_MS;
            if alive {
                return retry_err(code);
            }
        }
        inner.drop_pending();
        login_err(code)
    }

    /// The user backed out of the code step. Nothing is sent; the server's row simply expires.
    /// Also drops a provider sign-in waiting for its link password.
    pub fn cancel_totp(&self) {
        let mut inner = lock(&self.inner);
        inner.drop_pending();
        inner.retire_on_accept = false;
    }

    /// A two-step sign-in is waiting for its code.
    pub fn has_pending_totp(&self) -> bool {
        lock(&self.inner).pending_totp.is_some()
    }

    /// Signs out. The terminals are not this type's business; they keep running. `false`: the
    /// server could not be told, and the session stays valid there until it expires (#511).
    pub fn logout(&self) -> bool {
        let (token, after) = {
            let mut inner = lock(&self.inner);
            let token = inner.token();
            inner.persist = false;
            // A sign-out supersedes a sign-in in flight (a 401 of a dead session does not, so this
            // is here and not in `wipe`).
            inner.cred_gen += 1;
            (token, self.wipe(&mut inner))
        };
        self.finish(after);
        let Some(t) = token else { return true };
        // 401: the session had ended already.
        matches!(self.post("/v1/logout", None, Some(&t)).status, 200..=299 | 401)
    }

    /// The heartbeat: 200 renews, 401 ends the session, and anything else leaves it as it is,
    /// offline until the server answers. The server ends a session with 401 only, so a 403 here is
    /// from something in between (a filtering proxy's page) and ends nothing, as on the sync calls.
    /// Returns at once while another refresh of the same session is in flight.
    pub fn refresh_now(&self) {
        let (generation, token) = {
            let mut inner = lock(&self.inner);
            if self.opts.bypass || inner.refresh_in_flight == Some(inner.epoch) {
                return;
            }
            let Some(token) = inner.token() else { return };
            inner.refresh_in_flight = Some(inner.epoch);
            (inner.epoch, token)
        };
        // Cleared on every way out, a panic in the transport included: a marker left set would
        // stop the heartbeat for the rest of the session.
        let in_flight = InFlight { m: self, generation };
        // The name rides every refresh, so a session signed in by an older build gets it too.
        let body = (!self.opts.device.is_empty()).then(|| self.named(json!({})));
        let r = self.post("/v1/refresh", body, Some(&token));
        #[cfg(test)]
        {
            // Right before the lock that stores the answer, so a marker cleared any earlier shows.
            // Out of its lock first: the hook may ask for a refresh itself.
            let answered = lock(&self.refresh_answered).take();
            if let Some(answered) = answered {
                answered(self);
            }
        }
        let after = {
            let mut inner = lock(&self.inner);
            in_flight.settle(&mut inner);
            if generation != inner.epoch || !inner.holds(&token) {
                return;
            }
            let after = match r.status {
                // A body that is not a session is not stored; the session held stays.
                200 => self.accept(&mut inner, &r.json, false),
                401 => Some(self.wipe(&mut inner)),
                _ => None,
            };
            // Not answered: the next try comes sooner ([`Self::next_refresh_ms`]).
            if after.is_none() {
                inner.misses = inner.misses.saturating_add(1);
            }
            after
        };
        if let Some(after) = after {
            self.finish(after);
        }
    }

    /// The wait before the app's next [`Self::refresh_now`], counted from the last one that came
    /// back, whatever asked for it: the usual beat, or sooner while the server does not answer
    /// ([`refresh_delay_ms`]).
    pub fn next_refresh_ms(&self) -> i64 {
        refresh_delay_ms(lock(&self.inner).misses)
    }

    /// The server answered the last refresh (or none was due yet). False from the first refresh it
    /// did not answer until the next one it does.
    pub fn server_answers(&self) -> bool {
        lock(&self.inner).misses == 0
    }

    /// The window got focus (a laptop woke up): refresh now, unless the last one is recent.
    pub fn refresh_on_focus(&self) {
        let recent = {
            let inner = lock(&self.inner);
            let now = self.mono_now(&inner);
            inner.stored.as_ref().is_some_and(|s| now - s.last_refresh_ok_at < FOCUS_COALESCE_MS)
        };
        if !recent {
            self.refresh_now();
        }
    }

    /// The boot: tells the state once (so every start path reaches `on_state`, an offline one
    /// too), then refreshes. The app then calls [`Self::refresh_now`] after every
    /// [`Self::next_refresh_ms`] and [`Self::tick_state`] every [`STATE_TICK_MS`].
    pub fn start(&self) {
        self.emit();
        self.refresh_now();
    }

    /// A signed-in call with the session token. `None` = signed out (no request was sent).
    fn with_session(&self) -> Option<Zeroizing<String>> {
        if self.opts.bypass { None } else { lock(&self.inner).token() }
    }

    /// The leaderboard name and/or the opt-out. The new profile is told at once.
    pub fn set_profile(&self, username: Option<&str>, hidden: Option<bool>) -> Result<(), Code> {
        let token = self.with_session().ok_or(Code::Unauthorized)?;
        let mut body = Map::new();
        if let Some(u) = username {
            body.insert("username".into(), u.into());
        }
        if let Some(h) = hidden {
            body.insert("leaderboardHidden".into(), h.into());
        }
        let r = self.post("/v1/profile", Some(Value::Object(body)), Some(&token));
        match r.status {
            0 => Err(Code::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 => {
                let write = {
                    let mut inner = lock(&self.inner);
                    if !inner.holds(&token) {
                        return Ok(());
                    }
                    let old = inner.profile.take();
                    inner.profile = Some(Profile {
                        username: match username {
                            Some(u) => Some(u.to_string()),
                            None => old.as_ref().and_then(|p| p.username.clone()),
                        },
                        leaderboard_hidden: hidden
                            .unwrap_or_else(|| old.is_some_and(|p| p.leaderboard_hidden)),
                    });
                    let renamed = match (username, inner.stored.as_mut()) {
                        (Some(name), Some(stored)) => {
                            stored.username = Some(name.to_string());
                            inner.persist.then(|| inner.stored.clone()).flatten()
                        }
                        _ => None,
                    };
                    renamed.map(|auth| inner.disk(DiskOp::Save { auth, clear_on_fail: false }))
                };
                self.write(write);
                self.emit();
                Ok(())
            }
            _ => Err(error_code(&r)),
        }
    }

    /// A two-factor enrollment call. 404 = a server without the routes ([`Code::Unsupported`]).
    /// The token it was sent with comes back too.
    fn totp_call<T>(
        &self,
        path: &str,
        body: Value,
        pick: impl FnOnce(&Value) -> Option<T>,
    ) -> Result<(T, Zeroizing<String>), Code> {
        let token = self.with_session().ok_or(Code::Unauthorized)?;
        let r = self.post(path, Some(body), Some(&token));
        match r.status {
            0 => Err(Code::Network),
            404 => Err(Code::Unsupported),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 => pick(&r.json).map(|t| (t, token)).ok_or(Code::InvalidRequest),
            403 if error_code(&r) == Code::EmailUnconfirmed => {
                self.unconfirmed(&token);
                Err(Code::EmailUnconfirmed)
            }
            _ => Err(error_code(&r)),
        }
    }

    /// A pending secret; nothing is on until [`Self::totp_enable`] verifies a code from it.
    pub fn totp_setup(&self) -> Result<TotpSetup, Code> {
        self.totp_call("/v1/totp/setup", json!({}), |j| {
            Some(TotpSetup { secret: str_field(j, "secret")?, uri: str_field(j, "uri")? })
        })
        .map(|(setup, _)| setup)
    }

    /// Turns two-factor on; the backup codes come back exactly once.
    pub fn totp_enable(&self, code: &str) -> Result<Vec<String>, Code> {
        let (codes, token) = self.totp_call("/v1/totp/enable", json!({ "code": code }), |j| {
            let list = j.get("backupCodes")?.as_array()?;
            let codes: Option<Vec<String>> =
                list.iter().map(|c| c.as_str().map(String::from)).collect();
            codes.filter(|c| !c.is_empty())
        })?;
        self.set_totp_flag(&token, true);
        Ok(codes)
    }

    pub fn totp_disable(&self, code: &str) -> Result<(), Code> {
        let ((), token) =
            self.totp_call("/v1/totp/disable", json!({ "code": code }), |_| Some(()))?;
        self.set_totp_flag(&token, false);
        // The server took an admin's rights with it; the ticket held still says admin (#252).
        self.refresh_now();
        Ok(())
    }

    /// Shows the new two-factor state at once, without waiting for the next beat; only on the
    /// session the call was made for.
    fn set_totp_flag(&self, token: &str, on: bool) {
        {
            let mut inner = lock(&self.inner);
            if !inner.holds(token) {
                return;
            }
            inner.totp_enabled = Some(on);
        }
        self.emit();
    }

    /// "Send again" (#635): a new confirmation link to the account's address. `Ok(true)`: it is
    /// confirmed already (on another device, say), which is told at once; no mail went out.
    pub fn resend_confirmation(&self) -> Result<bool, Code> {
        let token = self.with_session().ok_or(Code::Unauthorized)?;
        let r = self.post("/v1/email/resend", None, Some(&token));
        match r.status {
            0 => Err(Code::Network),
            404 => Err(Code::Unsupported),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 if r.json.get("confirmed") == Some(&Value::Bool(true)) => {
                {
                    let mut inner = lock(&self.inner);
                    if !inner.holds(&token) {
                        return Ok(true);
                    }
                    inner.email_confirmed = Some(true);
                }
                self.emit();
                Ok(true)
            }
            200 => Ok(false),
            _ => Err(error_code(&r)),
        }
    }

    /// Redeem code (#636): Premium from a code, told at once. `InvalidCode`: no such code, or
    /// used. An alpha account has it for good and takes none (409 `already-premium`); an address
    /// not confirmed yet takes none either (403 `email-unconfirmed`).
    pub fn redeem_premium(&self, code: &str) -> Result<Premium, Code> {
        let token = self.with_session().ok_or(Code::Unauthorized)?;
        let r = self.post("/v1/premium/redeem", Some(json!({ "code": code })), Some(&token));
        match r.status {
            0 => Err(Code::Network),
            404 => Err(Code::Unsupported),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 => {
                let p = r.json.get("premium").and_then(premium).ok_or(Code::InvalidRequest)?;
                {
                    let mut inner = lock(&self.inner);
                    if !inner.holds(&token) {
                        return Ok(p);
                    }
                    inner.premium = Some(p.clone());
                }
                self.emit();
                Ok(p)
            }
            403 if error_code(&r) == Code::EmailUnconfirmed => {
                self.unconfirmed(&token);
                Err(Code::EmailUnconfirmed)
            }
            _ => Err(error_code(&r)),
        }
    }

    /// The account's vault. `Ok(None)` = none stored yet. Only a 401 ends the session; a 403 can be
    /// infrastructure in front of the server.
    pub fn sync_get(&self) -> Result<Option<SyncBlob>, SyncError> {
        let token = lock(&self.inner).token().ok_or(SyncError::Unauthorized)?;
        let r = self.request(Method::Get, "/v1/sync", Some(&token), None);
        match r.status {
            0 => Err(SyncError::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(SyncError::Unauthorized)
            }
            403 => Err(SyncError::Unauthorized),
            404 => Ok(None),
            200 => sync_blob(&r.json).map(Some).ok_or(SyncError::Network),
            _ => Err(SyncError::Network),
        }
    }

    /// Stores the vault over revision `base_rev`.
    pub fn sync_put(&self, base_rev: u64, envelope: &str) -> Result<SyncPut, SyncError> {
        let token = lock(&self.inner).token().ok_or(SyncError::Unauthorized)?;
        let body = json!({ "baseRev": base_rev, "envelope": envelope });
        let r = self.request(Method::Put, "/v1/sync", Some(&token), Some(body));
        match r.status {
            0 => Err(SyncError::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(SyncError::Unauthorized)
            }
            403 if error_code(&r) == Code::EmailUnconfirmed => {
                self.unconfirmed(&token);
                Err(SyncError::EmailUnconfirmed)
            }
            403 if error_code(&r) == Code::PremiumRequired => Err(SyncError::PremiumRequired),
            403 => Err(SyncError::Unauthorized),
            413 => Err(SyncError::TooLarge),
            200 => rev_field(&r.json).map(|rev| SyncPut::Stored { rev }).ok_or(SyncError::Network),
            409 => r
                .json
                .get("current")
                .and_then(sync_blob)
                .map(SyncPut::Conflict)
                .ok_or(SyncError::Network),
            _ => Err(SyncError::Network),
        }
    }

    /// The account's memory notes (#280). `Ok(None)` = none stored yet, which only the route's own
    /// 404 says ([`NO_NOTES`]); a 403 is as [`Self::sync_get`]'s.
    pub fn sync_memory_get(&self) -> Result<Option<MemoryBlob>, SyncError> {
        let token = lock(&self.inner).token().ok_or(SyncError::Unauthorized)?;
        let r = self.request_for(Method::Get, "/v1/sync/memory", &token, None, MEMORY_TIMEOUT);
        match r.status {
            0 => Err(SyncError::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(SyncError::Unauthorized)
            }
            403 => Err(SyncError::Unauthorized),
            404 if r.json.get("error").and_then(Value::as_str) == Some(NO_NOTES) => Ok(None),
            404 => Err(SyncError::NoRoute),
            200 => memory_blob(&r.json).map(Some).ok_or(SyncError::Network),
            _ => Err(SyncError::Network),
        }
    }

    /// Stores the memory notes over revision `base_rev`, as [`Self::sync_put`] the vault.
    pub fn sync_memory_put(&self, base_rev: u64, envelope: &str) -> Result<MemoryPut, SyncError> {
        let token = lock(&self.inner).token().ok_or(SyncError::Unauthorized)?;
        let body = json!({ "baseRev": base_rev, "envelope": envelope });
        let r =
            self.request_for(Method::Put, "/v1/sync/memory", &token, Some(body), MEMORY_TIMEOUT);
        match r.status {
            0 => Err(SyncError::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(SyncError::Unauthorized)
            }
            403 if error_code(&r) == Code::EmailUnconfirmed => {
                self.unconfirmed(&token);
                Err(SyncError::EmailUnconfirmed)
            }
            403 if error_code(&r) == Code::PremiumRequired => Err(SyncError::PremiumRequired),
            403 => Err(SyncError::Unauthorized),
            413 => Err(SyncError::TooLarge),
            200 => {
                rev_field(&r.json).map(|rev| MemoryPut::Stored { rev }).ok_or(SyncError::Network)
            }
            409 => match r.json.get("current") {
                Some(Value::Null) => Ok(MemoryPut::Conflict(None)),
                Some(current) => memory_blob(current)
                    .map(|b| MemoryPut::Conflict(Some(b)))
                    .ok_or(SyncError::Network),
                None => Err(SyncError::Network),
            },
            _ => Err(SyncError::Network),
        }
    }

    /// Replaces the vault outright, and with `memory` the memory notes' row (#280: the new vault's
    /// empty notes; without it the server leaves an empty row that names no vault). A 403
    /// `reauth-required` asks for [`Self::reauthenticate`].
    pub fn sync_reset(&self, envelope: &str, memory: Option<&str>) -> Result<u64, SyncError> {
        let token = lock(&self.inner).token().ok_or(SyncError::Unauthorized)?;
        let mut body = json!({ "envelope": envelope });
        if let Some(memory) = memory {
            body["memory"] = memory.into();
        }
        let r = self.post("/v1/sync/reset", Some(body), Some(&token));
        match r.status {
            0 => Err(SyncError::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(SyncError::Unauthorized)
            }
            403 if r.json.get("error").and_then(Value::as_str) == Some("reauth-required") => {
                Err(SyncError::ReauthRequired)
            }
            403 if error_code(&r) == Code::EmailUnconfirmed => {
                self.unconfirmed(&token);
                Err(SyncError::EmailUnconfirmed)
            }
            403 if error_code(&r) == Code::PremiumRequired => Err(SyncError::PremiumRequired),
            403 => Err(SyncError::Unauthorized),
            413 => Err(SyncError::TooLarge),
            200 => rev_field(&r.json).ok_or(SyncError::Network),
            _ => Err(SyncError::Network),
        }
    }

    /// Proves the password again for a destructive call (the sync reset), through the ordinary
    /// sign-in. Leaves "stay signed in" as it is. With two-factor on it answers `TotpRequired`;
    /// after [`Self::submit_totp`] the next call answers `Ok` once without another sign-in.
    pub fn reauthenticate(&self, password: &str) -> Reproof {
        let email = {
            let mut inner = lock(&self.inner);
            let Some(email) = inner.stored.as_ref().map(|s| s.email.clone()) else {
                return Reproof::BadCredentials;
            };
            let at = inner.reauth_proof_at;
            inner.reauth_proof_at = 0;
            if at > 0 && self.mono_now(&inner) - at < REAUTH_PROOF_REUSE_MS {
                return Reproof::Ok;
            }
            email
        };
        let body = json!({ "email": email, "password": password });
        let (r, generation) = self.credential_call("/v1/login", body, |inner| {
            inner.retire_on_accept = true;
            // A password session: an earlier provider sign-in is no longer how it signed in.
            inner.via = None;
        });
        let mut inner = lock(&self.inner);
        // Only while this call is the latest: a superseded one must not touch what a newer
        // re-proof set up.
        if generation == inner.cred_gen {
            if r.is_err() {
                inner.retire_on_accept = false;
            }
            if r == Ok(LoginOk::TotpRequired) {
                inner.reauth_challenge = true;
            }
        }
        reproof(r)
    }

    /// Deletes the account on the server (#633). `email` is the address the user typed to confirm,
    /// which the server checks too. It wants a fresh sign-in first ([`Self::confirm_identity`] or
    /// [`Self::oauth_reauthenticate`]), else `ReauthRequired`. Gone, the session is dropped as a
    /// sign-out drops it, the store included; there is nothing left to tell the server.
    pub fn delete_account(&self, email: &str) -> Result<(), Code> {
        let token = self.with_session().ok_or(Code::Unauthorized)?;
        let r = self.post("/v1/account/delete", Some(json!({ "email": email })), Some(&token));
        match r.status {
            0 => Err(Code::Network),
            404 => Err(Code::Unsupported),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 => {
                let after = {
                    let mut inner = lock(&self.inner);
                    // Only the deleted account's session: a refresh may have rotated its token.
                    let deleted = email.trim().to_lowercase();
                    if !inner.stored.as_ref().is_some_and(|s| s.email.to_lowercase() == deleted) {
                        return Ok(());
                    }
                    inner.persist = false;
                    inner.cred_gen += 1;
                    self.wipe(&mut inner)
                };
                self.finish(after);
                Ok(())
            }
            _ => Err(error_code(&r)),
        }
    }

    /// The admin step-up: the password step of a two-factor sign-in for this account. Unlike
    /// [`Self::reauthenticate`] it parks no proof for a sync reset nobody started.
    pub fn confirm_identity(&self, password: &str) -> Reproof {
        let email = {
            let inner = lock(&self.inner);
            match inner.stored.as_ref() {
                Some(s) if !self.opts.bypass => s.email.clone(),
                _ => return Reproof::BadCredentials,
            }
        };
        let body = json!({ "email": email, "password": password });
        let (r, generation) = self.credential_call("/v1/login", body, |inner| {
            inner.retire_on_accept = true;
            // A password session: an earlier provider sign-in is no longer how it signed in.
            inner.via = None;
        });
        let mut inner = lock(&self.inner);
        if r.is_err() && generation == inner.cred_gen {
            inner.retire_on_accept = false;
        }
        reproof(r)
    }

    /// The account's ways in (#634).
    pub fn account_methods(&self) -> Result<Methods, Code> {
        self.admin_call(Method::Get, "/v1/account/methods", None, methods)
    }

    /// "Add" (#634): links the provider account the browser signs in with to this account, after
    /// a fresh sign-in ([`Self::confirm_identity`] or [`Self::oauth_reauthenticate`]).
    /// `AccountExists`: it belongs to another account.
    pub fn link_provider(&self, flow: &Flow, cancel: &AtomicBool) -> Result<(), Code> {
        let code = flow.wait(cancel, oauth::WAIT)?;
        let body = json!({ "code": *code, "verifier": **flow.verifier() });
        self.admin_call(Method::Post, "/v1/oauth/link-current", Some(body), |_| Some(()))
    }

    /// Unlinks `provider` after a fresh sign-in (#634); the server refuses the last way in
    /// (`LastMethod`). When it was the way this session signed in, the session proves itself
    /// the way that is left from now on: the password, else the first provider.
    pub fn remove_provider(&self, provider: &str) -> Result<Methods, Code> {
        let body = json!({ "provider": provider });
        let left =
            self.admin_call(Method::Post, "/v1/account/methods/remove", Some(body), methods)?;
        let write = {
            let mut inner = lock(&self.inner);
            let held = inner.stored.as_mut().filter(|s| s.provider.as_deref() == Some(provider));
            let Some(s) = held else { return Ok(left) };
            s.provider =
                if left.password { None } else { left.providers.first().map(|p| p.0.clone()) };
            let auth = inner.stored.clone().filter(|_| inner.persist);
            auth.map(|auth| inner.disk(DiskOp::Save { auth, clear_on_fail: false }))
        };
        self.write(write);
        self.emit();
        Ok(left)
    }

    /// The first password of an account made through a provider, after a fresh sign-in (#634).
    pub fn set_password(&self, password: &str) -> Result<(), Code> {
        let body = json!({ "password": password });
        self.admin_call(Method::Post, "/v1/password/set", Some(body), |_| Some(()))?;
        // From now on the password is the re-proof (#652), not the provider: shown at once.
        lock(&self.inner).has_password = Some(true);
        self.emit();
        Ok(())
    }

    /// A new password, after [`Self::confirm_identity`] with the current one (#634). The server
    /// signs every other device out.
    pub fn change_password(&self, password: &str) -> Result<(), Code> {
        let body = json!({ "password": password });
        self.admin_call(Method::Post, "/v1/password/change", Some(body), |_| Some(()))
    }

    /// The account's signed-in devices (#634), the most recently used first.
    pub fn devices(&self) -> Result<Vec<Device>, Code> {
        self.admin_call(Method::Get, "/v1/sessions", None, |j| {
            j.get("sessions")?.as_array()?.iter().map(device).collect()
        })
    }

    /// Signs device `id` out (#634); it notices at its next refresh. The id goes into the URL
    /// path, so only a positive integer JavaScript can name is sent.
    pub fn sign_out_device(&self, id: i64) -> Result<(), Code> {
        if !(1..=MAX_SAFE_INTEGER).contains(&id) {
            return Err(Code::InvalidRequest);
        }
        self.admin_call(Method::Post, &format!("/v1/sessions/{id}/revoke"), None, |_| Some(()))
    }

    /// Signs every device but this one out (#634).
    pub fn sign_out_other_devices(&self) -> Result<(), Code> {
        self.admin_call(Method::Post, "/v1/sessions/revoke-others", None, |_| Some(()))
    }

    /// A call about the signed-in account with its session (the admin's and the account's own,
    /// #634): 401 ends the session, any other refusal is the server's code.
    fn admin_call<T>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        pick: impl FnOnce(&Value) -> Option<T>,
    ) -> Result<T, Code> {
        let token = lock(&self.inner).token().ok_or(Code::Unauthorized)?;
        let r = self.request(method, path, Some(&token), body);
        match r.status {
            0 => Err(Code::Network),
            401 => {
                self.wipe_if_held(&token);
                Err(Code::Unauthorized)
            }
            200 => pick(&r.json).ok_or(Code::InvalidRequest),
            _ => Err(error_code(&r)),
        }
    }

    /// `count` new invite codes (1 to [`ADMIN_INVITE_CREATE_MAX`]); anything else is refused here.
    pub fn admin_invite_create(&self, count: u32) -> Result<Vec<String>, Code> {
        if !(1..=ADMIN_INVITE_CREATE_MAX).contains(&count) {
            return Err(Code::InvalidRequest);
        }
        self.admin_call(Method::Post, "/v1/admin/invites", Some(json!({ "count": count })), |j| {
            j.get("codes")?.as_array()?.iter().map(|c| c.as_str().map(String::from)).collect()
        })
    }

    pub fn admin_invite_list(&self) -> Result<Vec<AdminInvite>, Code> {
        self.admin_call(Method::Get, "/v1/admin/invites", None, |j| {
            j.get("invites")?.as_array()?.iter().map(admin_invite).collect()
        })
    }

    pub fn admin_user_list(&self) -> Result<Vec<AdminUser>, Code> {
        self.admin_call(Method::Get, "/v1/admin/users", None, |j| {
            j.get("users")?.as_array()?.iter().map(admin_user).collect()
        })
    }

    /// The id goes into the URL path, so only a positive integer JavaScript can name is sent.
    pub fn admin_user_set_disabled(&self, id: i64, disabled: bool) -> Result<(), Code> {
        if !(1..=MAX_SAFE_INTEGER).contains(&id) {
            return Err(Code::InvalidRequest);
        }
        let verb = if disabled { "disable" } else { "enable" };
        self.admin_call(Method::Post, &format!("/v1/admin/users/{id}/{verb}"), None, |_| Some(()))
    }

    pub fn admin_revoke_sessions(&self, id: i64) -> Result<(), Code> {
        if !(1..=MAX_SAFE_INTEGER).contains(&id) {
            return Err(Code::InvalidRequest);
        }
        self.admin_call(
            Method::Post,
            &format!("/v1/admin/users/{id}/revoke-sessions"),
            None,
            |_| Some(()),
        )
    }
}

/// A failed [`AuthManager::submit_link`] whose link stays for another try: the server keeps its
/// grant after a wrong password, too many tries (#654) and when it decided nothing.
pub fn link_kept(code: &Code) -> bool {
    matches!(code, Code::InvalidCredentials | Code::RateLimited | Code::Locked) || code.no_answer()
}

fn reproof(r: LoginResult) -> Reproof {
    match r {
        Ok(LoginOk::SignedIn) => Reproof::Ok,
        Ok(LoginOk::TotpRequired) => Reproof::TotpRequired,
        // Only a provider sign-in's redeem answers it, never /v1/login.
        Ok(LoginOk::LinkRequired(_)) => Reproof::BadCredentials,
        // A superseded or malformed answer did not land either: only no answer and a server in
        // trouble are told apart.
        Err(e) if e.code == Code::Network => Reproof::Network,
        Err(e) if e.code == Code::ServerError => Reproof::ServerError,
        Err(_) => Reproof::BadCredentials,
    }
}

/// A `/v1/login|register|refresh` 200, checked: the wire is not trusted.
struct AuthSuccess {
    token: Zeroizing<String>,
    ticket: String,
    email: String,
    /// `Some(None)` = an explicit null; `None` = absent or mistyped (unknown).
    username: Option<Option<String>>,
    leaderboard_hidden: bool,
    premium: Option<Premium>,
    totp_enabled: Option<bool>,
    email_confirmed: Option<bool>,
    has_password: Option<bool>,
}

impl AuthSuccess {
    fn parse(body: &Value) -> Option<AuthSuccess> {
        let session = body.get("session")?;
        session.get("expiresAt")?.as_f64()?;
        let user = body.get("user")?;
        Some(AuthSuccess {
            token: Zeroizing::new(session.get("token")?.as_str()?.to_string()),
            ticket: body.get("ticket")?.as_str()?.to_string(),
            email: user.get("email")?.as_str()?.to_string(),
            username: match user.get("username") {
                Some(Value::String(s)) => Some(Some(s.clone())),
                Some(Value::Null) => Some(None),
                _ => None,
            },
            leaderboard_hidden: user.get("leaderboardHidden") == Some(&Value::Bool(true)),
            premium: body.get("premium").and_then(premium),
            totp_enabled: user.get("totpEnabled").and_then(Value::as_bool),
            email_confirmed: user.get("emailConfirmed").and_then(Value::as_bool),
            has_password: user.get("hasPassword").and_then(Value::as_bool),
        })
    }
}

/// A two-factor challenge: `{"totpRequired": true, "pending": "<non-empty>"}`, else `None`.
fn totp_challenge(body: &Value) -> Option<Zeroizing<String>> {
    if body.get("totpRequired") != Some(&Value::Bool(true)) {
        return None;
    }
    let pending = body.get("pending")?.as_str()?;
    (!pending.is_empty()).then(|| Zeroizing::new(pending.to_string()))
}

/// What an answer that is no success says: the `error` of its body; none = `invalid-request`.
/// A 5xx names what failed only where the server says so in a code of ours (the mail routes do).
/// Its own crash answers `invalid-request`, its framework while it restarts the status' name
/// ("Service Unavailable"), the proxy in front of it nothing at all: all of them are the server
/// in trouble, not a decision about the request (#547).
fn error_code(r: &Response) -> Code {
    let said = r.json.get("error").and_then(Value::as_str).map(Code::from_wire);
    if r.status < 500 {
        return said.unwrap_or(Code::InvalidRequest);
    }
    match said {
        Some(Code::InvalidRequest | Code::Other(_)) | None => Code::ServerError,
        Some(named) => named,
    }
}

/// The providers a list of ids names, in this build's order: unknown ids and repeats left out.
fn known_providers(ids: Option<&Value>) -> Vec<&'static str> {
    let Some(ids) = ids.and_then(Value::as_array) else { return Vec::new() };
    oauth::PROVIDERS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| ids.iter().any(|o| o.as_str() == Some(*id)))
        .collect()
}

fn str_field(j: &Value, key: &str) -> Option<String> {
    j.get(key)?.as_str().map(String::from)
}

fn rev_field(j: &Value) -> Option<u64> {
    j.get("rev")?.as_u64()
}

fn sync_blob(j: &Value) -> Option<SyncBlob> {
    Some(SyncBlob { envelope: str_field(j, "envelope")?, rev: rev_field(j)? })
}

/// `{envelope, rev}` with `envelope` a string or `null` (the empty row).
fn memory_blob(j: &Value) -> Option<MemoryBlob> {
    let envelope = match j.get("envelope")? {
        Value::Null => None,
        Value::String(e) => Some(e.clone()),
        _ => return None,
    };
    Some(MemoryBlob { envelope, rev: rev_field(j)? })
}

/// A JSON number as whole ms or an id: a whole number JavaScript names exactly, else `None` (a
/// row with a fractional or huge id is malformed, and must not address another row).
fn int(v: &Value) -> Option<i64> {
    let f = v.as_f64()?;
    (f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER as f64).then_some(f as i64)
}

/// `null` or a number. An absent field is not this (`None` from the outer `get`).
fn null_or_int(v: &Value) -> Option<Option<i64>> {
    if v.is_null() { Some(None) } else { int(v).map(Some) }
}

/// The session answer's or the redeem's `premium` (#636), checked: the wire is not trusted.
fn premium(j: &Value) -> Option<Premium> {
    let source = match j.get("source")? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        _ => return None,
    };
    Some(Premium {
        active: j.get("active")?.as_bool()?,
        until: null_or_int(j.get("until")?)?,
        source,
        confirm_to_keep: j.get("confirmToKeep") == Some(&Value::Bool(true)),
        read_only_until: j.get("readOnlyUntil").and_then(int),
        vault_removed: j.get("vaultRemoved") == Some(&Value::Bool(true)),
    })
}

fn methods(j: &Value) -> Option<Methods> {
    let linked = |p: &Value| Some((str_field(p, "provider")?, int(p.get("linkedAt")?)?));
    Some(Methods {
        password: j.get("password")?.as_bool()?,
        providers: j.get("providers")?.as_array()?.iter().map(linked).collect::<Option<_>>()?,
    })
}

fn device(j: &Value) -> Option<Device> {
    Some(Device {
        id: int(j.get("id")?)?,
        name: match j.get("device") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return None,
        },
        last_used_at: int(j.get("lastUsedAt")?)?,
        current: j.get("current")?.as_bool()?,
    })
}

fn admin_invite(j: &Value) -> Option<AdminInvite> {
    Some(AdminInvite {
        id: int(j.get("id")?)?,
        prefix: str_field(j, "prefix")?,
        created_at: int(j.get("createdAt")?)?,
        used_at: null_or_int(j.get("usedAt")?)?,
        used_by_email: match j.get("usedByEmail")? {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return None,
        },
        // Optional: an older server has no expiry.
        expires_at: match j.get("expiresAt") {
            None => None,
            Some(v) => Some(int(v)?),
        },
    })
}

fn admin_user(j: &Value) -> Option<AdminUser> {
    Some(AdminUser {
        id: int(j.get("id")?)?,
        email: str_field(j, "email")?,
        created_at: int(j.get("createdAt")?)?,
        disabled: j.get("disabled")?.as_bool()?,
        is_admin: j.get("isAdmin")?.as_bool()?,
        sessions: int(j.get("sessions")?)?,
        // Absent (an older server) as acceptable as null: one cosmetic column must not cost the
        // whole list.
        last_seen_at: match j.get("lastSeenAt") {
            None => None,
            Some(v) => null_or_int(v)?,
        },
    })
}

#[cfg(test)]
mod tests;
