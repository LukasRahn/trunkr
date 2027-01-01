//! The account's dialogs beyond the sign-in card: the username (the start prompt that cannot be
//! skipped, and Settings' Change…), two-factor enrollment with its QR code, the one-time backup
//! codes, and the code that turns two-factor off. The wording and the checks are
//! `trunkr_account::copy`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use qrcode::{Color, EcLevel, QrCode};
use serde_json::{Value, json};
use trunkr_account::contract::{
    Code, format_backup_code, is_valid_invite_code_format, is_valid_totp_code,
    normalize_invite_code,
};
use trunkr_account::copy::{
    SYNC_NEEDS_PREMIUM, address_unconfirmed, premium_had_text, premium_welcome,
    premium_welcome_due, redeem_error_text,
};
use trunkr_account::copy::{
    UsernameSave, any_code, delete_error_text, error_text, methods_error_text, password_problem,
    provider_error_text, resend_text, same_address, totp_error_text, username_body,
    username_problem, username_save,
};
use trunkr_account::oauth::provider_name;
use trunkr_account::{AuthStatus, LoginOk, Reproof};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::dialog::ChoiceKind;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Choice, DialogOptions, OneField,
    Size, TextField, TextFieldEvent, TextFieldOptions, chrome, flash, flash_result, hsla,
    one_field, open_card, open_dialog, open_work,
};
use zeroize::Zeroizing;

use crate::account::{self, Account};
use crate::secret_clipboard;
use crate::workspace::{Message, say};

const UNREACHABLE: &str = "Server unreachable. Check your connection.";

pub(crate) fn field(placeholder: &str, cx: &mut App) -> Entity<TextField> {
    cx.new(|cx| {
        TextField::new(
            TextFieldOptions { placeholder: placeholder.to_owned().into(), ..Default::default() },
            cx,
        )
    })
}

/// What a dialog's button reads while the server looks at what was typed.
pub(crate) const CHECKING: &str = "Checking\u{2026}";

/// What a flow could not do, once none of its dialogs is open: the Account page says it.
fn failed(why: impl Into<SharedString>, window: &Window, cx: &mut App) {
    crate::workspace::page_failed("Account", why, window, cx);
}

/// What follows a dialog, once: after its work, or after the user gave up, whichever ends it.
pub(crate) struct Once<F>(Rc<Cell<Option<F>>>);

impl<F> Clone for Once<F> {
    fn clone(&self) -> Self {
        Once(self.0.clone())
    }
}

impl<F> Once<F> {
    pub fn new(f: F) -> Self {
        Once(Rc::new(Cell::new(Some(f))))
    }

    pub fn take(&self) -> Option<F> {
        self.0.take()
    }
}

/// A dialog that asks for one thing to type in.
pub(crate) struct Ask {
    pub title: &'static str,
    pub body: Option<&'static str>,
    /// The button that takes what was typed.
    pub ok: &'static str,
    pub input: Entity<TextField>,
    /// What shows instead of the field alone.
    pub content: Option<AnyView>,
}

impl Ask {
    /// Opens it. `read` makes something of the text or says what is wrong with it, without asking
    /// anybody. `work` gets that and the dialog, which stays open until it closes it.
    pub fn open<T: 'static>(
        self,
        window: &mut Window,
        cx: &mut App,
        read: impl Fn(&str) -> Result<T, SharedString> + 'static,
        work: impl Fn(T, CardHandle, &mut Window, &mut App) + 'static,
        on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        let Ask { title, body, ok, input, content } = self;
        let mut opts = DialogOptions::new(
            title,
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, ()),
                Choice::new(ok, ChoiceKind::Primary, ()),
            ],
        );
        opts.body = body.map(Into::into);
        opts.content = Some(content.unwrap_or_else(|| cx.new(|_| OneField(input.clone())).into()));
        opts.focus = 1;
        opts.field = Some(input.clone());
        opts.close_button = true;
        let take = move |(), card: CardHandle, window: &mut Window, cx: &mut App| {
            let typed = Zeroizing::new(input.read(cx).text(cx).to_string());
            match read(&typed) {
                Ok(taken) => {
                    // Should it be refused, the next try replaces it.
                    input.update(cx, |f, cx| f.select_all(cx));
                    work(taken, card, window, cx);
                }
                Err(why) => card.fail(why, window, cx),
            }
        };
        open_work(window, cx, opts, take, on_dismiss);
    }
}

