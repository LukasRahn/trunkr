//! The manager against a fake transport. A request that has to stay in flight while the test does
//! something else runs on a thread and waits at a [`Gate`].

use super::*;
use crate::contract::ADMIN_INVITE_CREATE_MAX;
use crate::state::ONLINE_FRESH_MS;
use crate::ticket::testing::TestSigner;
use crate::transport::testing::{Call, Fake};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

const T0: i64 = 1_700_000_000_000;
const DAY: i64 = 86_400_000;
/// How long a test waits at a [`Gate`] before it fails rather than hangs.
const GATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn signer() -> TestSigner {
    TestSigner::new(9)
}

fn ticket(email: &str, exp: i64) -> String {
    signer().ticket(email, exp, false)
}

fn resp(status: u16, json: Value) -> Response {
    Response { status, json }
}

fn err(status: u16, code: &str) -> Response {
    resp(status, json!({ "error": code }))
}

/// A session for `email` with token `token`, its ticket valid for a day from `now`.
fn session_for(email: &str, token: &str, now: i64) -> Value {
    json!({
        "session": { "token": token, "expiresAt": now + 1000 },
        "ticket": ticket(email, now + DAY),
        "user": { "email": email }
    })
}

fn ok_session(now: i64) -> Response {
    resp(200, session_for("a@b.de", "tok", now))
}

fn challenge(pending: &str) -> Response {
    resp(200, json!({ "totpRequired": true, "pending": pending }))
}

/// A request held in flight until the test releases it.
struct Gate {
    arrived_tx: Mutex<Sender<()>>,
    arrived_rx: Mutex<Receiver<()>>,
    release_tx: Mutex<Sender<Response>>,
    release_rx: Mutex<Receiver<Response>>,
}

impl Gate {
    fn new() -> Arc<Gate> {
        let (atx, arx) = channel();
        let (rtx, rrx) = channel();
        Arc::new(Gate {
            arrived_tx: Mutex::new(atx),
            arrived_rx: Mutex::new(arx),
            release_tx: Mutex::new(rtx),
            release_rx: Mutex::new(rrx),
        })
    }

    /// Called by the handler: blocks until released (no answer after [`GATE_TIMEOUT`]).
    fn hold(&self) -> Response {
        lock(&self.arrived_tx).send(()).unwrap();
        lock(&self.release_rx).recv_timeout(GATE_TIMEOUT).unwrap_or_else(|_| Response::no_answer())
    }

    /// Fails instead of hanging when the request never goes out.
    fn wait_arrived(&self) {
        lock(&self.arrived_rx).recv_timeout(GATE_TIMEOUT).expect("the request never went out");
    }

    fn release(&self, r: Response) {
        lock(&self.release_tx).send(r).unwrap();
    }
}

struct H {
    m: Arc<AuthManager>,
    fake: Arc<Fake>,
    clock: Arc<AtomicI64>,
    states: Arc<Mutex<Vec<AuthState>>>,
    path: PathBuf,
    storage: Arc<SafeStorage>,
    _dir: Option<tempfile::TempDir>,
}

impl H {
    fn calls(&self) -> Vec<Call> {
        self.fake.calls()
    }

    fn count(&self, path: &str) -> usize {
        self.calls().iter().filter(|c| c.path == path).count()
    }

    fn last_state(&self) -> Option<AuthState> {
        lock(&self.states).last().cloned()
    }

    fn status(&self) -> AuthStatus {
        self.m.state().status
    }

    fn set_now(&self, now: i64) {
        self.clock.store(now, Ordering::SeqCst);
    }

    /// A second manager on the same folder: the next start.
    fn relaunch(&self) -> AuthManager {
        let clock = self.clock.clone();
        AuthManager::new(AuthOptions {
            store_path: self.path.clone(),
            api_url: "http://test".into(),
            key: Some(signer().key()),
            storage: self.storage.clone(),
            bypass: false,
            transport: self.fake.clone(),
            clock: Arc::new(move || clock.load(Ordering::SeqCst)),
            device: String::new(),
            on_state: Box::new(|_| {}),
        })
    }

    fn sign_in(&self) {
        assert_eq!(self.m.login("a@b.de", "longenough1", true), Ok(LoginOk::SignedIn));
    }
}

struct Setup {
    storage: Arc<SafeStorage>,
    /// A store written before the start.
    stored: Option<StoredAuth>,
    /// The store's path, if not the temp folder's.
    path: Option<PathBuf>,
    bypass: bool,
    now: i64,
    /// This device's name; empty sends none.
    device: String,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            storage: Arc::new(SafeStorage::with_random_key()),
            stored: None,
            path: None,
            bypass: false,
            now: T0,
            device: String::new(),
        }
    }
}

fn harness(handler: impl Fn(&Call) -> Response + Send + Sync + 'static) -> H {
    harness_with(Setup::default(), handler)
}

fn harness_with(setup: Setup, handler: impl Fn(&Call) -> Response + Send + Sync + 'static) -> H {
    let dir = tempfile::tempdir().unwrap();
    let path = setup.path.unwrap_or_else(|| store::store_path(dir.path()));
    if let Some(s) = &setup.stored {
        assert!(store::save(&path, &setup.storage, s).unwrap());
    }
    let fake = Arc::new(Fake::new(handler));
    let clock = Arc::new(AtomicI64::new(setup.now));
    let states = Arc::new(Mutex::new(Vec::new()));
    let (c, st) = (clock.clone(), states.clone());
    let m = AuthManager::new(AuthOptions {
        store_path: path.clone(),
        api_url: "http://test".into(),
        key: Some(signer().key()),
        storage: setup.storage.clone(),
        bypass: setup.bypass,
        transport: fake.clone(),
        clock: Arc::new(move || c.load(Ordering::SeqCst)),
        device: setup.device.clone(),
        on_state: Box::new(move |s| lock(&st).push(s.clone())),
    });
    H { m: Arc::new(m), fake, clock, states, path, storage: setup.storage, _dir: Some(dir) }
}

/// A remembered session for a@b.de with `token`: where every re-proof starts.
fn remembered(token: &str, now: i64) -> StoredAuth {
    StoredAuth {
        email: "a@b.de".into(),
        session_token: Zeroizing::new(token.into()),
        ticket: ticket("a@b.de", now + DAY),
        last_refresh_ok_at: now,
        max_seen_at: Some(now),
        provider: None,
        username: None,
    }
}

fn stored_session(token: &str, handler: impl Fn(&Call) -> Response + Send + Sync + 'static) -> H {
    harness_with(Setup { stored: Some(remembered(token, T0)), ..Setup::default() }, handler)
}

// --- the basics ---

#[test]
fn starts_logged_out_without_a_store() {
    let h = harness(|_| err(500, "x"));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

#[test]
fn login_success_persists_and_flips_to_logged_in() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.last_state().unwrap().status, AuthStatus::LoggedIn);
    assert_eq!(h.m.state().email.as_deref(), Some("a@b.de"));
    assert!(h.path.exists());
}

#[test]
fn register_sends_the_username_only_when_given() {
    let h = harness(|_| ok_session(T0));
    h.m.register("a@b.de", "longenough1", Some("pilot"), false).unwrap();
    h.m.register("a@b.de", "longenough1", None, false).unwrap();
    let calls = h.calls();
    assert_eq!(calls[0].path, "/v1/register");
    // No code since #635.
    assert_eq!(
        calls[0].body,
        Some(json!({ "email": "a@b.de", "password": "longenough1", "username": "pilot" }))
    );
    assert!(calls[1].body.as_ref().unwrap().get("username").is_none());
}

#[test]
fn send_again_maps_the_answer_and_a_confirmed_address_shows_at_once() {
    let answer = Arc::new(Mutex::new(json!({ "ok": true })));
    let a = answer.clone();
    let h = routed(move |c| match c.path.as_str() {
        "/v1/email/resend" => resp(200, lock(&a).clone()),
        _ => err(500, "x"),
    });
    assert_eq!(h.m.resend_confirmation(), Err(Code::Unauthorized), "signed out: nothing is asked");
    h.sign_in();
    assert_eq!(h.m.resend_confirmation(), Ok(false));
    assert_eq!(h.m.state().email_confirmed, None, "the answer did not say");
    *lock(&answer) = json!({ "confirmed": true });
    assert_eq!(h.m.resend_confirmation(), Ok(true));
    assert_eq!(h.m.state().email_confirmed, Some(true));
    assert_eq!(h.count("/v1/email/resend"), 2);
}

#[test]
fn the_session_answer_says_whether_the_address_is_confirmed() {
    let confirmed = Arc::new(AtomicBool::new(false));
    let now = confirmed.clone();
    let h = harness(move |_| {
        let mut body = session_for("a@b.de", "tok", T0);
        body["user"]["emailConfirmed"] = now.load(Ordering::SeqCst).into();
        resp(200, body)
    });
    h.sign_in();
    assert_eq!(h.m.state().email_confirmed, Some(false));
    // Confirmed in the browser: the next refresh shows it.
    confirmed.store(true, Ordering::SeqCst);
    h.m.refresh_now();
    assert_eq!(h.m.state().email_confirmed, Some(true));
    h.m.logout();
    assert_eq!(h.m.state().email_confirmed, None);
}

/// A store that cannot be written degrades "stay signed in", it does not fail the sign-in.
#[test]
fn a_store_write_failure_degrades_instead_of_failing_the_login() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("no-such-dir").join(store::FILE);
    let h =
        harness_with(Setup { path: Some(path.clone()), ..Setup::default() }, |_| ok_session(T0));
    h.sign_in();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.last_state().unwrap().status, AuthStatus::LoggedIn);
    assert!(!path.exists());
}

/// The sign-in the user asked for last wins, not the one that answered last.
#[test]
fn a_superseded_login_never_overwrites_the_session_last_requested() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| {
        if c.body.as_ref().unwrap()["email"] == "x@b.de" {
            g.hold()
        } else {
            resp(200, session_for("y@b.de", "tok-y", T0))
        }
    });
    let m = h.m.clone();
    let x = thread::spawn(move || m.login("x@b.de", "longenough1", true));
    gate.wait_arrived();
    assert_eq!(h.m.login("y@b.de", "longenough1", false), Ok(LoginOk::SignedIn));
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    gate.release(resp(200, session_for("x@b.de", "tok-x", T0)));
    assert_eq!(x.join().unwrap(), login_err(Code::Superseded));
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
}

/// A sign-out voids a sign-in in flight.
#[test]
fn logout_invalidates_an_in_flight_login() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| if c.path == "/v1/login" { g.hold() } else { resp(200, json!({})) });
    let m = h.m.clone();
    let login = thread::spawn(move || m.login("a@b.de", "longenough1", true));
    gate.wait_arrived();
    h.m.logout();
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    gate.release(ok_session(T0));
    assert_eq!(login.join().unwrap(), login_err(Code::Superseded));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(!h.path.exists());
}

/// A dead session's 401 is not a user's intent, so it does not void the sign-in made after leaving
/// that session.
#[test]
fn a_stale_401_of_a_session_left_does_not_supersede_a_concurrent_login() {
    let sync_gate = Gate::new();
    let y_gate = Gate::new();
    let (sg, yg) = (sync_gate.clone(), y_gate.clone());
    let h = harness(move |c| match c.path.as_str() {
        "/v1/sync" => sg.hold(),
        "/v1/login" if c.body.as_ref().unwrap()["email"] == "y@b.de" => yg.hold(),
        "/v1/login" => resp(200, session_for("a@b.de", "tok-a", T0)),
        _ => resp(200, json!({})),
    });
    h.sign_in();
    let m = h.m.clone();
    let sync = thread::spawn(move || m.sync_get());
    sync_gate.wait_arrived();
    h.m.logout();
    let m = h.m.clone();
    let y = thread::spawn(move || m.login("y@b.de", "longenough1", true));
    y_gate.wait_arrived();
    sync_gate.release(err(401, "unauthorized"));
    assert_eq!(sync.join().unwrap(), Err(SyncError::Unauthorized));
    y_gate.release(resp(200, session_for("y@b.de", "tok-y", T0)));
    assert_eq!(y.join().unwrap(), Ok(LoginOk::SignedIn));
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
}

/// The old session's 401 landing AFTER the new sign-in does not end the new one either.
#[test]
fn a_401_for_a_session_no_longer_held_never_ends_the_current_one() {
    let sync_gate = Gate::new();
    let sg = sync_gate.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/sync" => sg.hold(),
        "/v1/login" => {
            let email = c.body.as_ref().unwrap()["email"].as_str().unwrap().to_string();
            resp(200, session_for(&email, &format!("tok-{email}"), T0))
        }
        _ => resp(200, json!({})),
    });
    h.sign_in();
    let m = h.m.clone();
    let sync = thread::spawn(move || m.sync_get());
    sync_gate.wait_arrived();
    h.m.logout();
    assert_eq!(h.m.login("y@b.de", "longenough1", true), Ok(LoginOk::SignedIn));
    sync_gate.release(err(401, "unauthorized"));
    assert_eq!(sync.join().unwrap(), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    assert!(h.path.exists());
}

/// A refresh whose write fails keeps the user signed in and the store on disk, and the next refresh
/// writes again.
#[test]
fn a_transient_write_failure_during_refresh_keeps_the_session_and_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("data");
    std::fs::create_dir(&folder).unwrap();
    let path = store::store_path(&folder);
    let stale = StoredAuth { ticket: ticket("a@b.de", T0 + 3_600_000), ..remembered("tok", T0) };
    let h = harness_with(
        Setup { stored: Some(stale.clone()), path: Some(path.clone()), ..Setup::default() },
        |_| ok_session(T0),
    );
    // The folder goes (a locked or full disk): the write fails.
    std::fs::remove_dir_all(&folder).unwrap();
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    std::fs::create_dir(&folder).unwrap();
    h.m.refresh_now();
    let on_disk = store::load(&path, &h.storage).unwrap();
    assert_ne!(on_disk.ticket, stale.ticket, "re-persisted once the disk is back");
}

