//! The account's dialogs beyond the sign-in card (Electron's `username-dialog.ts` and `totp-ui.ts`
//! at 1d9af70f): the username (the start prompt that cannot be skipped, and Settings' Change…),
//! two-factor enrollment with its QR code, the one-time backup codes, and the code that turns
//! two-factor off. The wording and the checks are `manifold_account::copy`.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use manifold_account::contract::{
    Code, format_backup_code, is_valid_invite_code_format, is_valid_totp_code,
    normalize_invite_code,
};
use manifold_account::copy::{
    PREMIUM_WELCOME_TITLE, SYNC_NEEDS_PREMIUM, premium_had_text, premium_welcome,
    premium_welcome_due, redeem_error_text, redeemed_text,
};
use manifold_account::copy::{
    UsernameSave, any_code, delete_error_text, error_text, methods_error_text, password_problem,
    provider_error_text, resend_text, same_address, totp_error_text, username_body,
    username_problem, username_save,
};
use manifold_account::oauth::provider_name;
use manifold_account::state::Premium;
use manifold_account::{AuthStatus, LoginOk};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::dialog::ChoiceKind;
use manifold_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Choice, DialogOptions, Size,
    TextField, TextFieldEvent, TextFieldOptions, chrome, hsla, open_card, open_dialog, toast,
    toast_refused,
};
use qrcode::{Color, EcLevel, QrCode};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::account::{self, Account};

pub(crate) fn field(placeholder: &str, cx: &mut App) -> Entity<TextField> {
    cx.new(|cx| {
        TextField::new(
            TextFieldOptions { placeholder: placeholder.to_owned().into(), ..Default::default() },
            cx,
        )
    })
}

pub(crate) fn error_line(error: Option<SharedString>, t: &ChromeTheme) -> gpui::Div {
    // One line tall even when empty, so the card does not jump (`.prompt-error`).
    div()
        .mb(px(12.0))
        .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.danger))
        .children(error)
}

pub(crate) fn body_text(text: impl Into<SharedString>, t: &ChromeTheme) -> gpui::Div {
    div()
        .mb(px(14.0))
        .text_size(px(tokens::UI_FONT_MD))
        .line_height(gpui::relative(1.5))
        .text_color(hsla(t.text_dim))
        .child(text.into())
}

// The username.

/// The prompt that is up, so the start prompt never stacks a second one.
struct UsernameOpen(gpui::WeakEntity<UsernameForm>);

impl gpui::Global for UsernameOpen {}

fn username_open(cx: &App) -> bool {
    cx.try_global::<UsernameOpen>()
        .and_then(|o| o.0.upgrade())
        .is_some_and(|f| f.read(cx).handle.as_ref().is_some_and(|h| h.is_open(cx)))
}

/// Asks for the leaderboard name. `cancelable`: Settings' Change… (Cancel, ✕, Esc); else the
/// start prompt of an account without one, which only a save (or a sign-out) ends.
pub fn username(cancelable: bool, initial: &str, window: &mut Window, cx: &mut App) {
    if username_open(cx) {
        return;
    }
    let form = cx.new(|cx| UsernameForm::new(cancelable, initial, window, cx));
    let focus = form.read(cx).field.focus_handle(cx);
    form.update(cx, |f, cx| f.field.update(cx, |field, cx| field.select_all(cx)));
    let idle = form.downgrade();
    let title = if initial.is_empty() { "Choose your username" } else { "Change your username" };
    let handle = open_card(
        window,
        cx,
        CardOptions {
            title: title.into(),
            content: form.clone().into(),
            focus,
            width: 380.0,
            close_button: cancelable,
            can_dismiss: Some(Rc::new(move |cx| {
                cancelable && idle.upgrade().is_none_or(|f| !f.read(cx).busy)
            })),
        },
        |_, _| {},
    );
    form.update(cx, |f, _| f.handle = handle);
    cx.set_global(UsernameOpen(form.downgrade()));
}

pub struct UsernameForm {
    field: Entity<TextField>,
    error: Option<SharedString>,
    busy: bool,
    cancelable: bool,
    handle: Option<CardHandle>,
    _subscription: Subscription,
}

