//! Settings Sync's flows and their dialogs: set up, unlock, the reset for a user who lost both
//! secrets, sync now, disable and trust, and the question about another account's entries (#285).
//! One flow at a time. The dialog that starts the work stays until it succeeded and says what went
//! wrong, a setup or a reset through one table (`trunkr_sync::copy::setup_error_text`); what fails
//! with no dialog open is the Sync section's.

use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, Context, Entity, FocusHandle, Focusable, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_account::AuthStatus;
use trunkr_account::copy::address_unconfirmed;
use trunkr_core::chrome::tokens;
use trunkr_core::dialog::ChoiceKind;
use trunkr_core::onboarding::COMMUNITY_DISCORD_URL;
use trunkr_sync::copy::{
    FOREIGN_NOT_REMOVED, FOREIGN_TIP, Flow, MemoryAction, MovedQuestion, REPLACE_BODY,
    foreign_label, moved_question, passphrase_problem, setup_error_text, unlock_error_text,
};
use trunkr_sync::manager::{Moved, Note, Secret, SetupError, SyncManager, UnlockError};
use trunkr_sync::report;
use trunkr_ui::{
    Button, ButtonVariant, CardHandle, CardOptions, Checkbox, Choice, DialogOptions, Size,
    TextField, Tip, agree, chrome, confirm, flash, flash_refused, hsla, open_card, open_dialog,
    open_work,
};
use zeroize::Zeroizing;

use crate::account;
use crate::account_dialogs::{Once, body_text, field, masked};
use crate::secret_clipboard;
use crate::sync::{self, SettingsSync};

/// The lock of a flow whose dialog can be tried again: dropped with its end, whichever comes.
type FlowLock = Once<Rc<()>>;

/// What failed with no dialog open to say it.
fn failed(why: impl Into<SharedString>, window: &Window, cx: &mut App) {
    crate::workspace::page_failed("Sync", why, window, cx);
}

fn signed_in(cx: &App) -> bool {
    account::state(cx).status == AuthStatus::LoggedIn
}

/// Takes the flow lock: the flow's token, which it carries to its end, or `None` when another
/// flow runs (or there is no sync). The lock goes with the token, so a flow whose dialog is
/// dropped unanswered (its window closed) is over too.
fn begin(cx: &mut App) -> Option<Rc<()>> {
    if cx.try_global::<SettingsSync>()?.busy() {
        return None;
    }
    let flow = Rc::new(());
    cx.update_global::<SettingsSync, _>(|s, _| s.flow = Rc::downgrade(&flow));
    Some(flow)
}

fn doing(cx: &mut App, what: Option<&'static str>) {
    cx.update_global::<SettingsSync, _>(|s, _| s.doing = what);
}

fn end(flow: Rc<()>, cx: &mut App) {
    drop(flow);
    doing(cx, None);
    // A state that called for one while the flow ran.
    ask_foreign(cx);
    ask_moved(cx);
}

/// [`end`], once.
fn over(flow: &FlowLock, cx: &mut App) {
    if let Some(flow) = flow.take() {
        end(flow, cx);
    }
}

/// Runs `f` in `first`, or in another window when that one closed while the flow ran: what a
/// flow ends with (a new recovery key above all) must still reach the user. With no window left
/// the app is quitting, and `f` is dropped.
fn in_a_window(first: AnyWindowHandle, cx: &mut App, f: impl FnOnce(&mut Window, &mut App)) {
    let mut f = Some(f);
    for window in std::iter::once(first).chain(cx.windows()) {
        let _ = window.update(cx, |_, window, cx| {
            if let Some(f) = f.take() {
                f(window, cx);
            }
        });
        if f.is_none() {
            return;
        }
    }
}

// The passphrase.

struct PassphraseContent {
    pass: Entity<TextField>,
    confirm: Entity<TextField>,
}

impl Render for PassphraseContent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .child(div().mb(px(8.0)).child(self.pass.clone()))
            .child(div().mb(px(8.0)).child(self.confirm.clone()))
    }
}

/// Chooses and confirms a new passphrase: `work` gets it and the dialog, which it closes.
fn passphrase_dialog(
    window: &mut Window,
    cx: &mut App,
    work: impl Fn(Zeroizing<String>, CardHandle, &mut Window, &mut App) + 'static,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    let (pass, again) = (masked("Passphrase", cx), masked("Confirm passphrase", cx));
    let content = cx.new(|_| PassphraseContent { pass: pass.clone(), confirm: again.clone() });
    let mut opts = DialogOptions::new(
        "Set up settings sync",
        vec![
            Choice::new("Cancel", ChoiceKind::Normal, ()),
            Choice::new("Continue", ChoiceKind::Primary, ()),
        ],
    );
    opts.body = Some(
        "Choose a passphrase (not your account password) to encrypt your synced settings. It \
         never leaves this device. If you forget it, only your recovery key can unlock sync."
            .into(),
    );
    opts.content = Some(content.into());
    opts.focus = 1;
    opts.field = Some(pass.clone());
    opts.close_button = true;
    let take = move |(), card: CardHandle, window: &mut Window, cx: &mut App| {
        let typed = |f: &Entity<TextField>| Zeroizing::new(f.read(cx).text(cx).to_string());
        let (p, c) = (typed(&pass), typed(&again));
        let Some(problem) = passphrase_problem(&p, &c) else {
            card.starts_in(&pass, cx);
            return work(p, card, window, cx);
        };
        // A mismatch is the confirmation's to fix; anything else the passphrase's.
        let mismatch = !p.is_empty() && problem.starts_with("Passphrases");
        let field = if mismatch { &again } else { &pass };
        card.starts_in(field, cx);
        card.fail(problem, window, cx);
    };
    open_work(window, cx, opts, take, on_dismiss)
}