/// A keystore gone for one call during a refresh neither signs out nor drops the store; it is
/// written again once the keystore is back.
#[test]
fn a_keystore_gone_for_a_moment_during_refresh_keeps_the_store() {
    let stale = StoredAuth { ticket: ticket("a@b.de", T0 + 3_600_000), ..remembered("tok", T0) };
    let h =
        harness_with(Setup { stored: Some(stale.clone()), ..Setup::default() }, |_| ok_session(T0));
    h.m.set_storage(Arc::new(SafeStorage::unavailable()));
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert!(h.path.exists());
    assert_eq!(store::load(&h.path, &h.storage).unwrap().ticket, stale.ticket);
    h.m.set_storage(h.storage.clone());
    h.m.refresh_now();
    assert_ne!(store::load(&h.path, &h.storage).unwrap().ticket, stale.ticket);
}

/// A sign-in that cannot be written leaves no EARLIER account behind for the next start to boot
/// into.
#[test]
fn a_login_that_cannot_persist_leaves_no_previous_account_on_disk() {
    let h =
        harness_with(Setup { stored: Some(remembered("tok-a", T0)), ..Setup::default() }, |_| {
            resp(200, session_for("y@b.de", "tok-y", T0))
        });
    assert!(h.path.exists());
    h.m.set_storage(Arc::new(SafeStorage::unavailable()));
    h.sign_in();
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    assert!(!h.path.exists());
}

#[test]
fn remember_false_keeps_the_session_in_memory_only() {
    let h = harness(|_| ok_session(T0));
    assert_eq!(h.m.login("a@b.de", "longenough1", false), Ok(LoginOk::SignedIn));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert!(!h.path.exists());
    assert_eq!(h.relaunch().state().status, AuthStatus::LoggedOut);
}

#[test]
fn remember_true_persists_across_a_relaunch() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    assert_eq!(h.relaunch().state().status, AuthStatus::LoggedIn);
}

#[test]
fn no_keystore_degrades_remember_to_off() {
    let h = harness_with(
        Setup { storage: Arc::new(SafeStorage::unavailable()), ..Setup::default() },
        |_| ok_session(T0),
    );
    h.sign_in();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert!(!h.path.exists());
    assert_eq!(h.relaunch().state().status, AuthStatus::LoggedOut);
}

#[test]
fn remember_false_clears_a_store_written_earlier() {
    let h = harness_with(Setup { stored: Some(remembered("old", T0)), ..Setup::default() }, |_| {
        ok_session(T0)
    });
    assert!(h.path.exists());
    h.m.login("a@b.de", "longenough1", false).unwrap();
    assert!(!h.path.exists());
}

#[test]
fn remember_false_stays_off_disk_across_a_refresh() {
    let h = harness(|_| ok_session(T0));
    h.m.login("a@b.de", "longenough1", false).unwrap();
    h.m.refresh_now();
    assert!(!h.path.exists());
}

#[test]
fn a_backward_clock_jump_after_a_refresh_keeps_the_session_online() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    h.set_now(T0 - 60 * 60_000);
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

/// A remembered admin's session: the ticket's admin claim is what its expiry still ends.
fn remembered_admin(exp: i64, now: i64) -> StoredAuth {
    StoredAuth { ticket: signer().ticket("a@b.de", exp, true), ..remembered("tok", now) }
}

/// What the app shows of a state: its status, the admin area, whose it is.
fn shown(s: &AuthState) -> (AuthStatus, bool, Option<&str>) {
    (s.status, s.is_admin, s.email.as_deref())
}

#[test]
fn a_wound_back_clock_cannot_revive_an_expired_tickets_admin_claim() {
    let stored = |floor| StoredAuth {
        last_refresh_ok_at: 1_000_000,
        max_seen_at: floor,
        ..remembered_admin(1_000_000, T0)
    };
    let at = |floor| {
        let setup = Setup { stored: Some(stored(floor)), now: 500_000, ..Setup::default() };
        harness_with(setup, |_| resp(200, json!({}))).m.state()
    };
    // The session is still signed in (#547); only the admin area is gone.
    assert_eq!(shown(&at(Some(2_000_000))), (AuthStatus::LoggedIn, false, Some("a@b.de")));
    // Control: without that floor the same clock is before the ticket's end.
    assert!(at(None).is_admin);
}

/// #547: the ticket running out with no server to ask is no sign-out. The session stays whose it
/// was, offline, on disk too, and nothing is sent to end it.
#[test]
fn a_ticket_that_ran_out_offline_keeps_the_session_signed_in() {
    let h = stored_session("tok", |_| Response::no_answer());
    h.set_now(T0 + 30 * DAY);
    h.m.refresh_now();
    h.m.tick_state();
    assert_eq!(shown(&h.last_state().unwrap()), (AuthStatus::Offline, false, Some("a@b.de")));
    assert_eq!(h.count("/v1/logout"), 0);
    assert_eq!(h.relaunch().state().status, AuthStatus::Offline);
}

/// And the first answer after any time away is the way back online.
#[test]
fn a_session_past_its_tickets_end_comes_back_with_the_servers_first_answer() {
    let down = Arc::new(AtomicBool::new(true));
    let d = down.clone();
    let h = stored_session("tok", move |_| {
        if d.load(Ordering::SeqCst) { Response::no_answer() } else { ok_session(T0 + 30 * DAY) }
    });
    h.set_now(T0 + 30 * DAY);
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::Offline);
    down.store(false, Ordering::SeqCst);
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

/// The floor rises with every look at the status, not only with a server answer: offline past the
/// ticket's end, winding the clock back brings its admin claim back neither now nor after a
/// restart.
#[test]
fn an_admin_claim_that_ran_out_offline_stays_out_when_the_clock_is_wound_back() {
    let setup = Setup { stored: Some(remembered_admin(T0 + DAY, T0)), ..Setup::default() };
    let h = harness_with(setup, |_| Response::no_answer());
    assert!(h.m.state().is_admin);
    h.set_now(T0 + 2 * DAY);
    h.m.tick_state();
    assert!(!h.m.state().is_admin);
    h.set_now(T0 + 1000);
    assert!(!h.m.state().is_admin);
    assert!(!h.relaunch().state().is_admin);
}

/// The status alone would not tell it: offline before and after, the admin area goes when the
/// ticket runs out.
#[test]
fn tick_state_tells_an_admin_claim_that_ran_out() {
    let setup = Setup { stored: Some(remembered_admin(T0 + DAY, T0)), ..Setup::default() };
    let h = harness_with(setup, |_| Response::no_answer());
    h.set_now(T0 + ONLINE_FRESH_MS);
    h.m.tick_state();
    assert_eq!(shown(&h.last_state().unwrap()), (AuthStatus::Offline, true, Some("a@b.de")));
    h.set_now(T0 + DAY);
    h.m.tick_state();
    assert_eq!(shown(&h.last_state().unwrap()), (AuthStatus::Offline, false, Some("a@b.de")));
    h.m.tick_state();
    assert_eq!(lock(&h.states).len(), 2, "told on a change only");
}

/// After a clock that ran ahead past a ticket's end, a 200 from the server is the way back online.
#[test]
fn a_fresh_ticket_lifts_the_floor_a_clock_jump_left_behind() {
    for again in [|h: &H| h.m.refresh_now(), |h: &H| h.sign_in()] {
        let h = harness(|_| ok_session(T0));
        h.sign_in();
        h.set_now(T0 + 30 * DAY);
        h.m.tick_state();
        h.set_now(T0 + 1000);
        assert_eq!(h.status(), AuthStatus::Offline);
        again(&h);
        assert_eq!(h.status(), AuthStatus::LoggedIn);
        // The time of that answer is the real one too, or the session would stay online for days.
        h.set_now(T0 + 1000 + ONLINE_FRESH_MS);
        assert_eq!(h.status(), AuthStatus::Offline);
    }
}

/// With the clock behind the ticket, what the server signed is the floor.
#[test]
fn a_lifted_floor_never_lands_below_the_tickets_issue_time() {
    let body = json!({ "sub": 1, "email": "a@b.de", "iat": T0, "exp": T0 + DAY }).to_string();
    let mut session = session_for("a@b.de", "tok", T0);
    session["ticket"] = signer().sign_raw(body.as_bytes()).into();
    let h = harness(move |_| resp(200, session.clone()));
    h.sign_in();
    h.set_now(T0 + 30 * DAY);
    h.m.tick_state();
    h.set_now(T0 - 60_000);
    h.m.refresh_now();
    assert_eq!(store::load(&h.path, &h.storage).unwrap().max_seen_at, Some(T0));
}

#[test]
fn a_ticket_still_good_at_the_floor_leaves_the_floor() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    h.set_now(T0 - 60_000);
    h.m.refresh_now();
    assert_eq!(store::load(&h.path, &h.storage).unwrap().max_seen_at, Some(T0));
}

#[test]
fn the_floor_is_written_about_hourly_and_at_quit() {
    let h = stored_session("tok", |_| Response::no_answer());
    let on_disk = || store::load(&h.path, &h.storage).unwrap().max_seen_at;
    h.set_now(T0 + 60_000);
    h.m.tick_state();
    assert_eq!(on_disk(), Some(T0), "not every minute");
    h.set_now(T0 + FLOOR_SAVE_EVERY_MS);
    h.m.tick_state();
    assert_eq!(on_disk(), Some(T0 + FLOOR_SAVE_EVERY_MS));
    h.set_now(T0 + FLOOR_SAVE_EVERY_MS + 60_000);
    h.m.save_clock_floor();
    assert_eq!(on_disk(), Some(T0 + FLOOR_SAVE_EVERY_MS + 60_000));
}

/// The store is written after the lock, so two writes can race there: the one decided last wins.
#[test]
fn an_older_store_write_never_lands_over_a_newer_one() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    let (save, clear) = {
        let mut inner = lock(&h.m.inner);
        let auth = inner.stored.clone().unwrap();
        (inner.disk(DiskOp::Save { auth, clear_on_fail: false }), inner.disk(DiskOp::Clear))
    };
    h.m.write(Some(clear));
    h.m.write(Some(save));
    assert!(!h.path.exists());
}

/// The boot tells the state even when the first refresh gets no answer.
#[test]
fn start_tells_the_boot_state_while_offline() {
    let h = harness_with(Setup { stored: Some(remembered("tok", T0)), ..Setup::default() }, |_| {
        Response::no_answer()
    });
    h.m.start();
    let first = lock(&h.states)[0].clone();
    assert_eq!(first.email.as_deref(), Some("a@b.de"));
    assert_eq!(first.status, AuthStatus::LoggedIn);
    assert_eq!(h.count("/v1/refresh"), 1);
}

#[test]
fn login_maps_api_errors_and_no_answer() {
    let h = harness(|_| err(401, "invalid-credentials"));
    assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(Code::InvalidCredentials));
    let h = harness(|_| resp(400, json!({})));
    assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(Code::InvalidRequest));
    let h = harness(|_| Response::no_answer());
    assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(Code::Network));
}

/// #547: a 5xx is the server in trouble, not a request it refused: the proxy in front of it
/// answers with no body, its own crash with `invalid-request`, its framework while it restarts
/// with the status' name. Where it names a cause in a code of ours (the mail routes do, with 502
/// and 503), that cause stands.
#[test]
fn a_5xx_is_the_server_in_trouble_unless_it_names_a_cause() {
    for down in [
        resp(502, json!({})),
        err(500, "invalid-request"),
        resp(503, json!("<html>")),
        resp(503, json!({ "statusCode": 503, "error": "Service Unavailable", "message": "x" })),
        err(500, "Internal Server Error"),
    ] {
        let h = harness(move |_| resp(down.status, down.json.clone()));
        assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(Code::ServerError));
    }
    let h = routed(|_| err(503, "mail-unavailable"));
    h.sign_in();
    assert_eq!(h.m.resend_confirmation(), Err(Code::MailUnavailable));
    let h = routed(|_| err(502, "mail-failed"));
    h.sign_in();
    assert_eq!(h.m.resend_confirmation(), Err(Code::MailFailed));
    // Control: the same bodies below 500 are the server's word on the request.
    let h = harness(|_| err(400, "invalid-request"));
    assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(Code::InvalidRequest));
    let h = harness(|_| err(400, "Service Unavailable"));
    let unknown = Code::Other("Service Unavailable".into());
    assert_eq!(h.m.login("a@b.de", "xxxxxxxxxx", true), login_err(unknown));
}

#[test]
fn a_refresh_401_wipes_the_session() {
    let h = harness(|c| if c.path == "/v1/login" { ok_session(T0) } else { err(401, "x") });
    h.sign_in();
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(!h.path.exists());
}

/// #547: the server ends a session with 401 only. A 403 on the refresh is something in between
/// (a filtering proxy's page) and ends nothing, in memory or on disk.
#[test]
fn a_refresh_403_keeps_the_session() {
    let h = harness(|c| if c.path == "/v1/login" { ok_session(T0) } else { err(403, "x") });
    h.sign_in();
    let before = store::load(&h.path, &h.storage).unwrap();
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(store::load(&h.path, &h.storage).unwrap(), before);
    // Control: the refresh did go out, and the next one still carries the session's token.
    h.m.refresh_now();
    let sent: Vec<_> = h.calls().into_iter().filter(|c| c.path == "/v1/refresh").collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].token.as_deref(), Some("tok"));
}

