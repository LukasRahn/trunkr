//! The Trunkr account in the app (#24): one [`AuthManager`] for the process, and its state as a
//! global the views read and observe. Every manager call blocks (the network, the store), so it
//! runs on a thread of its own and comes back as a task; the state it tells arrives through a
//! channel and is set on the UI thread.
//!
//! The heartbeat refreshes the session every 15 minutes (sooner while the server does not answer,
//! so the account is back within minutes of the network: [`refresh`]), the state tick re-reads
//! the clock-derived status every [`STATE_TICK_MS`], and a window that gets the focus refreshes
//! too (a laptop that woke up). Signing out never touches the terminals.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{Local, TimeZone};
use gpui::{App, Div, FontWeight, Global, Task, Window, div, prelude::*, px};
use trunkr_account::copy::{self, ButtonModel};
use trunkr_account::manager::{AuthOptions, STATE_TICK_MS, system_clock};
use trunkr_account::transport::HttpTransport;
use trunkr_account::{AuthManager, AuthState, AuthStatus, Endpoint};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_pulse::bell::Target;
use trunkr_secrets::SafeStorage;
use trunkr_ui::hsla;

use crate::workspace::{Message, say};

/// The account's file in the data folder, next to the config.
const STORE_FILE: &str = "auth-store.json";

pub struct Account {
    /// `None` without a data folder: nothing could be stored, so there is no account either.
    manager: Option<Arc<AuthManager>>,
    pub state: AuthState,
    /// A two-factor enrollment or turn-off is running: a second click starts nothing.
    pub totp_busy: bool,
    /// The server answered a two-factor call with 404: it has no such thing yet.
    pub totp_unsupported: bool,
    /// Told every state on the manager's thread, in order, before the UI hears it: Settings Sync
    /// binds its vault there before any sync can run.
    on_state: AuthHook,
}

/// A listener set once, after the manager exists (it needs the manager, the manager needs it).
pub(crate) type AuthHook = Arc<OnceLock<Box<dyn Fn(&AuthState) + Send + Sync>>>;

impl Global for Account {}

impl Account {
    pub fn signed_in(&self) -> bool {
        self.state.status != AuthStatus::LoggedOut
    }
}

/// The account's state, signed out when there is none.
pub fn state(cx: &App) -> AuthState {
    cx.try_global::<Account>().map_or_else(AuthState::logged_out, |a| a.state.clone())
}

/// The server answered the last request the account sent; `true` without an account.
pub fn reached(cx: &App) -> bool {
    let manager = cx.try_global::<Account>().and_then(|a| a.manager.as_ref());
    manager.is_none_or(|m| m.reached())
}

/// The manager and its state listener, for a service that talks to the server through the
/// account (Settings Sync).
pub(crate) fn manager(cx: &App) -> Option<(Arc<AuthManager>, AuthHook)> {
    let a = cx.try_global::<Account>()?;
    Some((a.manager.clone()?, a.on_state.clone()))
}

/// What the account button shows, with the sync's line.
pub fn button_model(cx: &App) -> ButtonModel {
    copy::button_model(&state(cx), crate::sync::shown(cx), clock_label, date_label)
}

/// The account's avatar, `size` px wide: the initial on a quiet fill, a person's outline with no
/// account. With Premium (#695) the gold ring goes around it, under the name `ring` gives it.
pub fn avatar(
    initial: Option<String>,
    ring: Option<&'static str>,
    size: f32,
    font: f32,
    t: &ChromeTheme,
) -> Div {
    let face = div()
        .size_full()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(hsla(t.button()));
    let face = match initial {
        Some(initial) => face.text_color(hsla(t.text)).child(initial),
        None => {
            let person = crate::icons::icon(crate::icons::NAV_ACCOUNT, size * 0.6);
            face.child(person.text_color(hsla(t.text_dim)))
        }
    };
    let ring =
        ring.map(|name| crate::icons::premium_ring(size, t).debug_selector(move || name.into()));
    div().flex_none().relative().size(px(size)).child(face).children(ring)
}