// The recovery key, shown once.

pub struct RecoveryKey {
    key: SharedString,
    saved: bool,
    copied: bool,
    handle: Option<CardHandle>,
    focus: FocusHandle,
}

impl Render for RecoveryKey {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let done = Button::new("recovery-done", "Done")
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
                "This is the only way to unlock sync if you forget your passphrase. Store it \
                 somewhere safe. It will not be shown again.",
                &t,
            ))
            .child(
                div()
                    .mb(px(12.0))
                    .py(px(8.0))
                    .flex()
                    .justify_center()
                    .bg(hsla(t.bg))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                    .font_family(trunkr_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text))
                    .child(self.key.clone()),
            )
            .child(div().mb(px(12.0)).child(
                Button::new("recovery-copy", "Copy").size(Size::Compact).on_press(cx.listener(
                    |this, _, window, cx| {
                        this.copied = secret_clipboard::copy(&this.key, window, cx);
                        cx.notify();
                    },
                )),
            ))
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
                    Checkbox::new("recovery-saved", self.saved)
                        .dense()
                        .title("I have saved my recovery key")
                        .on_toggle(cx.listener(|this, on: &bool, _, cx| {
                            this.saved = *on;
                            cx.notify();
                        })),
                ),
            )
            .child(div().flex().justify_end().child(done))
    }
}

/// The new vault's recovery key: no Esc, no ✕, and Done only after "I have saved my recovery key".
fn recovery_key(key: &str, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| RecoveryKey {
        key: key.to_owned().into(),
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
            title: "Save your recovery key".into(),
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

// Unlock.

struct UnlockContent {
    kind: Secret,
    pass: Entity<TextField>,
    recovery: Entity<TextField>,
}

impl UnlockContent {
    fn field(&self) -> &Entity<TextField> {
        match self.kind {
            Secret::Passphrase => &self.pass,
            Secret::Recovery => &self.recovery,
        }
    }

    /// A passphrase as typed (a space may be meant); a pasted recovery key trimmed.
    fn secret(&self, cx: &App) -> Zeroizing<String> {
        let text = self.field().read(cx).text(cx);
        Zeroizing::new(match self.kind {
            Secret::Passphrase => text.to_string(),
            Secret::Recovery => text.trim().to_owned(),
        })
    }
}

impl Render for UnlockContent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let this = cx.weak_entity();
        let pass = self.kind == Secret::Passphrase;
        let options = [("Passphrase", pass), ("Recovery key", !pass)];
        let kinds = trunkr_ui::segmented("unlock-kind", &options, &t, move |i, window, cx| {
            let kind = if i == 0 { Secret::Passphrase } else { Secret::Recovery };
            let _ = this.update(cx, |this, cx| {
                this.kind = kind;
                this.field().update(cx, |f, cx| f.set_text("", cx));
                window.focus(&this.field().focus_handle(cx), cx);
                cx.notify();
            });
        });
        div()
            .flex()
            .flex_col()
            .child(div().flex().mb(px(12.0)).child(kinds))
            .child(div().mb(px(8.0)).child(self.field().clone()))
    }
}

const UNLOCK: &str =
    "Enter your passphrase, or switch to your recovery key if you have forgotten it.";

/// [`UNLOCK`] for a user who was setting sync up.
const ALREADY_SET_UP: &str = "This account already has sync. Enter its passphrase, or switch to \
                              your recovery key if you have forgotten it.";

/// The passphrase, or the recovery key for a user who forgot it: `work` gets it, its kind and the
/// dialog, which it closes.
fn unlock_dialog(
    window: &mut Window,
    cx: &mut App,
    body: &'static str,
    work: impl Fn((Zeroizing<String>, Secret), CardHandle, &mut Window, &mut App) + 'static,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let pass = masked("Passphrase", cx);
    let recovery = field("XXXXX-XXXXX-XXXXX-XXXXX", cx);
    let content =
        cx.new(|_| UnlockContent { kind: Secret::Passphrase, pass: pass.clone(), recovery });
    let mut opts = DialogOptions::new(
        "Unlock sync",
        vec![
            Choice::new("Cancel", ChoiceKind::Normal, ()),
            Choice::new("Unlock", ChoiceKind::Primary, ()),
        ],
    );
    opts.body = Some(body.into());
    opts.content = Some(content.clone().into());
    opts.focus = 1;
    opts.field = Some(pass.clone());
    opts.close_button = true;
    let take = move |(), card: CardHandle, window: &mut Window, cx: &mut App| {
        let c = content.read(cx);
        let (secret, kind, field) = (c.secret(cx), c.kind, c.field().clone());
        // Refused, the next try begins in the field that shows, and replaces what is in it.
        card.starts_in(&field, cx);
        if secret.is_empty() {
            let what = if kind == Secret::Passphrase { "passphrase" } else { "recovery key" };
            return card.fail(format!("Enter your {what}."), window, cx);
        }
        field.update(cx, |f, cx| f.select_all(cx));
        work((secret, kind), card, window, cx);
    };
    open_work(window, cx, opts, take, on_dismiss);
}

