//! Settings › Account's Trunkr account: who is signed in and how, with the "Sign-in methods" and
//! "Devices" (#634) folded under it. These are pulled fresh from the server when the page opens,
//! when another account signs in, and after every change. The flows behind the buttons are
//! `account_dialogs`'.

use gpui::{AnyElement, App, Context, Div, Subscription, Window, div, prelude::*, px};
use trunkr_account::AuthStatus;
use trunkr_account::contract::Code;
use trunkr_account::copy::{
    DeviceRow, MethodAction, MethodRow, Mode, address_unconfirmed, device_rows, method_rows,
    methods_error_text, premium_row, status_line, totp_row,
};
use trunkr_account::manager::{Device, Methods};
use trunkr_account::state::Premium;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{Button, ButtonVariant, Size, Tip, chrome, hsla};

use super::settings::{
    card, cards, fold_row, heading, icheck, irow, note_row, row, row_box, spot, value,
};
use super::settings_admin::list_row;
use crate::account;

pub(super) struct AccountPage {
    /// `None` until the server answered.
    methods: Option<Methods>,
    devices: Vec<Device>,
    /// The providers the server offers a sign-in through.
    offered: Vec<&'static str>,
    error: Option<&'static str>,
    /// A change runs: the buttons wait for it.
    busy: bool,
    /// The methods, and the devices, are unfolded.
    methods_open: bool,
    devices_open: bool,
    /// The account the lists are of.
    email: Option<String>,
    /// Each load's number: an answer for an older one is dropped.
    load_seq: u64,
    _account: Subscription,
}

