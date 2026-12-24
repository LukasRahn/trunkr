//! The sign-in card (Electron's `auth-screen.ts`, its dialog variant): Sign in | Register, a
//! sign-in's second factor and a forgotten password (#632), as one card over the window that stays
//! up while a request runs. The wording and the checks are `manifold_account::copy`.
//!
//! While a request is in flight the card is the request's: Esc, the ✕, the tabs and Back do
//! nothing, so nothing signs in behind the user's back. A sign-in that arrives without a submit
//! (the background refresh renewed the session) closes it.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnimationExt, App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use manifold_account::contract::Code;
use manifold_account::copy::{
    self, Mode, RESET_CODE_FAILED, Stage, display_name, error_text, login_error_text, precheck,
    provider_error_text, reset_precheck, reset_sent, submit_label, totp_value,
};
use manifold_account::manager::link_kept;
use manifold_account::oauth::provider_name;
use manifold_account::{LoginOk, LoginResult};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::motion::shake_x;
use manifold_ui::motion::{self, Curve};
use manifold_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Size, TextField, TextFieldEvent,
    TextFieldOptions, chrome, hsla, open_card, toast,
};

use crate::account::{self, Account};

// For a script (`--actions account::SignIn`) as much as for a binding.
gpui::actions!(account, [SignIn, Register]);

/// The card's content width (Electron's `.auth-card`).
const WIDTH: f32 = 340.0;
/// An error's shake (`auth-shake`).
const SHAKE_MS: u64 = 320;

/// The card that is up, so a second Sign in shares it instead of stacking another.
struct OpenCard(WeakEntity<AccountCard>);

impl gpui::Global for OpenCard {}

/// Opens the card on `mode`'s tab, unless one is up or the account is signed in already.
pub fn open(mode: Mode, window: &mut Window, cx: &mut App) {
    open_then(mode, window, cx, |_, _, _| {});
}

/// What a card does once it signed in, told the tab that did it: `Register` for a new account.
pub type SignedIn = Box<dyn FnOnce(Mode, &mut Window, &mut App)>;

/// [`open`], and `signed_in` once this card is through (the welcome card's links). Never told
/// when the card closes without an account, or when it did not open.
pub fn open_then(
    mode: Mode,
    window: &mut Window,
    cx: &mut App,
    signed_in: impl FnOnce(Mode, &mut Window, &mut App) + 'static,
) {
    if account::state(cx).status != manifold_account::AuthStatus::LoggedOut {
        return;
    }
    if open_card_view(cx).is_some() {
        return;
    }
    let card = cx.new(|cx| AccountCard::new(mode, Box::new(signed_in), window, cx));
    let focus = card.read(cx).first_field(cx);
    let busy = card.downgrade();
    let leaving = card.downgrade();
    let handle = open_card(
        window,
        cx,
        CardOptions {
            title: "Manifold".into(),
            content: card.clone().into(),
            focus,
            width: WIDTH,
            // A request in flight owns the card.
            close_button: true,
            can_dismiss: Some(Rc::new(move |cx| {
                busy.upgrade().is_none_or(|c| c.read(cx).busy.is_none())
            })),
        },
        move |_, cx| {
            if let Some(card) = leaving.upgrade() {
                card.update(cx, |c, cx| {
                    c.cancel_wait();
                    c.abandon_totp(cx);
                });
            }
        },
    );
    card.update(cx, |c, _| c.handle = handle.clone());
    cx.set_global(OpenCard(card.downgrade()));
}

/// Whether a sign-in card is up.
pub fn is_open(cx: &App) -> bool {
    open_card_view(cx).is_some()
}

/// The card that is up, if one is.
fn open_card_view(cx: &App) -> Option<Entity<AccountCard>> {
    let card = cx.try_global::<OpenCard>()?.0.upgrade()?;
    let open = card.read(cx).handle.as_ref().is_some_and(|h| h.is_open(cx));
    open.then_some(card)
}