// The flows.

/// Set up: a passphrase, the vault, the first upload, then the recovery key, shown once.
pub fn setup(window: &mut Window, cx: &mut App) {
    // Settings Sync is Premium (#636): without it, it says so and offers a code.
    if account::state(cx).premium.is_some_and(|p| !p.unlocks("sync")) {
        return crate::account_dialogs::premium_needed(window, cx);
    }
    if !signed_in(cx) {
        return flash_refused(window, cx, "Sign in to set up sync");
    }
    // It keeps the settings on the server, so it wants a confirmed address first (#635).
    if address_unconfirmed(&account::state(cx)) {
        return crate::account_dialogs::confirm_address_first(window, cx);
    }
    let Some(flow) = begin(cx).map(Once::new) else { return };
    let gave_up = flow.clone();
    let set_up =
        move |pass: Zeroizing<String>, card: CardHandle, window: &mut Window, cx: &mut App| {
            doing(cx, Some("Setting up\u{2026}"));
            card.working("Setting up\u{2026}", cx);
            let task = sync::run(cx, move |m| m.setup(&pass));
            let (window, flow) = (window.window_handle(), flow.clone());
            cx.spawn(async move |cx| {
                let r = task.await;
                cx.update(|cx| new_vault(r, Flow::Setup, &flow, Some(card), window, cx));
            })
            .detach();
        };
    passphrase_dialog(window, cx, set_up, move |_, cx| over(&gave_up, cx));
}

/// What came of a setup or a reset: the new recovery key, or why there is none, said in `card`
/// while that is open. A setup for an account that has sync already goes on as an unlock.
fn new_vault(
    r: Option<Result<Zeroizing<String>, SetupError>>,
    what: Flow,
    flow: &FlowLock,
    card: Option<CardHandle>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    doing(cx, None);
    let there = matches!((&r, &what), (Some(Err(SetupError::VaultExists)), Flow::Setup));
    if let Some(card) = card.as_ref().filter(|card| there && card.is_open(cx)).cloned() {
        over(flow, cx);
        return in_a_window(window, cx, move |window, cx| {
            card.close(window, cx);
            ask_unlock(ALREADY_SET_UP, window, cx);
        });
    }
    let why = match r {
        Some(Err(e)) if e != SetupError::EmailUnconfirmed => setup_error_text(what, e),
        None if matches!(what, Flow::Setup) => "Could not set up sync".into(),
        None => "Could not reset sync".into(),
        Some(landed) => {
            over(flow, cx);
            return in_a_window(window, cx, move |window, cx| {
                if let Some(card) = card {
                    card.close(window, cx);
                }
                match landed {
                    Ok(key) => recovery_key(&key, window, cx),
                    Err(_) => crate::account_dialogs::confirm_address_first(window, cx),
                }
            });
        }
    };
    not_done(why, flow, card, window, cx);
}

/// Says `why` in `card`, for another try; without one open the flow is over.
fn not_done(
    why: String,
    flow: &FlowLock,
    card: Option<CardHandle>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    let card = card.filter(|card| card.is_open(cx));
    if card.is_none() {
        over(flow, cx);
    }
    in_a_window(window, cx, move |window, cx| match card {
        Some(card) => card.fail(why, window, cx),
        None => failed(why, window, cx),
    });
}

/// Unlock: the local vault, or on a fresh device the account's, then a round.
pub fn unlock(window: &mut Window, cx: &mut App) {
    ask_unlock(UNLOCK, window, cx);
}

/// [`unlock`], its dialog saying `body`.
fn ask_unlock(body: &'static str, window: &mut Window, cx: &mut App) {
    let Some(flow) = begin(cx).map(Once::new) else { return };
    let gave_up = flow.clone();
    let try_it = move |(secret, kind): (Zeroizing<String>, Secret),
                       card: CardHandle,
                       window: &mut Window,
                       cx: &mut App| {
        doing(cx, Some("Unlocking\u{2026}"));
        card.working("Unlocking\u{2026}", cx);
        // Signed out (or only on the ticket), the server cannot be asked: nothing is tried.
        let task = signed_in(cx).then(|| sync::run(cx, move |m| m.try_unlock(&secret, kind)));
        let not_asked = match account::state(cx).status {
            AuthStatus::LoggedOut => UnlockError::SignedOut,
            _ => UnlockError::Unreachable,
        };
        let (window, flow) = (window.window_handle(), flow.clone());
        cx.spawn(async move |cx| {
            let r = match task {
                Some(task) => task.await.unwrap_or(Err(UnlockError::Refused)),
                None => Err(not_asked),
            };
            cx.update(|cx| {
                doing(cx, None);
                let Err(why) = r else {
                    over(&flow, cx);
                    in_a_window(window, cx, move |window, cx| card.close(window, cx));
                    return sync::run(cx, |m| m.sync_now()).detach();
                };
                // A wrong secret while off leaves the state off: this is what brings the reset
                // link up on a fresh device. Any other state has a reason of its own (offline, a
                // newer vault), and the secret may well be right, as it may when nobody could be
                // asked. Should that state land after this, it takes the flag back.
                cx.update_global::<SettingsSync, _>(|s, _| {
                    let refused = why == UnlockError::Refused;
                    s.unlock_failed = refused && s.state.status == report::Status::Off;
                });
                not_done(unlock_error_text(why).into(), &flow, Some(card), window, cx);
            });
        })
        .detach();
    };
    unlock_dialog(window, cx, body, try_it, move |_, cx| over(&gave_up, cx));
}

