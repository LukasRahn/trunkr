//! Settings › Admin: the accounts with Disable / Enable and Sign out, the invite codes, and the
//! step-up cards the server asks for. Only an admin's panel lists the page, and that is UI gating
//! only: the server authorizes every call, and the lists are always pulled fresh from it.

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Entity, SharedString, Subscription, Window,
    div, prelude::*, px,
};
use trunkr_account::contract::Code;
use trunkr_account::copy::{
    admin_counts, admin_error_text, admin_needs_totp, admin_user_meta, invite_meta, step_up,
};
use trunkr_account::manager::{AdminInvite, AdminUser, system_clock};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{
    Button, ButtonVariant, Select, SelectEvent, Size, Tip, chrome, confirm, hsla, info_tip,
};

use super::settings::{card, row};
use crate::account;

/// How many invite codes one Create makes.
const COUNTS: [u32; 3] = [1, 5, 10];

pub(super) struct AdminPage {
    users: Vec<AdminUser>,
    invites: Vec<AdminInvite>,
    users_error: Option<&'static str>,
    invites_error: Option<&'static str>,
    /// Codes just made: shown this once (only their hashes are stored), gone with the panel.
    new_codes: Vec<String>,
    /// The server's last answer was `reauth-required`: Confirm… shows.
    reauth: bool,
    /// The server's last answer was `mfa-required`.
    mfa_missing: bool,
    creating: bool,
    confirming: bool,
    /// Each load's number: an answer for an older one is dropped.
    load_seq: u64,
    count: Entity<Select>,
    users_open: bool,
    invites_open: bool,
    _subscription: Subscription,
}

fn now() -> i64 {
    system_clock()()
}