/// The small "Premium" label beside an account's name (#695), in the ring's gold.
pub fn premium_label(t: &ChromeTheme) -> Div {
    let (gold, _) = t.premium_gold();
    div()
        .debug_selector(|| "premium-label".into())
        .flex_none()
        .px(px(6.0))
        .py(px(1.0))
        .rounded(trunkr_ui::rpx(4.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(hsla(gold.with_alpha(0.16)))
        .text_color(hsla(gold.readable_on(gold.with_alpha(0.16).over(t.bg))))
        .child("Premium")
}

/// "14:02" in the user's time zone.
pub fn clock_label(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

/// The date, unambiguous in any locale ("22 Oct 2026").
pub fn date_label(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map_or_else(String::new, |t| t.format("%-d %b %Y").to_string())
}

/// When a device was last used: today the time, which tells apart two devices of the same system,
/// else the date.
pub fn used_label(ms: i64) -> String {
    let now = trunkr_core::clock::epoch_now_ms() as i64;
    if date_label(ms) == date_label(now) { clock_label(ms) } else { date_label(ms) }
}

/// This device in the account's device list (#634): "Windows · Trunkr 0.63.0".
fn device_name() -> String {
    let os = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    format!("{os} \u{b7} Trunkr {}", crate::updates::VERSION)
}

/// Builds the manager on the data folder, tells its state, and keeps the session fresh.
pub fn start(cx: &mut App) {
    let Some(dir) = crate::config::data_dir(cx) else {
        cx.set_global(Account {
            manager: None,
            state: AuthState::logged_out(),
            totp_busy: false,
            totp_unsupported: false,
            on_state: AuthHook::default(),
        });
        return;
    };
    let storage = SafeStorage::open(&dir).unwrap_or_else(|e| {
        log::warn!("account: no keystore ({e}); a session is not kept on disk");
        SafeStorage::unavailable()
    });
    let storage = Arc::new(storage);
    let endpoint = Endpoint::resolve(cfg!(debug_assertions), |k| std::env::var(k).ok());
    install(cx, |on_state| AuthOptions {
        store_path: dir.join(STORE_FILE),
        api_url: endpoint.api_url,
        key: endpoint.key,
        storage: storage.clone(),
        bypass: endpoint.bypass,
        transport: Arc::new(HttpTransport::new()),
        clock: system_clock(),
        device: device_name(),
        on_state,
    });
    // Before the boot tells the first state: that is where the vault is bound to its account.
    crate::sync::start(cx, &dir, storage);
    refresh(cx, |m| m.start());
    every(cx, STATE_TICK_MS, |m| m.tick_state());
    // The tick writes the clock floor only hourly; a start with the clock wound back needs it all.
    cx.on_app_quit(|cx| {
        let manager = cx.try_global::<Account>().and_then(|a| a.manager.clone());
        async move {
            if let Some(m) = manager {
                m.save_clock_floor();
            }
        }
    })
    .detach();
}

type OnState = Box<dyn Fn(&AuthState) + Send + Sync>;

/// The manager `options` builds, as the global; its states reach the global on the UI thread.
pub(crate) fn install(cx: &mut App, options: impl FnOnce(OnState) -> AuthOptions) {
    let (tx, rx) = async_channel::unbounded::<AuthState>();
    let hook = AuthHook::default();
    let told = hook.clone();
    let manager = Arc::new(AuthManager::new(options(Box::new(move |s| {
        if let Some(listener) = told.get() {
            listener(s);
        }
        let _ = tx.try_send(s.clone());
    }))));
    cx.set_global(Account {
        state: manager.state(),
        manager: Some(manager.clone()),
        totp_busy: false,
        totp_unsupported: false,
        on_state: hook,
    });
    cx.spawn(async move |cx| {
        while let Ok(state) = rx.recv().await {
            cx.update_global::<Account, _>(|a, _| a.state = state);
        }
    })
    .detach();
}

/// The wait for the next heartbeat. Setting another drops, and so ends, the one before it. A
/// global of its own: nothing that watches the account has to hear of a timer.
struct Beat(#[allow(dead_code)] Task<()>);

impl Global for Beat {}

/// A refresh off the UI thread: the boot's, the heartbeat's or a window's focus. Once it is back,
/// the wait for the next heartbeat starts over from what it left (#547: the usual beat, or sooner
/// while the server does not answer), whichever of them it was: a focus that found no network
/// must not leave the next try to a beat that was set while there was one.
pub(crate) fn refresh(cx: &mut App, call: fn(&AuthManager)) {
    let was_reached = reached(cx);
    let task = run(cx, move |m| {
        // Online all along, with a refresh in between that the server did not answer: no status
        // changes when it answers again, so Settings Sync is told here (`sync::server_back`).
        let online = |m: &AuthManager| m.state().status == AuthStatus::LoggedIn;
        let missed = online(m) && !m.server_answers();
        call(m);
        missed && m.server_answers() && online(m)
    });
    cx.spawn(async move |cx| {
        let back = task.await;
        cx.update(|cx| {
            if back == Some(true) {
                crate::sync::server_back(cx);
            }
            // Settings shows it, and no state comes of a server that stopped answering.
            if reached(cx) != was_reached {
                cx.update_global::<Account, _>(|_, _| {});
            }
            arm(cx);
        });
    })
    .detach();
}

/// Starts the wait for the next heartbeat, as long as the last refresh left it.
fn arm(cx: &mut App) {
    let manager = cx.try_global::<Account>().and_then(|a| a.manager.clone());
    let Some(wait) = manager.map(|m| m.next_refresh_ms()) else { return };
    let beat = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(wait as u64)).await;
        cx.update(|cx| refresh(cx, |m| m.refresh_now()));
    });
    cx.set_global(Beat(beat));
}

fn every(cx: &mut App, ms: i64, call: fn(&AuthManager)) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(ms as u64)).await;
            cx.update(|cx| run(cx, call)).await;
        }
    })
    .detach();
}