/// The reset, for a user who lost the passphrase AND the recovery key: confirmed, a new passphrase,
/// the account proven, then this device's settings become the account's vault.
pub fn reset(window: &mut Window, cx: &mut App) {
    if !signed_in(cx) {
        return flash_refused(window, cx, "Sign in to reset sync");
    }
    let Some(flow) = begin(cx) else { return };
    let body = "Your current synced settings are discarded and replaced by the settings on THIS \
                device. This cannot be undone, and it affects every device on your account. Each \
                one has to be unlocked again with the new passphrase. Only do this if both your \
                passphrase and your recovery key are lost.";
    let title = "Reset settings sync?";
    confirm(window, cx, title, body, "Reset sync", "Cancel", move |ok, window, cx| {
        if !ok {
            return end(flow, cx);
        }
        choose_passphrase(Once::new(flow), None, window, cx);
    });
}

/// The reset's new passphrase; `refused`: why the last one was not taken.
fn choose_passphrase(flow: FlowLock, refused: Option<String>, window: &mut Window, cx: &mut App) {
    let gave_up = flow.clone();
    let chosen =
        move |pass: Zeroizing<String>, card: CardHandle, window: &mut Window, cx: &mut App| {
            card.close(window, cx);
            prove_and_reset(flow.clone(), pass, window, cx);
        };
    let card = passphrase_dialog(window, cx, chosen, move |_, cx| over(&gave_up, cx));
    if let (Some(card), Some(why)) = (card, refused) {
        card.fail(why, window, cx);
    }
}

/// The proof comes last: the dialog that takes the password stays until the reset went through. An
/// account without a password (#544) proves itself at its provider; one with a password gives it, as
/// a provider sign-in proves no password (#652).
fn prove_and_reset(flow: FlowLock, pass: Zeroizing<String>, window: &mut Window, cx: &mut App) {
    if let Some(provider) = account::state(cx).reproof_provider().map(str::to_owned) {
        let then = move |ok: bool, window: &mut Window, cx: &mut App| match ok {
            true => run_reset(flow, Zeroizing::new(String::new()), pass, None, window, cx),
            false => over(&flow, cx),
        };
        return crate::account_dialogs::confirm_with_provider(&provider, window, cx, then);
    }
    let body = "Enter your Trunkr account password to confirm this reset. This is your sign-in \
                password, not your sync passphrase.";
    let title = "Confirm your account password";
    let gave_up = flow.clone();
    let prove =
        move |pw: Zeroizing<String>, card: CardHandle, window: &mut Window, cx: &mut App| {
            card.working("Resetting\u{2026}", cx);
            run_reset(flow.clone(), pw, pass.clone(), Some(card), window, cx);
        };
    crate::account_dialogs::password_dialog(title, body, window, cx, prove, move |_, cx| {
        over(&gave_up, cx)
    });
}

/// `card`: the password's dialog. With two-factor on, the password was right but a code must
/// follow; the reset then runs once more with the same password, which the proof that just landed
/// answers.
fn run_reset(
    flow: FlowLock,
    pw: Zeroizing<String>,
    pass: Zeroizing<String>,
    card: Option<CardHandle>,
    window: &mut Window,
    cx: &mut App,
) {
    doing(cx, Some("Resetting\u{2026}"));
    let (p, q) = (pw.clone(), pass.clone());
    let task = sync::run(cx, move |m| m.reset_vault(&p, &q));
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let r = task.await;
        cx.update(|cx| {
            let card = match card {
                Some(card) if matches!(r, Some(Err(SetupError::TotpRequired))) => {
                    // The flow goes on, with nothing running while it asks.
                    doing(cx, None);
                    return in_a_window(window, cx, move |window, cx| {
                        card.close(window, cx);
                        let then = move |ok: bool, window: &mut Window, cx: &mut App| match ok {
                            true => run_reset(flow, pw, pass, None, window, cx),
                            false => over(&flow, cx),
                        };
                        crate::account_dialogs::finish_totp_sign_in(window, cx, then)
                    });
                }
                // Another passphrase is what is asked for, so it is asked for again: the
                // password's dialog has no field for it.
                card if matches!(r, Some(Err(SetupError::PassphraseIsPassword))) => {
                    doing(cx, None);
                    let why = setup_error_text(Flow::Reset, SetupError::PassphraseIsPassword);
                    return in_a_window(window, cx, move |window, cx| {
                        if let Some(card) = card {
                            card.close(window, cx);
                        }
                        choose_passphrase(flow, Some(why), window, cx);
                    });
                }
                card => card,
            };
            new_vault(r, Flow::Reset, &flow, card, window, cx);
        });
    })
    .detach();
}