/// A field for a secret.
pub(crate) fn masked(placeholder: &str, cx: &mut App) -> Entity<TextField> {
    let placeholder = placeholder.to_owned().into();
    cx.new(|cx| {
        TextField::new(TextFieldOptions { placeholder, masked: true, ..Default::default() }, cx)
    })
}

pub(crate) fn body_text(text: impl Into<SharedString>, t: &ChromeTheme) -> gpui::Div {
    div()
        .mb(px(16.0))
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

/// The start prompt was put off: it comes again with the next start or sign-in.
struct UsernameLater;

impl gpui::Global for UsernameLater {}

/// The name is put off for now: the sign-up's own field was left empty.
pub(crate) fn put_off_username(cx: &mut App) {
    cx.set_global(UsernameLater);
}

/// `ui.unnamedAccounts`: the accounts made on this device with that field left empty, by their id. No
/// start asks them for a name: Settings has it.
const UNNAMED: &str = "unnamedAccounts";

fn unnamed(cx: &App) -> Vec<Value> {
    let ui = cx.try_global::<crate::config::AppConfig>().and_then(|c| c.0.config.get("ui"));
    ui.and_then(|ui| ui.get(UNNAMED)?.as_array().cloned()).unwrap_or_default()
}

/// The account signed in was made without a name on purpose.
pub(crate) fn leave_unnamed(cx: &mut App) {
    let (Some(id), mut ids) = (account::state(cx).id, unnamed(cx)) else { return };
    ids.push(id.into());
    crate::config::update(cx, |config| {
        let mut next = config.clone();
        let ui = next.entry("ui").or_insert_with(|| json!({}));
        if let Some(ui) = ui.as_object_mut() {
            ui.insert(UNNAMED.into(), json!(ids));
        }
        next
    });
}

/// Asks for the leaderboard name. `change`: Settings' Change…; else the start prompt of an account
/// without one, which a sign-out takes away and Later puts off.
pub fn username(change: bool, initial: &str, window: &mut Window, cx: &mut App) {
    if username_open(cx) {
        return;
    }
    let form = cx.new(|cx| UsernameForm::new(change, initial, window, cx));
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
            width: 440.0,
            form: true,
            close_button: true,
            can_dismiss: Some(Rc::new(move |cx| idle.upgrade().is_none_or(|f| !f.read(cx).busy))),
        },
        move |_, cx| {
            if !change {
                cx.set_global(UsernameLater);
            }
        },
    );
    form.update(cx, |f, _| f.handle = handle);
    cx.set_global(UsernameOpen(form.downgrade()));
}

pub struct UsernameForm {
    field: Entity<TextField>,
    busy: bool,
    change: bool,
    handle: Option<CardHandle>,
    _subscription: Subscription,
}

impl UsernameForm {
    fn new(change: bool, initial: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        UsernameForm { field, busy: false, change, handle: None, _subscription: subscription }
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
            return self.field.update(cx, |field, cx| field.refuse(problem, window, cx));
        }
        self.field.update(cx, |field, cx| field.accept(cx));
        self.busy = true;
        cx.notify();
        let task = account::run(cx, move |m| m.set_profile(Some(&name), None));
        cx.spawn_in(window, async move |this, cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match username_save(&r) {
                    UsernameSave::Saved | UsernameSave::Abandon => this.close(window, cx),
                    UsernameSave::Retry(message) => this.field.update(cx, |f, cx| {
                        f.select_all(cx);
                        f.refuse(message, window, cx);
                    }),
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
        let cancel = Button::new("username-cancel", if self.change { "Cancel" } else { "Later" })
            .size(Size::Regular)
            .disabled(self.busy)
            .on_press(cx.listener(|this, _, window, cx| {
                if !this.busy {
                    if !this.change {
                        cx.set_global(UsernameLater);
                    }
                    this.close(window, cx);
                }
            }));
        let save = Button::new("username-save", if self.busy { "Saving\u{2026}" } else { "Save" })
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(self.busy)
            .on_press(cx.listener(|this, _, window, cx| this.save(window, cx)));
        div()
            .flex()
            .flex_col()
            .child(body_text(username_body(), &t))
            .child(one_field(&self.field))
            .child(div().flex().justify_end().gap(px(tokens::SPACE_SM)).child(cancel).child(save))
    }
}

/// The start prompt, due for an account signed in without a username (`ensureUsernamePrompt`), but
/// for one that was made without one on purpose.
/// `None` (unknown: offline, an older server) never prompts.
pub fn ensure_username(window: &mut Window, cx: &mut App) {
    let state = account::state(cx);
    let due = state.status != AuthStatus::LoggedOut
        && state.username == Some(None)
        && !state.id.is_some_and(|id| unnamed(cx).contains(&id.into()));
    if due && !cx.has_global::<UsernameLater>() {
        username(false, "", window, cx);
    }
}

// The address (#635).

/// Send again: a new link to confirm the address.
pub fn resend_confirmation(window: &mut Window, cx: &mut App) {
    let task = account::run(cx, |m| m.resend_confirmation());
    window
        .spawn(cx, async move |cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            let said = if r.is_ok() { Ok(resend_text(&r)) } else { Err(resend_text(&r)) };
            cx.update(|window, cx| flash_result(window, cx, said)).ok();
        })
        .detach();
}

