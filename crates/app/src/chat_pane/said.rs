//! The user's own messages, to have one in the field once more: with Up, or by its menu. One comes
//! back whole, with the pictures and the long texts it was sent with; those go again with it.

use gpui::{
    AnyElement, Context, Focusable, InteractiveElement, IntoElement, ParentElement, Styled, Window,
    div, px,
};
use trunkr_chat::engine::Message;
use trunkr_chat::model::Kind;
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_pulse::come_back::words::is_told;
use trunkr_ui::{IconButton, IconKind, Tip, hsla};

use super::ChatView;
use super::pictures::Which;
use crate::icons;

/// A message sent from here.
pub(super) struct Said {
    pub message: Message,
    pub at: Option<u64>,
}

impl ChatView {
    /// `message` goes out: the next Up has it.
    pub(super) fn note_said(&mut self, message: &Message) {
        if self.said.last().is_none_or(|said| said.message != *message) {
            self.said.push(Said { message: message.clone(), at: Some(epoch_now_ms()) });
        }
    }

    /// All that was said in the conversation, as its agent tells it: words alone. What went along
    /// with those sent in this run is still known.
    pub(super) fn read_said(&mut self) {
        let mut known = std::mem::take(&mut self.said);
        known.retain(|said| !(said.message.images.is_empty() && said.message.pasted.is_empty()));
        let known: Vec<(String, Said)> =
            known.into_iter().map(|said| (said.message.whole(), said)).collect();
        let of = |text: &str| known.iter().rev().find(|(whole, _)| whole == text);
        let entries = self.chat().thread.entries().iter();
        let said = entries.filter_map(|e| match &e.kind {
            // Nobody wrote that.
            Kind::User { text, .. } if is_told(text) => None,
            Kind::User { text, .. } => {
                let message = of(text).map(|(_, said)| said.message.clone());
                Some(Said { message: message.unwrap_or_else(|| Message::says(text)), at: e.at })
            }
            _ => None,
        });
        self.said = said.collect();
    }

    /// Message `at` of those sent stands in the field, and what the one before it brought is gone;
    /// `None`: the field is as it was.
    pub(super) fn recall(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        let brought = std::mem::take(&mut self.brought);
        self.shots.retain(|shot| !brought.contains(&shot.id));
        self.pasted.retain(|pasted| pasted.changed() || !brought.contains(&pasted.id));
        self.recalled = at;
        self.sends = None;
        let message = at.and_then(|i| self.said.get(i)).map(|said| said.message.clone());
        let message = message.unwrap_or_default();
        self.composer.update(cx, |area, cx| area.set_text(&message.text, cx));
        let first = self.along;
        for image in message.images {
            self.add_image(image);
        }
        for text in message.pasted {
            self.add_pasted(text, cx);
        }
        self.brought = (first + 1..=self.along).collect();
        self.note_face(cx);
        cx.notify();
    }

    /// Message `id` stands in the field once more, with its pictures. A draft is never written over.
    pub(super) fn use_again(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self.has_no_draft(cx);
        let place = self.place.clone();
        let entry = self.chat().thread_of(place.as_deref()).and_then(|t| t.entry(id));
        let Some((text, at, pictures)) = entry.filter(|_| empty).and_then(|e| match &e.kind {
            Kind::User { text, images, .. } => Some((text.clone(), e.at, images.len())),
            _ => None,
        }) else {
            return;
        };
        let find = |same: &dyn Fn(&Said) -> bool| {
            self.said.iter().rposition(|said| same(said) && said.message.whole() == text)
        };
        match find(&|said| said.at == at).or_else(|| find(&|_| true)) {
            Some(at) => self.recall(Some(at), cx),
            None => self.composer.update(cx, |area, cx| area.set_text(&text, cx)),
        }
        // They came with it, or stand in the conversation alone.
        if self.shots.is_empty() {
            for n in 0..pictures {
                let which = Which::Of { place: place.clone(), entry: id, n };
                self.take_picture(&which, window, cx);
            }
        }
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    /// Whose message of before stands in the field, and the way to the others.
    pub(super) fn render_again(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let at = self.recalled?;
        let said = self.said.get(at)?;
        let when = said.at.and_then(|at| when::short(at, epoch_now_ms()));
        let words = when.map_or("Yours from before".into(), |when| format!("Yours from {when}"));
        let last = at + 1 == self.said.len();
        let step = |id: &'static str, tip: &'static str, icon, to: Option<usize>, off: bool| {
            Tip::new(
                (id, 1_u64),
                tip,
                IconButton::svg(id, IconKind::Nav, icon)
                    .disabled(off)
                    .on_press(cx.listener(move |this, _, _, cx| this.recall(to, cx))),
            )
            .above()
        };
        let head = div()
            .debug_selector(|| "chat-again".into())
            .flex()
            .items_center()
            .h(px(28.0))
            .pl(px(10.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(div().flex_1().child(words))
            .child(step("again-up", "The one before", icons::UP, at.checked_sub(1), at == 0))
            .child(step("again-down", "The next one", icons::DOWN, Some(at + 1), last))
            .child(step("again-drop", "Empty the field", icons::CLOSE, None, false));
        Some(head.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use trunkr_chat::engine::Image;

    use super::super::standing::{Standing, chat};
    use super::*;

    /// WHEN Up brings an own message back THEN its picture and its long text come with it, and go
    /// with it again; what was changed meanwhile stays.
    #[gpui::test]
    fn a_message_comes_back_whole(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let along = |chat: &mut Standing| {
            chat.with(|view, _, _| {
                let texts: Vec<String> = view.pasted.iter().map(|p| p.text.clone()).collect();
                (view.shots.len(), texts)
            })
        };
        let long = "a line\n".repeat(40);
        chat.cx.simulate_input("See this");
        chat.with(|view, _, cx| {
            view.add_image(Image { mime: "image/png".into(), base64: "".into(), path: None });
            view.add_pasted(long.clone(), cx);
        });
        chat.keys("enter");
        assert_eq!(along(&mut chat), (0, vec![]));
        // It is read: nothing waits that Up would take back.
        chat.with(|view, _, _| view.note_said(&Message::says("and this")));
        chat.keys("up");
        assert_eq!((chat.field().as_str(), along(&mut chat)), ("and this", (0, vec![])));
        chat.keys("up");
        assert_eq!(
            (chat.field().as_str(), along(&mut chat)),
            ("See this", (1, vec![long.clone()]))
        );
        chat.keys("escape");
        assert_eq!((chat.field().as_str(), along(&mut chat)), ("", (0, vec![])));
        chat.keys("up up");
        chat.cx.simulate_input(" now");
        chat.keys("escape");
        assert_eq!(chat.field(), "See this now", "it is a draft of its own");
        assert_eq!(along(&mut chat), (1, vec![long.clone()]));
        // The agent starts again and tells the words alone.
        chat.with(|view, _, cx| {
            view.read_said();
            let said = view.said.last().expect("what was sent");
            assert_eq!((said.message.text.as_str(), said.message.images.len()), ("See this", 1));
            cx.notify();
        });
    }
}