/// Sync now, which is also the retry after a round that did not land. While the account is offline
/// that one is asked first: once the server answers, a round starts by itself.
pub fn sync_now(_: &mut Window, cx: &mut App) {
    if !signed_in(cx) {
        return account::refresh(cx, |m| m.refresh_now());
    }
    let Some(flow) = begin(cx) else { return };
    doing(cx, Some("Syncing\u{2026}"));
    let task = sync::run(cx, |m| m.try_again());
    cx.spawn(async move |cx| {
        task.await;
        cx.update(|cx| end(flow, cx));
    })
    .detach();
}

/// Disable: this device stops syncing; the account's vault and the other devices stay.
pub fn disable(window: &mut Window, cx: &mut App) {
    let Some(flow) = begin(cx) else { return };
    // Giving up a store costs the merge base, so say what the next unlock's union does (#257).
    let unreadable = sync::state(cx).is_some_and(|s| s.note == Some(Note::StoreUnreadable));
    let body = if unreadable {
        "This device's sync data is deleted for good. At the next unlock, entries your other \
         devices removed since can come back."
    } else {
        "This device stops syncing and its local vault key is removed. Your synced settings stay \
         in your account and on your other devices. Re-enable by unlocking again."
    };
    let (title, yes) = ("Disable sync on this device?", "Disable sync");
    let answer = move |ok: bool, _: &mut Window, cx: &mut App| {
        if !ok {
            return end(flow, cx);
        }
        let task = sync::run(cx, |m| m.disable());
        cx.spawn(async move |cx| {
            task.await;
            cx.update(|cx| end(flow, cx));
        })
        .detach();
    };
    match unreadable {
        true => confirm(window, cx, title, body, yes, "Cancel", answer),
        false => agree(window, cx, title, body, yes, "Cancel", answer),
    }
}

/// The trust switch. Trust is one-way: only Disable takes it back, and the switch says so.
pub fn set_trusted(on: bool, window: &mut Window, cx: &mut App) {
    if !on {
        return flash_refused(window, cx, "To stop auto-unlocking, turn off sync with Disable");
    }
    let Some(flow) = begin(cx) else { return };
    // Without a keystore `trust_device` stores nothing and still answers Ok.
    let task =
        sync::run(cx, |m| m.trust_device().map(|()| m.state().trusted).map_err(|e| e.to_string()));
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let r = task.await;
        cx.update(|cx| {
            end(flow, cx);
            let why = match r {
                Some(Ok(false)) => "No keystore on this device",
                Some(Err(e)) => {
                    log::error!("sync: trusting this device failed: {e}");
                    "Could not trust this device"
                }
                Some(Ok(true)) | None => return,
            };
            in_a_window(window, cx, |window, cx| failed(why, window, cx));
        });
    })
    .detach();
}

// Another account's entries.

/// Asks about another account's entries once for each account signed in, when no flow runs:
/// until the user answers, they stay out of this account's vault. Settings offers the question
/// again.
pub fn ask_foreign(cx: &mut App) {
    let email = account::state(cx).email;
    let due = cx
        .try_global::<SettingsSync>()
        .is_some_and(|s| s.foreign_asked != email && !s.state.foreign.is_empty() && !s.busy());
    if !due || !signed_in(cx) {
        return;
    }
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| review_foreign(window, cx));
}

struct ForeignBody(usize);

impl Render for ForeignBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        Tip::new("sync-foreign-tip", FOREIGN_TIP, body_text(foreign_label(self.0), &t))
    }
}

/// Keep, Remove, or Later: what another account's sync brought in. The answer goes to the account
/// signed in now and covers the entries shown now, nothing that changes meanwhile.
pub fn review_foreign(window: &mut Window, cx: &mut App) {
    let shown = sync::state(cx).map(|s| s.foreign.clone()).unwrap_or_default();
    let Some(owner) = account::state(cx).email.clone().filter(|_| !shown.is_empty()) else {
        return;
    };
    let n = shown.len();
    let Some(flow) = begin(cx) else { return };
    cx.update_global::<SettingsSync, _>(|s, _| s.foreign_asked = Some(owner.clone()));
    let mut opts = DialogOptions::new(
        "Entries from another account",
        vec![
            Choice::new("Later", ChoiceKind::Normal, None),
            Choice::new("Remove", ChoiceKind::Danger, Some(false)),
            Choice::new("Keep", ChoiceKind::Primary, Some(true)),
        ],
    );
    opts.content = Some(cx.new(|_| ForeignBody(n)).into());
    // Enter is Later: Keep sends them to this account's vault, so it takes a click.
    opts.close_button = true;
    // #926: it comes after any round, also behind another app.
    opts.guarded = true;
    open_dialog(window, cx, opts, move |keep, window, cx| {
        let Some(keep) = keep else { return end(flow, cx) };
        doing(cx, Some("Syncing\u{2026}"));
        let task = sync::run(cx, move |m| m.settle_foreign(&owner, &shown, keep));
        let window = window.window_handle();
        cx.spawn(async move |cx| {
            let done = task.await;
            cx.update(|cx| {
                end(flow, cx);
                if done == Some(false) {
                    in_a_window(window, cx, |window, cx| failed(FOREIGN_NOT_REMOVED, window, cx));
                }
            });
        })
        .detach();
    });
}