pub struct AccountCard {
    mode: Mode,
    stage: Stage,
    /// The second-factor field takes a backup code instead of the app's six digits.
    backup: bool,
    /// The button's label while a request runs; `None` = idle.
    busy: Option<&'static str>,
    remember: bool,
    username: Entity<TextField>,
    email: Entity<TextField>,
    password: Entity<TextField>,
    /// The password reset's mailed code (#632).
    reset_code: Entity<TextField>,
    totp: Entity<TextField>,
    hint: Option<SharedString>,
    error: Option<SharedString>,
    /// How many errors came so far: each new one shakes its line (`auth-shake`).
    fails: usize,
    handle: Option<CardHandle>,
    /// Left already: a late answer or state changes nothing.
    settled: bool,
    signed_in: Option<SignedIn>,
    /// The providers the server offers a sign-in through (#544); none until it answered.
    providers: Vec<&'static str>,
    /// A browser sign-in in flight: setting it stops the wait.
    waiting: Option<Arc<AtomicBool>>,
    /// The provider of the last browser sign-in, for the link step's line.
    via: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

fn field(placeholder: &str, masked: bool, cx: &mut App) -> Entity<TextField> {
    cx.new(|cx| {
        TextField::new(
            TextFieldOptions {
                placeholder: placeholder.to_owned().into(),
                masked,
                ..TextFieldOptions::default()
            },
            cx,
        )
    })
}

impl AccountCard {
    fn new(mode: Mode, signed_in: SignedIn, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let username = field("", false, cx);
        let email = field("", false, cx);
        let password = field("", true, cx);
        let reset_code = field("123456", false, cx);
        let totp = field("", false, cx);
        let mut subscriptions: Vec<Subscription> =
            [&username, &email, &password, &reset_code, &totp]
                .into_iter()
                .map(|f| {
                    cx.subscribe_in(f, window, |this, _, e: &TextFieldEvent, window, cx| {
                        if matches!(e, TextFieldEvent::Submit) {
                            this.submit(window, cx);
                        }
                    })
                })
                .collect();
        // A sign-in without a submit (the boot refresh renewed the session): nothing to ask.
        subscriptions.push(cx.observe_global_in::<Account>(window, |this, window, cx| {
            let signed_in = account::state(cx).status != manifold_account::AuthStatus::LoggedOut;
            if signed_in && !this.settled && this.busy.is_none() {
                this.abandon_totp(cx);
                let name = account::state(cx).email.map(|e| display_name(&e));
                let line = match name {
                    Some(name) => this.fresh_greeting(&name, cx),
                    None => "Welcome back".into(),
                };
                this.leave(Mode::Login, line, window, cx);
            }
        }));
        // The provider buttons come when the server names them; an older server names none.
        let offered = account::run(cx, |m| m.oauth_providers());
        cx.spawn_in(window, async move |this, cx| {
            if let Some(providers) = offered.await {
                this.update_in(cx, |this, _, cx| {
                    this.providers = providers;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        AccountCard {
            mode,
            stage: Stage::Details,
            backup: false,
            busy: None,
            // On, as desktop apps keep a session (#547): unticked it lives in memory only, and
            // every restart signs out, with no way back in while the server cannot be reached.
            remember: true,
            username,
            email,
            password,
            reset_code,
            totp,
            hint: None,
            error: None,
            fails: 0,
            handle: None,
            settled: false,
            signed_in: Some(signed_in),
            providers: Vec::new(),
            waiting: None,
            via: None,
            _subscriptions: subscriptions,
        }
    }

    fn first_field(&self, cx: &App) -> FocusHandle {
        match self.mode {
            Mode::Register => self.username.focus_handle(cx),
            Mode::Login => self.email.focus_handle(cx),
        }
    }

    fn text(field: &Entity<TextField>, cx: &App) -> String {
        field.read(cx).text(cx).to_string()
    }

    fn fail(
        &mut self,
        text: impl Into<SharedString>,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        self.error = Some(text.into());
        self.fails += 1;
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        // A tab switch abandons a half-finished second factor and starts the register over.
        self.abandon_totp(cx);
        self.mode = mode;
        self.stage = Stage::Details;
        self.hint = None;
        self.error = None;
        window.focus(&self.first_field(cx), cx);
        cx.notify();
    }

    /// Back from the second factor or the link's password by any way but a finished sign-in: the
    /// proof (or the provider's code) is dropped.
    fn abandon_totp(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Totp | Stage::Link) {
            return;
        }
        account::run(cx, |m| m.cancel_totp()).detach();
        self.stage = Stage::Details;
        self.backup = false;
        self.hint = None;
        cx.notify();
    }

    fn enter_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = None;
        self.stage = Stage::Totp;
        self.set_backup(false, cx);
        window.focus(&self.totp.focus_handle(cx), cx);
        cx.notify();
    }

    fn set_backup(&mut self, on: bool, cx: &mut Context<Self>) {
        self.backup = on;
        self.hint = Some(if on {
            "Enter one of the backup codes you saved when you turned on two-factor.".into()
        } else {
            "Enter the 6-digit code from your authenticator app.".into()
        });
        self.totp.update(cx, |f, cx| f.set_text("", cx));
        cx.notify();
    }

    fn fresh_greeting(&self, name: &str, cx: &mut Context<Self>) -> String {
        let last = cx.try_global::<Account>().map(|a| a.last_greeting.clone()).unwrap_or_default();
        let seed = manifold_ui::mono_ms();
        let line = copy::greeting(name, account::local_hour(), seed, &last);
        if cx.has_global::<Account>() {
            cx.update_global::<Account, _>(|a, _| a.last_greeting = line.clone());
        }
        line
    }

    /// Through, signed in by `how`: the card goes and says hello.
    fn leave(&mut self, how: Mode, greeting: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.settled {
            return;
        }
        self.settled = true;
        if let Some(handle) = self.handle.take() {
            handle.close(window, cx);
        }
        toast(window, cx, greeting);
        if let Some(signed_in) = self.signed_in.take() {
            signed_in(how, window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settled || self.busy.is_some() {
            return;
        }
        self.error = None;
        if self.stage == Stage::Totp {
            return self.submit_totp(window, cx);
        }
        if self.stage == Stage::Link {
            return self.submit_link(window, cx);
        }
        if self.stage == Stage::Forgot {
            return self.submit_forgot(window, cx);
        }
        if self.stage == Stage::Reset {
            return self.submit_reset(window, cx);
        }
        let mode = self.mode;
        let email = Self::text(&self.email, cx).trim().to_owned();
        let password = Self::text(&self.password, cx);
        let username = Self::text(&self.username, cx).trim().to_owned();
        if let Err(e) = precheck(mode, &email, &password, &username) {
            return self.fail(e, None, window, cx);
        }
        let remember = self.remember;
        let task = match mode {
            Mode::Login => {
                self.busy = Some("Signing in…");
                let email = email.clone();
                account::run(cx, move |m| m.login(&email, &password, remember))
            }
            // The account at once, no code (#635): the mailed link confirms the address later.
            Mode::Register => {
                self.busy = Some("Creating account…");
                let email = email.clone();
                account::run(cx, move |m| m.register(&email, &password, Some(&username), remember))
            }
        };
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| this.signed(mode, &email, r, window, cx)).ok();
        })
        .detach();
    }

    fn signed(
        &mut self,
        mode: Mode,
        email: &str,
        r: Option<LoginResult>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = display_name(email);
        match r {
            // The password was right and the account wants its second factor: not done yet.
            Some(Ok(LoginOk::TotpRequired)) => self.enter_totp(window, cx),
            // Only a provider sign-in's answer; a password one never carries it.
            Some(Ok(LoginOk::LinkRequired(_))) => {
                self.fail(error_text(&Code::InvalidRequest), None, window, cx)
            }
            Some(Ok(LoginOk::SignedIn)) => {
                self.busy = None;
                let line = match mode {
                    Mode::Login => self.fresh_greeting(&name, cx),
                    Mode::Register => format!("Welcome, {name}!"),
                };
                self.leave(mode, line, window, cx);
            }
            // A newer submit owns the card.
            Some(Err(e)) if e.code == Code::Superseded => {}
            Some(Err(e)) => {
                let focus = match mode {
                    Mode::Login => self.password.focus_handle(cx),
                    Mode::Register => self.email.focus_handle(cx),
                };
                self.fail(error_text(&e.code), Some(focus), window, cx);
            }
            None => self.fail(error_text(&Code::Network), None, window, cx),
        }
    }

    fn submit_totp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = match totp_value(&Self::text(&self.totp, cx), self.backup) {
            Ok(v) => v,
            Err(e) => {
                let focus = self.totp.focus_handle(cx);
                return self.fail(e, Some(focus), window, cx);
            }
        };
        self.busy = Some("Verifying…");
        cx.notify();
        let typed = Self::text(&self.email, cx);
        // The address that signed in: a provider sign-in typed none.
        let task = account::run(cx, move |m| (m.submit_totp(&value), m.state().email));
        cx.spawn_in(window, async move |this, cx| {
            let (r, email) = task.await.map_or((None, None), |(r, e)| (Some(r), e));
            let email = email.unwrap_or(typed);
            this.update_in(cx, |this, window, cx| {
                let focus = this.totp.focus_handle(cx);
                match r {
                    Some(Ok(_)) => {
                        // Redeemed: no way out may cancel the proof now.
                        this.stage = Stage::Details;
                        this.busy = None;
                        let line = this.fresh_greeting(&display_name(&email), cx);
                        this.leave(Mode::Login, line, window, cx);
                    }
                    Some(Err(e)) if e.code == Code::Superseded => {}
                    // The proof is still held: stay on the code. A wrong code is cleared, one that
                    // never arrived is kept for another try.
                    Some(Err(e)) if e.retry => {
                        if e.code.no_answer() {
                            this.fail(error_text(&e.code), Some(focus), window, cx);
                        } else {
                            this.totp.update(cx, |f, cx| f.set_text("", cx));
                            this.fail(
                                "That code did not work. Try again.",
                                Some(focus),
                                window,
                                cx,
                            );
                        }
                    }
                    // The proof is gone: back to the password, and say so.
                    Some(Err(e)) => {
                        this.abandon_totp(cx);
                        let focus = this.password.focus_handle(cx);
                        this.fail(error_text(&e.code), Some(focus), window, cx);
                    }
                    None => this.fail(error_text(&Code::Network), Some(focus), window, cx),
                }
            })
            .ok();
        })
        .detach();
    }
}

impl AccountCard {
    /// "Forgot password?" (#632): the address the code goes to, the one typed kept.
    fn enter_forgot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.error = None;
        self.stage = Stage::Forgot;
        self.hint = Some("We email you a code to set a new password.".into());
        window.focus(&self.email.focus_handle(cx), cx);
        cx.notify();
    }