/// #547: after a refresh the server did not answer, the next ones come sooner, until it answers.
#[test]
fn the_next_refresh_comes_sooner_while_the_server_does_not_answer() {
    assert_eq!(
        [0, 1, 2, 3, 4, 99].map(refresh_delay_ms),
        [REFRESH_EVERY_MS, 60_000, 120_000, 300_000, 300_000, 300_000]
    );
    let answer = Arc::new(AtomicUsize::new(200));
    let a = answer.clone();
    let h = harness(move |c| match (c.path.as_str(), a.load(Ordering::SeqCst)) {
        ("/v1/login", _) | (_, 200) => ok_session(T0),
        (_, 0) => Response::no_answer(),
        (_, status) => resp(status as u16, json!({})),
    });
    h.sign_in();
    assert_eq!((h.m.next_refresh_ms(), h.m.server_answers()), (REFRESH_EVERY_MS, true));
    // No answer, the proxy's 502, a filter's 403: none of them is the server's word.
    for (status, wait) in [(0, 60_000), (502, 120_000), (403, 300_000), (0, 300_000)] {
        answer.store(status, Ordering::SeqCst);
        h.m.refresh_now();
        assert_eq!((h.m.next_refresh_ms(), h.m.server_answers()), (wait, false), "a {status}");
    }
    answer.store(200, Ordering::SeqCst);
    h.m.refresh_now();
    assert_eq!((h.m.next_refresh_ms(), h.m.server_answers()), (REFRESH_EVERY_MS, true));
}

/// A session that ended, or a new one, starts on the usual beat: the misses were the old one's.
#[test]
fn the_misses_of_a_session_end_with_it() {
    let answer = Arc::new(AtomicUsize::new(0));
    let a = answer.clone();
    let h = harness(move |c| match (c.path.as_str(), a.load(Ordering::SeqCst)) {
        ("/v1/login", _) => ok_session(T0),
        (_, 0) => Response::no_answer(),
        (_, status) => err(status as u16, "unauthorized"),
    });
    h.sign_in();
    h.m.refresh_now();
    assert_eq!(h.m.next_refresh_ms(), 60_000);
    h.sign_in();
    assert_eq!(h.m.next_refresh_ms(), REFRESH_EVERY_MS, "a new sign-in");
    h.m.refresh_now();
    answer.store(401, Ordering::SeqCst);
    h.m.refresh_now();
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert_eq!(h.m.next_refresh_ms(), REFRESH_EVERY_MS, "the session ended");
}

#[test]
fn a_refresh_without_an_answer_keeps_the_ticket() {
    let h = harness(|c| if c.path == "/v1/login" { ok_session(T0) } else { Response::no_answer() });
    h.sign_in();
    h.m.refresh_now();
    assert_ne!(h.status(), AuthStatus::LoggedOut);
}

#[test]
fn a_refresh_with_a_malformed_200_stores_nothing() {
    let h = harness(|c| if c.path == "/v1/login" { ok_session(T0) } else { resp(200, json!({})) });
    h.sign_in();
    let before = store::load(&h.path, &h.storage).unwrap();
    h.m.refresh_now();
    assert_eq!(store::load(&h.path, &h.storage).unwrap(), before);
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn bypass_is_signed_in_without_a_store_or_server() {
    let h = harness_with(Setup { bypass: true, ..Setup::default() }, |_| panic!("no request"));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.m.state().email.as_deref(), Some("dev@bypass"));
    h.m.refresh_now();
    assert_eq!(h.m.set_profile(Some("max"), None), Err(Code::Unauthorized));
    assert_eq!(h.m.totp_setup(), Err(Code::Unauthorized));
}

// --- requests ---

#[test]
fn refresh_sends_no_body_and_the_token() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    h.m.refresh_now();
    let calls = h.calls();
    let login = calls.iter().find(|c| c.path == "/v1/login").unwrap();
    let refresh = calls.iter().find(|c| c.path == "/v1/refresh").unwrap();
    assert!(login.body.is_some() && login.token.is_none());
    assert_eq!((refresh.method, refresh.body.is_none()), (Method::Post, true));
    assert_eq!(refresh.token.as_deref(), Some("tok"));
}

#[test]
fn a_refresh_in_flight_is_not_sent_twice() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| if c.path == "/v1/refresh" { g.hold() } else { ok_session(T0) });
    h.sign_in();
    let m = h.m.clone();
    let first = thread::spawn(move || m.refresh_now());
    gate.wait_arrived();
    h.m.refresh_now();
    gate.release(ok_session(T0));
    first.join().unwrap();
    assert_eq!(h.count("/v1/refresh"), 1);
    // Done: the next one goes out.
    let m = h.m.clone();
    let next = thread::spawn(move || m.refresh_now());
    gate.wait_arrived();
    gate.release(ok_session(T0));
    next.join().unwrap();
    assert_eq!(h.count("/v1/refresh"), 2);
}

/// #918: WHEN a refresh's answer has come back but is not stored yet and another refresh is asked
/// for, THEN the second sends nothing, never the token the first one rotated out: the server takes
/// that one for a stolen token and revokes the session that replaced it.
#[test]
fn a_refresh_asked_for_before_the_last_answer_is_stored_sends_nothing() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/refresh" => resp(200, session_for("a@b.de", "rotated", T0)),
        _ => ok_session(T0),
    });
    h.sign_in();
    h.m.on_refresh_answered(Box::new(|m: &AuthManager| m.refresh_now()));
    h.m.refresh_now();
    assert_eq!(h.count("/v1/refresh"), 1, "nothing is sent while the answer waits");
    // Stored: the next one goes out, with the new token.
    h.m.refresh_now();
    let sent: Vec<_> =
        h.calls().into_iter().filter(|c| c.path == "/v1/refresh").map(|c| c.token).collect();
    assert_eq!(sent, [Some("tok".to_owned()), Some("rotated".to_owned())]);
}

#[test]
fn a_refresh_200_landing_after_logout_does_not_resurrect_the_session() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| if c.path == "/v1/refresh" { g.hold() } else { ok_session(T0) });
    h.sign_in();
    let m = h.m.clone();
    let refreshing = thread::spawn(move || m.refresh_now());
    gate.wait_arrived();
    h.m.logout();
    gate.release(ok_session(T0));
    refreshing.join().unwrap();
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(!h.path.exists());
}

/// A refresh of the session left behind does not take over the session signed into meanwhile (a
/// sign-in does not bump the epoch).
#[test]
fn a_refresh_of_a_replaced_session_is_not_applied() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/refresh" => g.hold(),
        _ => {
            let email = c.body.as_ref().unwrap()["email"].as_str().unwrap().to_string();
            resp(200, session_for(&email, &format!("tok-{email}"), T0))
        }
    });
    h.sign_in();
    let m = h.m.clone();
    let refreshing = thread::spawn(move || m.refresh_now());
    gate.wait_arrived();
    h.m.login("y@b.de", "longenough1", true).unwrap();
    gate.release(resp(200, session_for("a@b.de", "tok-a2", T0)));
    refreshing.join().unwrap();
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    assert_eq!(*store::load(&h.path, &h.storage).unwrap().session_token, "tok-y@b.de");
}

#[test]
fn tick_state_tells_offline_once_the_last_success_ages_out() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    lock(&h.states).clear();
    h.set_now(T0 + ONLINE_FRESH_MS + 60_000);
    h.m.tick_state();
    assert_eq!(h.last_state().unwrap().status, AuthStatus::Offline);
    h.m.tick_state();
    assert_eq!(lock(&h.states).len(), 1, "told on a change only");
}

#[test]
fn refresh_on_focus_is_coalesced_to_a_minute() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    h.m.refresh_on_focus();
    assert_eq!(h.count("/v1/refresh"), 0);
    h.set_now(T0 + FOCUS_COALESCE_MS + 1000);
    h.m.refresh_on_focus();
    assert_eq!(h.count("/v1/refresh"), 1);
}

// --- sync ---

/// /v1/login answers a session with token "tok"; everything else goes to `f`.
fn routed(f: impl Fn(&Call) -> Response + Send + Sync + 'static) -> H {
    harness(move |c| if c.path == "/v1/login" { ok_session(T0) } else { f(c) })
}

#[test]
fn sync_calls_refuse_before_sign_in_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.sync_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.m.sync_put(0, "X"), Err(SyncError::Unauthorized));
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::Unauthorized));
}

#[test]
fn sync_get_sends_the_token_and_maps_a_200() {
    let h = routed(|_| resp(200, json!({ "envelope": "ENV", "rev": 4 })));
    h.sign_in();
    assert_eq!(h.m.sync_get(), Ok(Some(SyncBlob { envelope: "ENV".into(), rev: 4 })));
    let c = h.calls().pop().unwrap();
    assert_eq!(
        (c.method, c.path.as_str(), c.token.as_deref()),
        (Method::Get, "/v1/sync", Some("tok"))
    );
}

#[test]
fn sync_get_maps_404_401_and_no_answer() {
    let h = routed(|_| err(404, "not-found"));
    h.sign_in();
    assert_eq!(h.m.sync_get(), Ok(None));
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_get(), Err(SyncError::Unauthorized));
    let h = routed(|_| Response::no_answer());
    h.sign_in();
    assert_eq!(h.m.sync_get(), Err(SyncError::Network));
    let h = routed(|_| resp(200, json!({ "envelope": 5 })));
    h.sign_in();
    assert_eq!(h.m.sync_get(), Err(SyncError::Network));
}

#[test]
fn a_refused_push_says_why_and_ends_no_session() {
    let h = routed(|_| err(403, "email-unconfirmed"));
    h.sign_in();
    assert_eq!(h.m.state().email_confirmed, None);
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::EmailUnconfirmed));
    assert_eq!(h.m.state().email_confirmed, Some(false), "Confirm your address shows");
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::EmailUnconfirmed));
    assert_eq!(h.m.totp_setup().err(), Some(Code::EmailUnconfirmed));
    assert_eq!(h.status(), AuthStatus::LoggedIn, "it ends no session");
    let h = routed(|_| err(403, "premium-required"));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::PremiumRequired));
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::PremiumRequired));
    assert_eq!(h.status(), AuthStatus::LoggedIn, "nor does Premium that ended");
    // Any other 403 stays what it was.
    let h = routed(|_| err(403, "forbidden"));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::Unauthorized));
    assert_eq!(h.m.state().email_confirmed, None);
}

#[test]
fn sync_put_sends_base_rev_and_envelope() {
    let h = routed(|_| resp(200, json!({ "rev": 7 })));
    h.sign_in();
    assert_eq!(h.m.sync_put(6, "ENV"), Ok(SyncPut::Stored { rev: 7 }));
    let c = h.calls().pop().unwrap();
    assert_eq!((c.method, c.token.as_deref()), (Method::Put, Some("tok")));
    assert_eq!(c.body, Some(json!({ "baseRev": 6, "envelope": "ENV" })));
}

#[test]
fn sync_put_maps_a_conflict_and_a_401() {
    let h = routed(|_| {
        resp(
            409,
            json!({ "error": "sync-conflict", "current": { "envelope": "REMOTE", "rev": 9 } }),
        )
    });
    h.sign_in();
    assert_eq!(
        h.m.sync_put(1, "X"),
        Ok(SyncPut::Conflict(SyncBlob { envelope: "REMOTE".into(), rev: 9 }))
    );
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::Unauthorized));
}

/// The server's size cap is its own answer, not "offline, retries by itself".
#[test]
fn a_413_is_too_large_on_both_sync_routes() {
    let h = routed(|_| err(413, "payload-too-large"));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::TooLarge));
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::TooLarge));
    // Control: another status still reads as a transient failure.
    let h = routed(|_| resp(500, json!({})));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::Network));
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::Network));
}

#[test]
fn a_sync_401_wipes_and_tells_logged_out() {
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert_eq!(h.last_state().unwrap().status, AuthStatus::LoggedOut);
}

/// A 403 can be infrastructure in front of a valid session.
#[test]
fn a_sync_403_does_not_wipe() {
    let h = routed(|_| err(403, "forbidden"));
    h.sign_in();
    assert_eq!(h.m.sync_put(1, "X"), Err(SyncError::Unauthorized));
    assert_eq!(h.m.sync_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.last_state().unwrap().status, AuthStatus::LoggedIn);
}

#[test]
fn sync_reset_posts_the_envelope() {
    let h = routed(|_| resp(200, json!({ "rev": 1 })));
    h.sign_in();
    assert_eq!(h.m.sync_reset("ENV", None), Ok(1));
    let c = h.calls().pop().unwrap();
    assert_eq!(
        (c.method, c.path.as_str(), c.token.as_deref()),
        (Method::Post, "/v1/sync/reset", Some("tok"))
    );
    assert_eq!(c.body, Some(json!({ "envelope": "ENV" })));
}

#[test]
fn sync_reset_tells_the_reauth_demand_from_an_infra_403() {
    let h = routed(|_| err(403, "reauth-required"));
    h.sign_in();
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::ReauthRequired));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    let h = routed(|_| err(403, "forbidden"));
    h.sign_in();
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn sync_reset_401_wipes_and_no_answer_is_network() {
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    let h = routed(|_| Response::no_answer());
    h.sign_in();
    assert_eq!(h.m.sync_reset("X", None), Err(SyncError::Network));
}

#[test]
fn sync_reset_sends_the_new_vaults_notes_beside_it() {
    let h = routed(|_| resp(200, json!({ "rev": 3 })));
    h.sign_in();
    assert_eq!(h.m.sync_reset("ENV", Some("MEM")), Ok(3));
    let c = h.calls().pop().unwrap();
    assert_eq!(c.path, "/v1/sync/reset");
    assert_eq!(c.body, Some(json!({ "envelope": "ENV", "memory": "MEM" })));
}

// --- the memory notes (#280) ---

#[test]
fn memory_calls_refuse_before_sign_in_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.sync_memory_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.m.sync_memory_put(0, "X"), Err(SyncError::Unauthorized));
}