/// Runs `call` on the manager on a thread of its own. Without an account it never runs, and the
/// task ends with `None`.
pub fn run<T: Send + 'static>(
    cx: &mut App,
    call: impl FnOnce(&AuthManager) -> T + Send + 'static,
) -> Task<Option<T>> {
    let manager = cx.try_global::<Account>().and_then(|a| a.manager.clone());
    off_thread(cx, "account", manager.map(|m| move || call(&m)))
}

/// Runs `call` on a thread named `name` and comes back as a task; `None` runs nothing and the task
/// ends with `None`, as does a thread that could not start.
pub(crate) fn off_thread<T: Send + 'static>(
    cx: &App,
    name: &str,
    call: Option<impl FnOnce() -> T + Send + 'static>,
) -> Task<Option<T>> {
    // The test scheduler allows no wake-up from another thread; a test's fake server answers at once.
    if cfg!(test) {
        return Task::ready(call.map(|c| c()));
    }
    let (tx, rx) = async_channel::bounded(1);
    if let Some(call) = call {
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            let _ = tx.send_blocking(call());
        });
        if let Err(e) = spawned {
            log::error!("{name}: no thread for a call: {e}");
        }
    }
    cx.background_executor().spawn(async move { rx.recv().await.ok() })
}

/// A window got the focus: refresh, unless the last one is recent.
pub fn window_focused(cx: &mut App) {
    if cx.try_global::<Account>().is_some_and(Account::signed_in) {
        refresh(cx, |m| m.refresh_on_focus());
    }
}

/// Sign out…, from the account menu and the Account page (#579, #580): it asks first.
pub fn ask_logout(window: &mut Window, cx: &mut App) {
    let body = "Sync pauses on this device.";
    trunkr_ui::agree(window, cx, "Sign out?", body, "Sign out", "Cancel", |yes, window, cx| {
        if yes {
            logout(window, cx);
        }
    });
}

/// Signs this device out. Sync pauses; the terminals keep running. A session the server did not
/// hear end stays valid there until it expires (#511), which the user is told.
pub fn logout(window: &mut Window, cx: &mut App) {
    mark_logout_by_hand(cx);
    let task = run(cx, |m| m.logout());
    window
        .spawn(cx, async move |cx| {
            if task.await == Some(false) {
                let why = "Signed out here. The server did not hear of it";
                let said = Message::failed("Account", why).at(Target::Page("Account"));
                cx.update(|window, cx| say(window, cx, said)).ok();
            }
        })
        .detach();
}

/// The next sign-out is the user's own (Sign out, Delete account): they see it happen, where one by
/// the server comes as a message that stays (#394).
#[derive(Default)]
struct ByHand(bool);

impl Global for ByHand {}

pub(crate) fn mark_logout_by_hand(cx: &mut App) {
    cx.set_global(ByHand(true));
}

