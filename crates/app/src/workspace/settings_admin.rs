//! Settings › Admin: the accounts with Disable / Enable and Sign out, and the step-up cards the
//! server asks for. Only an admin's panel lists the page, and that is UI gating only: the server
//! authorizes every call, and the list is always pulled fresh from it.

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use trunkr_account::contract::Code;
use trunkr_account::copy::{
    admin_error_text, admin_needs_totp, admin_user_count, admin_user_meta, step_up,
};
use trunkr_account::manager::{AdminUser, system_clock};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{Button, ButtonVariant, Size, Tip, agree, chrome, hsla, info_tip};

use super::settings::{cards, fold_box, note_row, row_box, value};
use crate::account;

pub(super) struct AdminPage {
    users: Vec<AdminUser>,
    users_error: Option<&'static str>,
    /// The server's last answer was `reauth-required`: Confirm… shows.
    reauth: bool,
    /// The server's last answer was `mfa-required`.
    mfa_missing: bool,
    confirming: bool,
    /// Each load's number: an answer for an older one is dropped.
    load_seq: u64,
    users_open: bool,
}

fn now() -> i64 {
    system_clock()()
}

impl AdminPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let mut page = AdminPage {
            users: Vec::new(),
            users_error: None,
            reauth: false,
            mfa_missing: false,
            confirming: false,
            load_seq: 0,
            users_open: true,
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

    /// The accounts, fresh from the server: when the page opens and after every change.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        self.load_seq += 1;
        let seq = self.load_seq;
        let users = account::run(cx, |m| m.admin_user_list());
        cx.spawn(async move |this, cx| {
            let users = users.await.unwrap_or(Err(Code::Network));
            this.update(cx, |page, cx| {
                if seq != page.load_seq {
                    return;
                }
                page.reflect(&[users.as_ref().err()]);
                page.users_error = users.as_ref().err().map(admin_error_text);
                if let Ok(list) = users {
                    page.users = list;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// After a change to an account: its error line, the step-up cards, the accounts again.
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
        agree(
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
        agree(
            window,
            cx,
            format!("Sign out {} everywhere?", u.email),
            "Every device of this account is signed out within minutes.",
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
        let mut buttons = div().flex().flex_none().gap(px(8.0));
        if !own {
            // The admin's own row has no actions: Sign out covers it, and the server refuses both.
            let (target, disabled) = (u.clone(), u.disabled);
            buttons = buttons.child(
                Button::new(
                    ("admin-toggle", u.id as usize),
                    if disabled { "Enable" } else { "Disable" },
                )
                .size(Size::Compact)
                .on_press(cx.listener(move |p, _, window, cx| {
                    p.set_disabled(&target, !disabled, window, cx)
                })),
            );
            if !disabled {
                let target = u.clone();
                buttons = buttons.child(Tip::new(
                    ("admin-revoke-tip", u.id as usize),
                    "Sign out every device of this account",
                    Button::new(("admin-revoke", u.id as usize), "Sign out")
                        .size(Size::Compact)
                        .on_press(
                            cx.listener(move |p, _, window, cx| p.revoke(&target, window, cx)),
                        ),
                ));
            }
        }
        list_row(None, u.email.clone(), meta, buttons, t)
    }

    fn fold(
        &self,
        id: &'static str,
        title: &'static str,
        count: String,
        open: bool,
        cx: &mut Context<Self>,
        toggle: fn(&mut Self),
    ) -> AnyElement {
        let t = *chrome(cx);
        let press = cx.listener(move |p, _: &(), _, cx| {
            toggle(p);
            cx.notify();
        });
        let title = div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(title);
        fold_box(id, title, value(count, &t), open, &t, move |window, cx| press(&(), window, cx))
            .into_any_element()
    }
}

/// An account's row: a logo if it has one (#708), the name, a meta line that gives way first,
/// buttons.
pub(super) fn list_row(
    lead: Option<AnyElement>,
    name: String,
    meta: String,
    buttons: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    // An email or the like: one row each, so it names the row.
    let id = gpui::ElementId::Name(name.clone().into());
    row_box()
        .min_h(px(48.0))
        .gap(px(tokens::SPACE_MD))
        .children(lead)
        .child(
            trunkr_ui::cut_text((id.clone(), "name"), name)
                .flex_none()
                .max_w(px(260.0))
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text)),
        )
        .child(
            trunkr_ui::cut_text((id, "meta"), meta)
                .flex_1()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim)),
        )
        .child(buttons)
        .into_any_element()
}

fn error_row(text: &'static str, t: &ChromeTheme) -> AnyElement {
    row_box()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.danger))
        .child(text)
        .into_any_element()
}

