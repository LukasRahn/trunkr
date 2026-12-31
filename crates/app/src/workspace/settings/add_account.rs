//! "Add account": the dialog that adds an account of one agent. A name, for Claude Code also
//! whether it is a login or an API key. A login is signed in to once it is added: in the browser, or
//! in a tab for an agent that knows no other way.

use std::rc::Rc;

use gpui::{App, Context, Entity, Focusable, WeakEntity, Window, div, prelude::*, px};
use serde_json::json;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::tokens;
use trunkr_pulse::accounts::account_key;
use trunkr_ui::{
    CardHandle, Checkbox, Choice, ChoiceKind, DialogOptions, TextField, TextFieldOptions, chrome,
    hsla, open_dialog_handle, segmented,
};

use super::account_store::{accounts, add_account, check_name, set_entry};
use super::agents::AgentsPage;

/// What the button that adds says: for a login, and for an API key, which works at once.
const SIGN_IN: &str = "Add and sign in";
const ADD: &str = "Add account";

pub(super) struct AddAccountForm {
    def: &'static AgentDef,
    name: Entity<TextField>,
    key: Entity<TextField>,
    api_key: bool,
    /// An API key steps in at a limit too: it costs money, so only with this tick.
    when_full: bool,
    /// A key could be kept: this device has secure storage.
    keystore: bool,
    /// The account the dialog added: its id, its name, and whether it is a login.
    added: Option<(String, String, bool)>,
    /// The dialog this is in.
    card: Option<CardHandle>,
}

impl AddAccountForm {
    fn new(def: &'static AgentDef, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, masked: bool, cx: &mut Context<Self>| {
            let opts =
                TextFieldOptions { placeholder: placeholder.into(), masked, ..Default::default() };
            cx.new(|cx| TextField::new(opts, cx))
        };
        AddAccountForm {
            def,
            name: field("Account name", false, cx),
            key: field("sk-ant-\u{2026}", true, cx),
            api_key: false,
            when_full: false,
            keystore: super::keystore::available(cx),
            added: None,
            card: None,
        }
    }

    /// Adds the account as entered; the reason when it is refused.
    fn add(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let name = self.name.read(cx).text(cx).to_string();
        let key = self.key.read(cx).text(cx).to_string();
        let id = add_account(self.def.id, &name, self.api_key.then_some(key.as_str()), cx)?;
        if self.api_key && self.when_full {
            let key = account_key(self.def.id, Some(&id));
            set_entry(cx, "failoverAccounts", &key, Some(json!(true)));
        }
        self.added = Some((id, name.trim().to_owned(), !self.api_key));
        Ok(())
    }

    /// A login or an API key, whose field then has the keyboard.
    fn pick_kind(&mut self, api_key: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.api_key = api_key;
        if api_key {
            window.focus(&self.key.focus_handle(cx), cx);
        }
        if let Some(card) = &self.card {
            card.relabel(1, if api_key { ADD } else { SIGN_IN }, cx);
        }
        cx.notify();
    }
}

impl Render for AddAccountForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let api = self.api_key;
        let label = |text: &'static str| {
            div()
                .mb(px(8.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(text)
        };
        // Only Claude Code takes a key of the account's own (`accounts::account_env`).
        let kind = (self.def.id == "claude").then(|| {
            let this = cx.weak_entity();
            let kinds = [("Login", !api), ("API key", api)];
            let kind = segmented("set-account-kind", &kinds, &t, move |i, window, cx| {
                let _ = this.update(cx, |form, cx| form.pick_kind(i == 1, window, cx));
            });
            div().flex_none().child(label("Kind")).child(kind)
        });
        let note = match api {
            true => "Works right away".to_owned(),
            false => how_it_signs_in(self.def),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .gap(px(16.0))
                    .child(div().flex_1().child(label("Name")).child(self.name.clone()))
                    .children(kind),
            )
            .when(api, |d| {
                let line = "No secure storage: a key cannot be kept";
                let missing = super::keystore::under_field(self.keystore, line, &t);
                let full = Checkbox::new("set-account-when-full", self.when_full)
                    .title("Use when another is full")
                    .subline("An API key is paid per use")
                    .on_toggle(cx.listener(|form, on: &bool, _, cx| {
                        form.when_full = *on;
                        cx.notify();
                    }));
                d.child(div().child(label("API key")).child(self.key.clone()).children(missing))
                    // Its box stands under the fields, not its own room around it.
                    .child(div().ml(px(-12.0)).child(full))
            })
            .child(
                div()
                    .mb(px(tokens::SPACE_MD))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child(note),
            )
    }
}

