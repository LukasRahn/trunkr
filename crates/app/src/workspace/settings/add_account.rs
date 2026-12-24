//! "+ Add account…" (#580): the form that used to sit on the Claude accounts page, in a dialog: a
//! name, Login or API key, the key. A login opens a tab that signs in once it is added.

use std::rc::Rc;

use gpui::{
    App, Context, Entity, Focusable, SharedString, WeakEntity, Window, div, prelude::*, px,
};
use manifold_core::chrome::tokens;
use manifold_ui::{
    Choice, ChoiceKind, DialogOptions, TextField, TextFieldOptions, chrome, hsla, open_dialog,
};

use super::{SettingsEvent, SettingsPanel, add_account, seg};

pub(super) struct AddAccountForm {
    name: Entity<TextField>,
    key: Entity<TextField>,
    api_key: bool,
    error: Option<SharedString>,
    /// The account the dialog added: its id and name, and whether it is a login.
    added: Option<(String, String, bool)>,
}

impl AddAccountForm {
    fn new(cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, masked: bool, cx: &mut Context<Self>| {
            let opts =
                TextFieldOptions { placeholder: placeholder.into(), masked, ..Default::default() };
            cx.new(|cx| TextField::new(opts, cx))
        };
        AddAccountForm {
            name: field("Account name", false, cx),
            key: field("sk-ant-\u{2026}", true, cx),
            api_key: false,
            error: None,
            added: None,
        }
    }

    /// Adds the account as entered; the reason when it is refused.
    fn add(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let name = self.name.read(cx).text(cx).to_string();
        let key = self.key.read(cx).text(cx).to_string();
        let id = add_account(&name, self.api_key.then_some(key.as_str()), cx)?;
        self.added = Some((id, name.trim().to_owned(), !self.api_key));
        Ok(())
    }
}

impl Render for AddAccountForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let api = self.api_key;
        let this = cx.weak_entity();
        let kind =
            seg("set-account-kind", &[("Login", !api), ("API key", api)], &t, move |i, cx| {
                let _ = this.update(cx, |form, cx| {
                    form.api_key = i == 1;
                    form.error = None;
                    cx.notify();
                });
            });
        let label = |text: &'static str| {
            div()
                .mb(px(6.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(text)
        };
        let note =
            if api { "Works right away." } else { "Opens a tab where Claude Code signs you in." };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .mb(px(12.0))
            .child(
                div()
                    .flex()
                    .gap(px(16.0))
                    .child(div().flex_1().child(label("Name")).child(self.name.clone()))
                    .child(div().flex_none().child(label("Kind")).child(kind)),
            )
            .when(api, |d| d.child(div().child(label("API key")).child(self.key.clone())))
            .child(
                div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(note),
            )
            .children(self.error.clone().map(|e| {
                div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.danger)).child(e)
            }))
    }
}

/// The dialog. Added, the page shows the account; a login then opens the tab that signs in.
pub(super) fn ask(
    panel: WeakEntity<SettingsPanel>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<AddAccountForm> {
    let form = cx.new(AddAccountForm::new);
    let check = form.clone();
    let mut add = Choice::new("Add account", ChoiceKind::Primary, true);
    add.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
        let Err(why) = check.update(cx, |form, cx| form.add(cx)) else { return true };
        // The field that wants it: an empty key, else the name.
        let field = check.update(cx, |form, cx| {
            form.error = Some(why.into());
            cx.notify();
            let key_missing = form.api_key && form.key.read(cx).text(cx).trim().is_empty();
            if key_missing { form.key.focus_handle(cx) } else { form.name.focus_handle(cx) }
        });
        window.focus(&field, cx);
        false
    }));
    let cancel = Choice::new("Cancel", ChoiceKind::Normal, false);
    let mut opts = DialogOptions::new("Add a Claude account", vec![cancel, add]);
    opts.content = Some(form.clone().into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(form.read(cx).name.focus_handle(cx));
    let added_form = form.clone();
    open_dialog(window, cx, opts, move |added, _, cx| {
        let Some((id, name, login)) = added_form.read(cx).added.clone().filter(|_| added) else {
            return;
        };
        let _ = panel.update(cx, |panel, cx| {
            panel.accounts_changed(cx);
            if login {
                panel.leave(SettingsEvent::SignIn { id, name }, cx);
            }
        });
    });
    form
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #580: Enter with an API key left empty keeps the dialog open with the reason, adds
    /// nothing, and puts the cursor in the key.
    #[gpui::test]
    fn a_refused_add_keeps_the_dialog_and_its_reason(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings(&super::super::OpenSettings, window, cx))
        });
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.downgrade());
        let form = cx.update(|window, cx| ask(panel, window, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            form.update(cx, |f, cx| {
                f.name.update(cx, |n, cx| n.set_text("Work", cx));
                f.api_key = true;
                cx.notify();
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
            assert!(f.error.is_some(), "no reason shown");
            assert!(f.added.is_none(), "added without a key");
            assert!(super::super::accounts(cx).is_empty(), "the config has the account");
            assert!(f.key.focus_handle(cx).is_focused(window), "the cursor is not in the key");
            assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1, "the dialog closed");
        });
    }
}