impl AccountPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        // Another account (or none) from now on: its lists, not the last one's.
        let account = cx.observe_global::<account::Account>(|page: &mut Self, cx| {
            let email = account::state(cx).email;
            if email != page.email {
                page.email = email;
                page.methods = None;
                page.devices.clear();
                page.load(cx);
            }
            cx.notify();
        });
        let mut page = AccountPage {
            methods: None,
            devices: Vec::new(),
            offered: Vec::new(),
            error: None,
            busy: false,
            methods_open: false,
            devices_open: false,
            email: account::state(cx).email,
            load_seq: 0,
            _account: account,
        };
        page.load(cx);
        page
    }

    /// Both lists and the offered providers, fresh. Signed out, nothing is asked.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.load_seq += 1;
        if self.email.is_none() {
            return cx.notify();
        }
        // "Loading…" again, not what the last try said.
        self.error = None;
        let seq = self.load_seq;
        let methods = account::run(cx, |m| m.account_methods());
        let devices = account::run(cx, |m| m.devices());
        let offered = account::run(cx, |m| m.oauth_providers());
        cx.spawn(async move |this, cx| {
            let methods = methods.await.unwrap_or(Err(Code::Network));
            let devices = devices.await.unwrap_or(Err(Code::Network));
            let offered = offered.await.unwrap_or_default();
            this.update(cx, |page, cx| {
                if seq != page.load_seq {
                    return;
                }
                page.error =
                    methods.as_ref().err().or(devices.as_ref().err()).map(methods_error_text);
                if let Ok(m) = methods {
                    page.methods = Some(m);
                }
                if let Ok(d) = devices {
                    page.devices = d;
                }
                page.offered = offered;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A list was folded or, with `open`, unfolded: one that could not be read is asked for again.
    fn turned(&mut self, open: bool, cx: &mut Context<Self>) {
        if open && self.error.is_some() {
            self.load(cx);
        }
        cx.notify();
    }

    /// Runs one of `account_dialogs`' flows; the lists come back fresh once it is over.
    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        flow: impl FnOnce(Box<dyn FnOnce(&mut App)>, &mut Window, &mut App),
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let page = cx.weak_entity();
        let done = Box::new(move |cx: &mut App| {
            page.update(cx, |p, cx| {
                p.busy = false;
                p.load(cx);
            })
            .ok();
        });
        flow(done, window, cx);
    }

    fn method_row(&self, i: usize, row: MethodRow, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let label = match row.action {
            MethodAction::SetPassword => "Set\u{2026}",
            MethodAction::ChangePassword => "Change\u{2026}",
            MethodAction::Add => "Add\u{2026}",
            MethodAction::Remove => "Remove\u{2026}",
        };
        let (action, provider) = (row.action, row.provider);
        let button = Button::new(("set-method", i), label)
            .size(Size::Compact)
            .disabled(self.busy || row.blocked.is_some())
            .on_press(cx.listener(move |page, _, window, cx| {
                page.change(window, cx, move |done, window, cx| match (action, provider) {
                    (MethodAction::SetPassword, _) => {
                        crate::account_dialogs::set_password(false, window, cx, done)
                    }
                    (MethodAction::ChangePassword, _) => {
                        crate::account_dialogs::set_password(true, window, cx, done)
                    }
                    (MethodAction::Add, Some(p)) => {
                        crate::account_dialogs::add_provider(p, window, cx, done)
                    }
                    (MethodAction::Remove, Some(p)) => {
                        crate::account_dialogs::remove_provider(p, window, cx, done)
                    }
                    _ => done(cx),
                })
            }));
        // The last way in: the button is off, and its tooltip says why.
        let control = match row.blocked {
            Some(why) => Tip::new(("set-method-why", i), why, button).into_any_element(),
            None => button.into_any_element(),
        };
        // The sign-in card's logos (#708); the password's lock keeps the names in line.
        let lead = match provider {
            Some(p) => crate::icons::provider_logo(p, &t),
            None => crate::icons::icon(crate::icons::LOCK, crate::icons::LOGO)
                .text_color(hsla(t.text_dim))
                .debug_selector(|| "password-lock".into())
                .into_any_element(),
        };
        list_row(Some(lead), row.label.into(), row.status, false, control, &t)
    }

    fn device_row(&self, row: DeviceRow, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let id = row.id;
        let button = (!row.current).then(|| {
            Button::new(("set-device-out", id as usize), "Sign out")
                .size(Size::Compact)
                .disabled(self.busy)
                .on_press(cx.listener(move |page, _, window, cx| {
                    page.change(window, cx, move |done, window, cx| {
                        crate::account_dialogs::sign_out_device(id, window, cx, done)
                    })
                }))
        });
        list_row(None, row.name, row.detail, false, div().children(button), &t)
    }

    /// How many of `row`'s rows there are, once the server answered.
    fn count(&self, of: impl Fn(&Methods) -> usize) -> String {
        self.methods.as_ref().map(|m| of(m).to_string()).unwrap_or_default()
    }

    /// The ways in, folded: Settings opens on who is signed in, not on lists.
    fn methods_part(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let used = self.count(|m| m.providers.len() + usize::from(m.password));
        let page = cx.weak_entity();
        let press = move |_: &mut Window, cx: &mut App| {
            let _ = page.update(cx, |page, cx| {
                page.methods_open = !page.methods_open;
                page.turned(page.methods_open, cx);
            });
        };
        let mut rows =
            vec![fold_row("set-account-methods", value(used, t), self.methods_open, t, press)];
        if self.methods_open {
            match self.methods.clone() {
                None => rows.push(note_row(self.waiting(), t)),
                Some(m) => rows.extend(
                    method_rows(&m, &self.offered, account::date_label)
                        .into_iter()
                        .enumerate()
                        .map(|(i, row)| self.method_row(i, row, cx)),
                ),
            }
        }
        rows
    }

    /// Where the account is signed in, folded, and the way out everywhere else.
    fn devices_part(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let known = !self.devices.is_empty();
        let count = if known { self.devices.len().to_string() } else { String::new() };
        let page = cx.weak_entity();
        let press = move |_: &mut Window, cx: &mut App| {
            let _ = page.update(cx, |page, cx| {
                page.devices_open = !page.devices_open;
                page.turned(page.devices_open, cx);
            });
        };
        let mut rows =
            vec![fold_row("set-account-devices", value(count, t), self.devices_open, t, press)];
        if !self.devices_open {
            return rows;
        }
        if !known {
            rows.push(note_row(self.waiting(), t));
        }
        let devices = device_rows(&self.devices, account::used_label);
        rows.extend(devices.into_iter().map(|row| self.device_row(row, cx)));
        if self.devices.iter().any(|d| !d.current) {
            let everywhere = Button::new("set-devices-others", "Sign out everywhere else")
                .size(Size::Compact)
                .disabled(self.busy)
                .on_press(cx.listener(|page, _, window, cx| {
                    page.change(window, cx, |done, window, cx| {
                        crate::account_dialogs::sign_out_other_devices(window, cx, done)
                    })
                }));
            rows.push(row_box().child(everywhere).into_any_element());
        }
        rows
    }

    fn waiting(&self) -> &'static str {
        self.error.unwrap_or("Loading\u{2026}")
    }
}

impl Render for AccountPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (methods, devices) = match self.email {
            Some(_) => (self.methods_part(&t, cx), self.devices_part(&t, cx)),
            None => Default::default(),
        };
        trunkr_account(methods, devices, &t, cx)
    }
}

