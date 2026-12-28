//! The card of a sign-in under way, in place of the word that the agent is signed out: the browser
//! does the work, and the conversation goes on by itself once it is done.

use gpui::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, Focusable, IntoElement, ParentElement,
    Styled, Subscription, Window, div, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_pulse::sign_in::Step;
use trunkr_ui::{
    Button, ButtonVariant, IconButton, IconKind, Size, TextField, TextFieldEvent, TextFieldOptions,
    Tip, cut_text, hsla,
};

use super::tasks::panel;
use super::{ChatEvent, ChatView};
use crate::agent_sign_in::AgentSignIn;
use crate::icons::{self, agent_colour, agent_mark};
use crate::pane::ChatAsks;

/// The sign-in this chat waits for.
pub(super) struct SigningIn {
    of: Entity<AgentSignIn>,
    /// The page's code, once the user says there is one.
    code: Option<(Entity<TextField>, Subscription)>,
    _moves: Subscription,
}

impl ChatView {
    /// `sign_in` is under way for this chat: its card shows, and the agent starts again after it.
    pub(crate) fn signs_in(&mut self, sign_in: Entity<AgentSignIn>, cx: &mut Context<Self>) {
        let moves = cx.observe(&sign_in, |this, of, cx| {
            if *of.read(cx).step() == Step::Done {
                this.signing_in = None;
                cx.emit(ChatEvent::Asks(ChatAsks::Restart));
            }
            cx.notify();
        });
        self.signing_in = Some(SigningIn { of: sign_in, code: None, _moves: moves });
        cx.notify();
    }

    fn enter_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let placeholder = "Paste the code".into();
            TextField::new(TextFieldOptions { placeholder, ..Default::default() }, cx)
        });
        let sub =
            cx.subscribe_in(&field, window, |this, field, event: &TextFieldEvent, window, cx| {
                if let (TextFieldEvent::Submit, Some(at)) = (event, &this.signing_in) {
                    let code = field.read(cx).text(cx).to_string();
                    let took = at.of.clone().update(cx, |of, cx| of.code(&code, cx));
                    field.update(cx, |field, cx| match took {
                        true => field.set_text("", cx),
                        false => field.set_invalid(true, cx),
                    });
                    if took {
                        window.focus(&this.composer.focus_handle(cx), cx);
                    }
                }
            });
        window.focus(&field.focus_handle(cx), cx);
        if let Some(at) = &mut self.signing_in {
            at.code = Some((field, sub));
        }
        cx.notify();
    }

    pub(super) fn render_signing_in(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let at = self.signing_in.as_ref()?;
        let of = at.of.read(cx);
        let name = self.agent.name;
        let (words, about) = match of.step() {
            Step::Starts => ("Opening your browser".to_owned(), None),
            Step::Waits => ("Finish in your browser".to_owned(), Some("It goes on by itself")),
            Step::Checks => ("Checking the code".to_owned(), None),
            Step::Done => (format!("Signed in to {name}"), None),
            Step::Failed(why) => (why.clone(), None),
        };
        let failed = matches!(of.step(), Step::Failed(_));
        let waits = *of.step() == Step::Waits && of.link().is_some();
        let takes_code = of.takes_code();
        let link = of.link().map(str::to_owned);
        let mark = match failed {
            true => icons::icon(icons::ALERT, tokens::ICON)
                .text_color(hsla(t.warning.readable_on(t.bg_elev)))
                .into_any_element(),
            false => agent_mark(self.agent.id, tokens::ICON, agent_colour(self.agent.id, t))
                .into_any_element(),
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex_none().child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(cut_text("chat-sign-in-words", words))
                    .children(about.map(|about| {
                        div()
                            .text_size(px(tokens::UI_FONT_SM))
                            .text_color(hsla(t.text_dim))
                            .child(about)
                    })),
            )
            .children(failed.then(|| {
                Button::new("chat-sign-in-again", "Try again")
                    .variant(ButtonVariant::Primary)
                    .size(Size::Compact)
                    .on_press(cx.listener(|_, _, _, cx| cx.emit(ChatEvent::Asks(ChatAsks::SignIn))))
            }))
            .child(Tip::new(
                "chat-sign-in-cancel-tip",
                "Cancel",
                IconButton::close("chat-sign-in-cancel", IconKind::Nav).on_press(cx.listener(
                    |this, _, window, cx| {
                        if let Some(at) = this.signing_in.take() {
                            at.of.update(cx, |of, cx| of.cancel(cx));
                        }
                        window.focus(&this.composer.focus_handle(cx), cx);
                        cx.notify();
                    },
                )),
            ));
        let text = |id: &'static str, label: &'static str| {
            Button::new(id, label).variant(ButtonVariant::Text).size(Size::Compact)
        };
        let ways = waits.then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .pl(px(tokens::ICON + tokens::SPACE_SM))
                .child(text("chat-sign-in-open", "Open the page again").on_press(cx.listener(
                    |this, _, _, cx| {
                        if let Some(at) = &this.signing_in {
                            at.of.clone().update(cx, |of, cx| of.open_page(cx));
                        }
                    },
                )))
                .child(text("chat-sign-in-copy", "Copy the link").on_press(cx.listener(
                    move |_, _, _, cx| {
                        if let Some(link) = link.clone() {
                            cx.write_to_clipboard(ClipboardItem::new_string(link));
                            cx.emit(ChatEvent::Copied);
                        }
                    },
                )))
                .children((takes_code && at.code.is_none()).then(|| {
                    text("chat-sign-in-code", "I have a code")
                        .on_press(cx.listener(|this, _, window, cx| this.enter_code(window, cx)))
                }))
        });
        let code = at.code.as_ref().filter(|_| takes_code).map(|(field, _)| {
            div().pl(px(tokens::ICON + tokens::SPACE_SM)).max_w(px(420.0)).child(field.clone())
        });
        Some(
            panel("chat-sign-in", t)
                .flex()
                .flex_col()
                .gap(px(tokens::SPACE_SM))
                .p(px(tokens::SPACE_MD))
                .child(head)
                .children(ways)
                .children(code)
                .into_any_element(),
        )
    }
}