    /// Back from a forgotten password to the sign-in.
    fn leave_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.error = None;
        self.hint = None;
        self.stage = Stage::Details;
        window.focus(&self.password.focus_handle(cx), cx);
        cx.notify();
    }

    fn submit_forgot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let email = Self::text(&self.email, cx).trim().to_owned();
        if !manifold_account::contract::is_valid_email(&email) {
            let focus = self.email.focus_handle(cx);
            return self.fail("Enter a valid email address.", Some(focus), window, cx);
        }
        self.busy = Some("Sending code\u{2026}");
        cx.notify();
        let to = email.clone();
        let task = account::run(cx, move |m| m.request_password_reset(&to));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| match r {
                Some(Ok(())) => {
                    this.busy = None;
                    this.stage = Stage::Reset;
                    this.hint = Some(reset_sent(&email).into());
                    this.reset_code.update(cx, |f, cx| f.set_text("", cx));
                    this.password.update(cx, |f, cx| f.set_text("", cx));
                    window.focus(&this.reset_code.focus_handle(cx), cx);
                    cx.notify();
                }
                Some(Err(code)) => this.fail(error_text(&code), None, window, cx),
                None => this.fail(error_text(&Code::Network), None, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// The mailed code with the new password: signed in (or on to the second factor), or why not.
    fn submit_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let email = Self::text(&self.email, cx).trim().to_owned();
        let password = Self::text(&self.password, cx);
        let code = match reset_precheck(&Self::text(&self.reset_code, cx), &password) {
            Ok(code) => code,
            Err(e) => {
                let focus = self.reset_code.focus_handle(cx);
                return self.fail(e, Some(focus), window, cx);
            }
        };
        self.busy = Some("Setting password\u{2026}");
        cx.notify();
        let remember = self.remember;
        let to = email.clone();
        let task = account::run(cx, move |m| m.reset_password(&to, &code, &password, remember));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| match r {
                Some(Ok(LoginOk::TotpRequired)) => this.enter_totp(window, cx),
                Some(Ok(_)) => {
                    this.busy = None;
                    this.stage = Stage::Details;
                    let line = this.fresh_greeting(&display_name(&email), cx);
                    this.leave(Mode::Login, line, window, cx);
                }
                Some(Err(e)) if e.code == Code::Superseded => {}
                Some(Err(e)) if e.code == Code::InvalidCode => {
                    this.reset_code.update(cx, |f, cx| f.set_text("", cx));
                    let focus = this.reset_code.focus_handle(cx);
                    this.fail(RESET_CODE_FAILED, Some(focus), window, cx);
                }
                Some(Err(e)) => this.fail(error_text(&e.code), None, window, cx),
                None => this.fail(error_text(&Code::Network), None, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// A sign-in through `provider` (#544): the browser opens on it and the card waits for it to
    /// come back, until Cancel.
    fn sign_in_with(
        &mut self,
        provider: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settled || self.busy.is_some() {
            return;
        }
        self.error = None;
        let Some(flow) = account::manager(cx).and_then(|(m, _)| m.oauth_flow(provider)) else {
            return self.fail(error_text(&Code::ProviderFailed), None, window, cx);
        };
        self.via = Some(provider);
        self.busy = Some("Waiting for the browser\u{2026}");
        let cancel = Arc::new(AtomicBool::new(false));
        self.waiting = Some(cancel.clone());
        cx.open_url(&flow.url);
        cx.notify();
        let remember = self.remember;
        let task =
            account::run(cx, move |m| (m.oauth_sign_in(&flow, remember, &cancel), m.state().email));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| this.provider_signed(r, window, cx)).ok();
        })
        .detach();
    }

    fn cancel_wait(&mut self) {
        if let Some(cancel) = self.waiting.take() {
            cancel.store(true, Ordering::SeqCst);
        }
    }

    /// A provider sign-in's answer, or its link's: in, on to the second factor or the password,
    /// or why not.
    fn provider_signed(
        &mut self,
        r: Option<(LoginResult, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.waiting = None;
        match r {
            Some((Ok(LoginOk::SignedIn), email)) => {
                self.stage = Stage::Details;
                self.busy = None;
                let line = self.fresh_greeting(&display_name(&email.unwrap_or_default()), cx);
                self.leave(self.mode, line, window, cx);
            }
            Some((Ok(LoginOk::TotpRequired), _)) => self.enter_totp(window, cx),
            Some((Ok(LoginOk::LinkRequired(email)), _)) => {
                self.busy = None;
                self.stage = Stage::Link;
                let name = self.via.and_then(provider_name).unwrap_or("it");
                // Whose password it asks for (#654).
                let who = email.unwrap_or_else(|| "This email".into());
                self.hint =
                    Some(format!("{who} has a password. Enter it once to link {name}.").into());
                self.password.update(cx, |f, cx| f.set_text("", cx));
                window.focus(&self.password.focus_handle(cx), cx);
                cx.notify();
            }
            // Stopped here, or replaced by a newer sign-in: nothing to say.
            Some((Err(e), _)) if matches!(e.code, Code::Cancelled | Code::Superseded) => {
                self.busy = None;
                cx.notify();
            }
            Some((Err(e), _)) => self.fail(login_error_text(&e), None, window, cx),
            None => self.fail(error_text(&Code::Network), None, window, cx),
        }
    }

    /// The link step's password.
    fn submit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.password.focus_handle(cx);
        let password = Self::text(&self.password, cx);
        if password.is_empty() {
            return self.fail("Enter your password.", Some(focus), window, cx);
        }
        self.busy = Some("Linking\u{2026}");
        cx.notify();
        let task = account::run(cx, move |m| (m.submit_link(&password), m.state().email));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await;
            this.update_in(cx, |this, window, cx| this.linked(r, window, cx)).ok();
        })
        .detach();
    }

    /// The link's answer: the password again while the server keeps the link, else on as a
    /// provider sign-in's answer.
    fn linked(
        &mut self,
        r: Option<(LoginResult, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.password.focus_handle(cx);
        match r {
            // The link is still held: stay on the password.
            Some((Err(e), _)) if e.code == Code::InvalidCredentials => {
                self.password.update(cx, |f, cx| f.set_text("", cx));
                self.fail("Wrong password. Try again.", Some(focus), window, cx);
            }
            // Too many tries (#654), or no decision: held too, for a try later.
            Some((Err(e), _)) if link_kept(&e.code) => {
                self.fail(error_text(&e.code), Some(focus), window, cx);
            }
            // The link is gone: back to the start, and say why.
            Some((Err(e), _)) if e.code != Code::Superseded => {
                self.abandon_totp(cx);
                self.fail(provider_error_text(&e.code), None, window, cx);
            }
            other => self.provider_signed(other, window, cx),
        }
    }
}