/// The Trunkr account: one line and Sign in while signed out; who and how while signed in, with the
/// `methods` and `devices` rows among the others.
fn trunkr_account(
    methods: Vec<AnyElement>,
    devices: Vec<AnyElement>,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let state = crate::account::state(cx);
    let title = heading("Trunkr account", true, t);
    if state.status == AuthStatus::LoggedOut {
        let sign_in = Button::new("set-account-signin", "Sign in")
            .size(Size::Compact)
            .variant(ButtonVariant::Primary)
            .on_press(|_, window, cx| crate::account_card::open(Mode::Login, window, cx));
        return div().child(title).child(card(vec![irow("set-account-signedout", sign_in, t)], t));
    }
    let email = state.email.clone().unwrap_or_else(|| "\u{2026}".into());
    let logout = Button::new("set-account-logout", "Sign out\u{2026}")
        .size(Size::Compact)
        .on_press(|_, window, cx| crate::account::ask_logout(window, cx));
    let delete = Button::new("set-account-delete", "Delete\u{2026}")
        .size(Size::Compact)
        .on_press(|_, window, cx| crate::account_dialogs::delete_account(window, cx));
    // Unknown profile (offline, an older server): a placeholder, and nothing to change,
    // as the server cannot take a change now anyway.
    let known = state.username.is_some();
    let initial = state.username.clone().flatten().unwrap_or_default();
    let change =
        Button::new("set-account-username-change", row_of("set-account-username-change").label)
            .size(Size::Compact)
            .disabled(!known)
            .on_press(move |_, window, cx| {
                crate::account_dialogs::username(true, &initial, window, cx)
            });
    // Who (the leaderboard name over the email), and whether the server answers.
    let m = crate::account::button_model(cx);
    let under = match &state.username {
        Some(None) => "No username yet".into(),
        // The name itself is the address while no other is known.
        _ if m.name == email => String::new(),
        _ => email,
    };
    // With Premium (#695): the ring, whose tooltip says which Premium and its term, and
    // a small label beside the name.
    let ring = m.premium.as_ref().map(|_| "set-account-ring");
    let avatar = crate::account::avatar(m.initial, ring, 32.0, tokens::UI_FONT_MD, t);
    let avatar = match m.premium.clone() {
        Some(line) => {
            Tip::new("set-account-premium-tip", line, avatar).flex_none().into_any_element()
        }
        None => avatar.into_any_element(),
    };
    let name = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .child(m.name)
        .children(m.premium.is_some().then(|| crate::account::premium_label(t)));
    let words =
        div().min_w(px(0.0)).flex().flex_col().gap(px(2.0)).child(name).child(
            div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(under),
        );
    let (online, tip) = status_line(&state, crate::account::reached(cx));
    let online = Tip::new("set-account-online", tip, value(online, t));
    let identity = row_box()
        .justify_between()
        .child(div().flex().items_center().gap(px(12.0)).min_w(px(0.0)).child(avatar).child(words))
        .child(div().flex_none().flex().items_center().gap(px(8.0)).child(online).child(change));
    // Shown = not hidden.
    let shown = !state.leaderboard_hidden.unwrap_or(false);
    let leaderboard =
        icheck("set-account-leaderboard", shown, crate::account_dialogs::set_leaderboard)
            .disabled(!known);
    let unsupported =
        cx.try_global::<crate::account::Account>().is_some_and(|a| a.totp_unsupported);
    let totp = totp_row(&state, unsupported);
    let totp_ctrl = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(value(totp.status, t))
        .when(totp.enable_shown, |d| {
            d.child(
                Button::new("set-totp-enable", "Set up\u{2026}")
                    .size(Size::Compact)
                    .variant(ButtonVariant::Standard)
                    .disabled(totp.enable_disabled)
                    .on_press(|_, window, cx| crate::account_dialogs::enable_totp(window, cx)),
            )
        })
        .when(totp.disable_shown, |d| {
            d.child(
                Button::new("set-totp-disable", "Turn off\u{2026}")
                    .size(Size::Compact)
                    .on_press(|_, window, cx| crate::account_dialogs::disable_totp(window, cx)),
            )
        });
    // Two-factor's line says what holds it back when something does.
    let r = row_of("set-totp");
    let two_factor = row(r.label, totp.note.or(r.desc), r.tip.map(|tip| (r.id, tip)), totp_ctrl, t);
    // Who it is, how to get in, and the ways out.
    let mut who = vec![spot("set-account-username-change", identity)];
    who.extend(state.premium.as_ref().map(|p| premium_part(p, t)));
    who.push(leaderboard.into_any_element());
    let mut ways_in = vec![spot(r.id, two_factor)];
    ways_in.extend(methods);
    ways_in.extend(devices);
    let ways_out =
        vec![irow("set-account-logout", logout, t), irow("set-account-delete", delete, t)];
    // #635: until the address is confirmed, one quiet line above the account, with Send again.
    let unconfirmed = address_unconfirmed(&state).then(|| {
        let again = Button::new("set-account-confirm", "Send again")
            .size(Size::Compact)
            .on_press(|_, window, cx| crate::account_dialogs::resend_confirmation(window, cx));
        card(vec![irow("set-account-confirm", again, t)], t).mb(px(tokens::SPACE_SM))
    });
    let groups = cards(vec![who, ways_in, ways_out], t);
    div().child(title).children(unconfirmed).child(groups)
}