/// What signing in to an account of `def` opens.
pub(super) fn how_it_signs_in(def: &AgentDef) -> String {
    match trunkr_pulse::sign_in::has(def.id) {
        true => "Opens your browser to sign in".to_owned(),
        false => format!("Opens a tab where {} signs you in", def.name),
    }
}

/// The dialog for an account of `def`. Added, the page shows it; a login then begins to sign in.
pub(super) fn ask(
    page: WeakEntity<AgentsPage>,
    def: &'static AgentDef,
    window: &mut Window,
    cx: &mut App,
) -> Entity<AddAccountForm> {
    let form = cx.new(|cx| AddAccountForm::new(def, cx));
    let check = form.clone();
    let mut add = Choice::new(SIGN_IN, ChoiceKind::Primary, true);
    add.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.add(cx)) else { return true };
        // The field it is about: the name, unless that is fine and the key is not.
        let form = check.read(cx);
        let named = check_name(&form.name.read(cx).text(cx), &accounts(form.def.id, cx)).is_ok();
        let field = if named && form.api_key { &form.key } else { &form.name }.clone();
        field.update(cx, |field, cx| field.refuse(why, window, cx));
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    // "a Claude Code account", "a Codex account", "an OpenCode account".
    let article = if def.name.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
    let title = format!("Add {article} {} account", def.name);
    let mut opts = DialogOptions::new(title, vec![cancel, add]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(form.read(cx).name.focus_handle(cx));
    let added_form = form.clone();
    let card = open_dialog_handle(window, cx, opts, move |added, _, cx| {
        let Some((id, name, login)) = added_form.read(cx).added.clone().filter(|_| added) else {
            return;
        };
        if login {
            let _ = page.update(cx, |page, cx| page.sign_in(def, Some(id), name, cx));
        }
    });
    form.update(cx, |form, _| form.card = card);
    form
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::settings::tests::agents_page;

    /// WHEN an account is added THEN the dialog says what comes next: the browser, but for an agent
    /// that only signs in at its own prompt.
    #[test]
    fn it_says_how_each_agent_signs_in() {
        let says = |id: &str| how_it_signs_in(trunkr_core::agents::find(id).unwrap());
        assert_eq!(says("claude"), "Opens your browser to sign in");
        assert_eq!(says("codex"), "Opens your browser to sign in");
        assert_eq!(says("opencode"), "Opens a tab where OpenCode signs you in");
    }

    /// Enter with an API key left empty keeps the dialog open with the reason, adds nothing, and
    /// puts the cursor in the key.
    #[gpui::test]
    fn a_refused_add_keeps_the_dialog_and_its_reason(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let page = agents_page(&view, &["claude", "codex"], cx);
        let def = trunkr_core::agents::find("claude").unwrap();
        let form = cx.update(|window, cx| ask(page.downgrade(), def, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.name.update(cx, |n, cx| n.set_text("Work", cx));
                f.pick_kind(true, window, cx);
                assert!(f.key.focus_handle(cx).is_focused(window), "typing would be lost");
            });
            window.focus(&form.read(cx).name.focus_handle(cx), cx);
            // Keys go down the frame's tree: the dialog has to be drawn.
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let f = form.read(cx);
            assert_eq!(f.key.read(cx).refused(), Some("Enter the API key"));
            assert!(f.added.is_none(), "added without a key");
            assert!(accounts("claude", cx).is_empty(), "the config has the account");
            assert!(f.key.focus_handle(cx).is_focused(window), "the cursor is not in the key");
            assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1, "the dialog closed");
        });
    }
}