/// Settings Sync on an address nobody confirmed yet: asked to confirm it first.
pub fn confirm_address_first(window: &mut Window, cx: &mut App) {
    let mut opts = DialogOptions::new(
        "Confirm your address first",
        vec![
            Choice::new("Close", ChoiceKind::Normal, ()),
            Choice::new("Send again", ChoiceKind::Primary, ()),
        ],
    );
    opts.body = Some(
        "Settings Sync keeps your settings on the server, so it needs a confirmed address. Click \
         the link in the mail we sent you."
            .into(),
    );
    opts.focus = 1;
    let send = |(), card: CardHandle, window: &mut Window, cx: &mut App| {
        card.working("Sending\u{2026}", cx);
        let task = account::run(cx, |m| m.resend_confirmation());
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| match r {
                    Ok(_) => {
                        card.close(window, cx);
                        flash(window, cx, resend_text(&r));
                    }
                    Err(_) => card.fail(resend_text(&r), window, cx),
                })
                .ok();
            })
            .detach();
    };
    open_work(window, cx, opts, send, |_, _| {});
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
}

impl Render for SetupContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // Dark modules on white with a quiet zone around them: scanners need the light.
        let qr =
            self.qr.as_ref().map(|rows| {
                let cell = (164.0 / rows.len() as f32).floor().max(2.0);
                div().flex().justify_center().mb(px(12.0)).child(
                    div()
                        .p(px(8.0))
                        .bg(gpui::white())
                        .rounded(trunkr_ui::rpx(6.0))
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
            .mb(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(self.secret.clone()),
            )
            .child(Button::new("totp-copy-key", "Copy").size(Size::Compact).on_press(
                move |_, window, cx| {
                    secret_clipboard::copy(&secret, window, cx);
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
    }
}

/// A code from the app or a backup code, as the server takes either (`totpCodeDialog`).
fn code_dialog(
    (title, body, ok): (&'static str, &'static str, &'static str),
    window: &mut Window,
    cx: &mut App,
    work: impl Fn(String, CardHandle, &mut Window, &mut App) + 'static,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let input = field("6-digit code or backup code", cx);
    let read = |typed: &str| {
        any_code(typed).ok_or_else(|| "Enter the 6-digit code, or one of your backup codes.".into())
    };
    Ask { title, body: Some(body), ok, input, content: None }
        .open(window, cx, read, work, on_dismiss);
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
        self.copied = secret_clipboard::copy(&self.text, window, cx);
        cx.notify();
    }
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
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                    .font_family(trunkr_ui::mono_font())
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
                        .child(secret_clipboard::COPIED),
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
            width: 440.0,
            form: false,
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

/// Why a two-factor call failed. An old server's 404 is latched, so the row stops offering what
/// cannot work.
fn totp_failed(code: &Code, cx: &mut App) -> &'static str {
    if *code == Code::Unsupported && cx.has_global::<Account>() {
        cx.update_global::<Account, _>(|a, _| a.totp_unsupported = true);
    }
    totp_error_text(code)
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
                    let body = "Turning on two-factor needs your Trunkr account password.";
                    confirm_password(body, window, cx, |ok, window, cx| {
                        if ok { setup_totp(false, window, cx) } else { set_totp_busy(cx, false) }
                    });
                }
                Err(code) => {
                    set_totp_busy(cx, false);
                    let why = totp_failed(&code, cx);
                    failed(why, window, cx);
                }
                Ok(setup) => enroll(setup.secret, setup.uri, window, cx),
            })
            .ok();
        })
        .detach();
}