// Claude memory (#280).

/// Asks once about the buckets whose memory is in another folder now (the workspace switched
/// folders, a re-link): until the user says Sync, no notes of the two folders mix. Asked when no
/// flow runs; "Not now" leaves the question on the Sync page.
pub fn ask_moved(cx: &mut App) {
    let Some(sync) = cx.try_global::<SettingsSync>().filter(|s| s.memory && !s.busy()) else {
        return;
    };
    let moved = sync.state.memory.as_ref().map(|m| m.moved.as_slice()).unwrap_or_default();
    let Some(question) = moved_question(moved, &sync.moved_asked) else { return };
    let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        // Asked: this run knows it at once, the notes' base for the next start.
        let asked = question.buckets.clone();
        cx.update_global::<SettingsSync, _>(|s, _| s.moved_asked.extend(asked.iter().cloned()));
        sync::run(cx, move |m| m.memory_asked(&asked)).detach();
        confirm_moved(question, "Not now", window, cx);
    });
}

/// The moved-folder question: Sync joins the buckets' notes in their new folders with the synced
/// ones, which deletes nothing. Enter and Esc are `later`: the join reaches every device.
fn confirm_moved(question: MovedQuestion, later: &'static str, window: &mut Window, cx: &mut App) {
    let MovedQuestion { title, body, buckets } = question;
    let choices = vec![
        Choice::new(later, ChoiceKind::Normal, false),
        Choice::new("Sync", ChoiceKind::Primary, true),
    ];
    let mut opts = DialogOptions::new(title, choices);
    opts.body = Some(body.into());
    // #926: it comes after a round, also behind another app.
    opts.guarded = true;
    open_dialog(window, cx, opts, move |sync, _, cx| {
        if sync {
            memory_round(cx, move |m| {
                for (key, profile) in &buckets {
                    m.memory_sync_moved(key, profile);
                }
            });
        }
    });
}

/// A memory answer's round as a flow: one at a time, "Syncing…" as the status line.
fn memory_round(cx: &mut App, call: impl FnOnce(&SyncManager) + Send + 'static) {
    let Some(flow) = begin(cx) else { return };
    doing(cx, Some("Syncing\u{2026}"));
    let task = sync::run(cx, call);
    cx.spawn(async move |cx| {
        task.await;
        cx.update(|cx| end(flow, cx));
    })
    .detach();
}

/// A click on one of the questions under the Sync page's "Claude memory" line
/// (`copy::memory_asks`).
pub fn memory_answer(action: MemoryAction, window: &mut Window, cx: &mut App) {
    match action {
        MemoryAction::SettleHeld { held, delete } => memory_round(cx, move |m| {
            m.memory_settle_held(&held.bucket.key, &held.bucket.profile, &held.notes, delete)
        }),
        // The user's own click: it confirms whether the question came up before or not.
        MemoryAction::SyncMoved(moved) => {
            if let Some(question) = moved_question(&[Moved { asked: false, ..moved }], &[]) {
                confirm_moved(question, "Cancel", window, cx);
            }
        }
        // The switch's own change starts the round.
        MemoryAction::SyncHere(key) => sync::set_memory_switch(cx, &key, true),
        MemoryAction::StopHere(key) => sync::set_memory_switch(cx, &key, false),
        // The folder picked is this device's place for it (`memory:<path>` in `pathLinks`).
        MemoryAction::Relink(key) => {
            let Some(path) = key.strip_prefix("folder:") else { return };
            crate::workspace::pick_relink(format!("memory:{path}"), cx, |cx| {
                memory_round(cx, |m| m.sync_now())
            });
        }
        MemoryAction::UseMine => memory_round(cx, |m| m.memory_use_mine()),
        MemoryAction::Replace => {
            let title = "Replace the server's notes?";
            confirm(window, cx, title, REPLACE_BODY, "Replace", "Cancel", |ok, _, cx| {
                if ok {
                    memory_round(cx, |m| m.memory_replace());
                }
            });
        }
    }
}

/// The report as plain text: codes and counts, never a path or a secret, safe to paste anywhere.
fn details(cx: &App) -> Option<String> {
    let s = sync::state(cx)?;
    Some(report::format(s.status, s.areas.as_ref(), s.note.map(|n| n.as_str())))
}

pub fn copy_details(window: &mut Window, cx: &mut App) {
    if let Some(text) = details(cx) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        flash(window, cx, "Copied");
    }
}