/// What the server wants first, its ⓘ after it, and the button for it.
fn step_row(
    text: &'static str,
    info: (&'static str, &'static str),
    button: Option<Button>,
    t: &ChromeTheme,
) -> AnyElement {
    let tip = info_tip(info.0, info.1);
    let text = div()
        .flex()
        .items_center()
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .child(text)
        // Without a button in the row the keys reach it by itself.
        .child(if button.is_some() { tip.of_row(info.0) } else { tip });
    let row = trunkr_ui::explained_row(row_box(), info.0);
    row.justify_between().child(text).children(button).into_any_element()
}

impl Render for AdminPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let state = account::state(cx);
        let own = state.email.clone();
        let mut steps = Vec::new();
        if self.reauth {
            let confirm = Button::new("set-admin-confirm", "Confirm\u{2026}")
                .size(Size::Compact)
                .variant(ButtonVariant::Primary)
                .disabled(self.confirming)
                .on_press(cx.listener(|p, _, window, cx| p.confirm_identity(window, cx)));
            let info = (
                "set-admin-confirm-tip",
                "Admin actions need a sign-in with your password and your two-factor code from the \
                 last 30 minutes.",
            );
            let text = "Confirm it\u{2019}s you to use admin actions.";
            steps.push(step_row(text, info, Some(confirm), &t));
        }
        if admin_needs_totp(&state, self.mfa_missing) {
            let info = (
                "set-admin-totp-tip",
                "Turn it on under Account. The server refuses every admin request without it, and \
                 asks for a fresh sign-in with the code every 30 minutes.",
            );
            steps.push(step_row("Admin actions need two-factor.", info, None, &t));
        }
        let count = admin_user_count(&self.users);
        let mut users =
            vec![self.fold("admin-users-fold", "Accounts", count, self.users_open, cx, |p| {
                p.users_open = !p.users_open
            })];
        if self.users_open {
            users.extend(self.users_error.map(|e| error_row(e, &t)));
            for u in &self.users {
                let is_own = own.as_deref() == Some(u.email.as_str());
                users.push(self.user_row(u, is_own, &t, cx));
            }
            if users.len() == 1 {
                users.push(note_row("No accounts.", &t));
            }
        }
        cards(vec![steps, users], &t)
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
    fn the_accounts_load_and_a_disable_is_asked_first(cx: &mut TestAppContext) {
        let (fake, _dir, cx) = setup(cx, |path, _| match path {
            "/v1/login" => admin_session(),
            "/v1/admin/users" => resp(200, users()),
            "/v1/admin/users/2/disable" => resp(200, json!({})),
            _ => resp(404, json!({})),
        });
        sign_in(cx);
        let page = cx.update(|_, cx| cx.new(AdminPage::new));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = page.read(cx);
            assert_eq!(p.users.len(), 2);
            assert!(!p.reauth && p.users_error.is_none());
        });
        let bob = cx.update(|_, cx| page.read(cx).users[1].clone());
        page.update_in(cx, |p, window, cx| p.set_disabled(&bob, true, window, cx));
        cx.run_until_parked();
        // Nothing yet: the question is up.
        assert!(!fake.calls().iter().any(|c| c.path.ends_with("/disable")));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let calls = fake.calls();
        assert!(calls.iter().any(|c| c.path == "/v1/admin/users/2/disable"));
        // And the accounts again after it; the page asks the server for nothing else.
        assert_eq!(calls.iter().filter(|c| c.path == "/v1/admin/users").count(), 2);
        let others = |c: &&&str| !c.starts_with("/v1/admin/users");
        let asked: Vec<&str> = calls.iter().map(|c| c.path.as_str()).collect();
        assert!(!asked.iter().filter(others).any(|p| p.starts_with("/v1/admin/")), "{asked:?}");
    }

    #[gpui::test]
    fn a_reauth_answer_shows_confirm_until_a_real_answer_clears_it(cx: &mut TestAppContext) {
        let fresh = Arc::new(AtomicBool::new(false));
        let answer = fresh.clone();
        let (_, _dir, cx) = setup(cx, move |path, _| match path {
            "/v1/login" => admin_session(),
            _ if !answer.load(Ordering::SeqCst) => resp(403, json!({ "error": "reauth-required" })),
            "/v1/admin/users" => resp(200, users()),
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