#[test]
fn memory_get_sends_the_token_with_a_minute_and_reads_the_row() {
    let h = routed(|_| resp(200, json!({ "envelope": "MEM", "rev": 4 })));
    h.sign_in();
    let blob = MemoryBlob { envelope: Some("MEM".into()), rev: 4 };
    assert_eq!(h.m.sync_memory_get(), Ok(Some(blob)));
    let c = h.calls().pop().unwrap();
    assert_eq!(
        (c.method, c.path.as_str(), c.token.as_deref()),
        (Method::Get, "/v1/sync/memory", Some("tok"))
    );
    assert_eq!(c.timeout, Some(MEMORY_TIMEOUT));
    assert_eq!(MEMORY_TIMEOUT, Duration::from_secs(60));
}

#[test]
fn memory_get_maps_the_empty_row_404_401_403_and_no_answer() {
    let h = routed(|_| resp(200, json!({ "envelope": null, "rev": 5 })));
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Ok(Some(MemoryBlob { envelope: None, rev: 5 })));
    let h = routed(|_| err(404, NO_NOTES));
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Ok(None));
    let h = routed(|_| err(403, "forbidden"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedIn, "a 403 ends no session");
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    let h = routed(|_| Response::no_answer());
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Err(SyncError::Network));
    // What the wire is not trusted for: a field of another type, a missing one, a rate limit.
    for body in
        [json!({ "envelope": 5, "rev": 1 }), json!({ "rev": 1 }), json!({ "envelope": "E" })]
    {
        let h = routed(move |_| resp(200, body.clone()));
        h.sign_in();
        assert_eq!(h.m.sync_memory_get(), Err(SyncError::Network));
    }
    let h = routed(|_| err(429, "rate-limited"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_get(), Err(SyncError::Network));
}

/// #888: only the route's own word says "no notes stored". A server without the route (its
/// catch-all 404), or a 404 from something in front of it, is no empty account: taken for one, a
/// device that synced notes would be offered to go on from its own on a server that takes none.
#[test]
fn memory_get_reads_a_server_without_the_route_as_no_route_not_as_no_notes() {
    for body in [json!({ "error": "not-found" }), json!({}), json!("Not Found")] {
        let h = routed(move |_| resp(404, body.clone()));
        h.sign_in();
        assert_eq!(h.m.sync_memory_get(), Err(SyncError::NoRoute));
        assert_eq!(h.status(), AuthStatus::LoggedIn);
    }
    assert_eq!(NO_NOTES, "no-notes");
}

#[test]
fn memory_put_sends_base_rev_and_envelope_with_a_minute() {
    let h = routed(|_| resp(200, json!({ "rev": 7 })));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(6, "MEM"), Ok(MemoryPut::Stored { rev: 7 }));
    let c = h.calls().pop().unwrap();
    assert_eq!((c.method, c.path.as_str()), (Method::Put, "/v1/sync/memory"));
    assert_eq!((c.token.as_deref(), c.timeout), (Some("tok"), Some(MEMORY_TIMEOUT)));
    assert_eq!(c.body, Some(json!({ "baseRev": 6, "envelope": "MEM" })));
}

#[test]
fn memory_put_maps_its_conflicts_the_cap_and_the_403s() {
    let current =
        json!({ "error": "sync-conflict", "current": { "envelope": "REMOTE", "rev": 9 } });
    let h = routed(move |_| resp(409, current.clone()));
    h.sign_in();
    let blob = MemoryBlob { envelope: Some("REMOTE".into()), rev: 9 };
    assert_eq!(h.m.sync_memory_put(1, "X"), Ok(MemoryPut::Conflict(Some(blob))));
    // The server holds no notes at all, or the empty row a reset left.
    let h = routed(|_| resp(409, json!({ "error": "sync-conflict", "current": null })));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Ok(MemoryPut::Conflict(None)));
    let empty = json!({ "error": "sync-conflict", "current": { "envelope": null, "rev": 2 } });
    let h = routed(move |_| resp(409, empty.clone()));
    h.sign_in();
    let blob = MemoryBlob { envelope: None, rev: 2 };
    assert_eq!(h.m.sync_memory_put(1, "X"), Ok(MemoryPut::Conflict(Some(blob))));
    // A 409 that says nothing it can merge against is no answer.
    let h = routed(|_| err(409, "sync-conflict"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::Network));
    let h = routed(|_| err(413, "payload-too-large"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::TooLarge));
    let h = routed(|_| err(403, "email-unconfirmed"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::EmailUnconfirmed));
    assert_eq!(h.m.state().email_confirmed, Some(false));
    let h = routed(|_| err(403, "premium-required"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::PremiumRequired));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    let h = routed(|_| err(401, "unauthorized"));
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    let h = routed(|_| Response::no_answer());
    h.sign_in();
    assert_eq!(h.m.sync_memory_put(1, "X"), Err(SyncError::Network));
}

// --- re-proofs ---

#[test]
fn reauthenticate_posts_the_stored_email() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::Ok);
    let c = h.calls().pop().unwrap();
    assert_eq!(c.path, "/v1/login");
    assert_eq!(c.body, Some(json!({ "email": "a@b.de", "password": "longenough1" })));
}

#[test]
fn reauthenticate_refuses_when_signed_out_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.reauthenticate("pw"), Reproof::BadCredentials);
}

#[test]
fn reauthenticate_tells_a_wrong_password_from_no_answer() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let h = harness(move |_| {
        if n2.fetch_add(1, Ordering::SeqCst) == 0 {
            ok_session(T0)
        } else {
            err(401, "invalid-credentials")
        }
    });
    h.sign_in();
    assert_eq!(h.m.reauthenticate("wrong"), Reproof::BadCredentials);
    assert_eq!(h.status(), AuthStatus::LoggedIn, "a wrong password never signs out");
    let n = Arc::new(AtomicUsize::new(0));
    let h = harness(move |_| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 { ok_session(T0) } else { Response::no_answer() }
    });
    h.sign_in();
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::Network);
    // Nor is a server in trouble a wrong password, or the connection's fault (#547): a restart
    // answers the framework's own 503.
    let n = Arc::new(AtomicUsize::new(0));
    let h = harness(move |_| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            ok_session(T0)
        } else {
            err(503, "Service Unavailable")
        }
    });
    h.sign_in();
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::ServerError);
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::ServerError);
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn reauthenticate_leaves_stay_signed_in_alone_both_ways() {
    let off = harness(|_| ok_session(T0));
    off.m.login("a@b.de", "longenough1", false).unwrap();
    assert_eq!(off.m.reauthenticate("longenough1"), Reproof::Ok);
    assert!(!off.path.exists());
    let on = harness(|_| ok_session(T0));
    on.sign_in();
    assert_eq!(on.m.reauthenticate("longenough1"), Reproof::Ok);
    assert!(on.path.exists());
}

// --- Premium (#636) ---

#[test]
fn the_session_answer_says_premium_and_a_sign_out_forgets_it() {
    let h = harness(|_| {
        let mut body = session_for("a@b.de", "tok", T0);
        body["premium"] = json!({ "active": false, "until": 7, "source": null });
        body["premium"]["readOnlyUntil"] = 9.into();
        body["premium"]["confirmToKeep"] = true.into();
        resp(200, body)
    });
    h.sign_in();
    let told = Premium {
        active: false,
        until: Some(7),
        source: None,
        confirm_to_keep: true,
        read_only_until: Some(9),
        vault_removed: false,
    };
    assert_eq!(h.m.state().premium, Some(told));
    h.m.logout();
    assert_eq!(h.m.state().premium, None);
}

#[test]
fn a_redeemed_code_tells_premium_at_once() {
    let h = routed(|c| match c.json()["code"].as_str() {
        Some("MANI-AAAAA-BBBBB-CCCCC") => {
            resp(200, json!({ "premium": { "active": true, "until": 5, "source": "code" } }))
        }
        Some("MANI-ALPHA") => err(409, "already-premium"),
        Some("MANI-NEW") => err(403, "email-unconfirmed"),
        _ => err(400, "invalid-code"),
    });
    assert_eq!(h.m.redeem_premium("MANI-AAAAA-BBBBB-CCCCC"), Err(Code::Unauthorized));
    h.sign_in();
    assert_eq!(h.m.state().premium, None, "the answer did not say: unknown");
    let p = h.m.redeem_premium("MANI-AAAAA-BBBBB-CCCCC").unwrap();
    assert_eq!((p.active, p.until, p.source.as_deref()), (true, Some(5), Some("code")));
    assert_eq!(h.m.state().premium, Some(p));
    assert_eq!(h.m.redeem_premium("MANI-XXXXX-XXXXX-XXXXX"), Err(Code::InvalidCode));
    assert_eq!(h.m.redeem_premium("MANI-ALPHA"), Err(Code::AlreadyPremium));
    assert_eq!(h.m.state().email_confirmed, None);
    assert_eq!(h.m.redeem_premium("MANI-NEW"), Err(Code::EmailUnconfirmed));
    assert_eq!(h.m.state().email_confirmed, Some(false), "Confirm your address shows");
}

// --- sign-in through a provider (#544) ---

fn provider_flow() -> crate::oauth::Flow {
    crate::oauth::Flow::begin("http://test", "google").unwrap()
}

#[test]
fn the_card_offers_only_known_providers_the_server_lists() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/oauth/providers" => {
            resp(200, json!({ "providers": ["apple", "evil", "discord", "google"] }))
        }
        _ => err(500, "x"),
    });
    assert_eq!(h.m.oauth_providers(), vec!["google", "discord", "apple"]);
    // An older server, or none at all: no buttons.
    assert!(harness(|_| err(404, "not-found")).m.oauth_providers().is_empty());
    assert!(harness(|_| Response::no_answer()).m.oauth_providers().is_empty());
}

#[test]
fn a_provider_sign_in_redeems_with_the_verifier_and_remembers_the_provider() {
    let h = harness(|_| ok_session(T0));
    let flow = provider_flow();
    let browser = flow.come_back("code=one-time");
    assert_eq!(h.m.oauth_sign_in(&flow, true, &AtomicBool::new(false)), Ok(LoginOk::SignedIn));
    assert!(browser.join().unwrap().contains("Go back to Trunkr"));
    let call = &h.calls()[0];
    assert_eq!(call.path, "/v1/oauth/redeem");
    assert_eq!(
        call.body,
        Some(json!({ "code": "one-time", "verifier": flow.verifier().as_str() }))
    );
    assert_eq!(h.m.state().provider.as_deref(), Some("google"));
    // A refresh keeps it, the next start reads it, a password sign-in replaces it.
    h.m.refresh_now();
    assert_eq!(h.count("/v1/refresh"), 1);
    assert_eq!(h.m.state().provider.as_deref(), Some("google"));
    assert_eq!(h.relaunch().state().provider.as_deref(), Some("google"));
    h.sign_in();
    assert_eq!(h.m.state().provider, None);
}

#[test]
fn a_cancelled_or_refused_browser_sign_in_sends_nothing() {
    let h = harness(|_| ok_session(T0));
    let flow = provider_flow();
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(true)), login_err(Code::Cancelled));
    let browser = flow.come_back("error=denied");
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false)), login_err(Code::Denied));
    browser.join().unwrap();
    assert!(h.calls().is_empty());
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

/// #653: the address has an account made through other providers; the refusal names them.
#[test]
fn a_refused_provider_sign_in_names_the_providers_the_account_has() {
    let h = harness(|_| {
        resp(409, json!({ "error": "account-exists", "providers": ["discord", "evil", "google"] }))
    });
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    let r = h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false));
    browser.join().unwrap();
    let e = r.unwrap_err();
    assert_eq!((e.code, e.providers), (Code::AccountExists, vec!["google", "discord"]));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

#[test]
fn a_password_account_links_the_provider_with_its_password_and_may_retry_a_wrong_one() {
    let h = harness(|c| {
        let password = c.body.as_ref().and_then(|b| b["password"].as_str().map(String::from));
        match (c.path.as_str(), password.as_deref()) {
            ("/v1/oauth/redeem", _) => {
                resp(200, json!({ "linkRequired": true, "email": "a@b.de" }))
            }
            ("/v1/oauth/link", Some("right")) => ok_session(T0),
            ("/v1/oauth/link", _) => err(401, "invalid-credentials"),
            _ => err(500, "x"),
        }
    });
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    // With the address it found, which the link step names (#654).
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false)), link_required());
    browser.join().unwrap();
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(h.m.has_pending_link());
    assert_eq!(h.m.submit_link("wrong"), login_err(Code::InvalidCredentials));
    assert!(h.m.has_pending_link());
    assert_eq!(h.m.submit_link("right"), Ok(LoginOk::SignedIn));
    let link = h.calls().into_iter().rfind(|c| c.path == "/v1/oauth/link").unwrap();
    assert_eq!(
        link.body,
        Some(json!({ "code": "c1", "verifier": flow.verifier().as_str(), "password": "right" }))
    );
    assert!(!h.m.has_pending_link());
    assert_eq!(h.m.state().provider.as_deref(), Some("google"));
}

/// #547: a server in trouble decided nothing about the link's password, so the link stays.
#[test]
fn a_server_in_trouble_keeps_a_waiting_link() {
    let down = Arc::new(AtomicBool::new(true));
    let d = down.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/oauth/redeem" => resp(200, json!({ "linkRequired": true, "email": "a@b.de" })),
        "/v1/oauth/link" if d.load(Ordering::SeqCst) => resp(502, json!({})),
        _ => ok_session(T0),
    });
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false)), link_required());
    browser.join().unwrap();
    assert_eq!(h.m.submit_link("right"), login_err(Code::ServerError));
    assert!(h.m.has_pending_link());
    down.store(false, Ordering::SeqCst);
    assert_eq!(h.m.submit_link("right"), Ok(LoginOk::SignedIn));
}

fn link_required() -> LoginResult {
    Ok(LoginOk::LinkRequired(Some("a@b.de".into())))
}