/// The enrollment screen: the QR code, the key for typing in by hand, and the code that proves the
/// phone works. It stays, with the same secret, until the server takes a code. Cancelled: the
/// pending secret stays harmless on the server until the next setup.
fn enroll(secret: String, uri: String, window: &mut Window, cx: &mut App) {
    let code = field("6-digit code", cx);
    // A QR that cannot be made must not take the dialog down: the key is a complete alternative.
    let content = cx.new(|_| SetupContent {
        secret: secret.into(),
        qr: qr_modules(&uri),
        code: code.clone(),
    });
    let ask = Ask {
        title: "Set up two-factor authentication",
        body: Some(
            "Scan this with your authenticator app (Google Authenticator, Aegis, 1Password, \
             \u{2026}), then enter the 6-digit code it shows.",
        ),
        ok: "Turn on",
        input: code,
        content: Some(content.into()),
    };
    // Only an authenticator code confirms an enrollment: no backup code exists yet.
    let read = |typed: &str| match typed.trim() {
        code if is_valid_totp_code(code) => Ok(code.to_owned()),
        _ => Err("Enter the 6-digit code from your app.".into()),
    };
    let turn_on = |code: String, card: CardHandle, window: &mut Window, cx: &mut App| {
        card.working(CHECKING, cx);
        let task = account::run(cx, move |m| m.totp_enable(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| match r {
                    Ok(codes) => {
                        set_totp_busy(cx, false);
                        card.close(window, cx);
                        backup_codes(&codes, window, cx);
                    }
                    Err(code) => {
                        let why = totp_failed(&code, cx);
                        card.fail(why, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    };
    ask.open(window, cx, read, turn_on, |_, cx| set_totp_busy(cx, false));
}

// Premium (#636).

/// `settings.premiumWelcomed` (#695): the ids of the accounts this device said "Premium" to.
/// Device-local: never synced.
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

/// A code is being redeemed: who typed it knows of the Premium that is about to arrive, so no
/// message tells it (#695).
struct Redeeming(bool);

impl gpui::Global for Redeeming {}

/// The message that this account has Premium (#695), as [`premium_welcome`] has it: once per account
/// on this device, the first time the app sees it. `None`: nothing to tell.
pub fn premium_news(cx: &mut App) -> Option<(&'static str, &'static str, &'static str)> {
    if cx.try_global::<Redeeming>().is_some_and(|r| r.0) {
        return None;
    }
    let state = account::state(cx);
    let id = premium_welcome_due(&state, &welcomed(cx))?;
    let unconfirmed = address_unconfirmed(&state);
    let premium = state.premium?;
    // Told as it is said. With no config at all it is not told, or it would come at every look; a
    // config that cannot be saved keeps the mark for this run only.
    premium_told(id, cx);
    let sync_off = crate::sync::is_off(cx);
    welcomed(cx).contains(&id).then(|| premium_welcome(&premium, unconfirmed, sync_off))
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
        return flash(window, cx, premium_had_text(&premium, account::date_label));
    }
    let ask = Ask {
        title: "Redeem a Premium code",
        body: None,
        ok: "Redeem",
        input: field("MANI-XXXXX-XXXXX-XXXXX", cx),
        content: None,
    };
    let read = |typed: &str| {
        let code = normalize_invite_code(typed);
        let valid = is_valid_invite_code_format(&code);
        valid.then_some(code).ok_or_else(|| "A code looks like MANI-XXXXX-XXXXX-XXXXX.".into())
    };
    let redeem = |code: String, card: CardHandle, window: &mut Window, cx: &mut App| {
        // The account that sends the code is the one told, even if another signs in meanwhile.
        let sender = account::state(cx).id;
        cx.set_global(Redeeming(true));
        card.working(CHECKING, cx);
        let task = account::run(cx, move |m| m.redeem_premium(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    cx.set_global(Redeeming(false));
                    match r {
                        // The account shows it: no "You're Premium now" on top (#695).
                        Ok(_) => {
                            if let Some(id) = sender {
                                premium_told(id, cx);
                            }
                            card.close(window, cx);
                        }
                        Err(code) => card.fail(redeem_error_text(&code), window, cx),
                    }
                })
                .ok();
            })
            .detach();
    };
    ask.open(window, cx, read, redeem, |_, _| {});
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
    if cx.has_global::<UsernameLater>() {
        cx.remove_global::<UsernameLater>();
    }
    let Some(form) = cx.try_global::<UsernameOpen>().and_then(|o| o.0.upgrade()) else { return };
    if form.read(cx).change {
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
    let off = |code: String, card: CardHandle, window: &mut Window, cx: &mut App| {
        card.working(CHECKING, cx);
        let task = account::run(cx, move |m| m.totp_disable(&code));
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| match r {
                    Ok(()) => {
                        set_totp_busy(cx, false);
                        card.close(window, cx);
                    }
                    Err(code) => {
                        let why = totp_failed(&code, cx);
                        card.fail(why, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    };
    code_dialog(text, window, cx, off, |_, cx| set_totp_busy(cx, false));
}

/// The account password, for a fresh sign-in (`accountPasswordDialog`): `work` gets it and the
/// dialog, which it closes.
pub(crate) fn password_dialog(
    title: &'static str,
    body: &'static str,
    window: &mut Window,
    cx: &mut App,
    work: impl Fn(Zeroizing<String>, CardHandle, &mut Window, &mut App) + 'static,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let input = masked("Password", cx);
    let read = |typed: &str| match typed {
        "" => Err("Enter your Trunkr account password.".into()),
        _ => Ok(Zeroizing::new(typed.to_owned())),
    };
    Ask { title, body: Some(body), ok: "Continue", input, content: None }
        .open(window, cx, read, work, on_dismiss);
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
    let done = Once::new(done);
    let gave_up = done.clone();
    let submit = move |code: String, card: CardHandle, window: &mut Window, cx: &mut App| {
        card.working(CHECKING, cx);
        let task = account::run(cx, move |m| m.submit_totp(&code));
        let done = done.clone();
        window
            .spawn(cx, async move |cx| {
                let r = task.await;
                cx.update(|window, cx| {
                    if let Some(Err(e)) = &r
                        && e.retry
                    {
                        let why = match e.code {
                            Code::Network => "Could not reach the server. Try again",
                            Code::ServerError => error_text(&e.code),
                            _ => "That code did not work. Try again",
                        };
                        return card.fail(why, window, cx);
                    }
                    card.close(window, cx);
                    let ok = matches!(r, Some(Ok(_)));
                    if !ok {
                        failed("That code did not work. Confirm again", window, cx);
                    }
                    if let Some(done) = done.take() {
                        done(ok, window, cx);
                    }
                })
                .ok();
            })
            .detach();
    };
    code_dialog(text, window, cx, submit, move |window, cx| {
        account::run(cx, |m| m.cancel_totp()).detach();
        if let Some(done) = gave_up.take() {
            done(false, window, cx);
        }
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
        failed("Could not start the sign-in", window, cx);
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
                        failed("That is not the account you are signed in with", window, cx);
                        done(false, window, cx);
                    }
                    Some(Err(e)) => {
                        failed(provider_error_text(&e.code), window, cx);
                        done(false, window, cx);
                    }
                    _ => {
                        failed(UNREACHABLE, window, cx);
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
            width: 440.0,
            form: false,
            close_button: true,
            can_dismiss: None,
        },
        move |_, _| stop.store(true, Ordering::SeqCst),
    );
    (card, cancel)
}

// Sign-in methods and devices (#634). Every change of a way in asks a fresh sign-in first; `done`
// runs once the flow is over, whatever came of it (the page reloads its lists then).

/// A change the server refused. One that went through shows in the page's lists.
fn refused<T>(r: Result<T, Code>, window: &mut Window, cx: &mut App) {
    if let Err(code) = r
        && code != Code::Cancelled
    {
        failed(methods_error_text(&code), window, cx);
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
            failed("Could not start the sign-in", window, cx);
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
                    refused(r, window, cx);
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
    trunkr_ui::agree(window, cx, title, body, "Remove", "Cancel", move |yes, window, cx| {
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
                        refused(r, window, cx);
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
        let ask = Ask {
            title: "New password",
            body: None,
            ok: "Save",
            input: masked("New password", cx),
            content: None,
        };
        let read = |typed: &str| match password_problem(typed) {
            Some(problem) => Err(problem.into()),
            None => Ok(Zeroizing::new(typed.to_owned())),
        };
        let done = Once::new(done);
        let gave_up = done.clone();
        let save = move |new: Zeroizing<String>,
                         card: CardHandle,
                         window: &mut Window,
                         cx: &mut App| {
            card.working("Saving\u{2026}", cx);
            let task = account::run(cx, move |m| {
                if change { m.change_password(&new) } else { m.set_password(&new) }
            });
            let done = done.clone();
            window
                .spawn(cx, async move |cx| {
                    let r = task.await.unwrap_or(Err(Code::Network));
                    cx.update(|window, cx| {
                        if let Err(code) = r {
                            return card.fail(methods_error_text(&code), window, cx);
                        }
                        card.close(window, cx);
                        // Nothing on the page tells a new password from the old one.
                        flash(window, cx, if change { "Password changed" } else { "Password set" });
                        if let Some(done) = done.take() {
                            done(cx);
                        }
                    })
                    .ok();
                })
                .detach();
        };
        ask.open(window, cx, read, save, move |_, cx| {
            if let Some(done) = gave_up.take() {
                done(cx);
            }
        });
    };
    if change {
        confirm_password("Enter your current password.", window, cx, then);
    } else {
        confirm_its_you(window, cx, then);
    }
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
                refused(r, window, cx);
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
    trunkr_ui::agree(window, cx, title, body, "Sign out", "Cancel", move |yes, window, cx| {
        if !yes {
            return done(cx);
        }
        let task = account::run(cx, |m| m.sign_out_other_devices());
        window
            .spawn(cx, async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                cx.update(|window, cx| {
                    refused(r, window, cx);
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
    let body = "Admin actions need a fresh sign-in. Enter your Trunkr account password, then \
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
        None => confirm_password("Enter your Trunkr account password.", window, cx, done),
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
    let done = Once::new(done);
    let gave_up = done.clone();
    let prove =
        move |password: Zeroizing<String>, card: CardHandle, window: &mut Window, cx: &mut App| {
            card.working(CHECKING, cx);
            let task = account::run(cx, move |m| m.confirm_identity(&password));
            let done = done.clone();
            window
                .spawn(cx, async move |cx| {
                    let r = task.await.unwrap_or(Reproof::Network);
                    cx.update(|window, cx| {
                        let why = match r {
                            Reproof::Ok | Reproof::TotpRequired => {
                                card.close(window, cx);
                                let Some(done) = done.take() else { return };
                                return match r {
                                    Reproof::Ok => done(true, window, cx),
                                    _ => finish_totp_sign_in(window, cx, done),
                                };
                            }
                            Reproof::BadCredentials => "That account password is not correct",
                            Reproof::ServerError => error_text(&Code::ServerError),
                            Reproof::Network => UNREACHABLE,
                        };
                        card.fail(why, window, cx);
                    })
                    .ok();
                })
                .detach();
        };
    password_dialog("Confirm it\u{2019}s you", body, window, cx, prove, move |window, cx| {
        if let Some(done) = gave_up.take() {
            done(false, window, cx);
        }
    });
}

/// The leaderboard switch: shown = not hidden. A refusal changes nothing, and the state the
/// server holds stays on screen.
pub fn set_leaderboard(shown: bool, window: &mut Window, cx: &mut App) {
    let task = account::run(cx, move |m| m.set_profile(None, Some(!shown)));
    window
        .spawn(cx, async move |cx| {
            if let Some(Err(code)) = task.await {
                cx.update(|window, cx| failed(totp_error_text(&code), window, cx)).ok();
            }
        })
        .detach();
}

/// Delete account… (#633): the address typed to confirm, a fresh sign-in, then the server deletes
/// it. Gone, this device is signed out and its sealed copy of the synced settings deleted; the
/// settings themselves stay.
pub fn delete_account(window: &mut Window, cx: &mut App) {
    let Some(email) = account::state(cx).email else { return };
    // Its button is not red: Enter after the address takes it, and it deletes nothing yet. The
    // sign-in it leads to is the step that does.
    let ask = Ask {
        title: "Delete your account?",
        body: Some(
            "Deletes your account, synced settings, two-factor, linked sign-ins and leaderboard \
             entry. Type your address to confirm.",
        ),
        ok: "Delete account",
        input: field("Your email address", cx),
        content: None,
    };
    let read = move |typed: &str| match same_address(typed, &email) {
        true => Ok(typed.trim().to_owned()),
        false => Err("Type the address of this account.".into()),
    };
    let prove = |typed: String, card: CardHandle, window: &mut Window, cx: &mut App| {
        card.close(window, cx);
        confirm_its_you(window, cx, move |proven, window, cx| {
            if proven {
                run_delete(typed, window, cx);
            }
        });
    };
    ask.open(window, cx, read, prove, |_, _| {});
}

fn run_delete(typed: String, window: &mut Window, cx: &mut App) {
    let email = typed.clone();
    account::mark_logout_by_hand(cx);
    let task = account::run(cx, move |m| m.delete_account(&typed));
    window
        .spawn(cx, async move |cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            cx.update(|window, cx| match r {
                Ok(()) => {
                    crate::sync::forget(cx, &email);
                    say(window, cx, Message::news("Account", "Deleted"));
                }
                Err(code) => {
                    account::take_logout_by_hand(cx);
                    failed(delete_error_text(&code), window, cx)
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
    use trunkr_core::names;
    use trunkr_ui::OverlayHost;

    /// The backup codes' Copy marks them as a secret for the system's clipboard history.
    #[gpui::test]
    fn copied_backup_codes_are_marked_as_a_secret(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |_, _| resp(404, json!({})));
        let codes = ["ABCDEFGHJK".to_owned(), "KJHGFEDCBA".to_owned()];
        cx.update(|window, cx| backup_codes(&codes, window, cx));
        cx.simulate_keystrokes("tab enter");
        assert_eq!(secret_clipboard::tests::marked(cx), ["ABCDE-FGHJK\nKJHGF-EDCBA"]);
    }

    /// A config in memory, as a start has one: where `settings.premiumWelcomed` is kept.
    fn with_config(cx: &mut VisualTestContext) {
        use trunkr_config::{repair::Platform, store::ConfigFile};
        let file = ConfigFile::detached(Platform::current());
        cx.update(|_, cx| cx.set_global(crate::config::AppConfig(file)));
    }

    /// The fake server's sign-in answer for an account with this `premium`.
    fn session_with_premium(premium: Value) -> trunkr_account::transport::Response {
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

    /// What was said outside a dialog: a window without a workspace has a flash for it.
    fn said(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx)?;
            host.read(cx).last_flash().map(|text| text.to_string())
        })
    }

    /// What the dialog in front says of the last try.
    fn problem(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx)?;
            host.read(cx).top_dialog_problem(cx).map(str::to_owned)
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
        sign_in(cx);
        cx.update(account::logout);
        cx.run_until_parked();
        assert_eq!(said(cx), None, "the server ended the session");
        sign_in(cx);
        heard.store(false, Ordering::SeqCst);
        cx.update(account::logout);
        cx.run_until_parked();
        assert_eq!(said(cx).as_deref(), Some("Signed out here. The server did not hear of it"));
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
    fn an_account_without_a_name_is_asked_for_one(cx: &mut TestAppContext) {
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
        // A second call stacks no other.
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 1);
        type_name(cx, "x");
        let f = form(cx);
        let refused = |cx: &mut VisualTestContext| {
            let field = f.read_with(cx, |f, _| f.field.clone());
            field.read_with(cx, |field, _| field.refused().map(str::to_owned))
        };
        assert!(refused(cx).is_some());
        type_name(cx, "taken");
        assert_eq!(refused(cx).as_deref(), Some("This username is already taken."));
        type_name(cx, "ann_1");
        assert_eq!(dialogs(cx), 0);
        assert_eq!(cx.update(|_, cx| account::state(cx).username), Some(Some("ann_1".into())));
        assert_eq!(fake.calls().last().unwrap().json()["username"], "ann_1");
        // Named now: no prompt.
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 0);
    }

    /// With the server failing it can be put off, so that the window is not locked: it stays away
    /// until the next start or sign-in.
    #[gpui::test]
    fn the_start_prompt_can_be_put_off(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": null })),
            _ => resp(500, json!({})),
        });
        sign_in(cx);
        for way in ["escape", "tab enter"] {
            cx.update(ensure_username);
            type_name(cx, "ann_1");
            let f = form(cx);
            let field = f.read_with(cx, |f, _| f.field.clone());
            assert!(field.read_with(cx, |f, _| f.refused().is_some()), "the server fails");
            assert_eq!(dialogs(cx), 1);
            cx.simulate_keystrokes(way);
            assert_eq!(dialogs(cx), 0, "{way}: it stays over the window");
            cx.update(ensure_username);
            assert_eq!(dialogs(cx), 0, "{way}: it comes back at once");
            // Signed out and in again.
            cx.update(drop_username_prompt);
        }
        cx.update(ensure_username);
        assert_eq!(dialogs(cx), 1);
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
            cx.update(|_, cx| trunkr_account::copy::address_unconfirmed(&account::state(cx)));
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

    /// #695: an account with Premium is told once on this device, which the config keeps by the
    /// account's id; while a code is being redeemed nothing is said.
    #[gpui::test]
    fn premium_is_told_once_per_account_on_this_device(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": true, "until": null, "source": "alpha" }))
            }
            _ => resp(404, json!({})),
        });
        with_config(cx);
        let news = |cx: &mut VisualTestContext| cx.update(|_, cx| premium_news(cx));
        assert_eq!(news(cx), None, "signed out: nobody to tell");
        sign_in(cx);
        cx.update(|_, cx| cx.set_global(Redeeming(true)));
        assert_eq!(news(cx), None, "a code on its way: who typed it knows");
        cx.update(|_, cx| cx.set_global(Redeeming(false)));
        assert_eq!(news(cx), Some(("Premium", "Active on this account", "Account")));
        let kept = cx.update(|_, cx| crate::config::setting_value(cx, WELCOMED).cloned());
        assert_eq!(kept, Some(json!([1])), "kept on this device, by the account's id");
        assert_eq!(news(cx), None, "not again for this account");
    }

    /// #695: no Premium, no message, and nothing kept: the day it gets Premium it is told.
    #[gpui::test]
    fn an_account_without_premium_is_told_nothing(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => {
                session_with_premium(json!({ "active": false, "until": null, "source": null }))
            }
            _ => resp(404, json!({})),
        });
        with_config(cx);
        sign_in(cx);
        assert_eq!(cx.update(|_, cx| premium_news(cx)), None);
        assert_eq!(cx.update(|_, cx| welcomed(cx)), Vec::<i64>::new());
    }

    /// #695: who redeems a code in the app knows of it: the account counts as told.
    #[gpui::test]
    fn a_redeemed_code_brings_no_premium_message(cx: &mut TestAppContext) {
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
        assert_eq!(cx.update(|_, cx| premium_news(cx)), None, "told what the user just did");
        assert_eq!(cx.update(|_, cx| welcomed(cx)), vec![1_i64]);
    }

    /// #695: while a code is on its way, "Redeem code…" starts no second one.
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
        // One the server refuses leaves the dialog, its secret and why; the next replaces it.
        cx.simulate_input("3333");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1);
        assert_eq!(problem(cx).as_deref(), Some("That code did not work."));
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
        assert_eq!(said(cx).as_deref(), Some("Two-factor needs a password on this account."));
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
        let config = data.join(names::CONFIG_FILE);
        std::fs::write(&config, r#"{"settings":{"theme":"nord"}}"#).unwrap();
        cx.update(|_, cx| {
            cx.set_global(crate::config::AppConfig(crate::config::load_isolated(&data)))
        });
        let settings = std::fs::read(&config).unwrap();
        let vault = trunkr_sync::store::store_path(&data, "ann@b.de");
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
        assert_eq!(said(cx).as_deref(), Some("Deleted"));
        // #1087: the sign-out is the user's own, no news from the server.
        assert!(cx.update(|_, cx| account::take_logout_by_hand(cx)));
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
        // then (it says so, nothing else) shows that path was taken, without a browser.
        cx.update(|_, cx| {
            cx.update_global::<Account, _>(|a, _| a.state.provider = Some("nope".into()))
        });
        delete_with(cx, "ann@b.de");
        assert_eq!(dialogs(cx), 0, "no password dialog");
        assert_eq!(said(cx).as_deref(), Some("Could not start the sign-in"));
        assert_eq!(fake.calls().iter().filter(|c| c.path == "/v1/login").count(), 1);
        assert_eq!(deletes(&fake), 0);
    }

    #[test]
    fn a_totp_uri_makes_a_square_qr_code() {
        let uri = "otpauth://totp/Trunkr:ann%40b.de?secret=JBSWY3DPEHPK3PXP&issuer=Trunkr";
        let rows = qr_modules(uri).expect("fits a QR code");
        assert!(rows.len() >= 21 && rows.iter().all(|r| r.len() == rows.len()));
        // The finder pattern's corner is dark.
        assert!(rows[0][0]);
    }
}