impl AdminPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let labels = COUNTS.iter().map(|n| SharedString::from(n.to_string())).collect();
        let count = cx.new(|cx| Select::new(Size::Compact, labels, 0, cx));
        let subscription = cx.subscribe(&count, |_, _, _: &SelectEvent, cx| cx.notify());
        let mut page = AdminPage {
            users: Vec::new(),
            invites: Vec::new(),
            users_error: None,
            invites_error: None,
            new_codes: Vec::new(),
            reauth: false,
            mfa_missing: false,
            creating: false,
            confirming: false,
            load_seq: 0,
            count,
            users_open: true,
            invites_open: false,
            _subscription: subscription,
        };
        page.load(cx);
        page
    }

    /// The step-up cards follow the server's last answers; no answer (offline) keeps them.
    fn reflect(&mut self, codes: &[Option<&Code>]) {
        if let Some((reauth, mfa_missing)) = step_up(codes) {
            self.reauth = reauth;
            self.mfa_missing = mfa_missing;
        }
    }

    /// Both lists, fresh from the server: when the page opens and after every change.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.load_seq += 1;
        let seq = self.load_seq;
        let invites = account::run(cx, |m| m.admin_invite_list());
        let users = account::run(cx, |m| m.admin_user_list());
        cx.spawn(async move |this, cx| {
            let invites = invites.await.unwrap_or(Err(Code::Network));
            let users = users.await.unwrap_or(Err(Code::Network));
            this.update(cx, |page, cx| {
                if seq != page.load_seq {
                    return;
                }
                page.reflect(&[invites.as_ref().err(), users.as_ref().err()]);
                page.invites_error = invites.as_ref().err().map(admin_error_text);
                page.users_error = users.as_ref().err().map(admin_error_text);
                if let Ok(list) = invites {
                    page.invites = list;
                }
                if let Ok(list) = users {
                    page.users = list;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn create_invites(&mut self, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        self.creating = true;
        cx.notify();
        let n = COUNTS.get(self.count.read(cx).selected()).copied().unwrap_or(1);
        let task = account::run(cx, move |m| m.admin_invite_create(n));
        cx.spawn(async move |this, cx| {
            let r = task.await.unwrap_or(Err(Code::Network));
            this.update(cx, |page, cx| {
                page.creating = false;
                page.reflect(&[r.as_ref().err()]);
                match r {
                    Ok(codes) => {
                        page.invites_error = None;
                        page.new_codes = codes;
                        page.invites_open = true;
                        page.load(cx);
                    }
                    Err(code) => page.invites_error = Some(admin_error_text(&code)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// After a change to an account: its error line, the step-up cards, the lists again.
    fn changed(&mut self, r: Result<(), Code>, cx: &mut Context<Self>) {
        self.reflect(&[r.as_ref().err()]);
        self.users_error = r.err().as_ref().map(admin_error_text);
        self.load(cx);
    }

    fn set_disabled(
        &mut self,
        u: &AdminUser,
        disabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = u.id;
        let page = cx.weak_entity();
        let run = move |cx: &mut gpui::App| {
            let task = account::run(cx, move |m| m.admin_user_set_disabled(id, disabled));
            cx.spawn(async move |cx| {
                let r = task.await.unwrap_or(Err(Code::Network));
                page.update(cx, |p, cx| p.changed(r, cx)).ok();
            })
            .detach();
        };
        if !disabled {
            return run(cx);
        }
        confirm(
            window,
            cx,
            format!("Disable {}?", u.email),
            "The account is signed out everywhere and cannot sign in until re-enabled.",
            "Disable",
            "Cancel",
            move |ok, _, cx| {
                if ok {
                    run(cx)
                }
            },
        );
    }

    fn revoke(&mut self, u: &AdminUser, window: &mut Window, cx: &mut Context<Self>) {
        let id = u.id;
        let page = cx.weak_entity();
        confirm(
            window,
            cx,
            format!("Sign out {} everywhere?", u.email),
            "All of this account\u{2019}s sessions are revoked; its devices return to the sign-in \
             screen within minutes.",
            "Sign out everywhere",
            "Cancel",
            move |ok, _, cx| {
                if !ok {
                    return;
                }
                let task = account::run(cx, move |m| m.admin_revoke_sessions(id));
                cx.spawn(async move |cx| {
                    let r = task.await.unwrap_or(Err(Code::Network));
                    page.update(cx, |p, cx| p.changed(r, cx)).ok();
                })
                .detach();
            },
        );
    }

    fn confirm_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming {
            return;
        }
        self.confirming = true;
        cx.notify();
        let page = cx.weak_entity();
        crate::account_dialogs::confirm_admin(window, cx, move |confirmed, _, cx| {
            page.update(cx, |p, cx| {
                p.confirming = false;
                if confirmed {
                    p.load(cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn user_row(
        &self,
        u: &AdminUser,
        own: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let meta = admin_user_meta(u, now(), crate::account::date_label);
        let mut buttons = div().flex().flex_none().gap(px(6.0));
        if !own {
            // The admin's own row has no actions: Log out covers it, and the server refuses both.
            let (target, disabled) = (u.clone(), u.disabled);
            buttons = buttons.child(
                Button::new(
                    ("admin-toggle", u.id as usize),
                    if disabled { "Enable" } else { "Disable" },
                )
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(cx.listener(move |p, _, window, cx| {
                    p.set_disabled(&target, !disabled, window, cx)
                })),
            );
            if !disabled {
                let target = u.clone();
                buttons = buttons.child(Tip::new(
                    ("admin-revoke-tip", u.id as usize),
                    "Revoke all of this account\u{2019}s sessions",
                    Button::new(("admin-revoke", u.id as usize), "Sign out")
                        .size(Size::Compact)
                        .variant(ButtonVariant::Ghost)
                        .on_press(
                            cx.listener(move |p, _, window, cx| p.revoke(&target, window, cx)),
                        ),
                ));
            }
        }
        list_row(None, u.email.clone(), meta, false, buttons, t)
    }

    fn fold(
        &self,
        id: &'static str,
        title: &'static str,
        count: String,
        open: bool,
        cx: &mut Context<Self>,
        toggle: fn(&mut Self),
    ) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .id(id)
            .mb(px(8.0))
            .mx(px(2.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(move |p, _: &ClickEvent, _, cx| {
                toggle(p);
                cx.notify();
            }))
            .child(if open { "\u{25be}" } else { "\u{25b8}" })
            .child(title.to_owned())
            .when(!count.is_empty(), |d| {
                d.child(div().font_weight(gpui::FontWeight::NORMAL).child(count))
            })
    }
}

/// An account or invite row: a logo if it has one (#708), the name, a meta line that gives way
/// first, buttons.
pub(super) fn list_row(
    lead: Option<AnyElement>,
    name: String,
    meta: String,
    mono: bool,
    buttons: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    // An email or a code: one row each, so it names the row.
    let id = gpui::ElementId::Name(name.clone().into());
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(9.0))
        .children(lead)
        .child(
            trunkr_ui::cut_text((id.clone(), "name"), name)
                .flex_none()
                .max_w(px(260.0))
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text))
                .when(mono, |d| d.font_family(trunkr_ui::mono_font())),
        )
        .child(
            trunkr_ui::cut_text((id, "meta"), meta)
                .flex_1()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim)),
        )
        .child(buttons)
        .into_any_element()
}

fn error_row(text: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(9.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.danger))
        .child(text)
        .into_any_element()
}

fn note_row(text: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(9.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(text)
        .into_any_element()
}

impl Render for AdminPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let state = account::state(cx);
        let own = state.email.clone();
        let mut page = div().flex().flex_col();
        let mut first = true;
        if self.reauth {
            first = false;
            let confirm = Button::new("set-admin-confirm", "Confirm\u{2026}")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .disabled(self.confirming)
                .on_press(cx.listener(|p, _, window, cx| p.confirm_identity(window, cx)));
            let text = div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child("Confirm it\u{2019}s you to use admin actions.")
                .child(info_tip(
                    "set-admin-confirm-tip",
                    "Admin actions need a sign-in with your password and your two-factor code from \
                     the last 30 minutes.",
                ));
            let body = div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(14.0))
                .py(px(12.0))
                .child(text)
                .child(confirm);
            page = page.child(card(vec![body.into_any_element()], &t));
        }
        if admin_needs_totp(&state, self.mfa_missing) {
            let text = div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(14.0))
                .py(px(12.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child("Admin actions need two-factor. Turn it on in Trunkr account.")
                .child(info_tip(
                    "set-admin-totp-tip",
                    "The server refuses every admin request from an account without two-factor \
                     authentication, and asks for a fresh sign-in with the code every 30 minutes.",
                ));
            page = page.child(
                div()
                    .when(!first, |d| d.mt(px(12.0)))
                    .child(card(vec![text.into_any_element()], &t)),
            );
        }
        let (invites_n, users_n) = admin_counts(&self.invites, &self.users, now());
        page = page.child(self.fold(
            "admin-users-fold",
            "Accounts",
            users_n,
            self.users_open,
            cx,
            |p| p.users_open = !p.users_open,
        ));
        if self.users_open {
            let mut rows: Vec<AnyElement> =
                self.users_error.map(|e| error_row(e, &t)).into_iter().collect();
            for u in &self.users {
                let is_own = own.as_deref() == Some(u.email.as_str());
                rows.push(self.user_row(u, is_own, &t, cx));
            }
            if rows.is_empty() {
                rows.push(note_row("No accounts.", &t));
            }
            page = page.child(card(rows, &t));
        }
        // 26 px between two folds (`.st-fold + .st-fold`), none above the first.
        let invites = self.fold(
            "admin-invites-fold",
            "Invite codes",
            invites_n,
            self.invites_open,
            cx,
            |p| p.invites_open = !p.invites_open,
        );
        page = page.child(div().mt(px(26.0)).child(invites));
        if self.invites_open {
            let create = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(64.0)).child(self.count.clone()))
                .child(
                    Button::new("set-admin-invite-create", "Create")
                        .size(Size::Compact)
                        .variant(if self.reauth {
                            ButtonVariant::Standard
                        } else {
                            ButtonVariant::Primary
                        })
                        .disabled(self.creating)
                        .on_press(cx.listener(|p, _, _, cx| p.create_invites(cx))),
                );
            let mut rows = vec![row(
                "Create invite codes",
                Some("Shown only once. Copy it right away."),
                Some((
                    "set-admin-invite-tip",
                    "Signup is open, so this is only for handing someone access directly. Only \
                     its hash is stored.",
                )),
                create,
                &t,
            )];
            for (i, code) in self.new_codes.iter().enumerate() {
                let text = code.clone();
                let copy = Button::new(("admin-invite-copy", i), "Copy")
                    .size(Size::Compact)
                    .on_press(move |_, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        trunkr_ui::toast(window, cx, "Copied");
                    });
                rows.push(list_row(None, code.clone(), String::new(), true, copy, &t));
            }
            rows.extend(self.invites_error.map(|e| error_row(e, &t)));
            if self.invites.is_empty() && self.invites_error.is_none() {
                rows.push(note_row("No invite codes yet.", &t));
            }
            for inv in &self.invites {
                let meta = invite_meta(inv, now(), crate::account::date_label);
                rows.push(list_row(None, format!("{}\u{2026}", inv.prefix), meta, true, div(), &t));
            }
            page = page.child(card(rows, &t));
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::testing::{admin_session, resp, settle, setup};
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use trunkr_account::AuthStatus;

    fn users() -> Value {
        json!({ "users": [
            { "id": 1, "email": "ann@b.de", "createdAt": 5, "disabled": false, "isAdmin": true, "sessions": 1 },
            { "id": 2, "email": "bob@b.de", "createdAt": 5, "disabled": false, "isAdmin": false, "sessions": 2, "lastSeenAt": null }
        ]})
    }

    fn sign_in(cx: &mut VisualTestContext) {
        cx.update(|_, cx| account::run(cx, |m| m.login("ann@b.de", "a-long-password", false)))
            .detach();
        settle(cx, |cx| account::state(cx).status == AuthStatus::LoggedIn);
        assert!(cx.update(|_, cx| account::state(cx).is_admin));
    }

    #[gpui::test]
    fn the_lists_load_and_a_disable_is_asked_first(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => admin_session(),
            "/v1/admin/users" => resp(200, users()),
            "/v1/admin/invites" => resp(
                200,
                json!({ "invites": [
                    { "id": 1, "prefix": "abcd1234", "createdAt": 5, "usedAt": null, "usedByEmail": null }
                ]}),
            ),
            "/v1/admin/users/2/disable" => resp(200, json!({})),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        let page = cx.update(|_, cx| cx.new(AdminPage::new));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = page.read(cx);
            assert_eq!((p.users.len(), p.invites.len()), (2, 1));
            assert!(!p.reauth && p.users_error.is_none());
        });
        let bob = cx.update(|_, cx| page.read(cx).users[1].clone());
        page.update_in(cx, |p, window, cx| p.set_disabled(&bob, true, window, cx));
        cx.run_until_parked();
        // Nothing yet: the question is up, Cancel focused.
        assert!(!fake.calls().iter().any(|c| c.path.ends_with("/disable")));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let calls = fake.calls();
        assert!(calls.iter().any(|c| c.path == "/v1/admin/users/2/disable"));
        // And the lists again after it.
        assert_eq!(calls.iter().filter(|c| c.path == "/v1/admin/users").count(), 2);
    }

    #[gpui::test]
    fn a_reauth_answer_shows_confirm_until_a_real_answer_clears_it(cx: &mut TestAppContext) {
        let fresh = Arc::new(AtomicBool::new(false));
        let answer = fresh.clone();
        let (_, _dir, cx) = setup(cx, move |path, _| match path {
            "/v1/login" => admin_session(),
            _ if !answer.load(Ordering::SeqCst) => resp(403, json!({ "error": "reauth-required" })),
            "/v1/admin/users" => resp(200, users()),
            "/v1/admin/invites" => resp(200, json!({ "invites": [] })),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        let page = cx.update(|_, cx| cx.new(AdminPage::new));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = page.read(cx);
            assert!(p.reauth);
            assert_eq!(p.users_error, Some("Confirm it\u{2019}s you to continue."));
        });
        fresh.store(true, Ordering::SeqCst);
        page.update(cx, |p, cx| p.load(cx));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(!page.read(cx).reauth && page.read(cx).users.len() == 2));
    }
}