impl UsernameForm {
    fn new(cancelable: bool, initial: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextField::new(
                TextFieldOptions {
                    placeholder: "Username".into(),
                    initial: initial.to_owned().into(),
                    ..Default::default()
                },
                cx,
            )
        });
        let subscription = cx.subscribe_in(&field, window, |this, _, e, window, cx| {
            if matches!(e, TextFieldEvent::Submit) {
                this.save(window, cx);
            }
        });
        UsernameForm {
            field,
            error: None,
            busy: false,
            cancelable,
            handle: None,
            _subscription: subscription,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.handle.take() {
            handle.close(window, cx);
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.field.read(cx).text(cx).trim().to_owned();
        if let Some(problem) = username_problem(&name) {
            self.error = Some(problem.into());
            window.focus(&self.field.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        self.busy = true;
        cx.notify();
        let task = account::run(cx, move |m| m.set_profile(Some(&name), None));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match username_save(&r) {
                    UsernameSave::Saved | UsernameSave::Abandon => this.close(window, cx),
                    UsernameSave::Retry(message) => {
                        this.error = Some(message.into());
                        this.field.update(cx, |f, cx| f.select_all(cx));
                        window.focus(&this.field.focus_handle(cx), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for UsernameForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let cancel = self.cancelable.then(|| {
            Button::new("username-cancel", "Cancel")
                .size(Size::Regular)
                .disabled(self.busy)
                .on_press(cx.listener(|this, _, window, cx| {
                    if !this.busy {
                        this.close(window, cx);
                    }
                }))
        });
        let save = Button::new("username-save", if self.busy { "Saving\u{2026}" } else { "Save" })
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(self.busy)
            .on_press(cx.listener(|this, _, window, cx| this.save(window, cx)));
        div()
            .flex()
            .flex_col()
            .child(body_text(username_body(), &t))
            .child(div().mb(px(8.0)).child(self.field.clone()))
            .child(error_line(self.error.clone(), &t))
            .child(div().flex().justify_end().gap(px(10.0)).children(cancel).child(save))
    }
}

/// The start prompt, due for an account signed in without a username (`ensureUsernamePrompt`).
/// `None` (unknown: offline, an older server) never prompts.
pub fn ensure_username(window: &mut Window, cx: &mut App) {
    let state = account::state(cx);
    if state.status != AuthStatus::LoggedOut && state.username == Some(None) {
        username(false, "", window, cx);
    }
}

// The address (#635).

/// Send again: a new link to confirm the address, and a toast with what came of it.
pub fn resend_confirmation(window: &mut Window, cx: &mut App) {
    let task = account::run(cx, |m| m.resend_confirmation());
    window
        .spawn(cx, async move |cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            cx.update(|window, cx| match r {
                Ok(_) => toast(window, cx, resend_text(&r)),
                Err(_) => toast_refused(window, cx, resend_text(&r)),
            })
            .ok();
        })
        .detach();
}

/// Settings Sync on an address nobody confirmed yet: asked to confirm it first.
pub fn confirm_address_first(window: &mut Window, cx: &mut App) {
    let mut opts = DialogOptions::new(
        "Confirm your address first",
        vec![
            Choice::new("Close", ChoiceKind::Normal, false),
            Choice::new("Send again", ChoiceKind::Primary, true),
        ],
    );
    opts.body = Some(
        "Settings Sync keeps your settings on the server, so it needs a confirmed address. Click \
         the link in the mail we sent you."
            .into(),
    );
    opts.focus = 1;
    open_dialog(window, cx, opts, |again, window, cx| {
        if again {
            resend_confirmation(window, cx);
        }
    });
}

// Two-factor.

/// The QR code's modules, row by row (`true` = dark), or `None` when the text does not fit one.
fn qr_modules(text: &str) -> Option<Vec<Vec<bool>>> {
    let code = QrCode::with_error_correction_level(text, EcLevel::M).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    Some(colors.chunks(width).map(|row| row.iter().map(|c| *c == Color::Dark).collect()).collect())
}

struct SetupContent {
    secret: SharedString,
    qr: Option<Vec<Vec<bool>>>,
    code: Entity<TextField>,
    error: Option<SharedString>,
}

impl Render for SetupContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // Dark modules on white with a quiet zone around them: scanners need the light.
        let qr =
            self.qr.as_ref().map(|rows| {
                let cell = (164.0 / rows.len() as f32).floor().max(2.0);
                div().flex().justify_center().mb(px(10.0)).child(
                    div()
                        .p(px(8.0))
                        .bg(gpui::white())
                        .rounded(manifold_ui::rpx(6.0))
                        .flex()
                        .flex_col()
                        .children(rows.iter().map(|row| {
                            div().flex().children(row.iter().map(|&dark| {
                                div().size(px(cell)).when(dark, |d| d.bg(gpui::black()))
                            }))
                        })),
                )
            });
        let secret = self.secret.clone();
        let key = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .mb(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .font_family(manifold_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(self.secret.clone()),
            )
            .child(Button::new("totp-copy-key", "Copy").size(Size::Compact).on_press(
                move |_, window, cx| {
                    copy_for_a_minute(secret.to_string(), cx);
                    toast(window, cx, "Key copied");
                },
            ));
        let label = |text: &'static str| {
            div()
                .mb(px(4.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .children(qr)
            .child(label("Or enter this key by hand"))
            .child(key)
            .child(label("Code from the app"))
            .child(div().mb(px(8.0)).child(self.code.clone()))
            .child(error_line(self.error.clone(), &t))
    }
}

/// The enrollment screen: the QR code, the key for typing in by hand, and the code that proves
/// the phone works. `on_code` gets it, or nothing on Cancel.
fn setup_dialog(
    secret: String,
    uri: String,
    window: &mut Window,
    cx: &mut App,
    on_code: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    let code = field("6-digit code", cx);
    // A QR that cannot be made must not take the dialog down: the key is a complete alternative.
    let content = cx.new(|_| SetupContent {
        secret: secret.into(),
        qr: qr_modules(&uri),
        code: code.clone(),
        error: None,
    });
    let check = (content.clone(), code.clone());
    let mut turn_on = Choice::new("Turn on", ChoiceKind::Primary, true);
    // Only an authenticator code confirms an enrollment: no backup code exists yet.
    turn_on.validate = Some(Rc::new(move |window, cx| {
        if is_valid_totp_code(check.1.read(cx).text(cx).trim()) {
            return true;
        }
        check.0.update(cx, |c, cx| {
            c.error = Some("Enter the 6-digit code from your app.".into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts = DialogOptions::new(
        "Set up two-factor authentication",
        vec![Choice::new("Cancel", ChoiceKind::Normal, false), turn_on],
    );
    opts.body = Some(
        "Scan this with your authenticator app (Google Authenticator, Aegis, 1Password, \u{2026}), \
         then enter the 6-digit code it shows."
            .into(),
    );
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(code.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        let typed = ok.then(|| code.read(cx).text(cx).trim().to_owned());
        on_code(typed, window, cx);
    });
}

struct CodeContent {
    field: Entity<TextField>,
    error: Option<SharedString>,
}

impl Render for CodeContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .flex()
            .flex_col()
            .child(div().mb(px(8.0)).child(self.field.clone()))
            .child(error_line(self.error.clone(), &t))
    }
}

/// A code from the app or a backup code, as the server takes either (`totpCodeDialog`).
fn code_dialog(
    (title, body, confirm_label): (&'static str, &'static str, &'static str),
    window: &mut Window,
    cx: &mut App,
    on_code: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    let input = field("6-digit code or backup code", cx);
    let content = cx.new(|_| CodeContent { field: input.clone(), error: None });
    let check = (content.clone(), input.clone());
    let mut off = Choice::new(confirm_label, ChoiceKind::Primary, true);
    off.validate = Some(Rc::new(move |window, cx| {
        if any_code(&check.1.read(cx).text(cx)).is_some() {
            return true;
        }
        check.0.update(cx, |c, cx| {
            c.error =
                Some("Enter the 6-digit code from your app, or one of your backup codes.".into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts =
        DialogOptions::new(title, vec![Choice::new("Cancel", ChoiceKind::Normal, false), off]);
    opts.body = Some(body.into());
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(input.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        let code = ok.then(|| any_code(&input.read(cx).text(cx))).flatten();
        on_code(code, window, cx);
    });
}

/// The backup codes, shown once: no Esc, no ✕, and Done only after "I have saved my backup codes".
pub struct BackupCodes {
    text: String,
    saved: bool,
    copied: bool,
    handle: Option<CardHandle>,
    focus: FocusHandle,
}

impl BackupCodes {
    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        copy_for_a_minute(self.text.clone(), cx);
        toast(window, cx, "Backup codes copied");
        self.copied = true;
        cx.notify();
    }
}

/// Copies a one-time secret. Clipboard history and cloud clipboards keep what is there: it is
/// cleared after a minute, unless something else was copied meanwhile.
pub(crate) fn copy_for_a_minute(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(60)).await;
        cx.update(|cx| {
            if cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some(text.as_str()) {
                cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            }
        });
    })
    .detach();
}

impl Render for BackupCodes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let done = Button::new("backup-done", "Done")
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(!self.saved)
            .on_press(cx.listener(|this, _, window, cx| {
                if this.saved
                    && let Some(handle) = this.handle.take()
                {
                    handle.close(window, cx);
                    toast(window, cx, "Two-factor authentication is on");
                }
            }));
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .child(body_text(
                "Each code signs you in once if you lose your phone. Store them somewhere safe. \
                 They will not be shown again.",
                &t,
            ))
            .child(
                div()
                    .mb(px(12.0))
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .bg(hsla(t.bg))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
                    .font_family(manifold_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_MD))
                    .children(self.text.lines().map(|l| div().child(l.to_owned()))),
            )
            .child(
                div().mb(px(12.0)).child(
                    Button::new("backup-copy", "Copy")
                        .size(Size::Compact)
                        .on_press(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                ),
            )
            .when(self.copied, |d| {
                d.child(
                    div()
                        .mb(px(12.0))
                        .text_size(px(tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_dim))
                        .child("Copied. The clipboard clears automatically in 60 seconds."),
                )
            })
            .child(
                div().mb(px(16.0)).child(
                    Checkbox::new("backup-saved", self.saved)
                        .dense()
                        .title("I have saved my backup codes")
                        .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                            this.saved = *on;
                            cx.notify();
                        })),
                ),
            )
            .child(div().flex().justify_end().child(done))
    }
}

fn backup_codes(codes: &[String], window: &mut Window, cx: &mut App) {
    let text = codes.iter().map(|c| format_backup_code(c)).collect::<Vec<_>>().join("\n");
    let view = cx.new(|cx| BackupCodes {
        text,
        saved: false,
        copied: false,
        handle: None,
        focus: cx.focus_handle(),
    });
    let focus = view.read(cx).focus.clone();
    let handle = open_card(
        window,
        cx,
        CardOptions {
            title: "Save your backup codes".into(),
            content: view.clone().into(),
            focus,
            width: 380.0,
            close_button: false,
            can_dismiss: Some(Rc::new(|_| false)),
        },
        |_, _| {},
    );
    view.update(cx, |v, _| v.handle = handle);
}

fn set_totp_busy(cx: &mut App, busy: bool) {
    if cx.has_global::<Account>() {
        cx.update_global::<Account, _>(|a, _| a.totp_busy = busy);
    }
}

/// A failed two-factor call: said, and an old server's 404 latched, so the row stops offering
/// what cannot work.
fn report(code: &Code, window: &mut Window, cx: &mut App) {
    if *code == Code::Unsupported && cx.has_global::<Account>() {
        cx.update_global::<Account, _>(|a, _| a.totp_unsupported = true);
    }
    toast_refused(window, cx, totp_error_text(code));
}

/// Set up…: a pending secret from the server, the QR code, the confirming code, then the backup
/// codes, shown once. One flow at a time: a second would mint a second secret and void the QR.
pub fn enable_totp(window: &mut Window, cx: &mut App) {
    if cx.try_global::<Account>().is_none_or(|a| a.totp_busy) {
        return;
    }
    set_totp_busy(cx, true);
    setup_totp(true, window, cx);
}

/// The pending secret. `ask`: a session that has not proven the password lately is asked for it
/// (#651), and the setup tried once more.
fn setup_totp(ask: bool, window: &mut Window, cx: &mut App) {
    let task = account::run(cx, |m| m.totp_setup());
    window
        .spawn(cx, async move |cx| {
            let setup = task.await.unwrap_or(Err(Code::Network));
            cx.update(|window, cx| match setup {
                Err(Code::ReauthRequired) if ask => {
                    let body = "Turning on two-factor needs your Manifold account password.";
                    confirm_password(body, window, cx, |ok, window, cx| {
                        if ok { setup_totp(false, window, cx) } else { set_totp_busy(cx, false) }
                    });
                }
                Err(code) => {
                    set_totp_busy(cx, false);
                    report(&code, window, cx);
                }
                Ok(setup) => enroll(setup.secret, setup.uri, window, cx),
            })
            .ok();
        })
        .detach();
}

/// The QR dialog until the server takes a code from it. A wrong or stale code brings the same
/// secret back, so the phone that scanned it keeps working. Cancelled: the pending secret stays
/// harmless on the server until the next setup.
fn enroll(secret: String, uri: String, window: &mut Window, cx: &mut App) {
    let again = (secret.clone(), uri.clone());
    setup_dialog(secret, uri, window, cx, move |code, window, cx| {
        let Some(code) = code else { return set_totp_busy(cx, false) };
        let task = account::run(cx, move |m| m.totp_enable(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| match r {
                    Ok(codes) => {
                        set_totp_busy(cx, false);
                        backup_codes(&codes, window, cx);
                    }
                    Err(Code::InvalidCode) => {
                        toast_refused(window, cx, "That code did not work. Try again");
                        enroll(again.0, again.1, window, cx);
                    }
                    Err(code) => {
                        set_totp_busy(cx, false);
                        report(&code, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    });
}

// Premium (#636).

/// `settings.premiumWelcomed` (#695): the ids of the accounts this device showed "You're Premium
/// now". Device-local: never synced.
const WELCOMED: &str = "premiumWelcomed";

fn welcomed(cx: &App) -> Vec<i64> {
    let list = crate::config::setting_value(cx, WELCOMED).and_then(Value::as_array);
    list.map(|l| l.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}

/// Account `id` counts as told about its Premium on this device, from now on.
fn premium_told(id: i64, cx: &mut App) {
    let mut told = welcomed(cx);
    if !told.contains(&id) {
        told.push(id);
        crate::config::set_setting(cx, WELCOMED, json!(told));
    }
}

/// A code is being redeemed: its toast says what "You're Premium now" would, so that card stays
/// down for the Premium that is about to arrive (#695).
struct Redeeming(bool);

impl gpui::Global for Redeeming {}

/// "You're Premium now" (#695): once per account on this device, the first time the app sees it
/// with Premium. The caller keeps it off other cards.
pub fn welcome_premium(window: &mut Window, cx: &mut App) {
    if cx.try_global::<Redeeming>().is_some_and(|r| r.0) {
        return;
    }
    let state = account::state(cx);
    let Some(id) = premium_welcome_due(&state, &welcomed(cx)) else { return };
    let Some(premium) = state.premium else { return };
    // Told as the card goes up, not when it closes: a crash under it does not bring it back at
    // every start. With no config at all it is not told, or the card would come back at every
    // look; a config that cannot be saved keeps the mark for this run only.
    premium_told(id, cx);
    if welcomed(cx).contains(&id) {
        premium_card(&premium, window, cx);
    }
}

/// The card itself: the upgrade with its term, what it unlocks, and what keeps it.
pub fn premium_card(premium: &Premium, window: &mut Window, cx: &mut App) {
    let lines = premium_welcome(premium, account::date_label);
    let got_it = Choice::new("Got it", ChoiceKind::Primary, ());
    let mut opts = DialogOptions::new(PREMIUM_WELCOME_TITLE, vec![got_it]);
    opts.body = Some(lines.join("\n\n").into());
    open_dialog(window, cx, opts, |_, _, _| {});
}

/// Redeem code…: a code for Premium, for an account that has none (#695: the account settings
/// offer it only then). One that got Premium meanwhile hears what it has, and no code is asked
/// (none is used up). While a code is on its way, a second starts nothing.
pub fn redeem_code(window: &mut Window, cx: &mut App) {
    if cx.try_global::<Redeeming>().is_some_and(|r| r.0) {
        return;
    }
    let Some(premium) = account::state(cx).premium else { return };
    if premium.active {
        return toast(window, cx, premium_had_text(&premium, account::date_label));
    }
    let input = field("MANI-XXXXX-XXXXX-XXXXX", cx);
    let content = cx.new(|_| CodeContent { field: input.clone(), error: None });
    let check = (content.clone(), input.clone());
    let mut redeem = Choice::new("Redeem", ChoiceKind::Primary, true);
    redeem.validate = Some(Rc::new(move |window, cx| {
        if is_valid_invite_code_format(&normalize_invite_code(&check.1.read(cx).text(cx))) {
            return true;
        }
        check.0.update(cx, |c, cx| {
            c.error = Some("A code looks like MANI-XXXXX-XXXXX-XXXXX.".into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts = DialogOptions::new(
        "Redeem a Premium code",
        vec![Choice::new("Cancel", ChoiceKind::Normal, false), redeem],
    );
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(input.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        if !ok {
            return;
        }
        let code = normalize_invite_code(&input.read(cx).text(cx));
        // The account that sends the code is the one told, even if another signs in meanwhile.
        let sender = account::state(cx).id;
        cx.set_global(Redeeming(true));
        let task = account::run(cx, move |m| m.redeem_premium(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    cx.set_global(Redeeming(false));
                    match r {
                        Ok(p) => {
                            // The toast says it: no "You're Premium now" on top (#695).
                            if let Some(id) = sender {
                                premium_told(id, cx);
                            }
                            toast(window, cx, redeemed_text(&p, account::date_label))
                        }
                        Err(code) => toast_refused(window, cx, redeem_error_text(&code)),
                    }
                })
                .ok();
            })
            .detach();
    });
}

/// Settings Sync on an account without Premium: it says so and offers a code.
pub fn premium_needed(window: &mut Window, cx: &mut App) {
    let mut opts = DialogOptions::new(
        "Settings Sync needs Premium",
        vec![
            Choice::new("Close", ChoiceKind::Normal, false),
            Choice::new("Redeem code\u{2026}", ChoiceKind::Primary, true),
        ],
    );
    opts.body = Some(SYNC_NEEDS_PREMIUM.into());
    opts.focus = 1;
    open_dialog(window, cx, opts, |redeem, window, cx| {
        if redeem {
            redeem_code(window, cx);
        }
    });
}

/// Takes the start prompt away: the account it asked for is gone (signed out).
pub fn drop_username_prompt(window: &mut Window, cx: &mut App) {
    let Some(form) = cx.try_global::<UsernameOpen>().and_then(|o| o.0.upgrade()) else { return };
    if form.read(cx).cancelable {
        return;
    }
    form.update(cx, |f, cx| f.close(window, cx));
}

/// Turn off…: a code from the app or a backup code.
pub fn disable_totp(window: &mut Window, cx: &mut App) {
    if cx.try_global::<Account>().is_none_or(|a| a.totp_busy) {
        return;
    }
    set_totp_busy(cx, true);
    let body = if account::state(cx).is_admin {
        "Enter a code from your authenticator app, or one of your backup codes. Your password \
         alone will be enough to sign in afterwards. You also lose your admin rights."
    } else {
        "Enter a code from your authenticator app, or one of your backup codes. Your password \
         alone will be enough to sign in afterwards."
    };
    let text = ("Turn off two-factor authentication", body, "Turn off");
    code_dialog(text, window, cx, |code, window, cx| {
        let Some(code) = code else { return set_totp_busy(cx, false) };
        let task = account::run(cx, move |m| m.totp_disable(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    set_totp_busy(cx, false);
                    match r {
                        Ok(()) => toast(window, cx, "Two-factor authentication is off"),
                        Err(code) => report(&code, window, cx),
                    }
                })
                .ok();
            })
            .detach();
    });
}

/// The account password, for a fresh sign-in (`accountPasswordDialog`). `on_password` gets it,
/// or nothing on Cancel.
pub(crate) fn password_dialog(
    title: &'static str,
    body: &'static str,
    window: &mut Window,
    cx: &mut App,
    on_password: impl FnOnce(Option<Zeroizing<String>>, &mut Window, &mut App) + 'static,
) {
    let input = cx.new(|cx| {
        TextField::new(
            TextFieldOptions { placeholder: "Password".into(), masked: true, ..Default::default() },
            cx,
        )
    });
    let content = cx.new(|_| CodeContent { field: input.clone(), error: None });
    let check = (content.clone(), input.clone());
    let mut ok = Choice::new("Continue", ChoiceKind::Primary, true);
    ok.validate = Some(Rc::new(move |window, cx| {
        if !check.1.read(cx).text(cx).is_empty() {
            return true;
        }
        check.0.update(cx, |c, cx| {
            c.error = Some("Enter your Manifold account password.".into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts =
        DialogOptions::new(title, vec![Choice::new("Cancel", ChoiceKind::Normal, false), ok]);
    opts.body = Some(body.into());
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(input.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        let password = ok.then(|| Zeroizing::new(input.read(cx).text(cx).to_string()));
        on_password(password, window, cx);
    });
}

/// The second half of a two-step sign-in the manager holds a proof for (`finishTotpSignIn`): a
/// code until one lands, the proof runs out, or Cancel, which drops it. `done` gets whether the
/// new session landed.
pub(crate) fn finish_totp_sign_in(
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let text = (
        "Confirm with your authenticator",
        "Enter a code from your authenticator app, or one of your backup codes.",
        "Confirm",
    );
    code_dialog(text, window, cx, move |code, window, cx| {
        let Some(code) = code else {
            account::run(cx, |m| m.cancel_totp()).detach();
            return done(false, window, cx);
        };
        let task = account::run(cx, move |m| m.submit_totp(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await;
                cx.update(|window, cx| match r {
                    Some(Ok(_)) => done(true, window, cx),
                    Some(Err(e)) if e.retry => {
                        let line = match e.code {
                            Code::Network => "Could not reach the server. Try again",
                            Code::ServerError => error_text(&e.code).trim_end_matches('.'),
                            _ => "That code did not work. Try again",
                        };
                        toast_refused(window, cx, line);
                        finish_totp_sign_in(window, cx, done);
                    }
                    _ => {
                        toast_refused(window, cx, "That code did not work. Confirm again");
                        done(false, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    });
}

/// A browser sign-in under way: one line until its answer closes the card. Cancel, the close
/// button and Esc stop the wait.
struct BrowserWait {
    line: SharedString,
    cancel: Arc<AtomicBool>,
    focus: FocusHandle,
}

impl Render for BrowserWait {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let cancel = self.cancel.clone();
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(body_text(self.line.clone(), &t))
            .child(
                div().flex().justify_end().child(
                    Button::new("browser-wait-cancel", "Cancel")
                        .on_press(move |_, _, _| cancel.store(true, Ordering::SeqCst)),
                ),
            )
    }
}

/// The re-proof of a session that signed in through `provider` (#544): the browser again, which
/// the server accepts only as this same account, then its second factor if it has one. `done` gets
/// whether it is proven.
pub(crate) fn confirm_with_provider(
    provider: &str,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let Some(flow) = account::manager(cx).and_then(|(m, _)| m.oauth_flow(provider)) else {
        toast_refused(window, cx, "Could not start the sign-in");
        return done(false, window, cx);
    };
    let name = provider_name(flow.provider).unwrap_or("your account");
    let line = format!("Confirm with {name} in your browser.");
    let (card, cancel) = browser_card("Confirm it\u{2019}s you", line, window, cx);
    cx.open_url(&flow.url);
    let task = account::run(cx, move |m| m.oauth_reauthenticate(&flow, &cancel));
    window
        .spawn(cx, async move |cx| {
            let r = task.await;
            cx.update(|window, cx| {
                if let Some(card) = &card {
                    card.close(window, cx);
                }
                match r {
                    Some(Ok(LoginOk::SignedIn)) => done(true, window, cx),
                    Some(Ok(LoginOk::TotpRequired)) => finish_totp_sign_in(window, cx, done),
                    Some(Err(e)) if e.code == Code::Cancelled => done(false, window, cx),
                    // The server took the sign-in for another account than this one.
                    Some(Err(e)) if e.code == Code::InvalidCredentials => {
                        toast_refused(window, cx, "That is not the account you are signed in with");
                        done(false, window, cx);
                    }
                    Some(Err(e)) => {
                        toast_refused(
                            window,
                            cx,
                            provider_error_text(&e.code).trim_end_matches('.'),
                        );
                        done(false, window, cx);
                    }
                    _ => {
                        toast_refused(window, cx, "Server unreachable. Check your connection.");
                        done(false, window, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
}

/// The card a browser sign-in waits under: `line` and Cancel, which (as ✕ and Esc do) sets the
/// flag the wait watches. The answer closes it.
fn browser_card(
    title: &'static str,
    line: String,
    window: &mut Window,
    cx: &mut App,
) -> (Option<CardHandle>, Arc<AtomicBool>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let view = cx.new(|cx| BrowserWait {
        line: line.into(),
        cancel: cancel.clone(),
        focus: cx.focus_handle(),
    });
    let focus = view.read(cx).focus.clone();
    let stop = cancel.clone();
    let card = open_card(
        window,
        cx,
        CardOptions {
            title: title.into(),
            content: view.into(),
            focus,
            width: 340.0,
            close_button: true,
            can_dismiss: None,
        },
        move |_, _| stop.store(true, Ordering::SeqCst),
    );
    (card, cancel)
}

// Sign-in methods and devices (#634). Every change of a way in asks a fresh sign-in first; `done`
// runs once the flow is over, whatever came of it (the page reloads its lists then).

/// What the server said to a change, as a toast: `ok` when it went through.
fn told<T>(r: Result<T, Code>, ok: String, window: &mut Window, cx: &mut App) {
    match r {
        Ok(_) => toast(window, cx, ok),
        Err(Code::Cancelled) => {}
        Err(code) => toast_refused(window, cx, methods_error_text(&code)),
    }
}

/// Add…: a fresh sign-in, then the browser through `provider`, whose account is linked to this
/// one.
pub(crate) fn add_provider(
    provider: &'static str,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    confirm_its_you(window, cx, move |proven, window, cx| {
        if !proven {
            return done(cx);
        }
        let Some(flow) = account::manager(cx).and_then(|(m, _)| m.oauth_flow(provider)) else {
            toast_refused(window, cx, "Could not start the sign-in");
            return done(cx);
        };
        let name = provider_name(provider).unwrap_or(provider);
        let line = format!("Sign in with {name} in your browser.");
        let (card, cancel) = browser_card("Add a sign-in method", line, window, cx);
        cx.open_url(&flow.url);
        let task = account::run(cx, move |m| m.link_provider(&flow, &cancel));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    if let Some(card) = &card {
                        card.close(window, cx);
                    }
                    told(r, format!("{name} added"), window, cx);
                    done(cx);
                })
                .ok();
            })
            .detach();
    });
}

/// Remove…: asked, a fresh sign-in, then `provider` is unlinked.
pub(crate) fn remove_provider(
    provider: &'static str,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let name = provider_name(provider).unwrap_or(provider);
    let title = format!("Remove {name}?");
    let body = format!("You can no longer sign in with {name}.");
    manifold_ui::confirm(window, cx, title, body, "Remove", "Cancel", move |yes, window, cx| {
        if !yes {
            return done(cx);
        }
        confirm_its_you(window, cx, move |proven, window, cx| {
            if !proven {
                return done(cx);
            }
            let task = account::run(cx, move |m| m.remove_provider(provider));
            window
                .spawn(cx, async move |cx| {
                    let r = task.await.unwrap_or(Err(Code::Network));
                    cx.update(|window, cx| {
                        told(r, format!("{name} removed"), window, cx);
                        done(cx);
                    })
                    .ok();
                })
                .detach();
        });
    });
}

/// Set password… (an account made through a provider: a fresh sign-in there) or Change password…
/// (the current one), then the new one.
pub(crate) fn set_password(
    change: bool,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let then = move |proven: bool, window: &mut Window, cx: &mut App| {
        if !proven {
            return done(cx);
        }
        new_password_dialog(window, cx, move |password, window, cx| {
            let Some(password) = password else { return done(cx) };
            let task = account::run(cx, move |m| {
                if change { m.change_password(&password) } else { m.set_password(&password) }
            });
            window
                .spawn(cx, async move |cx| {
                    let r = task.await.unwrap_or(Err(Code::Network));
                    cx.update(|window, cx| {
                        let ok = if change { "Password changed" } else { "Password set" };
                        told(r, ok.into(), window, cx);
                        done(cx);
                    })
                    .ok();
                })
                .detach();
        });
    };
    if change {
        confirm_password("Enter your current password.", window, cx, then);
    } else {
        confirm_its_you(window, cx, then);
    }
}

/// The new password, masked, its length checked in place. `on_password` gets it, or nothing on
/// Cancel.
fn new_password_dialog(
    window: &mut Window,
    cx: &mut App,
    on_password: impl FnOnce(Option<Zeroizing<String>>, &mut Window, &mut App) + 'static,
) {
    let input = cx.new(|cx| {
        TextField::new(
            TextFieldOptions {
                placeholder: "New password".into(),
                masked: true,
                ..Default::default()
            },
            cx,
        )
    });
    let content = cx.new(|_| CodeContent { field: input.clone(), error: None });
    let check = (content.clone(), input.clone());
    let mut save = Choice::new("Save", ChoiceKind::Primary, true);
    save.validate = Some(Rc::new(move |window, cx| {
        let Some(problem) = password_problem(&check.1.read(cx).text(cx)) else { return true };
        check.0.update(cx, |c, cx| {
            c.error = Some(problem.into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts = DialogOptions::new(
        "New password",
        vec![Choice::new("Cancel", ChoiceKind::Normal, false), save],
    );
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(input.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        let password = ok.then(|| Zeroizing::new(input.read(cx).text(cx).to_string()));
        on_password(password, window, cx);
    });
}

/// Sign out: device `id` signs out at its next refresh.
pub(crate) fn sign_out_device(
    id: i64,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let task = account::run(cx, move |m| m.sign_out_device(id));
    window
        .spawn(cx, async move |cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            cx.update(|window, cx| {
                told(r, "Signed out".into(), window, cx);
                done(cx);
            })
            .ok();
        })
        .detach();
}

/// Sign out everywhere else: asked, then every other device signs out at its next refresh.
pub(crate) fn sign_out_other_devices(
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) {
    let body = "Your other devices are signed out within minutes. This one stays signed in.";
    let title = "Sign out everywhere else?";
    manifold_ui::confirm(window, cx, title, body, "Sign out", "Cancel", move |yes, window, cx| {
        if !yes {
            return done(cx);
        }
        let task = account::run(cx, |m| m.sign_out_other_devices());
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    told(r, "Other devices signed out".into(), window, cx);
                    done(cx);
                })
                .ok();
            })
            .detach();
    });
}

/// The admin step-up: password, then the two-factor code, in place, so the session that lands
/// carries the server's two-factor stamp. `done` gets whether it did.
pub fn confirm_admin(
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let body = "Admin actions need a fresh sign-in. Enter your Manifold account password, then \
                your two-factor code.";
    confirm_password(body, window, cx, done);
}

/// A fresh sign-in for a step that wants one: the browser through the provider the session signed
/// in with (#544) when the account has no password (#652), else the password; either way the
/// two-factor code after it when it is on.
fn confirm_its_you(
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    match account::state(cx).reproof_provider().map(String::from) {
        Some(provider) => confirm_with_provider(&provider, window, cx, done),
        None => confirm_password("Enter your Manifold account password.", window, cx, done),
    }
}

/// The password, then the two-factor code when it is on, so the session that lands is a fresh
/// sign-in. `done` gets whether it did.
fn confirm_password(
    body: &'static str,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    password_dialog("Confirm it\u{2019}s you", body, window, cx, move |password, window, cx| {
        let Some(password) = password else { return done(false, window, cx) };
        let task = account::run(cx, move |m| m.confirm_identity(&password));
        window
            .spawn(cx, async move |cx| {
                let r = task.await;
                cx.update(|window, cx| match r {
                    Some(manifold_account::Reproof::Ok) => done(true, window, cx),
                    Some(manifold_account::Reproof::TotpRequired) => {
                        finish_totp_sign_in(window, cx, done)
                    }
                    Some(manifold_account::Reproof::BadCredentials) => {
                        toast_refused(window, cx, "That account password is not correct");
                        done(false, window, cx);
                    }
                    Some(manifold_account::Reproof::ServerError) => {
                        toast_refused(window, cx, error_text(&Code::ServerError));
                        done(false, window, cx);
                    }
                    _ => {
                        toast_refused(window, cx, "Server unreachable. Check your connection.");
                        done(false, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    });
}

/// The leaderboard switch: shown = not hidden. A refusal changes nothing, and the state the
/// server holds stays on screen.
pub fn set_leaderboard(shown: bool, window: &mut Window, cx: &mut App) {
    let task = account::run(cx, move |m| m.set_profile(None, Some(!shown)));
    window
        .spawn(cx, async move |cx| {
            if let Some(Err(code)) = task.await {
                cx.update(|window, cx| toast_refused(window, cx, totp_error_text(&code))).ok();
            }
        })
        .detach();
}

/// Delete account… (#633): the address typed to confirm, a fresh sign-in, then the server deletes
/// it. Gone, this device is signed out and its sealed copy of the synced settings deleted; the
/// settings themselves stay.
pub fn delete_account(window: &mut Window, cx: &mut App) {
    let Some(email) = account::state(cx).email else { return };
    let input = field("Your email address", cx);
    let content = cx.new(|_| CodeContent { field: input.clone(), error: None });
    let check = (content.clone(), input.clone(), email);
    // Not Danger: Enter after the address takes it, and it deletes nothing yet. The sign-in it
    // leads to is the step that does.
    let mut delete = Choice::new("Delete account", ChoiceKind::Primary, true);
    delete.validate = Some(Rc::new(move |window, cx| {
        if same_address(&check.1.read(cx).text(cx), &check.2) {
            return true;
        }
        check.0.update(cx, |c, cx| {
            c.error = Some("Type the address of this account.".into());
            cx.notify();
        });
        window.focus(&check.1.focus_handle(cx), cx);
        false
    }));
    let mut opts = DialogOptions::new(
        "Delete your account?",
        vec![Choice::new("Cancel", ChoiceKind::Normal, false), delete],
    );
    opts.body = Some(
        "Deletes your account, synced settings, two-factor, linked sign-ins and leaderboard \
         entry. Type your address to confirm."
            .into(),
    );
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.focus_view = Some(input.focus_handle(cx));
    opts.close_button = true;
    open_dialog(window, cx, opts, move |ok, window, cx| {
        if !ok {
            return;
        }
        let typed = input.read(cx).text(cx).trim().to_owned();
        confirm_its_you(window, cx, move |proven, window, cx| {
            if proven {
                run_delete(typed, window, cx);
            }
        });
    });
}

fn run_delete(typed: String, window: &mut Window, cx: &mut App) {
    let email = typed.clone();
    account::mark_delete(cx);
    let task = account::run(cx, move |m| m.delete_account(&typed));
    window
        .spawn(cx, async move |cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            cx.update(|window, cx| match r {
                Ok(()) => {
                    crate::sync::forget(cx, &email);
                    toast(window, cx, "Account deleted");
                }
                Err(code) => {
                    account::take_logout_by_hand(cx);
                    toast_refused(window, cx, delete_error_text(&code))
                }
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::{resp, session_with, settle, setup};
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_ui::OverlayHost;

    /// A config in memory, as a start has one: where `settings.premiumWelcomed` is kept.
    fn with_config(cx: &mut VisualTestContext) {
        use manifold_config::{repair::Platform, store::ConfigFile};
        let file = ConfigFile::detached(Platform::current());
        cx.update(|_, cx| cx.set_global(crate::config::AppConfig(file)));
    }

    /// The fake server's sign-in answer for an account with this `premium`.
    fn session_with_premium(premium: Value) -> manifold_account::transport::Response {
        let mut r = session_with(json!({ "username": "ann" }));
        r.json["premium"] = premium;
        r
    }

    fn sign_in(cx: &mut VisualTestContext) {
        cx.update(|_, cx| account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)))
            .detach();
        settle(cx, |cx| account::state(cx).status == AuthStatus::LoggedIn);
    }

    fn dialogs(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| {
            OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
        })
    }

    fn form(cx: &mut VisualTestContext) -> Entity<UsernameForm> {
        cx.update(|_, cx| cx.global::<UsernameOpen>().0.upgrade()).expect("the prompt is up")
    }

    fn type_name(cx: &mut VisualTestContext, name: &str) {
        let form = form(cx);
        cx.update(|_, cx| {
            let field = form.read(cx).field.clone();
            field.update(cx, |f, cx| f.set_text(name, cx));
        });
        form.update_in(cx, |f, window, cx| f.save(window, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_sign_out_the_server_did_not_hear_says_so(cx: &mut TestAppContext) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let heard = Arc::new(AtomicBool::new(true));
        let h = heard.clone();
        let (_, _dir, cx) = setup(cx, move |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            "/v1/logout" if h.load(Ordering::SeqCst) => resp(200, json!({})),
            // No answer: offline.
            "/v1/logout" => resp(0, json!({})),
            _ => resp(404, json!({})),
        });
        let toast = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                OverlayHost::for_window(window, cx).is_some_and(|h| h.read(cx).toast_showing())
            })
        };
        sign_in(cx);
        cx.update(account::logout);
        cx.run_until_parked();
        assert!(!toast(cx), "the server ended the session");
        sign_in(cx);
        heard.store(false, Ordering::SeqCst);
        cx.update(account::logout);
        cx.run_until_parked();
        assert!(toast(cx));
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedOut);
    }

    #[gpui::test]
    fn a_password_change_asks_the_current_one_then_the_new_one(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            "/v1/password/change" => resp(200, json!({ "ok": true })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(|window, cx| set_password(true, window, cx, |_| {}));
        assert_eq!(dialogs(cx), 1, "the current password");
        cx.simulate_input("the-current-one");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let proof = fake.calls().into_iter().filter(|c| c.path == "/v1/login").nth(1);
        assert_eq!(proof.expect("a fresh sign-in").json()["password"], "the-current-one");
        assert_eq!(dialogs(cx), 1, "the new one");
        cx.simulate_input("short");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 1, "too short is refused in place");
        cx.simulate_input("-but-long-now");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        let change = fake.calls().into_iter().find(|c| c.path == "/v1/password/change");
        assert_eq!(change.expect("changed").json()["password"], "short-but-long-now");
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedIn);
    }

    #[gpui::test]
    fn an_account_without_a_name_must_choose_one(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/login" => session_with(json!({ "username": null })),
            "/v1/profile" if body["username"] == "taken" => {
                resp(409, json!({ "error": "username-taken" }))
            }
            "/v1/profile" => resp(200, json!({})),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 1);
        // Neither Esc nor a second call gets rid of it, or stacks another.
        cx.simulate_keystrokes("escape");
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 1);
        type_name(cx, "x");
        let f = form(cx);
        assert!(cx.update(|_, cx| f.read(cx).error.is_some()));
        type_name(cx, "taken");
        let error = cx.update(|_, cx| f.read(cx).error.clone()).unwrap();
        assert_eq!(error.as_ref(), "This username is already taken.");
        type_name(cx, "ann_1");
        assert_eq!(dialogs(cx), 0);
        assert_eq!(cx.update(|_, cx| account::state(cx).username), Some(Some("ann_1".into())));
        assert_eq!(fake.calls().last().unwrap().json()["username"], "ann_1");
        // Named now: no prompt.
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 0);
    }

    #[gpui::test]
    fn an_unconfirmed_address_is_asked_for_before_sync_and_can_be_sent_again(
        cx: &mut TestAppContext,
    ) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann", "emailConfirmed": false })),
            "/v1/email/resend" => resp(200, json!({ "ok": true })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        let unconfirmed =
            cx.update(|_, cx| manifold_account::copy::address_unconfirmed(&account::state(cx)));
        assert!(unconfirmed, "the account settings show Confirm your address");
        cx.update(crate::sync_dialogs::setup);
        assert_eq!(dialogs(cx), 1, "asked to confirm first, no passphrase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert!(fake.calls().iter().any(|c| c.path == "/v1/email/resend"), "Send again");
        assert!(fake.calls().iter().all(|c| !c.path.starts_with("/v1/sync")));
    }

    #[gpui::test]
    fn a_sign_out_elsewhere_drops_the_start_prompt_but_not_a_change(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": null })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(ensure_username);
        cx.update(drop_username_prompt);
        assert_eq!(dialogs(cx), 0);
        cx.update(|window, cx| username(true, "ann", window, cx));
        cx.update(drop_username_prompt);
        assert_eq!(dialogs(cx), 1);
    }

    #[gpui::test]
    fn the_alpha_is_asked_no_code_and_an_account_after_it_redeems_one(cx: &mut TestAppContext) {
        let alpha = Arc::new(AtomicBool::new(true));
        let a = alpha.clone();
        let (fake, _dir, cx) = setup(cx, move |path, _| match path {
            "/v1/login" => {
                let mut r = session_with(json!({ "username": "ann" }));
                r.json["premium"] = if a.load(Ordering::SeqCst) {
                    json!({ "active": true, "until": null, "source": "alpha" })
                } else {
                    json!({ "active": false, "until": null, "source": null })
                };
                r
            }
            "/v1/premium/redeem" => resp(
                200,
                json!({ "premium": { "active": true, "until": 86_400_000, "source": "code" } }),
            ),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(redeem_code);
        assert_eq!(dialogs(cx), 0, "the alpha has Premium: no code asked");
        alpha.store(false, Ordering::SeqCst);
        sign_in(cx);
        cx.update(redeem_code);
        assert_eq!(dialogs(cx), 1);
        cx.simulate_input("mani-abcde-fghjk-mnpqr");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let redeems: Vec<_> =
            fake.calls().into_iter().filter(|c| c.path == "/v1/premium/redeem").collect();
        assert_eq!(redeems.len(), 1, "only the account after the alpha sent a code");
        assert_eq!(redeems[0].json()["code"], "MANI-ABCDE-FGHJK-MNPQR");
        let until = cx.update(|_, cx| account::state(cx).premium.and_then(|p| p.until));
        assert_eq!(until, Some(86_400_000), "the account settings show Premium with its end");
    }

    /// #695: an account with Premium is told once on this device. The card is recorded in the
    /// config by the account's id as it goes up, so closing it (or a restart) never brings it
    /// back; while a code is being redeemed it stays down.
    #[gpui::test]
    fn the_premium_card_shows_once_per_account_on_this_device(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": true, "until": null, "source": "alpha" }))
            }
            _ => resp(404, json!({})),
        });
        with_config(cx);
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 0, "signed out: nobody to tell");
        sign_in(cx);
        cx.update(|_, cx| cx.set_global(Redeeming(true)));
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 0, "a code on its way: its toast will say it");
        cx.update(|_, cx| cx.set_global(Redeeming(false)));
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 1, "You're Premium now");
        let kept = cx.update(|_, cx| crate::config::setting_value(cx, WELCOMED).cloned());
        assert_eq!(kept, Some(json!([1])), "kept on this device, by the account's id");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 0, "Got it closes it");
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 0, "closed once: not again for this account");
    }

    /// #695: no Premium, no card, and nothing kept: the day it gets Premium it is told.
    #[gpui::test]
    fn an_account_without_premium_gets_no_premium_card(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": false, "until": null, "source": null }))
            }
            _ => resp(404, json!({})),
        });
        with_config(cx);
        sign_in(cx);
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 0);
        assert_eq!(cx.update(|_, cx| welcomed(cx)), Vec::<i64>::new());
    }

    /// #695: a code redeemed in the app is its own news (the toast): the account counts as told.
    #[gpui::test]
    fn a_redeemed_code_brings_no_premium_card(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": false, "until": null, "source": null }))
            }
            "/v1/premium/redeem" => resp(
                200,
                json!({ "premium": { "active": true, "until": 86_400_000, "source": "code" } }),
            ),
            _ => resp(404, json!({})),
        });
        with_config(cx);
        sign_in(cx);
        cx.update(redeem_code);
        cx.simulate_input("mani-abcde-fghjk-mnpqr");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let active = cx.update(|_, cx| account::state(cx).premium.is_some_and(|p| p.active));
        assert!(active, "the code gave Premium");
        assert_eq!(dialogs(cx), 0);
        cx.update(welcome_premium);
        assert_eq!(dialogs(cx), 0, "the toast said it already");
        assert_eq!(cx.update(|_, cx| welcomed(cx)), vec![1_i64]);
    }

    /// #695: while a code is on its way, "Redeem code…" starts no second one, whose answer could
    /// let the card up before the first one's toast.
    #[gpui::test]
    fn no_second_code_while_one_is_on_its_way(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": false, "until": null, "source": null }))
            }
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(|_, cx| cx.set_global(Redeeming(true)));
        cx.update(redeem_code);
        assert_eq!(dialogs(cx), 0, "a code on its way: no second one");
        cx.update(|_, cx| cx.set_global(Redeeming(false)));
        cx.update(redeem_code);
        assert_eq!(dialogs(cx), 1, "the first one answered: a code can go");
    }

    #[gpui::test]
    fn sync_without_premium_says_so_and_offers_a_code(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                let mut r = session_with(json!({ "username": "ann" }));
                r.json["premium"] = json!({ "active": false, "until": null, "source": null });
                r
            }
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(crate::sync_dialogs::setup);
        assert_eq!(dialogs(cx), 1, "needs Premium, and no passphrase is asked");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1, "Redeem code asks the code");
        assert!(fake.calls().iter().all(|c| !c.path.starts_with("/v1/sync")));
    }

    #[gpui::test]
    fn a_sign_out_under_the_prompt_takes_it_away(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": null })),
            _ => resp(401, json!({ "error": "unauthorized" })),
        });
        sign_in(cx);
        cx.update(ensure_username);
        type_name(cx, "ann_1");
        assert_eq!(dialogs(cx), 0);
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedOut);
    }

    #[gpui::test]
    fn enrolling_shows_the_backup_codes_once_and_only_done_closes_them(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, body| match path {
            "/v1/login" => session_with(json!({ "username": "ann", "totpEnabled": false })),
            "/v1/totp/setup" => resp(
                200,
                json!({ "secret": "JBSWY3DPEHPK3PXP", "uri": "otpauth://totp/M:ann?secret=JBSWY3DPEHPK3PXP" }),
            ),
            "/v1/totp/enable" if body["code"] == "123456" => {
                resp(200, json!({ "backupCodes": ["ABCDEFGHJK", "MNPQRSTVWX"] }))
            }
            _ => resp(400, json!({ "error": "invalid-code" })),
        });
        sign_in(cx);
        cx.update(enable_totp);
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1);
        // A second Set up while one runs starts nothing.
        cx.update(enable_totp);
        assert_eq!(fake.calls().iter().filter(|c| c.path == "/v1/totp/setup").count(), 1);
        // The code field has the focus: a wrong shape is refused in place.
        cx.simulate_input("12");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 1);
        // A wrong code the server refuses brings the same secret back, not a new one.
        cx.simulate_input("3333");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1);
        assert_eq!(fake.calls().iter().filter(|c| c.path == "/v1/totp/setup").count(), 1);
        cx.simulate_input("123456");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        // The codes now, and nothing but Done takes them away.
        assert_eq!(dialogs(cx), 1);
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 1);
        assert_eq!(cx.update(|_, cx| account::state(cx).totp_enabled), Some(true));
        assert!(cx.update(|_, cx| !cx.global::<Account>().totp_busy));
    }

    fn setups(fake: &crate::account::testing::Fake) -> usize {
        fake.calls().iter().filter(|c| c.path == "/v1/totp/setup").count()
    }

    /// #651: a session alone cannot turn two-factor on: the password comes first, then the setup
    /// goes on with the session it brought.
    #[gpui::test]
    fn turning_two_factor_on_asks_for_the_password_first(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let proven = Arc::new(AtomicBool::new(false));
        let p = proven.clone();
        let (fake, _dir, cx) = setup(cx, move |path, body| match path {
            "/v1/login" => {
                if body["password"] == "the-password" {
                    p.store(true, Ordering::SeqCst);
                }
                session_with(json!({ "username": "ann", "totpEnabled": false }))
            }
            "/v1/totp/setup" if !p.load(Ordering::SeqCst) => {
                resp(403, json!({ "error": "reauth-required" }))
            }
            "/v1/totp/setup" => resp(200, json!({ "secret": "ABC", "uri": "otpauth://x" })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(enable_totp);
        cx.run_until_parked();
        // The password dialog, and no secret yet.
        assert_eq!((dialogs(cx), setups(&fake)), (1, 1));
        cx.simulate_input("the-password");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(proven.load(Ordering::SeqCst));
        // The QR code now, from the second try.
        assert_eq!((dialogs(cx), setups(&fake)), (1, 2));
        assert!(cx.update(|_, cx| cx.global::<Account>().totp_busy));
    }

    /// #651: an account made through a provider has no password, and two-factor says it needs
    /// one instead of asking for it.
    #[gpui::test]
    fn two_factor_on_an_account_without_a_password_says_it_needs_one(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann", "hasPassword": false })),
            _ => resp(403, json!({ "error": "password-required" })),
        });
        sign_in(cx);
        cx.update(enable_totp);
        cx.run_until_parked();
        assert_eq!((dialogs(cx), setups(&fake)), (0, 1));
        let said = cx.update(|window, cx| {
            OverlayHost::for_window(window, cx).and_then(|h| h.read(cx).last_toast())
        });
        assert_eq!(said.as_deref(), Some("Two-factor needs a password on this account."));
        assert!(cx.update(|_, cx| !cx.global::<Account>().totp_busy));
    }

    #[gpui::test]
    fn an_old_server_latches_unsupported(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        cx.update(enable_totp);
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert!(cx.update(|_, cx| cx.global::<Account>().totp_unsupported));
        assert!(cx.update(|_, cx| !cx.global::<Account>().totp_busy));
    }

    fn deletes(fake: &crate::account::testing::Fake) -> usize {
        fake.calls().iter().filter(|c| c.path == "/v1/account/delete").count()
    }

    /// The address, then the password: the address in the body.
    fn delete_with(cx: &mut VisualTestContext, address: &str) {
        cx.update(delete_account);
        assert_eq!(dialogs(cx), 1);
        cx.simulate_input(address);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_deleted_account_signs_out_and_this_devices_settings_stay(cx: &mut TestAppContext) {
        let (fake, dir, cx) = setup(cx, |path, body| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            "/v1/account/delete" if body["email"] == "ann@b.de" => resp(200, json!({ "ok": true })),
            _ => resp(404, json!({})),
        });
        // This device's settings, and its sealed copy of the synced ones.
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let config = data.join("manifold.config.json");
        std::fs::write(&config, r#"{"settings":{"theme":"nord"}}"#).unwrap();
        cx.update(|_, cx| {
            cx.set_global(crate::config::AppConfig(crate::config::load_isolated(&data)))
        });
        let settings = std::fs::read(&config).unwrap();
        let vault = manifold_sync::store::store_path(&data, "ann@b.de");
        std::fs::create_dir_all(vault.parent().unwrap()).unwrap();
        std::fs::write(&vault, "sealed").unwrap();
        sign_in(cx);
        delete_with(cx, "ann@b.de");
        // The password now.
        assert_eq!(dialogs(cx), 1);
        cx.simulate_input("a-long-password");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert_eq!(deletes(&fake), 1);
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedOut);
        assert!(!vault.exists(), "the sealed copy of the account's vault goes");
        assert_eq!(std::fs::read(&config).unwrap(), settings, "the settings stay");
        // #1087: the sign-out is the deletion's, which a window leaves to "Account deleted".
        let mark = cx.update(|_, cx| *cx.default_global::<account::ByHand>());
        assert_eq!(mark, account::ByHand::Delete);
    }

    #[gpui::test]
    fn a_two_factor_account_is_asked_its_code_before_the_deletion(cx: &mut TestAppContext) {
        use std::sync::atomic::AtomicUsize;
        let logins = Arc::new(AtomicUsize::new(0));
        let l = logins.clone();
        let (fake, _dir, cx) = setup(cx, move |path, _| match path {
            // The sign-in; then the re-proof, whose password is right and wants the code.
            "/v1/login" if l.fetch_add(1, Ordering::SeqCst) == 0 => {
                session_with(json!({ "username": "ann", "totpEnabled": true }))
            }
            "/v1/login" => resp(200, json!({ "totpRequired": true, "pending": "p" })),
            "/v1/login/totp" => session_with(json!({ "username": "ann", "totpEnabled": true })),
            "/v1/account/delete" => resp(200, json!({ "ok": true })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        delete_with(cx, "ann@b.de");
        cx.simulate_input("a-long-password");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1, "the code");
        assert_eq!(deletes(&fake), 0);
        cx.simulate_input("123456");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(deletes(&fake), 1);
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedOut);
    }

    #[gpui::test]
    fn another_address_deletes_nothing(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            _ => resp(200, json!({ "ok": true })),
        });
        sign_in(cx);
        delete_with(cx, "bob@b.de");
        assert_eq!(dialogs(cx), 1, "refused in place");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 0);
        assert_eq!(fake.calls().iter().filter(|c| c.path == "/v1/login").count(), 1);
        assert_eq!(deletes(&fake), 0);
        assert_eq!(cx.update(|_, cx| account::state(cx).status), AuthStatus::LoggedIn);
    }

    #[gpui::test]
    fn an_account_made_through_a_provider_is_not_asked_a_password(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            _ => resp(200, json!({ "ok": true })),
        });
        sign_in(cx);
        // A provider this build cannot start a browser sign-in for: what the browser path does
        // then (a toast, nothing else) shows that path was taken, without a browser.
        cx.update(|_, cx| {
            cx.update_global::<Account, _>(|a, _| a.state.provider = Some("nope".into()))
        });
        delete_with(cx, "ann@b.de");
        assert_eq!(dialogs(cx), 0, "no password dialog");
        assert_eq!(fake.calls().iter().filter(|c| c.path == "/v1/login").count(), 1);
        assert_eq!(deletes(&fake), 0);
    }

    #[test]
    fn a_totp_uri_makes_a_square_qr_code() {
        let uri = "otpauth://totp/Manifold:ann%40b.de?secret=JBSWY3DPEHPK3PXP&issuer=Manifold";
        let rows = qr_modules(uri).expect("fits a QR code");
        assert!(rows.len() >= 21 && rows.iter().all(|r| r.len() == rows.len()));
        // The finder pattern's corner is dark.
        assert!(rows[0][0]);
    }
}