/// A report in the community: the details go onto the clipboard first, so it carries the state
/// that produced it.
pub fn report_bug(window: &mut Window, cx: &mut App) {
    copy_details(window, cx);
    // The button does not say that it copies.
    flash(window, cx, "Sync details copied");
    cx.open_url(COMMUNITY_DISCORD_URL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::Root;
    use crate::sync::tests::signed_in_with_sync;
    use gpui::{Keystroke, TestAppContext, VisualTestContext};
    use trunkr_sync::report::Status;
    use trunkr_ui::OverlayHost;

    fn dialogs(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| {
            OverlayHost::for_window(window, cx).map_or(0, |h| h.read(cx).dialog_count())
        })
    }

    /// What the dialog in front says of the last try.
    fn problem(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx)?;
            host.read(cx).top_dialog_problem(cx).map(str::to_owned)
        })
    }

    fn sync<T>(cx: &mut VisualTestContext, read: impl Fn(&SettingsSync) -> T) -> T {
        cx.update(|_, cx| read(cx.global::<SettingsSync>()))
    }

    #[gpui::test]
    fn setup_checks_the_passphrase_then_shows_the_key_until_it_is_saved(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        cx.update(setup);
        assert_eq!(dialogs(cx), 1);
        // A second Set up while one runs opens nothing.
        cx.update(setup);
        assert_eq!(dialogs(cx), 1);
        cx.simulate_input("short");
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 1, "too short is refused in place");
        cx.simulate_input(" but now long enough");
        cx.simulate_keystrokes("enter");
        // Not confirmed: the confirmation has the focus now.
        assert_eq!(dialogs(cx), 1);
        cx.simulate_input("short but now long enough");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(vault.lock().unwrap().blob.is_some(), "the vault went up");
        assert_eq!(sync(cx, |s| s.state.status), Status::Synced);
        assert!(!sync(cx, |s| s.busy()));
        // The recovery key: nothing but Done after "saved" takes it away.
        assert_eq!(dialogs(cx), 1);
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 1);
        // Its Copy marks it as a secret for the system's clipboard history.
        cx.simulate_keystrokes("tab enter");
        let copied = secret_clipboard::tests::marked(cx);
        assert_eq!(copied.len(), 1);
        let there = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(there.as_ref(), copied.first());
    }

    /// The account has sync from another device: a setup goes on as an unlock, whose dialog says
    /// so.
    #[gpui::test]
    fn a_setup_where_sync_is_already_goes_on_as_an_unlock(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        vault.lock().unwrap().blob = Some(("another device's".into(), 3));
        cx.update(setup);
        cx.simulate_input("a long passphrase");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("a long passphrase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let (title, body) = cx.update(|window, cx| {
            let host = OverlayHost::for_window(window, cx).unwrap();
            (host.read(cx).top_dialog_title(cx), host.read(cx).top_dialog_body(cx))
        });
        assert_eq!((dialogs(cx), title.as_deref()), (1, Some("Unlock sync")));
        assert_eq!(body.as_deref(), Some(ALREADY_SET_UP));
        assert!(sync(cx, |s| s.busy()), "the unlock runs");
        assert_eq!(vault.lock().unwrap().blob.as_ref().unwrap().1, 3, "the vault was written");
        cx.simulate_keystrokes("escape");
        assert!(dialogs(cx) == 0 && !sync(cx, |s| s.busy()));
    }

    #[gpui::test]
    fn a_flow_whose_window_closed_ends_and_shows_the_key_in_another(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        let other = cx.add_window(|window, cx| Root(OverlayHost::install(window, cx)));
        cx.update(|window, _| window.activate_window());
        cx.update(setup);
        cx.simulate_input("a long passphrase");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("a long passphrase");
        // The flow runs on Enter; its answer lands only once the window is gone.
        let first = cx.update(|window, _| window.window_handle());
        cx.dispatch_keystroke(first, Keystroke::parse("enter").unwrap());
        assert!(vault.lock().unwrap().blob.is_some(), "the vault went up");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(!cx.cx.update(|cx| cx.global::<SettingsSync>().busy()), "the flow never ended");
        let shown = other.update(&mut cx.cx, |root, _, cx| root.0.read(cx).dialog_count());
        assert_eq!(shown.unwrap(), 1, "the recovery key went with the window");
    }

    #[gpui::test]
    fn a_flow_whose_window_closed_on_its_dialog_ends(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        // Another window, so the app does not quit with the first.
        let _other = cx.add_window(|window, cx| Root(OverlayHost::install(window, cx)));
        cx.update(setup);
        assert!(sync(cx, |s| s.busy()));
        // The passphrase dialog goes with its window, unanswered.
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(!cx.cx.update(|cx| cx.global::<SettingsSync>().busy()), "the flow outlived it");
        assert!(vault.lock().unwrap().blob.is_none());
    }

    #[gpui::test]
    fn a_failed_unlock_on_a_fresh_device_offers_the_reset(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(unlock);
        assert_eq!(dialogs(cx), 1);
        cx.simulate_keystrokes("enter");
        assert_eq!(dialogs(cx), 1, "an empty secret is refused in place");
        cx.simulate_input("some passphrase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1, "it stays for another try");
        let why = "Could not unlock. Check your passphrase or recovery key";
        assert_eq!(problem(cx).as_deref(), Some(why));
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 0);
        assert!(sync(cx, |s| s.unlock_failed && !s.busy()));
        let shown = sync(cx, |s| trunkr_sync::copy::section(&s.state, false, s.unlock_failed));
        assert!(shown.reset);
    }

    #[gpui::test]
    fn an_unlock_that_failed_offline_gets_unlock_back_and_offers_no_reset(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        vault.lock().unwrap().down = true;
        cx.update(unlock);
        cx.simulate_input("some passphrase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(sync(cx, |s| s.state.status), Status::Offline);
        assert!(!sync(cx, |s| s.unlock_failed), "the secret may well be right");
        assert_eq!(problem(cx).as_deref(), Some("Server unreachable. Check your connection"));
        cx.simulate_keystrokes("escape");
        vault.lock().unwrap().down = false;
        cx.update(sync_now);
        cx.run_until_parked();
        assert!(!sync(cx, |s| s.busy()));
        let shown = sync(cx, |s| trunkr_sync::copy::section(&s.state, false, s.unlock_failed));
        assert!(shown.unlock && !shown.reset);
    }

    #[gpui::test]
    fn an_unlock_no_server_could_answer_offers_no_reset(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| {
            cx.update_global::<account::Account, _>(|a, _| a.state.status = AuthStatus::Offline)
        });
        cx.update(unlock);
        cx.simulate_input("some passphrase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(problem(cx).as_deref(), Some("Server unreachable. Check your connection"));
        cx.simulate_keystrokes("escape");
        assert!(!sync(cx, |s| s.unlock_failed || s.busy()));
    }

    /// The server ended this device's session, as another device asked it to: neither the
    /// passphrase nor the connection is to blame, and a reset would help nothing.
    #[gpui::test]
    fn an_unlock_whose_session_ended_says_to_sign_in_again(cx: &mut TestAppContext) {
        let (vault, _dir, cx) = signed_in_with_sync(cx);
        vault.lock().unwrap().ended = true;
        cx.update(unlock);
        // The first try hears of it, the second one has no session to ask with.
        for typed in ["some passphrase", " once more"] {
            cx.simulate_input(typed);
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(problem(cx).as_deref(), Some("Sign in again"));
            assert!(!sync(cx, |s| s.unlock_failed));
        }
        cx.simulate_keystrokes("escape");
        assert!(!sync(cx, |s| s.busy()));
    }

    /// #652: signed in through a provider, an account that has a password confirms the reset with
    /// it, not in the browser: the provider sign-in proved no password.
    #[gpui::test]
    fn a_reset_asks_a_provider_session_of_a_password_account_for_the_password(
        cx: &mut TestAppContext,
    ) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(|_, cx| {
            cx.update_global::<account::Account, _>(|a, _| {
                a.state.provider = Some("google".into());
                a.state.has_password = Some(true);
            })
        });
        cx.update(reset);
        cx.simulate_keystrokes("tab enter");
        // The new passphrase and its confirmation, then the account password.
        for typed in ["a long passphrase", "a long passphrase", "the-account-password"] {
            cx.simulate_input(typed);
            cx.simulate_keystrokes("enter");
        }
        cx.run_until_parked();
        // The reset ran (the fake server has no reset route), and the password's dialog says so.
        assert_eq!(dialogs(cx), 1);
        let ran = setup_error_text(Flow::Reset, SetupError::Network);
        assert_eq!(problem(cx), Some(ran));
        assert!(sync(cx, |s| s.busy()), "the flow waits for another try");
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 0);
        assert!(!sync(cx, |s| s.busy()));
    }

    /// A new passphrase that is the account password is refused where another can be typed: the
    /// passphrase dialog comes back, and the reset goes on from there.
    #[gpui::test]
    fn a_reset_with_the_account_password_asks_for_another_passphrase(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(reset);
        cx.simulate_keystrokes("tab enter");
        for typed in ["one long password", "one long password", "one long password"] {
            cx.simulate_input(typed);
            cx.simulate_keystrokes("enter");
        }
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 1);
        let why = setup_error_text(Flow::Reset, SetupError::PassphraseIsPassword);
        assert_eq!(problem(cx), Some(why));
        assert!(sync(cx, |s| s.busy()), "the reset goes on");
        // Typed there twice, another one gets to the account password again.
        for typed in ["another passphrase", "another passphrase", "one long password"] {
            cx.simulate_input(typed);
            cx.simulate_keystrokes("enter");
        }
        cx.run_until_parked();
        // The fake server has no reset route: the reset itself was tried.
        assert_eq!(problem(cx), Some(setup_error_text(Flow::Reset, SetupError::Network)));
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 0);
        assert!(!sync(cx, |s| s.busy()));
    }

    #[gpui::test]
    fn a_cancelled_flow_frees_the_lock(cx: &mut TestAppContext) {
        let (_, _dir, cx) = signed_in_with_sync(cx);
        cx.update(setup);
        cx.simulate_keystrokes("escape");
        assert_eq!(dialogs(cx), 0);
        assert!(!sync(cx, |s| s.busy()));
    }
}