/// #654: the server keeps its grant after too many tries, so the link step stays.
#[test]
fn too_many_tries_at_the_link_step_keep_the_link() {
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/oauth/redeem" => resp(200, json!({ "linkRequired": true, "email": "a@b.de" })),
        "/v1/oauth/link" => match t.fetch_add(1, Ordering::SeqCst) {
            0 => err(429, "rate-limited"),
            1 => err(423, "locked"),
            _ => ok_session(T0),
        },
        _ => err(500, "x"),
    });
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false)), link_required());
    browser.join().unwrap();
    assert_eq!(h.m.submit_link("right"), login_err(Code::RateLimited));
    assert!(h.m.has_pending_link());
    assert_eq!(h.m.submit_link("right"), login_err(Code::Locked));
    assert!(h.m.has_pending_link());
    assert_eq!(h.m.submit_link("right"), Ok(LoginOk::SignedIn));
}

/// #652: the session's answer says whether the account has a password, and only one without a
/// password confirms through its provider. An older server says nothing: the provider, as before.
#[test]
fn a_provider_sign_in_of_an_account_with_a_password_confirms_with_the_password() {
    let google = Some("google");
    for (has, want) in [(Some(true), None), (Some(false), google), (None, google)] {
        let mut user = json!({ "email": "a@b.de" });
        if let Some(has) = has {
            user["hasPassword"] = has.into();
        }
        let h = harness(move |_| with_user(user.clone()));
        let flow = provider_flow();
        let browser = flow.come_back("code=c1");
        let signed = h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false));
        assert_eq!(signed, Ok(LoginOk::SignedIn));
        browser.join().unwrap();
        let s = h.m.state();
        assert_eq!((s.has_password, s.reproof_provider()), (has, want), "{has:?}");
    }
}

#[test]
fn backing_out_drops_a_waiting_link() {
    let h = harness(|_| resp(200, json!({ "linkRequired": true, "email": "a@b.de" })));
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.oauth_sign_in(&flow, false, &AtomicBool::new(false)), link_required());
    browser.join().unwrap();
    h.m.cancel_totp();
    assert!(!h.m.has_pending_link());
    assert_eq!(h.m.submit_link("right"), login_err(Code::Unauthorized));
}

#[test]
fn a_provider_re_proof_names_the_account_and_then_answers_the_reset_once() {
    let stored = StoredAuth { provider: Some("google".into()), ..remembered("old", T0) };
    let h = harness_with(Setup { stored: Some(stored), ..Setup::default() }, |c| {
        match c.path.as_str() {
            "/v1/oauth/redeem" => resp(200, session_for("a@b.de", "new", T0)),
            _ => resp(200, json!({})),
        }
    });
    assert_eq!(h.m.state().provider.as_deref(), Some("google"));
    let flow = provider_flow();
    let browser = flow.come_back("code=c2");
    assert_eq!(h.m.oauth_reauthenticate(&flow, &AtomicBool::new(false)), Ok(LoginOk::SignedIn));
    browser.join().unwrap();
    assert_eq!(h.calls()[0].body.as_ref().unwrap()["email"], "a@b.de");
    // The re-proof replaced the session: the one it replaced is signed out.
    assert_eq!(h.count("/v1/logout"), 1);
    assert_eq!(h.m.reauthenticate(""), Reproof::Ok);
    assert_eq!(h.count("/v1/login"), 0);
}

// --- deleting the account (#633) ---

#[test]
fn a_deleted_account_is_signed_out_here_and_its_store_is_gone() {
    let h = stored_session("old", |c| match c.path.as_str() {
        "/v1/login" => resp(200, session_for("a@b.de", "new", T0)),
        "/v1/account/delete" if c.json()["email"] == "a@b.de" => resp(200, json!({ "ok": true })),
        _ => resp(200, json!({})),
    });
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::Ok);
    assert_eq!(h.m.delete_account("a@b.de"), Ok(()));
    let call = h.calls().into_iter().find(|c| c.path == "/v1/account/delete").unwrap();
    assert_eq!(call.token.as_deref(), Some("new"), "with the session the re-proof landed");
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert_eq!(h.last_state().unwrap().status, AuthStatus::LoggedOut);
    assert!(!h.path.exists());
    // Nothing is left to sign out on the server: only the session the re-proof replaced was.
    assert_eq!(h.count("/v1/logout"), 1);
}