/// Whether the sign-out just seen was the user's own; the mark is gone.
pub(crate) fn take_logout_by_hand(cx: &mut App) -> bool {
    std::mem::take(&mut cx.default_global::<ByHand>().0)
}

/// A fake server and a window for the account's view tests.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use gpui::{
        App, Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext, Window, div,
    };
    use serde_json::{Value, json};
    use trunkr_account::manager::{AuthOptions, system_clock};
    use trunkr_account::state::Premium;
    use trunkr_account::ticket::testing::TestSigner;
    use trunkr_account::transport::Response;
    pub use trunkr_account::transport::testing::Fake;
    use trunkr_account::{AuthState, AuthStatus};
    use trunkr_secrets::SafeStorage;
    use trunkr_ui::OverlayHost;

    pub fn resp(status: u16, json: Value) -> Response {
        Response { status, json }
    }

    /// A signed-in session for ann@b.de with `user`'s extra fields.
    pub fn session_with(user: Value) -> Response {
        signed_session(user, false)
    }

    /// An admin's session (the ticket's admin claim).
    pub fn admin_session() -> Response {
        signed_session(json!({ "username": "ann", "totpEnabled": true }), true)
    }

    fn signed_session(user: Value, admin: bool) -> Response {
        let exp = system_clock()() + 86_400_000;
        let mut u = json!({ "email": "ann@b.de" });
        if let (Some(u), Some(extra)) = (u.as_object_mut(), user.as_object()) {
            u.extend(extra.clone());
        }
        resp(
            200,
            json!({
                "session": { "token": "tok", "expiresAt": exp },
                "ticket": TestSigner::new(9).ticket("ann@b.de", exp, admin),
                "user": u
            }),
        )
    }

    pub fn session() -> Response {
        session_with(json!({}))
    }

    /// A window's root with nothing but the overlay layer.
    pub struct Root(pub Entity<OverlayHost>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            trunkr_ui::window_root(div(), &self.0)
        }
    }

    /// The account on a fake server answering by `answer`, and a window with an overlay layer.
    pub fn setup(
        cx: &mut TestAppContext,
        answer: impl Fn(&str, &Value) -> Response + Send + Sync + 'static,
    ) -> (Arc<Fake>, tempfile::TempDir, &mut VisualTestContext) {
        let fake = Arc::new(Fake::new(move |c| answer(&c.path, c.json())));
        let dir = tempfile::tempdir().unwrap();
        let (transport, store) = (fake.clone(), dir.path().join("auth-store.json"));
        cx.update(|cx| {
            trunkr_ui::init(cx);
            super::install(cx, |on_state| AuthOptions {
                store_path: store,
                api_url: "http://test".into(),
                key: Some(TestSigner::new(9).key()),
                storage: Arc::new(SafeStorage::unavailable()),
                bypass: false,
                transport,
                clock: system_clock(),
                device: String::new(),
                on_state,
            });
        });
        let (_, cx) = cx.add_window_view(|window, cx| Root(OverlayHost::install(window, cx)));
        (fake, dir, cx)
    }

    /// Signed in as ann@b.de with no server behind it: a stored session that came back.
    pub fn signed_in_without_server(cx: &mut App) {
        set_state(cx, ann(None));
    }

    /// ann@b.de signed in (account 1), with Premium as the server said it (`None`: not known).
    pub fn ann(premium: Option<Premium>) -> AuthState {
        AuthState {
            status: AuthStatus::LoggedIn,
            id: Some(1),
            email: Some("ann@b.de".into()),
            premium,
            ..AuthState::logged_out()
        }
    }

    pub fn premium(active: bool, source: Option<&str>, until: Option<i64>) -> Premium {
        Premium {
            active,
            until,
            source: source.map(Into::into),
            confirm_to_keep: false,
            read_only_until: None,
            vault_removed: false,
        }
    }

    /// The account as `state`, with no server behind it.
    pub fn set_state(cx: &mut App, state: AuthState) {
        cx.set_global(super::Account {
            manager: None,
            state,
            totp_busy: false,
            totp_unsupported: false,
            on_state: super::AuthHook::default(),
        });
    }

    /// Lets the answer land (under test a call runs at once, see `account::run`).
    pub fn settle(cx: &mut VisualTestContext, done: impl Fn(&App) -> bool) {
        cx.run_until_parked();
        assert!(cx.update(|_, cx| done(cx)), "not there after the answer");
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{resp, session, setup};
    use super::*;
    use gpui::TestAppContext;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use trunkr_account::manager::REFRESH_EVERY_MS;

    fn down_at_will(
        cx: &mut TestAppContext,
    ) -> (Arc<AtomicBool>, impl Fn() -> usize, tempfile::TempDir, &mut gpui::VisualTestContext)
    {
        let down = Arc::new(AtomicBool::new(true));
        let d = down.clone();
        let (fake, dir, cx) = setup(cx, move |path, _| match path {
            "/v1/refresh" if d.load(Ordering::SeqCst) => resp(0, json!({})),
            _ => session(),
        });
        let refreshes = move || fake.calls().iter().filter(|c| c.path == "/v1/refresh").count();
        // Under test a call runs at once (`off_thread`).
        cx.update(|_, cx| run(cx, |m| m.login("ann@b.de", "a-long-password", true)).detach());
        (down, refreshes, dir, cx)
    }

    #[test]
    fn a_device_used_today_shows_the_time() {
        let now = trunkr_core::clock::epoch_now_ms() as i64;
        assert_eq!(used_label(now), clock_label(now));
        let earlier = now - 48 * 3_600_000;
        assert_eq!(used_label(earlier), date_label(earlier));
    }

    fn after(secs: u64, cx: &mut gpui::VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(secs));
        cx.run_until_parked();
    }

    /// #547: the boot refreshes, and while the server does not answer the next tries come after 1,
    /// 2 and then every 5 minutes, not the 15-minute beat; once it answers, the beat is back.
    #[gpui::test]
    fn the_heartbeat_tries_again_sooner_while_the_server_does_not_answer(cx: &mut TestAppContext) {
        let (down, refreshes, _dir, cx) = down_at_will(cx);
        cx.update(|_, cx| refresh(cx, |m| m.start()));
        cx.run_until_parked();
        assert_eq!(refreshes(), 1, "the boot's");
        after(59, cx);
        assert_eq!(refreshes(), 1);
        after(1, cx);
        assert_eq!(refreshes(), 2, "a minute after the miss");
        after(120, cx);
        assert_eq!(refreshes(), 3, "then two");
        after(299, cx);
        assert_eq!(refreshes(), 3);
        after(1, cx);
        assert_eq!(refreshes(), 4, "then five");
        down.store(false, Ordering::SeqCst);
        after(300, cx);
        assert_eq!(refreshes(), 5, "five again, and this one is answered");
        assert_eq!(cx.update(|_, cx| state(cx).status), AuthStatus::LoggedIn);
        after(REFRESH_EVERY_MS as u64 / 1000 - 1, cx);
        assert_eq!(refreshes(), 5, "the usual beat again");
        after(1, cx);
        assert_eq!(refreshes(), 6);
    }

    /// A refresh from elsewhere (a window's focus after a wake-up, before the network is there)
    /// that the server did not answer starts the wait over: the next try is a minute away, not
    /// what is left of a beat that was set while the server still answered.
    #[gpui::test]
    fn a_miss_from_any_refresh_brings_the_next_try_forward(cx: &mut TestAppContext) {
        let (down, refreshes, _dir, cx) = down_at_will(cx);
        down.store(false, Ordering::SeqCst);
        cx.update(|_, cx| refresh(cx, |m| m.start()));
        cx.run_until_parked();
        after(60, cx);
        assert_eq!(refreshes(), 1, "answered: the next one is the beat's, 15 minutes on");
        down.store(true, Ordering::SeqCst);
        cx.update(|_, cx| refresh(cx, |m| m.refresh_now()));
        cx.run_until_parked();
        assert_eq!(refreshes(), 2, "the focus's, not answered");
        after(59, cx);
        assert_eq!(refreshes(), 2);
        after(1, cx);
        assert_eq!(refreshes(), 3, "a minute after it");
        after(120, cx);
        assert_eq!(refreshes(), 4, "two minutes on");
        after(300, cx);
        after(300, cx);
        assert_eq!(refreshes(), 6, "then every five");
        // One wait at a time: here, 15 minutes after the boot, its beat would be due on top.
        after(60, cx);
        assert_eq!(refreshes(), 6);
    }
}