/// Premium (#636): what the server says and one line when there is one. With Premium its term;
/// without it, Redeem code (#695: a code is for an account that has none).
fn premium_part(p: &Premium, t: &ChromeTheme) -> AnyElement {
    let shown = premium_row(p, crate::account::date_label);
    let redeem = (!p.active).then(|| {
        let redeem = Button::new("set-premium-redeem", "Redeem code\u{2026}")
            .size(Size::Compact)
            .on_press(|_, window, cx| crate::account_dialogs::redeem_code(window, cx));
        div().debug_selector(|| "set-premium-redeem".into()).child(redeem)
    });
    let term = shown.term.map(|term| value(term, t).debug_selector(|| "set-premium-term".into()));
    let ctrl = div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(value(shown.status, t).text_color(hsla(t.text)))
        .children(term)
        .children(redeem);
    let note =
        shown.note.map(|line| value(line, t).px(px(tokens::SPACE_LG)).pb(px(tokens::SPACE_MD)));
    div().child(irow("set-account-premium", ctrl, t)).children(note).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::{resp, session_with, settle, setup};
    use gpui::TestAppContext;
    use serde_json::json;

    fn methods() -> serde_json::Value {
        json!({ "password": true, "providers": [{ "provider": "google", "linkedAt": 1 }] })
    }

    #[gpui::test]
    fn the_page_lists_the_ways_in_and_the_devices_and_reloads_after_a_change(
        cx: &mut TestAppContext,
    ) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            "/v1/account/methods" => resp(200, methods()),
            "/v1/sessions" => resp(
                200,
                json!({ "sessions": [
                    { "id": 1, "device": "Mac", "lastUsedAt": 1, "current": true },
                    { "id": 2, "device": null, "lastUsedAt": 1, "current": false }
                ] }),
            ),
            "/v1/oauth/providers" => resp(200, json!({ "providers": ["google", "github"] })),
            _ => resp(200, json!({ "ok": true })),
        });
        let f = fake.clone();
        let lists = move || f.calls().iter().filter(|c| c.path == "/v1/sessions").count();
        let page = cx.update(|_, cx| cx.new(AccountPage::new));
        cx.run_until_parked();
        assert_eq!(lists(), 0, "signed out: nothing is asked");
        cx.update(|_, cx| account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)))
            .detach();
        settle(cx, |cx| account::state(cx).status == AuthStatus::LoggedIn);
        cx.run_until_parked();
        let read = page.clone();
        let shown = cx.update(move |_, cx| {
            let p = read.read(cx);
            (p.methods.clone(), p.devices.len(), p.offered.clone(), p.error)
        });
        let methods = shown.0.expect("the methods are there");
        assert_eq!((methods.password, methods.providers.len()), (true, 1));
        assert_eq!((shown.1, shown.2, shown.3), (2, vec!["google", "github"], None));
        // Signing the other device out reads the lists again.
        page.update_in(cx, |p, window, cx| {
            p.change(window, cx, |done, window, cx| {
                crate::account_dialogs::sign_out_device(2, window, cx, done)
            })
        });
        cx.run_until_parked();
        assert!(fake.calls().iter().any(|c| c.path == "/v1/sessions/2/revoke"));
        assert_eq!(lists(), 2);
        assert!(cx.update(|_, cx| !page.read(cx).busy));
    }

    /// Lists that could not be read are asked for again when one is unfolded, not when it is folded.
    #[gpui::test]
    fn unfolding_a_list_that_failed_reads_it_again(cx: &mut TestAppContext) {
        let down = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let gone = down.clone();
        let (_, _dir, cx) = setup(cx, move |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            _ if gone.load(std::sync::atomic::Ordering::Relaxed) => resp(502, json!({})),
            "/v1/account/methods" => resp(200, methods()),
            "/v1/sessions" => resp(200, json!({ "sessions": [] })),
            "/v1/oauth/providers" => resp(200, json!({ "providers": [] })),
            _ => resp(200, json!({ "ok": true })),
        });
        cx.update(|_, cx| account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)))
            .detach();
        settle(cx, |cx| account::state(cx).status == AuthStatus::LoggedIn);
        let page = cx.update(|_, cx| cx.new(AccountPage::new));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| page.read(cx).error.is_some()));
        down.store(false, std::sync::atomic::Ordering::Relaxed);
        page.update(cx, |p, cx| p.turned(false, cx));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| page.read(cx).methods.is_none()), "folding it asked");
        page.update(cx, |p, cx| p.turned(true, cx));
        assert_eq!(cx.update(|_, cx| page.read(cx).waiting()), "Loading\u{2026}");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| page.read(cx).methods.is_some()));
    }

    /// #708: each way in shows the sign-in card's logo (the password a lock) before its name,
    /// one column of the same size, so the names line up.
    #[gpui::test]
    fn every_way_in_has_its_logo_before_its_name(cx: &mut TestAppContext) {
        let (_, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => session_with(json!({ "username": "ann" })),
            "/v1/account/methods" => resp(200, methods()),
            "/v1/sessions" => resp(200, json!({ "sessions": [] })),
            "/v1/oauth/providers" => resp(200, json!({ "providers": ["google", "github"] })),
            _ => resp(200, json!({ "ok": true })),
        });
        cx.update(|_, cx| account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)))
            .detach();
        settle(cx, |cx| account::state(cx).status == AuthStatus::LoggedIn);
        let (page, cx) = cx.add_window_view(|_, cx| AccountPage::new(cx));
        cx.run_until_parked();
        page.update(cx, |p, _| p.methods_open = true);
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let mut drawn =
            |s: &'static str| cx.debug_bounds(s).unwrap_or_else(|| panic!("{s} is not drawn"));
        let [lock, google, github] =
            ["password-lock", "provider-logo-google", "provider-logo-github"].map(&mut drawn);
        assert_eq!((google.left(), github.left()), (lock.left(), lock.left()));
        assert_eq!((google.size, github.size), (lock.size, lock.size));
        assert!(lock.bottom() <= google.top() && google.bottom() <= github.top());
        // Google's in its own colours, as on the card.
        assert!(cx.update(|_, cx| crate::icons::drawn_in_its_colours("google", cx)));
    }
}