#[test]
fn a_refused_deletion_keeps_the_session() {
    // `None`: no answer.
    let answer = Arc::new(Mutex::new(Some((403, "reauth-required"))));
    let a = answer.clone();
    let h = stored_session("tok", move |_| match *lock(&a) {
        Some((status, code)) => err(status, code),
        None => Response::no_answer(),
    });
    assert_eq!(h.m.delete_account("a@b.de"), Err(Code::ReauthRequired));
    *lock(&answer) = Some((400, "invalid-request"));
    assert_eq!(h.m.delete_account("bob@b.de"), Err(Code::InvalidRequest));
    *lock(&answer) = Some((403, "forbidden"));
    assert_eq!(h.m.delete_account("a@b.de"), Err(Code::Forbidden));
    *lock(&answer) = Some((404, "not-found"));
    assert_eq!(h.m.delete_account("a@b.de"), Err(Code::Unsupported));
    *lock(&answer) = None;
    assert_eq!(h.m.delete_account("a@b.de"), Err(Code::Network));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert!(h.path.exists());
    // A session the server no longer knows ends here too.
    *lock(&answer) = Some((401, "unauthorized"));
    assert_eq!(h.m.delete_account("a@b.de"), Err(Code::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

#[test]
fn a_provider_account_proves_itself_in_the_browser_then_deletes() {
    let stored = StoredAuth { provider: Some("google".into()), ..remembered("old", T0) };
    let h = harness_with(Setup { stored: Some(stored), ..Setup::default() }, |c| {
        match c.path.as_str() {
            "/v1/oauth/redeem" => resp(200, session_for("a@b.de", "new", T0)),
            _ => resp(200, json!({ "ok": true })),
        }
    });
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.oauth_reauthenticate(&flow, &AtomicBool::new(false)), Ok(LoginOk::SignedIn));
    browser.join().unwrap();
    assert_eq!(h.m.delete_account("a@b.de"), Ok(()));
    assert_eq!(h.count("/v1/login"), 0, "no password was asked");
    let call = h.calls().into_iter().find(|c| c.path == "/v1/account/delete").unwrap();
    assert_eq!(call.token.as_deref(), Some("new"));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

// --- sign-in methods and devices (#634) ---

#[test]
fn sign_ins_and_refreshes_name_this_device() {
    let setup = Setup { device: "Linux \u{b7} Trunkr 1.0".into(), ..Setup::default() };
    let h = harness_with(setup, |c| match c.path.as_str() {
        "/v1/login" if c.json()["password"] == "two-step" => challenge("P"),
        _ => ok_session(T0),
    });
    h.sign_in();
    h.m.refresh_now();
    assert_eq!(h.m.login("a@b.de", "two-step", false), Ok(LoginOk::TotpRequired));
    h.m.submit_totp("123456").unwrap();
    let named: Vec<_> =
        h.calls().iter().map(|c| (c.path.clone(), c.json()["device"].clone())).collect();
    let name = json!("Linux \u{b7} Trunkr 1.0");
    for path in ["/v1/login", "/v1/refresh", "/v1/login/totp"] {
        assert!(named.iter().any(|(p, d)| p == path && *d == name), "{path}: {named:?}");
    }
}

#[test]
fn the_methods_and_the_devices_come_from_the_server() {
    let h = routed(|c| match c.path.as_str() {
        "/v1/account/methods" => resp(
            200,
            json!({ "password": false, "providers": [{ "provider": "google", "linkedAt": 5 }] }),
        ),
        "/v1/sessions" => resp(
            200,
            json!({ "sessions": [
                { "id": 7, "device": "Mac", "lastUsedAt": 9, "current": true },
                { "id": 8, "device": null, "lastUsedAt": 3, "current": false }
            ] }),
        ),
        _ => err(500, "x"),
    });
    assert_eq!(h.m.account_methods(), Err(Code::Unauthorized), "signed out: nothing is asked");
    h.sign_in();
    let m = h.m.account_methods().unwrap();
    assert_eq!(m, Methods { password: false, providers: vec![("google".into(), 5)] });
    let devices = h.m.devices().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(
        devices[0],
        Device { id: 7, name: Some("Mac".into()), last_used_at: 9, current: true }
    );
    assert_eq!(devices[1].name, None);
}

#[test]
fn an_added_provider_is_linked_with_the_browsers_code() {
    let h = routed(|c| match c.path.as_str() {
        "/v1/oauth/link-current" if c.json()["code"] == "taken" => err(409, "account-exists"),
        _ => resp(200, json!({ "ok": true })),
    });
    h.sign_in();
    let flow = crate::oauth::Flow::begin("http://test", "github").unwrap();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.link_provider(&flow, &AtomicBool::new(false)), Ok(()));
    browser.join().unwrap();
    let call = h.calls().into_iter().find(|c| c.path == "/v1/oauth/link-current").unwrap();
    assert_eq!(call.token.as_deref(), Some("tok"));
    assert_eq!(call.body, Some(json!({ "code": "c1", "verifier": flow.verifier().as_str() })));
    // Linked to another account already: refused, and said so.
    let flow = crate::oauth::Flow::begin("http://test", "github").unwrap();
    let browser = flow.come_back("code=taken");
    assert_eq!(h.m.link_provider(&flow, &AtomicBool::new(false)), Err(Code::AccountExists));
    browser.join().unwrap();
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn a_removed_provider_that_signed_this_session_in_hands_the_re_proof_on() {
    let stored = StoredAuth { provider: Some("google".into()), ..remembered("tok", T0) };
    let left = json!({ "password": false, "providers": [{ "provider": "github", "linkedAt": 1 }] });
    let h = harness_with(Setup { stored: Some(stored), ..Setup::default() }, move |c| {
        match c.json()["provider"].as_str() {
            Some("github") => err(409, "last-method"),
            _ => resp(200, left.clone()),
        }
    });
    let left = h.m.remove_provider("google").unwrap();
    assert_eq!(left.providers, vec![("github".to_string(), 1)]);
    assert_eq!(h.m.state().provider.as_deref(), Some("github"));
    // Kept for the next start too.
    assert_eq!(h.relaunch().state().provider.as_deref(), Some("github"));
    // The last way in: refused, nothing changes here.
    assert_eq!(h.m.remove_provider("github"), Err(Code::LastMethod));
    assert_eq!(h.m.state().provider.as_deref(), Some("github"));
}

/// A password re-proof is a password session: it keeps no earlier provider sign-in (#634).
#[test]
fn a_password_re_proof_stores_no_provider() {
    let h = harness(|_| ok_session(T0));
    let flow = provider_flow();
    let browser = flow.come_back("code=c1");
    assert_eq!(h.m.oauth_sign_in(&flow, true, &AtomicBool::new(false)), Ok(LoginOk::SignedIn));
    browser.join().unwrap();
    assert_eq!(h.m.state().provider.as_deref(), Some("google"));
    assert_eq!(h.m.confirm_identity("a-long-password"), Reproof::Ok);
    assert_eq!(h.m.state().provider, None);
    assert_eq!(h.relaunch().state().provider, None);
    // The sync reset's re-proof too.
    let flow = provider_flow();
    let browser = flow.come_back("code=c2");
    assert_eq!(h.m.oauth_sign_in(&flow, true, &AtomicBool::new(false)), Ok(LoginOk::SignedIn));
    browser.join().unwrap();
    assert_eq!(h.m.reauthenticate("a-long-password"), Reproof::Ok);
    assert_eq!(h.m.state().provider, None);
}

#[test]
fn passwords_and_devices_go_to_their_routes_with_the_session() {
    let h = routed(|_| resp(200, json!({ "ok": true })));
    h.sign_in();
    assert_ne!(h.m.state().has_password, Some(true));
    h.m.set_password("a-new-password").unwrap();
    // The password is the re-proof from now on (#652), before the next refresh says so.
    assert_eq!(h.m.state().has_password, Some(true));
    h.m.change_password("another-password").unwrap();
    h.m.sign_out_device(8).unwrap();
    h.m.sign_out_other_devices().unwrap();
    assert_eq!(h.m.sign_out_device(0), Err(Code::InvalidRequest), "no id is no request");
    let sent: Vec<_> = h.calls().into_iter().skip(1).map(|c| (c.path, c.body)).collect();
    assert_eq!(
        sent,
        [
            ("/v1/password/set".to_string(), Some(json!({ "password": "a-new-password" }))),
            ("/v1/password/change".to_string(), Some(json!({ "password": "another-password" }))),
            ("/v1/sessions/8/revoke".to_string(), None),
            ("/v1/sessions/revoke-others".to_string(), None),
        ]
    );
}

// --- admin ---

fn admin_routed(f: impl Fn(&Call) -> Response + Send + Sync + 'static) -> H {
    let h = routed(f);
    h.m.login("a@b.de", "longenough1", false).unwrap();
    h
}

fn admin_calls(h: &H) -> Vec<String> {
    h.calls().into_iter().filter(|c| c.path.starts_with("/v1/admin")).map(|c| c.path).collect()
}

#[test]
fn admin_calls_refuse_signed_out_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.admin_user_list(), Err(Code::Unauthorized));
    assert_eq!(h.m.admin_invite_list(), Err(Code::Unauthorized));
    assert_eq!(h.m.admin_revoke_sessions(7), Err(Code::Unauthorized));
    // Bad arguments are refused first, still without a request.
    assert_eq!(h.m.admin_revoke_sessions(0), Err(Code::InvalidRequest));
    assert_eq!(h.m.admin_invite_create(0), Err(Code::InvalidRequest));
}

fn user_json() -> Value {
    json!({ "id": 1, "email": "a@b.de", "createdAt": 1, "disabled": false, "isAdmin": true, "sessions": 2 })
}

fn user(last_seen_at: Option<i64>) -> AdminUser {
    AdminUser {
        id: 1,
        email: "a@b.de".into(),
        created_at: 1,
        disabled: false,
        is_admin: true,
        sessions: 2,
        last_seen_at,
    }
}

#[test]
fn admin_user_list_reads_a_valid_body_and_refuses_a_malformed_one() {
    let body = Arc::new(Mutex::new(json!({ "users": [user_json()] })));
    let b = body.clone();
    let h = admin_routed(move |_| resp(200, lock(&b).clone()));
    assert_eq!(h.m.admin_user_list(), Ok(vec![user(None)]));
    *lock(&body) = json!({});
    assert_eq!(h.m.admin_user_list(), Err(Code::InvalidRequest));
    *lock(&body) = json!({ "users": [{}] });
    assert_eq!(h.m.admin_user_list(), Err(Code::InvalidRequest));
}

#[test]
fn last_seen_at_may_be_a_number_null_or_absent() {
    let body = Arc::new(Mutex::new(Value::Null));
    let b = body.clone();
    let h = admin_routed(move |_| resp(200, json!({ "users": [lock(&b).clone()] })));
    let with = |v: Option<Value>| {
        let mut u = user_json();
        if let Some(v) = v {
            u["lastSeenAt"] = v;
        }
        *lock(&body) = u;
        h.m.admin_user_list()
    };
    assert_eq!(with(Some(json!(1_700_000_000_000_i64))), Ok(vec![user(Some(1_700_000_000_000))]));
    assert_eq!(with(Some(Value::Null)), Ok(vec![user(None)]));
    assert_eq!(with(None), Ok(vec![user(None)]));
    assert_eq!(with(Some(json!("yesterday"))), Err(Code::InvalidRequest));
}

#[test]
fn invite_expires_at_may_be_a_number_or_absent_only() {
    let body = Arc::new(Mutex::new(Value::Null));
    let b = body.clone();
    let h = admin_routed(move |_| resp(200, json!({ "invites": [lock(&b).clone()] })));
    let base = json!({ "id": 1, "prefix": "abcdef12", "createdAt": 1, "usedAt": null, "usedByEmail": null });
    let with = |v: Option<Value>| {
        let mut i = base.clone();
        if let Some(v) = v {
            i["expiresAt"] = v;
        }
        *lock(&body) = i;
        h.m.admin_invite_list()
    };
    let invite = |expires_at| AdminInvite {
        id: 1,
        prefix: "abcdef12".into(),
        created_at: 1,
        used_at: None,
        used_by_email: None,
        expires_at,
    };
    assert_eq!(with(Some(json!(1_700_000_000_000_i64))), Ok(vec![invite(Some(1_700_000_000_000))]));
    assert_eq!(with(None), Ok(vec![invite(None)]));
    for bad in [json!("soon"), Value::Null, json!({})] {
        assert_eq!(with(Some(bad.clone())), Err(Code::InvalidRequest), "{bad}");
    }
    // usedAt and usedByEmail must be there (null or a value).
    *lock(&body) = json!({ "id": 1, "prefix": "abcdef12", "createdAt": 1 });
    assert_eq!(h.m.admin_invite_list(), Err(Code::InvalidRequest));
}

#[test]
fn an_admin_403_keeps_the_session_and_a_401_wipes_it() {
    let status = Arc::new(AtomicUsize::new(403));
    let s = status.clone();
    let h = admin_routed(move |_| {
        let st = s.load(Ordering::SeqCst) as u16;
        err(st, if st == 403 { "forbidden" } else { "unauthorized" })
    });
    assert_eq!(h.m.admin_invite_list(), Err(Code::Forbidden));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    status.store(401, Ordering::SeqCst);
    assert_eq!(h.m.admin_invite_list(), Err(Code::Unauthorized));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert_eq!(h.m.admin_invite_list(), Err(Code::Unauthorized));
    assert_eq!(admin_calls(&h).len(), 2, "the call after the wipe sent nothing");
}

#[test]
fn invite_create_posts_the_count_with_the_token() {
    let h = admin_routed(|_| resp(200, json!({ "codes": ["MANI-AAAAA-BBBBB-CCCCC"] })));
    assert_eq!(h.m.admin_invite_create(5), Ok(vec!["MANI-AAAAA-BBBBB-CCCCC".to_string()]));
    let c = h.calls().pop().unwrap();
    assert_eq!(
        (c.method, c.path.as_str(), c.token.as_deref()),
        (Method::Post, "/v1/admin/invites", Some("tok"))
    );
    assert_eq!(c.body, Some(json!({ "count": 5 })));
}

#[test]
fn user_actions_hit_their_urls() {
    let h = admin_routed(|_| resp(200, json!({ "ok": true })));
    assert_eq!(h.m.admin_user_set_disabled(7, true), Ok(()));
    assert_eq!(h.m.admin_user_set_disabled(7, false), Ok(()));
    assert_eq!(h.m.admin_revoke_sessions(9), Ok(()));
    assert_eq!(
        admin_calls(&h),
        [
            "/v1/admin/users/7/disable",
            "/v1/admin/users/7/enable",
            "/v1/admin/users/9/revoke-sessions"
        ]
    );
}

#[test]
fn admin_arguments_out_of_range_are_refused_without_a_request() {
    let h = admin_routed(|_| resp(200, json!({ "ok": true, "codes": [] })));
    for id in [0, -1, MAX_SAFE_INTEGER + 1, i64::MAX, i64::MIN] {
        assert_eq!(h.m.admin_user_set_disabled(id, true), Err(Code::InvalidRequest), "{id}");
        assert_eq!(h.m.admin_revoke_sessions(id), Err(Code::InvalidRequest), "{id}");
    }
    for count in [0, ADMIN_INVITE_CREATE_MAX + 1, u32::MAX] {
        assert_eq!(h.m.admin_invite_create(count), Err(Code::InvalidRequest), "{count}");
    }
    assert!(admin_calls(&h).is_empty());
    // Control, at the ends of each range.
    assert_eq!(h.m.admin_user_set_disabled(MAX_SAFE_INTEGER, true), Ok(()));
    assert_eq!(h.m.admin_revoke_sessions(1), Ok(()));
    assert!(h.m.admin_invite_create(1).is_ok());
    assert!(h.m.admin_invite_create(ADMIN_INVITE_CREATE_MAX).is_ok());
    assert_eq!(admin_calls(&h).len(), 4);
}

// --- the leaderboard profile ---

fn with_user(user: Value) -> Response {
    resp(
        200,
        json!({ "session": { "token": "tok", "expiresAt": T0 + 1000 }, "ticket": ticket("a@b.de", T0 + DAY), "user": user }),
    )
}

#[test]
fn an_answer_without_the_profile_fields_leaves_them_unknown() {
    let h = harness(|_| ok_session(T0));
    h.sign_in();
    assert_eq!((h.m.state().username, h.m.state().leaderboard_hidden), (None, None));
}

#[test]
fn an_explicit_null_username_is_kept_and_a_string_too() {
    let h = harness(|_| {
        with_user(json!({ "email": "a@b.de", "username": null, "leaderboardHidden": false }))
    });
    h.sign_in();
    assert_eq!(h.m.state().username, Some(None));
    let h = harness(|_| {
        with_user(json!({ "email": "a@b.de", "username": "max", "leaderboardHidden": true }))
    });
    h.sign_in();
    assert_eq!(h.m.state().username, Some(Some("max".into())));
    assert_eq!(h.m.state().leaderboard_hidden, Some(true));
}

/// A start without the server still knows the name the server last said, and claims no more: the
/// profile stays unknown. A new name is kept at once; another account's never shows.
#[test]
fn a_start_without_the_server_shows_the_last_username() {
    let answers = Arc::new(AtomicBool::new(true));
    let up = answers.clone();
    let h = harness(move |c| match (up.load(Ordering::SeqCst), c.path.as_str()) {
        (false, _) => Response::no_answer(),
        (_, "/v1/profile") => resp(200, json!({ "ok": true })),
        _ if c.json()["email"] == "b@b.de" => resp(
            200,
            json!({
                "session": { "token": "tok", "expiresAt": T0 + DAY },
                "ticket": ticket("b@b.de", T0 + DAY),
                "user": { "email": "b@b.de" }
            }),
        ),
        _ => with_user(json!({ "email": "a@b.de", "username": "max" })),
    });
    let next_start = |h: &H| {
        answers.store(false, Ordering::SeqCst);
        let m = h.relaunch();
        m.start();
        answers.store(true, Ordering::SeqCst);
        let s = m.state();
        assert_eq!((s.username, s.leaderboard_hidden), (None, None));
        s.last_username
    };
    h.sign_in();
    assert_eq!(h.m.state().last_username, None, "known: `username` says it");
    assert_eq!(next_start(&h).as_deref(), Some("max"));
    assert_eq!(h.m.set_profile(Some("maxi"), None), Ok(()));
    assert_eq!(next_start(&h).as_deref(), Some("maxi"));
    let other = h.relaunch();
    assert_eq!(other.login("b@b.de", "longenough1", true), Ok(LoginOk::SignedIn));
    assert_eq!(next_start(&h), None, "another account's name");
}

/// `reached` follows the last request, whichever it was: no answer and a proxy's 5xx are both a
/// server that is not there, a refusal is an answer.
#[test]
fn reached_says_whether_the_server_answered_the_last_request() {
    let status = Arc::new(AtomicI64::new(200));
    let s = status.clone();
    let h = stored_session("tok", move |_| resp(s.load(Ordering::SeqCst) as u16, json!({})));
    assert!(h.m.reached(), "nothing asked yet");
    for (code, reached) in [(0, false), (404, true), (502, false), (200, true)] {
        status.store(code, Ordering::SeqCst);
        let _ = h.m.account_methods();
        assert_eq!(h.m.reached(), reached, "{code}");
    }
}

#[test]
fn a_mistyped_username_is_ignored() {
    let h = harness(|_| {
        with_user(json!({ "email": "a@b.de", "username": 42, "leaderboardHidden": "yes" }))
    });
    h.sign_in();
    assert_eq!(h.m.state().username, None);
}

#[test]
fn set_profile_posts_updates_and_tells() {
    let h = harness(|c| {
        if c.path == "/v1/profile" {
            resp(200, json!({ "ok": true }))
        } else {
            with_user(json!({ "email": "a@b.de", "username": null }))
        }
    });
    h.m.login("a@b.de", "longenough1", false).unwrap();
    assert_eq!(h.m.set_profile(Some("max"), None), Ok(()));
    let c = h.calls().pop().unwrap();
    assert_eq!((c.path.as_str(), c.token.as_deref()), ("/v1/profile", Some("tok")));
    assert_eq!(c.body, Some(json!({ "username": "max" })));
    assert_eq!(h.m.state().username, Some(Some("max".into())));
    assert_eq!(h.last_state().unwrap().username, Some(Some("max".into())));
    // The opt-out alone neither resends nor clears the name.
    assert_eq!(h.m.set_profile(None, Some(true)), Ok(()));
    assert_eq!(h.calls().pop().unwrap().body, Some(json!({ "leaderboardHidden": true })));
    assert_eq!(h.m.state().username, Some(Some("max".into())));
    assert_eq!(h.m.state().leaderboard_hidden, Some(true));
}

#[test]
fn set_profile_maps_username_taken_and_keeps_the_old_state() {
    let h = harness(|c| {
        if c.path == "/v1/profile" {
            err(409, "username-taken")
        } else {
            with_user(json!({ "email": "a@b.de", "username": null }))
        }
    });
    h.sign_in();
    assert_eq!(h.m.set_profile(Some("max"), None), Err(Code::UsernameTaken));
    assert_eq!(h.m.state().username, Some(None));
}

#[test]
fn set_profile_refuses_signed_out_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.set_profile(Some("max"), None), Err(Code::Unauthorized));
}

#[test]
fn logout_clears_the_profile() {
    let h = harness(|c| {
        if c.path == "/v1/logout" {
            resp(200, json!({}))
        } else {
            with_user(json!({ "email": "a@b.de", "username": "max" }))
        }
    });
    h.sign_in();
    assert_eq!(h.m.state().username, Some(Some("max".into())));
    assert!(h.m.logout());
    assert_eq!(h.m.state().username, None);
    // The sign-out told the server, with the token it ended.
    let c = h.calls().pop().unwrap();
    assert_eq!(
        (c.path.as_str(), c.token.as_deref(), c.body.is_none()),
        ("/v1/logout", Some("tok"), true)
    );
}

#[test]
fn a_sign_out_the_server_did_not_hear_says_so() {
    // The session stays valid there until it expires (#511); this device is signed out anyway.
    let h =
        harness(|c| if c.path == "/v1/logout" { Response::no_answer() } else { ok_session(T0) });
    h.sign_in();
    assert!(!h.m.logout());
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(!h.path.exists());
}

// --- two-factor ---

#[test]
fn a_challenge_does_not_sign_in_and_reports_totp_required() {
    let h = harness(|_| challenge("PEND-1"));
    assert_eq!(h.m.login("a@b.de", "longenough1", true), Ok(LoginOk::TotpRequired));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(lock(&h.states).iter().all(|s| s.status != AuthStatus::LoggedIn));
    assert!(h.m.has_pending_totp());
}

#[test]
fn submit_totp_sends_the_code_with_the_proof_and_signs_in() {
    let h =
        harness(
            |c| if c.path == "/v1/login/totp" { ok_session(T0) } else { challenge("PROOF-XYZ") },
        );
    h.m.login("a@b.de", "longenough1", true).unwrap();
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    let redeem = h.calls().into_iter().find(|c| c.path == "/v1/login/totp").unwrap();
    assert_eq!(redeem.body, Some(json!({ "pending": "PROOF-XYZ", "code": "123456" })));
    assert!(!h.m.has_pending_totp());
}