fn label(text: &'static str, t: &ChromeTheme) -> gpui::Div {
    div().mb(px(4.0)).text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text)
}

/// Electron's `.bug-link`: accent text, underlined under the mouse.
pub(crate) fn link(
    id: &'static str,
    text: &'static str,
    t: &ChromeTheme,
) -> gpui::Stateful<gpui::Div> {
    div().id(id).cursor_pointer().text_color(hsla(t.accent)).hover(|s| s.underline()).child(text)
}

impl Render for AccountCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let busy = self.busy.is_some();
        let totp = self.stage == Stage::Totp;
        let linking = self.stage == Stage::Link;
        let forgot = self.stage == Stage::Forgot;
        let resetting = self.stage == Stage::Reset;
        let register = self.mode == Mode::Register;
        let fld = |name: &'static str, f: &Entity<TextField>| {
            div().flex().flex_col().mb(px(10.0)).child(label(name, &t)).child(f.clone())
        };
        // `.auth-tab`: filled, not underlined; the active one on `--bg-active`.
        let tab = |id: &'static str, text: &'static str, mode: Mode, cx: &mut Context<Self>| {
            let active = self.mode == mode;
            let (hover, text_colour) = (t.hover, t.text);
            div()
                .id(id)
                .flex_1()
                .py(px(6.0))
                .flex()
                .justify_center()
                .rounded(manifold_ui::rpx(6.0))
                .cursor_pointer()
                .text_size(px(tokens::UI_FONT_SM))
                .when(active, |d| d.bg(hsla(t.bg_active)).text_color(hsla(t.text)))
                .when(!active, |d| {
                    d.text_color(hsla(t.text_dim))
                        .hover(move |s| s.bg(hsla(hover)).text_color(hsla(text_colour)))
                })
                .on_click(cx.listener(move |this, _, window, cx| this.set_mode(mode, window, cx)))
                .child(text)
        };
        let tabs = div().flex().gap(px(6.0)).mb(px(14.0)).when(self.stage == Stage::Details, |d| {
            d.child(tab("auth-tab-login", "Sign in", Mode::Login, cx)).child(tab(
                "auth-tab-register",
                "Register",
                Mode::Register,
                cx,
            ))
        });
        let mut form = div().flex().flex_col();
        if totp {
            let name = if self.backup { "Backup code" } else { "Two-factor code" };
            form = form.child(fld(name, &self.totp));
        } else if linking {
            form = form.child(fld("Password", &self.password));
        } else if forgot {
            form = form.child(fld("Email", &self.email));
        } else if resetting {
            form = form
                .child(fld("Code", &self.reset_code))
                .child(fld("New password", &self.password));
        } else {
            if register {
                form = form.child(fld("Username", &self.username));
            }
            form = form.child(fld("Email", &self.email)).child(fld("Password", &self.password));
        }
        let small = |d: gpui::Div| d.text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim));
        let hint = self.hint.clone().map(|h| small(div().mb(px(8.0))).child(h));
        let error = div()
            .relative()
            .mb(px(8.0))
            .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.danger))
            .children(self.error.clone());
        // A new error shakes its line once (`.auth-error.shake`).
        let error = match (&self.error, self.fails) {
            (Some(_), fails) if fails > 0 => error
                .with_animation(
                    ("auth-shake", fails),
                    motion::animation(cx, SHAKE_MS, Curve::EASE),
                    |line, d| line.left(px(shake_x(d))),
                )
                .into_any_element(),
            _ => error.into_any_element(),
        };
        let remember = (!totp && !linking && !forgot).then(|| {
            div().mb(px(12.0)).child(
                Checkbox::new("auth-remember", self.remember)
                    .title("Stay signed in")
                    .dense()
                    .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                        this.remember = *on;
                        cx.notify();
                    })),
            )
        });
        let label_text = self.busy.unwrap_or_else(|| submit_label(self.mode, self.stage));
        let submit = Button::new("auth-submit", label_text)
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(busy)
            .busy(busy)
            .on_press(cx.listener(|this, _, window, cx| this.submit(window, cx)));
        let note = if self.waiting.is_some() {
            Some(small(div().mt(px(12.0))).child(
                link("auth-cancel-browser", "Cancel", &t).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.cancel_wait();
                        cx.notify();
                    },
                )),
            ))
        } else if linking {
            Some(small(div().mt(px(12.0))).child(link("auth-link-back", "Back", &t).on_click(
                cx.listener(|this, _, window, cx| {
                    if this.busy.is_none() {
                        this.error = None;
                        this.abandon_totp(cx);
                        window.focus(&this.email.focus_handle(cx), cx);
                    }
                }),
            )))
        } else if totp {
            let toggle =
                if self.backup { "Use an authenticator code" } else { "Use a backup code" };
            Some(
                small(div().mt(px(12.0)).flex().gap(px(6.0)))
                    .child(link("auth-use-backup", toggle, &t).on_click(cx.listener(
                        |this, _, window, cx| {
                            let on = !this.backup;
                            this.error = None;
                            this.set_backup(on, cx);
                            window.focus(&this.totp.focus_handle(cx), cx);
                        },
                    )))
                    .child("·")
                    .child(link("auth-totp-back", "Back", &t).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.busy.is_none() {
                                this.error = None;
                                this.abandon_totp(cx);
                                window.focus(&this.password.focus_handle(cx), cx);
                            }
                        },
                    ))),
            )
        } else if forgot {
            Some(
                small(div().mt(px(12.0))).child(
                    link("auth-forgot-back", "Back", &t)
                        .on_click(cx.listener(|this, _, window, cx| this.leave_reset(window, cx))),
                ),
            )
        } else if resetting {
            Some(
                small(div().mt(px(12.0)).flex().gap(px(6.0)))
                    .child(link("auth-reset-again", "Send a new code", &t).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.busy.is_none() {
                                this.error = None;
                                this.submit_forgot(window, cx);
                            }
                        },
                    )))
                    .child("·")
                    .child(
                        link("auth-reset-back", "Back", &t).on_click(
                            cx.listener(|this, _, window, cx| this.leave_reset(window, cx)),
                        ),
                    ),
            )
        } else if !register && self.stage == Stage::Details {
            Some(
                small(div().mt(px(12.0)))
                    .child(link("auth-forgot", "Forgot password?", &t).on_click(
                        cx.listener(|this, _, window, cx| this.enter_forgot(window, cx)),
                    )),
            )
        } else if register {
            Some(small(div().mt(px(12.0))).child("We email you a link to confirm the address."))
        } else {
            None
        };
        // Sign-in through a provider (#544): only the ones the server offers, on top (#635): one
        // click, and the address is confirmed already. The address and password come below.
        // Each its own button over the card's width, with its logo (#694).
        let providers = (self.stage == Stage::Details && !self.providers.is_empty()).then(|| {
            let buttons = self.providers.iter().enumerate().map(|(i, &p)| {
                let label = copy::continue_with(p).unwrap_or_else(|| p.to_string());
                Button::new(("auth-provider", i), label)
                    .variant(ButtonVariant::Provider)
                    .leading(crate::icons::provider_logo(p, &t))
                    .disabled(busy)
                    .on_press(
                        cx.listener(move |this, _, window, cx| this.sign_in_with(p, window, cx)),
                    )
            });
            div()
                .mb(px(14.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(buttons)
                .child(small(div()).child("or with your email"))
        });
        div()
            .flex()
            .flex_col()
            .text_size(px(tokens::UI_FONT_MD))
            .child(tabs)
            .children(providers)
            .child(form)
            .children(hint)
            .child(error)
            .children(remember)
            .child(submit)
            .children(note)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::{resp, session, settle, setup};
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_account::AuthStatus;
    use serde_json::json;
    use std::cell::Cell;

    fn card(cx: &mut VisualTestContext) -> Entity<AccountCard> {
        cx.update(|_, cx| open_card_view(cx)).expect("the card is up")
    }

    fn type_into(
        cx: &mut VisualTestContext,
        pick: fn(&AccountCard) -> &Entity<TextField>,
        s: &str,
    ) {
        let card = card(cx);
        cx.update(|_, cx| {
            let field = pick(card.read(cx)).clone();
            field.update(cx, |f, cx| f.set_text(s, cx));
        });
    }

    fn submit(cx: &mut VisualTestContext) {
        let card = card(cx);
        card.update_in(cx, |c, window, cx| c.submit(window, cx));
    }

    fn error(cx: &mut VisualTestContext) -> Option<String> {
        let card = card(cx);
        cx.update(|_, cx| card.read(cx).error.as_ref().map(ToString::to_string))
    }

    fn signed_in(cx: &App) -> bool {
        account::state(cx).status == AuthStatus::LoggedIn
    }

    fn idle_card(cx: &App) -> bool {
        open_card_view(cx).is_some_and(|c| c.read(cx).busy.is_none())
    }

    /// Opens the card on `mode` and keeps what it tells once it signed in.
    fn open_told(cx: &mut VisualTestContext, mode: Mode) -> Rc<Cell<Option<Mode>>> {
        let told = Rc::new(Cell::new(None));
        let keep = told.clone();
        cx.update(|window, cx| open_then(mode, window, cx, move |how, _, _| keep.set(Some(how))));
        told
    }

    #[gpui::test]
    fn a_sign_in_closes_the_card_and_signs_in(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session(),
            _ => resp(404, json!({})),
        });
        let told = open_told(cx, Mode::Login);
        type_into(cx, |c| &c.email, " ann@b.de ");
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        settle(cx, signed_in);
        assert!(cx.update(|_, cx| open_card_view(cx)).is_none());
        assert_eq!(told.get(), Some(Mode::Login));
        let calls = fake.calls();
        let login = calls.iter().find(|c| c.path == "/v1/login").expect("a sign-in went out");
        assert_eq!(login.json()["email"], "ann@b.de");
        // A second Sign in while signed in shows nothing.
        cx.update(|window, cx| open(Mode::Login, window, cx));
        assert!(cx.update(|_, cx| open_card_view(cx)).is_none());
    }

    #[gpui::test]
    fn a_bad_email_never_reaches_the_server(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |_, _| session());
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "nope");
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        assert_eq!(error(cx).as_deref(), Some("Enter a valid email address."));
        // Only the card's question for the provider buttons went out.
        assert!(fake.calls().iter().all(|c| c.path == "/v1/oauth/providers"));
    }

    #[gpui::test]
    fn the_card_shows_the_providers_the_server_offers(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/oauth/providers" => resp(200, json!({ "providers": ["github", "google"] })),
            _ => resp(404, json!({})),
        });
        cx.update(|window, cx| open(Mode::Login, window, cx));
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| !c.read(cx).providers.is_empty()));
        assert_eq!(cx.update(|_, cx| card_providers(cx)), vec!["google", "github"]);
    }

    #[gpui::test]
    fn an_older_server_shows_no_provider_buttons(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |_, _| resp(404, json!({ "error": "not-found" })));
        cx.update(|window, cx| open(Mode::Login, window, cx));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| card_providers(cx)).is_empty());
    }

    fn card_providers(cx: &App) -> Vec<&'static str> {
        open_card_view(cx).map(|c| c.read(cx).providers.clone()).unwrap_or_default()
    }

    /// #694: one button per provider, one below the other, each as wide as the card (as its
    /// Sign in button) and as high as the others, with its logo at the same place in each.
    #[gpui::test]
    fn the_provider_buttons_are_stacked_at_full_width_with_their_logos(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/oauth/providers" => {
                resp(200, json!({ "providers": ["google", "github", "microsoft"] }))
            }
            _ => resp(404, json!({})),
        });
        cx.update(|window, cx| open(Mode::Login, window, cx));
        settle(cx, |cx| card_providers(cx).len() == 3);
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let mut drawn =
            |s: &'static str| cx.debug_bounds(s).unwrap_or_else(|| panic!("{s} is not drawn"));
        let buttons =
            ["button:auth-provider-0", "button:auth-provider-1", "button:auth-provider-2"]
                .map(&mut drawn);
        let logos = ["provider-logo-google", "provider-logo-github", "provider-logo-microsoft"]
            .map(&mut drawn);
        let submit = drawn("button:auth-submit");
        for (button, logo) in buttons.iter().zip(&logos) {
            assert_eq!((button.left(), button.size), (submit.left(), submit.size));
            // The logo sits in its button's left half, at the same place in each.
            assert_eq!(logo.origin - button.origin, logos[0].origin - buttons[0].origin);
            assert!(logo.top() > button.top() && logo.bottom() < button.bottom());
            assert!(logo.left() > button.left() && logo.right() < button.center().x);
        }
        assert!(buttons[0].bottom() <= buttons[1].top() && buttons[1].bottom() <= buttons[2].top());
        // Google's and Microsoft's are drawn as pictures in their own colours, not as a mask.
        let pictures = ["google", "microsoft"]
            .map(|p| cx.update(|_, cx| crate::icons::drawn_in_its_colours(p, cx)));
        assert_eq!(pictures, [true, true]);
    }

    /// The card up on the link step of a sign-in through Google.
    fn on_the_link_step(cx: &mut TestAppContext) -> (tempfile::TempDir, &mut VisualTestContext) {
        let (_, dir, cx) = setup(cx, |_, _| resp(404, json!({})));
        cx.update(|window, cx| open(Mode::Login, window, cx));
        card(cx).update_in(cx, |c, window, cx| {
            c.via = Some("google");
            let found = Ok(LoginOk::LinkRequired(Some("ann@b.de".into())));
            c.provider_signed(Some((found, None)), window, cx);
        });
        (dir, cx)
    }

    fn link_failed(code: Code) -> Option<(LoginResult, Option<String>)> {
        Some((
            Err(manifold_account::LoginError { code, retry: false, providers: Vec::new() }),
            None,
        ))
    }

    fn stage(cx: &mut VisualTestContext) -> Stage {
        let c = card(cx);
        cx.update(|_, cx| c.read(cx).stage)
    }

    /// #654: the link step says whose password it asks for.
    #[gpui::test]
    fn the_link_step_names_the_address(cx: &mut TestAppContext) {
        let (_dir, cx) = on_the_link_step(cx);
        assert_eq!(stage(cx), Stage::Link);
        let c = card(cx);
        let hint = cx.update(|_, cx| c.read(cx).hint.clone()).unwrap();
        assert_eq!(hint.as_ref(), "ann@b.de has a password. Enter it once to link Google.");
    }

    /// #654: a link whose sign-in ran out or was used up says to start again, not "That code did
    /// not work", which is the second factor's line.
    #[gpui::test]
    fn a_link_that_ran_out_says_to_start_again(cx: &mut TestAppContext) {
        let (_dir, cx) = on_the_link_step(cx);
        let ran_out = link_failed(Code::InvalidCode);
        card(cx).update_in(cx, |c, window, cx| c.linked(ran_out, window, cx));
        assert_eq!(error(cx).as_deref(), Some("This sign-in ran out. Start it again."));
        assert_eq!(stage(cx), Stage::Details);
    }

    /// #654: too many tries leave the link step up: the server still holds the link.
    #[gpui::test]
    fn too_many_tries_at_the_link_step_keep_it(cx: &mut TestAppContext) {
        let (_dir, cx) = on_the_link_step(cx);
        for (code, line) in [
            (Code::RateLimited, "Too many attempts. Try again in a minute."),
            (Code::Locked, "Too many failed attempts. Try again in a minute."),
        ] {
            card(cx).update_in(cx, |c, window, cx| c.linked(link_failed(code), window, cx));
            assert_eq!(error(cx).as_deref(), Some(line));
            assert_eq!(stage(cx), Stage::Link);
        }
    }

    #[gpui::test]
    fn a_refused_sign_in_says_so_and_stays(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |_, _| resp(401, json!({ "error": "invalid-credentials" })));
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "ann@b.de");
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        settle(cx, |cx| {
            idle_card(cx) && open_card_view(cx).is_some_and(|c| c.read(cx).error.is_some())
        });
        assert_eq!(error(cx).as_deref(), Some("Invalid email or password."));
        assert!(cx.update(|_, cx| !signed_in(cx)));
    }

    #[gpui::test]
    fn the_second_factor_retries_a_wrong_code_then_signs_in(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/login" => resp(200, json!({ "totpRequired": true, "pending": "p1" })),
            "/v1/login/totp" if body["code"] == "123456" => session(),
            _ => resp(401, json!({ "error": "invalid-code" })),
        });
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "ann@b.de");
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Totp));
        type_into(cx, |c| &c.totp, "12");
        submit(cx);
        assert_eq!(error(cx).as_deref(), Some("Enter the 6-digit code."));
        type_into(cx, |c| &c.totp, "654321");
        submit(cx);
        settle(cx, |cx| {
            idle_card(cx)
                && open_card_view(cx).is_some_and(|c| {
                    c.read(cx).error.as_deref() == Some("That code did not work. Try again.")
                })
        });
        let c = card(cx);
        assert_eq!(cx.update(|_, cx| c.read(cx).stage), Stage::Totp);
        type_into(cx, |c| &c.totp, "123456");
        submit(cx);
        settle(cx, signed_in);
        let calls = fake.calls();
        assert_eq!(calls.last().unwrap().json()["pending"], "p1");
    }

    /// #547: a 5xx is the server's trouble and said as that, and nothing typed is lost: the
    /// second factor's code stays for another try, as after no answer.
    #[gpui::test]
    fn a_server_in_trouble_says_so_and_keeps_what_was_typed(cx: &mut TestAppContext) {
        const TROUBLE: &str = "The server has a problem. Try again later.";
        let (_, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/login" if body["password"] == "a-long-password" => {
                resp(200, json!({ "totpRequired": true, "pending": "p1" }))
            }
            // What the proxy in front of a restarting API answers: no body of ours.
            _ => resp(502, json!({})),
        });
        let failed_with = |line: &'static str| {
            move |cx: &App| {
                idle_card(cx)
                    && open_card_view(cx).is_some_and(|c| c.read(cx).error.as_deref() == Some(line))
            }
        };
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "ann@b.de");
        type_into(cx, |c| &c.password, "server-is-down");
        submit(cx);
        settle(cx, failed_with(TROUBLE));
        let c = card(cx);
        assert_eq!(
            cx.update(|_, cx| AccountCard::text(&c.read(cx).password, cx)),
            "server-is-down"
        );
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Totp));
        type_into(cx, |c| &c.totp, "123456");
        submit(cx);
        settle(cx, failed_with(TROUBLE));
        let shown = cx.update(|_, cx| (c.read(cx).stage, AccountCard::text(&c.read(cx).totp, cx)));
        assert_eq!(shown, (Stage::Totp, "123456".to_owned()), "still on the code, the code kept");
    }

    /// #547: a desktop app keeps its session. The box is there to untick.
    #[gpui::test]
    fn the_card_opens_with_stay_signed_in_on(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |_, _| resp(404, json!({})));
        cx.update(|window, cx| open(Mode::Login, window, cx));
        let c = card(cx);
        assert!(cx.update(|_, cx| c.read(cx).remember));
    }

    #[gpui::test]
    fn register_creates_the_account_at_once_without_a_code(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/register" => session(),
            _ => resp(404, json!({})),
        });
        let told = open_told(cx, Mode::Register);
        type_into(cx, |c| &c.username, "ann_1");
        type_into(cx, |c| &c.email, "ann@b.de");
        type_into(cx, |c| &c.password, "a-long-password");
        submit(cx);
        settle(cx, signed_in);
        let calls = fake.calls();
        assert!(calls.iter().all(|c| c.path != "/v1/signup-code"), "no code is asked for");
        let register = calls.iter().find(|c| c.path == "/v1/register").unwrap().json();
        assert_eq!(register["username"], "ann_1");
        assert_eq!(register.get("inviteCode"), None);
        // A new account: the welcome card that opened it starts the tour.
        assert_eq!(told.get(), Some(Mode::Register));
    }

    fn click_forgot(cx: &mut VisualTestContext) {
        let c = card(cx);
        c.update_in(cx, |c, window, cx| c.enter_forgot(window, cx));
    }

    /// #632: "Forgot password?" mails a code, the code with a new password signs in.
    #[gpui::test]
    fn a_forgotten_password_is_reset_with_the_mailed_code_and_signs_in(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/password/forgot" => resp(200, json!({})),
            "/v1/password/reset" if body["code"] == "123456" => session(),
            _ => resp(404, json!({})),
        });
        let told = open_told(cx, Mode::Login);
        type_into(cx, |c| &c.email, "ann@b.de");
        click_forgot(cx);
        assert_eq!(stage(cx), Stage::Forgot);
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Reset));
        let c = card(cx);
        let hint = cx.update(|_, cx| c.read(cx).hint.clone()).unwrap();
        assert_eq!(hint.as_ref(), reset_sent("ann@b.de"));
        type_into(cx, |c| &c.reset_code, "123 456");
        type_into(cx, |c| &c.password, "a-new-password");
        submit(cx);
        settle(cx, signed_in);
        assert_eq!(told.get(), Some(Mode::Login));
        let calls = fake.calls();
        let forgot = calls.iter().find(|c| c.path == "/v1/password/forgot").unwrap().json();
        assert_eq!(forgot["email"], "ann@b.de");
        let reset = calls.iter().find(|c| c.path == "/v1/password/reset").unwrap().json();
        assert_eq!(reset["email"], "ann@b.de");
        assert_eq!(reset["code"], "123456");
        assert_eq!(reset["password"], "a-new-password");
    }

    /// #632: a refused code stays on the code, cleared, and says what to do.
    #[gpui::test]
    fn a_wrong_reset_code_stays_on_the_code(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/password/forgot" => resp(200, json!({})),
            "/v1/password/reset" => resp(401, json!({ "error": "invalid-code" })),
            _ => resp(404, json!({})),
        });
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "ann@b.de");
        click_forgot(cx);
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Reset));
        type_into(cx, |c| &c.reset_code, "000000");
        type_into(cx, |c| &c.password, "a-new-password");
        submit(cx);
        settle(cx, |cx| {
            idle_card(cx) && open_card_view(cx).is_some_and(|c| c.read(cx).error.is_some())
        });
        assert_eq!(error(cx).as_deref(), Some(RESET_CODE_FAILED));
        assert_eq!(stage(cx), Stage::Reset);
        let c = card(cx);
        assert_eq!(cx.update(|_, cx| AccountCard::text(&c.read(cx).reset_code, cx)), "");
        assert!(cx.update(|_, cx| !signed_in(cx)));
    }

    /// #632: a reset never skips two-factor.
    #[gpui::test]
    fn a_reset_on_a_two_factor_account_asks_the_code(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/password/forgot" => resp(200, json!({})),
            "/v1/password/reset" => resp(200, json!({ "totpRequired": true, "pending": "p1" })),
            "/v1/login/totp" if body["code"] == "123456" => session(),
            _ => resp(404, json!({})),
        });
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "ann@b.de");
        click_forgot(cx);
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Reset));
        type_into(cx, |c| &c.reset_code, "111111");
        type_into(cx, |c| &c.password, "a-new-password");
        submit(cx);
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| c.read(cx).stage == Stage::Totp));
        assert!(cx.update(|_, cx| !signed_in(cx)));
        type_into(cx, |c| &c.totp, "123456");
        submit(cx);
        settle(cx, signed_in);
    }

    /// #632: no reset step sends anything for an address that is not one.
    #[gpui::test]
    fn forgot_password_checks_the_address_first(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |_, _| resp(200, json!({})));
        cx.update(|window, cx| open(Mode::Login, window, cx));
        type_into(cx, |c| &c.email, "nope");
        click_forgot(cx);
        submit(cx);
        assert_eq!(error(cx).as_deref(), Some("Enter a valid email address."));
        assert!(fake.calls().iter().all(|c| c.path == "/v1/oauth/providers"));
    }

    #[gpui::test]
    fn the_provider_buttons_are_on_the_register_tab_too(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/oauth/providers" => resp(200, json!({ "providers": ["google"] })),
            _ => resp(404, json!({})),
        });
        cx.update(|window, cx| open(Mode::Register, window, cx));
        settle(cx, |cx| open_card_view(cx).is_some_and(|c| !c.read(cx).providers.is_empty()));
        assert_eq!(cx.update(|_, cx| card_providers(cx)), vec!["google"]);
    }
}