#[test]
fn submit_totp_without_a_proof_refuses_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.submit_totp("123456"), login_err(Code::Unauthorized));
}

fn wrong_code() -> impl Fn(&Call) -> Response + Send + Sync + 'static {
    |c| if c.path == "/v1/login/totp" { err(401, "invalid-code") } else { challenge("PROOF-1") }
}

#[test]
fn a_wrong_code_keeps_the_proof_until_the_shared_ceiling() {
    let h = harness(wrong_code());
    h.m.login("a@b.de", "longenough1", true).unwrap();
    for i in 1..TOTP_PENDING_MAX_ATTEMPTS {
        assert_eq!(h.m.submit_totp("000000"), retry_err(Code::InvalidCode), "refusal {i}");
        assert!(h.m.has_pending_totp(), "after refusal {i}");
    }
    assert_eq!(h.m.submit_totp("000000"), login_err(Code::InvalidCode));
    assert!(!h.m.has_pending_totp());
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    let redeems: Vec<_> = h.calls().into_iter().filter(|c| c.path == "/v1/login/totp").collect();
    assert_eq!(redeems.len(), TOTP_PENDING_MAX_ATTEMPTS as usize);
    assert!(redeems.iter().all(|c| c.body.as_ref().unwrap()["pending"] == "PROOF-1"));
    assert_eq!(h.m.submit_totp("000000"), login_err(Code::Unauthorized));
    assert_eq!(h.count("/v1/login/totp"), TOTP_PENDING_MAX_ATTEMPTS as usize);
}

#[test]
fn a_wrong_code_past_the_ttl_drops_the_proof() {
    let h = harness(wrong_code());
    h.m.login("a@b.de", "longenough1", true).unwrap();
    h.set_now(T0 + TOTP_PENDING_TTL_MS - 1000);
    assert_eq!(h.m.submit_totp("000000"), retry_err(Code::InvalidCode));
    h.set_now(T0 + TOTP_PENDING_TTL_MS);
    assert_eq!(h.m.submit_totp("000000"), login_err(Code::InvalidCode));
    assert!(!h.m.has_pending_totp());
}

#[test]
fn any_other_refusal_drops_the_proof_at_once() {
    let h =
        harness(
            |c| if c.path == "/v1/login/totp" { err(429, "rate-limited") } else { challenge("P") },
        );
    h.m.login("a@b.de", "longenough1", true).unwrap();
    assert_eq!(h.m.submit_totp("000000"), login_err(Code::RateLimited));
    assert!(!h.m.has_pending_totp());
}

#[test]
fn a_fresh_challenge_starts_the_count_over() {
    let h = harness(wrong_code());
    h.m.login("a@b.de", "longenough1", true).unwrap();
    for _ in 1..TOTP_PENDING_MAX_ATTEMPTS {
        let _ = h.m.submit_totp("000000");
    }
    assert!(h.m.has_pending_totp());
    h.m.login("a@b.de", "longenough1", true).unwrap();
    for _ in 1..TOTP_PENDING_MAX_ATTEMPTS {
        assert_eq!(h.m.submit_totp("000000"), retry_err(Code::InvalidCode));
    }
    assert!(h.m.has_pending_totp());
}

#[test]
fn no_answer_keeps_the_proof_uncounted() {
    let fail = Arc::new(AtomicUsize::new(1));
    let f = fail.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/login/totp" if f.load(Ordering::SeqCst) == 1 => Response::no_answer(),
        "/v1/login/totp" => ok_session(T0),
        _ => challenge("P"),
    });
    h.m.login("a@b.de", "longenough1", true).unwrap();
    assert_eq!(h.m.submit_totp("123456"), retry_err(Code::Network));
    assert!(h.m.has_pending_totp());
    fail.store(0, Ordering::SeqCst);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
}

/// #547: nor does a server in trouble spend it. It decided nothing about the code.
#[test]
fn a_server_in_trouble_keeps_the_proof_uncounted() {
    let down = Arc::new(AtomicBool::new(true));
    let d = down.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/login/totp" if d.load(Ordering::SeqCst) => resp(502, json!({})),
        "/v1/login/totp" => ok_session(T0),
        _ => challenge("P"),
    });
    h.m.login("a@b.de", "longenough1", true).unwrap();
    for _ in 0..TOTP_PENDING_MAX_ATTEMPTS + 1 {
        assert_eq!(h.m.submit_totp("123456"), retry_err(Code::ServerError));
    }
    assert!(h.m.has_pending_totp());
    down.store(false, Ordering::SeqCst);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
}

#[test]
fn cancel_totp_drops_the_proof_and_sends_nothing() {
    let h = harness(|_| challenge("P"));
    h.m.login("a@b.de", "longenough1", true).unwrap();
    let before = h.calls().len();
    h.m.cancel_totp();
    assert!(!h.m.has_pending_totp());
    assert_eq!(h.calls().len(), before);
    assert_eq!(h.m.submit_totp("123456"), login_err(Code::Unauthorized));
}

#[test]
fn a_new_login_abandons_the_previous_accounts_proof() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/login" => {
            challenge(&format!("PROOF-{}", c.body.as_ref().unwrap()["email"].as_str().unwrap()))
        }
        _ => err(401, "invalid-code"),
    });
    h.m.login("alice@b.de", "longenough1", true).unwrap();
    h.m.login("bob@b.de", "longenough1", true).unwrap();
    let _ = h.m.submit_totp("123456");
    let redeem = h.calls().into_iter().find(|c| c.path == "/v1/login/totp").unwrap();
    assert_eq!(redeem.body.unwrap()["pending"], "PROOF-bob@b.de");
}

#[test]
fn a_failed_second_login_also_abandons_the_first_proof() {
    let first = Arc::new(AtomicUsize::new(1));
    let h = harness(move |_| {
        if first.swap(0, Ordering::SeqCst) == 1 {
            challenge("PROOF-ALICE")
        } else {
            err(401, "invalid-credentials")
        }
    });
    h.m.login("alice@b.de", "longenough1", true).unwrap();
    assert!(h.m.has_pending_totp());
    assert_eq!(h.m.login("bob@b.de", "wrongpassword", true), login_err(Code::InvalidCredentials));
    assert!(!h.m.has_pending_totp());
    assert_eq!(h.m.submit_totp("123456"), login_err(Code::Unauthorized));
}

#[test]
fn logout_drops_a_pending_proof() {
    let h = harness(|_| challenge("P"));
    h.m.login("a@b.de", "longenough1", true).unwrap();
    h.m.logout();
    assert!(!h.m.has_pending_totp());
}

#[test]
fn the_pending_proof_is_never_written() {
    let h = harness(|_| challenge("SECRET-PROOF"));
    h.m.login("a@b.de", "longenough1", true).unwrap();
    assert!(h.m.has_pending_totp());
    assert!(!h.path.exists());
}

#[test]
fn a_malformed_200_is_neither_a_challenge_nor_a_session() {
    for body in [
        json!({ "totpRequired": true }),
        json!({ "totpRequired": "yes", "pending": "x" }),
        json!({ "pending": "x" }),
        json!({ "totpRequired": true, "pending": "" }),
    ] {
        let b = body.clone();
        let h = harness(move |_| resp(200, b.clone()));
        assert_eq!(
            h.m.login("a@b.de", "longenough1", true),
            login_err(Code::InvalidRequest),
            "{body}"
        );
        assert!(!h.m.has_pending_totp());
        assert_eq!(h.status(), AuthStatus::LoggedOut);
    }
}

#[test]
fn totp_enabled_is_set_by_a_boolean_only() {
    for (flag, want) in [
        (None, None),
        (Some(json!("yes")), None),
        (Some(json!(true)), Some(true)),
        (Some(json!(false)), Some(false)),
    ] {
        let mut user = json!({ "email": "a@b.de" });
        if let Some(f) = flag.clone() {
            user["totpEnabled"] = f;
        }
        let h = harness(move |_| with_user(user.clone()));
        h.sign_in();
        assert_eq!(h.m.state().totp_enabled, want, "{flag:?}");
    }
}

#[test]
fn a_signed_out_state_never_carries_the_flag_of_the_account_that_left() {
    let h = harness(|c| {
        if c.path == "/v1/logout" {
            resp(200, json!({}))
        } else {
            with_user(json!({ "email": "a@b.de", "totpEnabled": true }))
        }
    });
    h.sign_in();
    assert_eq!(h.m.state().totp_enabled, Some(true));
    h.m.logout();
    assert_eq!(h.m.state(), AuthState::logged_out());
}

/// #547: past the ticket's end the session is still there, and so is what the server last said
/// of it.
#[test]
fn a_session_past_its_tickets_end_keeps_what_the_server_said_of_it() {
    let h = harness(|_| {
        resp(
            200,
            json!({
                "session": { "token": "tok", "expiresAt": T0 + 1000 },
                "ticket": ticket("a@b.de", T0 + 60_000),
                "user": { "email": "a@b.de", "totpEnabled": true, "username": "max" }
            }),
        )
    });
    h.sign_in();
    assert_eq!(h.m.state().totp_enabled, Some(true));
    h.set_now(T0 + 3_600_000);
    let s = h.m.state();
    assert_eq!(s.status, AuthStatus::Offline);
    assert_eq!((s.totp_enabled, s.username), (Some(true), Some(Some("max".into()))));
}

#[test]
fn enrollment_passes_the_code_and_shows_the_new_state_at_once() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/totp/setup" => resp(200, json!({ "secret": "ABC", "uri": "otpauth://x" })),
        "/v1/totp/enable" => resp(200, json!({ "backupCodes": ["AAAAABBBBB"] })),
        "/v1/totp/disable" => resp(200, json!({ "ok": true })),
        _ => ok_session(T0),
    });
    h.sign_in();
    assert_eq!(h.m.totp_setup(), Ok(TotpSetup { secret: "ABC".into(), uri: "otpauth://x".into() }));
    assert_eq!(h.m.totp_enable("123456"), Ok(vec!["AAAAABBBBB".to_string()]));
    assert_eq!(h.m.state().totp_enabled, Some(true));
    assert_eq!(h.last_state().unwrap().totp_enabled, Some(true));
    let enable = h.calls().into_iter().find(|c| c.path == "/v1/totp/enable").unwrap();
    assert_eq!(
        (enable.body, enable.token.as_deref()),
        (Some(json!({ "code": "123456" })), Some("tok"))
    );
    assert_eq!(h.m.totp_disable("654321"), Ok(()));
    assert_eq!(h.m.state().totp_enabled, Some(false));
}

#[test]
fn turning_two_factor_off_takes_the_admin_ticket_with_it() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/login" => {
            let mut admin = session_for("a@b.de", "tok", T0);
            admin["ticket"] = signer().ticket("a@b.de", T0 + DAY, true).into();
            resp(200, admin)
        }
        "/v1/totp/disable" => resp(200, json!({ "ok": true })),
        _ => ok_session(T0),
    });
    h.sign_in();
    assert!(h.m.state().is_admin);
    assert_eq!(h.m.totp_disable("654321"), Ok(()));
    assert!(!h.m.state().is_admin);
    assert!(!h.last_state().unwrap().is_admin, "and the views hear it");
}

#[test]
fn a_404_from_an_older_server_is_unsupported() {
    let h = harness(|c| if c.path == "/v1/login" { ok_session(T0) } else { resp(404, json!({})) });
    h.sign_in();
    assert_eq!(h.m.totp_setup(), Err(Code::Unsupported));
    assert_eq!(h.m.totp_enable("123456"), Err(Code::Unsupported));
    assert_eq!(h.m.totp_disable("123456"), Err(Code::Unsupported));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.m.state().totp_enabled, None);
}

#[test]
fn enrollment_refuses_signed_out_without_a_request() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.totp_setup(), Err(Code::Unauthorized));
    assert_eq!(h.m.totp_enable("1"), Err(Code::Unauthorized));
    assert_eq!(h.m.totp_disable("1"), Err(Code::Unauthorized));
}

#[test]
fn a_failed_enable_leaves_the_flag_alone() {
    let h = harness(|c| {
        if c.path == "/v1/totp/enable" { err(400, "invalid-code") } else { ok_session(T0) }
    });
    h.sign_in();
    assert_eq!(h.m.totp_enable("000000"), Err(Code::InvalidCode));
    assert_eq!(h.m.state().totp_enabled, None);
    // An empty list of codes is no answer either.
    let h = harness(|c| {
        if c.path == "/v1/totp/enable" {
            resp(200, json!({ "backupCodes": [] }))
        } else {
            ok_session(T0)
        }
    });
    h.sign_in();
    assert_eq!(h.m.totp_enable("123456"), Err(Code::InvalidRequest));
    assert_eq!(h.m.state().totp_enabled, None);
}

#[test]
fn reauthenticate_on_a_two_factor_account_reports_totp_required() {
    let h = stored_session("t", |_| challenge("P"));
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert!(h.m.has_pending_totp());
}

#[test]
fn a_sign_in_at_the_gate_is_not_a_reauth() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/login" if c.body.as_ref().unwrap()["password"] == "longenough1" => {
            challenge("PROOF-G")
        }
        "/v1/login" => err(401, "invalid-credentials"),
        _ => ok_session(T0),
    });
    h.m.login("a@b.de", "longenough1", true).unwrap();
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    assert_eq!(h.m.reauthenticate("wrongpassword1"), Reproof::BadCredentials);
    assert_eq!(h.count("/v1/login"), 2);
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
}

#[test]
fn the_finished_reauth_challenge_is_single_use_and_expires() {
    let h = stored_session("t", |c| {
        if c.path == "/v1/login" { challenge("PROOF-R") } else { ok_session(T0) }
    });
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    h.set_now(T0 + REAUTH_PROOF_REUSE_MS + 1000);
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.count("/v1/login"), 2);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    h.set_now(T0 + REAUTH_PROOF_REUSE_MS + 4000);
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::Ok);
    assert_eq!(h.count("/v1/login"), 2);
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.count("/v1/login"), 3);
}

#[test]
fn the_sync_reset_converges_for_a_two_factor_account() {
    let h = stored_session("t", |c| {
        if c.path == "/v1/login" { challenge("PROOF-R") } else { ok_session(T0) }
    });
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    h.set_now(T0 + 3000);
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::Ok);
    assert_eq!((h.count("/v1/login"), h.count("/v1/login/totp")), (1, 1));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn confirm_identity_earns_a_challenge_with_the_stored_email() {
    let h = stored_session("t", |c| {
        if c.path == "/v1/login" { challenge("PROOF-ADM") } else { ok_session(T0) }
    });
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::TotpRequired);
    let c = &h.calls()[0];
    assert_eq!(c.path, "/v1/login");
    assert_eq!(c.body, Some(json!({ "email": "a@b.de", "password": "longenough1" })));
    assert!(h.m.has_pending_totp());
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn a_landed_confirmation_logs_the_replaced_session_out_and_nothing_else_does() {
    let h = stored_session("old-tok", |c| match c.path.as_str() {
        "/v1/login" if c.body.as_ref().unwrap()["password"] == "longenough1" => {
            challenge("PROOF-ADM")
        }
        "/v1/login" => err(401, "invalid-credentials"),
        "/v1/login/totp" => resp(200, session_for("a@b.de", "tok-new", T0)),
        "/v1/refresh" => ok_session(T0),
        _ => resp(200, json!({ "ok": true })),
    });
    assert_eq!(h.m.confirm_identity("wrong"), Reproof::BadCredentials);
    h.m.refresh_now();
    assert_eq!(h.count("/v1/logout"), 0);
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.count("/v1/logout"), 0);
    // A refresh landing while the code step is open is not the re-proof.
    h.m.refresh_now();
    assert_eq!(h.count("/v1/logout"), 0);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    let logouts: Vec<_> = h.calls().into_iter().filter(|c| c.path == "/v1/logout").collect();
    assert_eq!(logouts.len(), 1);
    assert_eq!(logouts[0].token.as_deref(), Some("tok"), "the session the re-proof replaced");
    h.m.refresh_now();
    assert_eq!(h.count("/v1/logout"), 1);
}

#[test]
fn confirm_identity_parks_no_reauth_proof() {
    let h = stored_session("t", |c| {
        if c.path == "/v1/login" { challenge("PROOF-ADM") } else { ok_session(T0) }
    });
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    assert_eq!(h.count("/v1/login"), 2);
}

#[test]
fn confirm_identity_signed_out_refused_and_offline_are_told_apart() {
    let h = harness(|_| panic!("no request"));
    assert_eq!(h.m.confirm_identity("pw"), Reproof::BadCredentials);
    let h = stored_session("t", |_| err(401, "invalid-credentials"));
    assert_eq!(h.m.confirm_identity("x"), Reproof::BadCredentials);
    let h = stored_session("t", |_| Response::no_answer());
    assert_eq!(h.m.confirm_identity("x"), Reproof::Network);
}

// --- found in review ---

/// A superseded re-proof's failure clears the retire marker a NEWER re-proof set, so the session
/// the newer one replaces is never logged out on the server.
#[test]
fn a_superseded_reproof_keeps_the_retire_of_a_newer_one() {
    let gate = Gate::new();
    let g = gate.clone();
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let h = stored_session("tok-old", move |c| match c.path.as_str() {
        "/v1/login" => {
            if n2.fetch_add(1, Ordering::SeqCst) == 0 {
                g.hold()
            } else {
                challenge("p")
            }
        }
        "/v1/login/totp" => resp(200, session_for("a@b.de", "tok-new", T0)),
        _ => resp(200, json!({})),
    });
    let m = h.m.clone();
    let a = thread::spawn(move || m.confirm_identity("longenough1"));
    gate.wait_arrived();
    assert_eq!(h.m.reauthenticate("longenough1"), Reproof::TotpRequired);
    gate.release(err(401, "invalid-credentials"));
    assert_eq!(a.join().unwrap(), Reproof::BadCredentials); // superseded
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    let logouts: Vec<_> = h.calls().into_iter().filter(|c| c.path == "/v1/logout").collect();
    assert_eq!(logouts.len(), 1, "the replaced tok-old must be logged out: {logouts:?}");
}

/// The two-factor flag of an enrollment answer lands even when the session it was sent for is gone.
#[test]
fn an_enrollment_answer_for_a_session_left_sets_no_flag() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/totp/enable" => g.hold(),
        "/v1/login" => {
            let email = c.body.as_ref().unwrap()["email"].as_str().unwrap().to_string();
            resp(200, session_for(&email, &format!("tok-{email}"), T0))
        }
        _ => resp(200, json!({})),
    });
    h.sign_in();
    let m = h.m.clone();
    let en = thread::spawn(move || m.totp_enable("123456"));
    gate.wait_arrived();
    h.m.logout();
    assert_eq!(h.m.login("y@b.de", "longenough1", true), Ok(LoginOk::SignedIn));
    assert_eq!(h.m.state().totp_enabled, None, "y's flag is unknown before");
    gate.release(resp(200, json!({ "backupCodes": ["AAAAABBBBB"] })));
    let _ = en.join().unwrap();
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    assert_eq!(h.m.state().totp_enabled, None, "a@b.de's enrollment decorates y@b.de");
}

/// A refresh whose transport panics still clears its in-flight marker, so the next refresh is sent.
#[test]
fn a_panicking_refresh_does_not_stop_the_heartbeat() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let h = stored_session("tok", move |c| {
        if c.path == "/v1/refresh" && n2.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("transport blew up");
        }
        ok_session(T0)
    });
    let m = h.m.clone();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.refresh_now()));
    h.m.refresh_now();
    assert_eq!(h.count("/v1/refresh"), 2, "the second refresh must be sent");
}

/// The second factor: a code answer landing after a sign-out does not sign back in.
#[test]
fn logout_voids_a_code_in_flight() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/login/totp" => g.hold(),
        "/v1/login" => challenge("P"),
        _ => resp(200, json!({})),
    });
    h.m.login("a@b.de", "longenough1", true).unwrap();
    let m = h.m.clone();
    let submit = thread::spawn(move || m.submit_totp("123456"));
    gate.wait_arrived();
    h.m.logout();
    gate.release(ok_session(T0));
    assert_eq!(submit.join().unwrap(), login_err(Code::Superseded));
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert!(!h.path.exists());
}

#[test]
fn a_profile_answer_for_a_session_left_changes_nothing() {
    let gate = Gate::new();
    let g = gate.clone();
    let h = harness(move |c| match c.path.as_str() {
        "/v1/profile" => g.hold(),
        "/v1/login" => {
            let email = c.body.as_ref().unwrap()["email"].as_str().unwrap().to_string();
            resp(
                200,
                json!({
                    "session": { "token": format!("tok-{email}"), "expiresAt": T0 + 1000 },
                    "ticket": ticket(&email, T0 + DAY),
                    "user": { "email": email, "username": null }
                }),
            )
        }
        _ => resp(200, json!({})),
    });
    h.sign_in();
    let m = h.m.clone();
    let set = thread::spawn(move || m.set_profile(Some("max"), None));
    gate.wait_arrived();
    h.m.logout();
    h.m.login("y@b.de", "longenough1", true).unwrap();
    gate.release(resp(200, json!({ "ok": true })));
    assert_eq!(set.join().unwrap(), Ok(()));
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
    assert_eq!(h.m.state().username, Some(None), "y's own profile");
}

/// A stale refresh clears only its own in-flight marker: the next session's refresh still in
/// flight keeps its own, so a third is not sent beside it (the server would revoke one of them).
#[test]
fn a_stale_refresh_leaves_the_marker_of_the_current_one() {
    let (gate_a, gate_y) = (Gate::new(), Gate::new());
    let (ga, gy) = (gate_a.clone(), gate_y.clone());
    let h = harness(move |c| match (c.path.as_str(), c.token.as_deref()) {
        ("/v1/refresh", Some("tok-a@b.de")) => ga.hold(),
        ("/v1/refresh", _) => gy.hold(),
        ("/v1/login", _) => {
            let email = c.body.as_ref().unwrap()["email"].as_str().unwrap().to_string();
            resp(200, session_for(&email, &format!("tok-{email}"), T0))
        }
        _ => resp(200, json!({})),
    });
    h.sign_in();
    let m = h.m.clone();
    let a = thread::spawn(move || m.refresh_now());
    gate_a.wait_arrived();
    h.m.logout();
    h.m.login("y@b.de", "longenough1", true).unwrap();
    let m = h.m.clone();
    let y = thread::spawn(move || m.refresh_now());
    gate_y.wait_arrived();
    gate_a.release(ok_session(T0));
    a.join().unwrap();
    h.m.refresh_now();
    assert_eq!(h.count("/v1/refresh"), 2, "y's refresh is still in flight");
    gate_y.release(resp(200, session_for("y@b.de", "tok-y2", T0)));
    y.join().unwrap();
    assert_eq!(h.m.state().email.as_deref(), Some("y@b.de"));
}

/// The re-proof retires the session held when its new one lands, so a refresh that rotated the
/// token during the code step does not leave the rotated one alive on the server.
#[test]
fn a_reproof_retires_the_token_a_refresh_rotated_to() {
    let h = stored_session("old-tok", |c| match c.path.as_str() {
        "/v1/login" => challenge("P"),
        "/v1/login/totp" => resp(200, session_for("a@b.de", "tok-new", T0)),
        "/v1/refresh" => resp(200, session_for("a@b.de", "tok-rotated", T0)),
        _ => resp(200, json!({})),
    });
    assert_eq!(h.m.confirm_identity("longenough1"), Reproof::TotpRequired);
    h.m.refresh_now();
    assert_eq!(h.m.submit_totp("123456"), Ok(LoginOk::SignedIn));
    let logouts: Vec<_> = h.calls().into_iter().filter(|c| c.path == "/v1/logout").collect();
    assert_eq!(logouts.len(), 1);
    assert_eq!(logouts[0].token.as_deref(), Some("tok-rotated"));
}

#[test]
fn totp_setup_debug_prints_no_secret() {
    let s =
        TotpSetup { secret: "SECRETSEED".into(), uri: "otpauth://totp/x?secret=SECRETSEED".into() };
    assert!(!format!("{s:?}").contains("SECRETSEED"));
}

#[test]
fn an_admin_row_with_a_fractional_or_huge_id_is_malformed() {
    let body = Arc::new(Mutex::new(Value::Null));
    let b = body.clone();
    let h = admin_routed(move |_| resp(200, json!({ "users": [lock(&b).clone()] })));
    for id in [json!(1.5), json!(1e300), json!(MAX_SAFE_INTEGER + 1)] {
        let mut u = user_json();
        u["id"] = id.clone();
        *lock(&body) = u;
        assert_eq!(h.m.admin_user_list(), Err(Code::InvalidRequest), "{id}");
    }
    *lock(&body) = user_json();
    assert_eq!(h.m.admin_user_list(), Ok(vec![user(None)]));
}

#[test]
fn forgot_password_asks_the_server_once_and_says_the_same_for_every_answer() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/password/forgot" => resp(200, json!({})),
        _ => err(404, "not-found"),
    });
    assert_eq!(h.m.request_password_reset("ann@b.de"), Ok(()));
    let call = &h.calls()[0];
    assert_eq!(call.path, "/v1/password/forgot");
    assert_eq!(call.body, Some(json!({ "email": "ann@b.de" })));
    // Nothing signs in with that alone.
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}

#[test]
fn forgot_password_passes_the_servers_refusals_on() {
    let h = harness(|_| err(503, "mail-unavailable"));
    assert_eq!(h.m.request_password_reset("ann@b.de"), Err(Code::MailUnavailable));
    let h = harness(|_| Response::no_answer());
    assert_eq!(h.m.request_password_reset("ann@b.de"), Err(Code::Network));
}

#[test]
fn a_reset_code_sets_the_password_and_signs_in() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/password/reset" => ok_session(T0),
        _ => err(404, "not-found"),
    });
    assert_eq!(
        h.m.reset_password("ann@b.de", "123456", "a-new-password", true),
        Ok(LoginOk::SignedIn)
    );
    let call = &h.calls()[0];
    assert_eq!(
        call.body,
        Some(json!({ "email": "ann@b.de", "code": "123456", "password": "a-new-password" }))
    );
    assert_eq!(h.status(), AuthStatus::LoggedIn);
    assert_eq!(h.m.state().provider, None);
}

#[test]
fn a_reset_on_a_two_factor_account_asks_the_second_factor() {
    let h = harness(|c| match c.path.as_str() {
        "/v1/password/reset" => challenge("p1"),
        "/v1/login/totp" => ok_session(T0),
        _ => err(404, "not-found"),
    });
    assert_eq!(
        h.m.reset_password("ann@b.de", "123456", "a-new-password", true),
        Ok(LoginOk::TotpRequired)
    );
    assert_eq!(h.status(), AuthStatus::LoggedOut);
    assert_eq!(h.m.submit_totp("654321"), Ok(LoginOk::SignedIn));
    assert_eq!(h.status(), AuthStatus::LoggedIn);
}

#[test]
fn a_wrong_reset_code_says_so_and_signs_nothing_in() {
    let h = harness(|_| err(401, "invalid-code"));
    assert_eq!(
        h.m.reset_password("ann@b.de", "000000", "a-new-password", true),
        login_err(Code::InvalidCode)
    );
    assert_eq!(h.status(), AuthStatus::LoggedOut);
}
