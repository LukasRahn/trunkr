//! The quiet line where the agent goes on after a restart: what it was told of it
//! ([`trunkr_pulse::come_back::words`]) stands in the conversation as a message of the user's, and
//! nobody wrote that. What happened is on hover, and while it goes on there is a stop. Until it was
//! told, the same line stands at the end of what was said: its workspace knows that it comes
//! ([`ChatView::is_coming`]).

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    px,
};
use trunkr_chat::model::{Kind, Outcome, Sent};
use trunkr_chat::rows::Row;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_pulse::come_back::words::{asks_again, is_told, seen};
use trunkr_ui::{Button, ButtonVariant, Size, Tip, hsla};

use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::ChatAsks;

/// Stands for the word that is still to come: no entry's id is ever this large.
pub(super) const COMING: u64 = u64::MAX;

/// What the line says, and whether it can be stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Says {
    words: &'static str,
    goes: bool,
}

/// `outcome`: how the turn ended that it began, `runs` while it does.
fn says(again: bool, runs: bool, outcome: Option<Outcome>) -> Says {
    let words = match (runs, outcome, again) {
        (true, _, false) => "Restarted, going on",
        (true, _, true) => "Restarted, asking again",
        (false, Some(Outcome::Done), false) => "Restarted, went on",
        (false, Some(Outcome::Done), true) => "Restarted, asked again",
        // The turn says that it was stopped, or broke off.
        (false, ..) => "Restarted",
    };
    Says { words, goes: runs }
}

impl ChatView {
    /// Its agent is about to go on after a restart; `happened`: the word it is to hear. `None`: it
    /// goes on already, or does not.
    pub(crate) fn is_coming(&mut self, happened: Option<String>, cx: &mut Context<Self>) {
        if self.coming != happened {
            self.coming = happened;
            self.lay_out();
            cx.notify();
        }
    }

    pub(crate) fn comes(&self) -> bool {
        self.coming.is_some()
    }

    /// Whether the line about that stands at the end. Once the agent was told it stands where that
    /// was.
    pub(super) fn has_line_to_come(&self) -> bool {
        let chat = self.chat();
        let last = chat.thread.entries().iter().rev().find_map(|e| match &e.kind {
            Kind::User { text, sent, .. } => Some(is_told(text) && *sent != Sent::Unread),
            _ => None,
        });
        self.coming.is_some() && !(chat.working() && last == Some(true))
    }

    /// The agent is not to go on: its turn stops, or never begins.
    pub(super) fn stays_back(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        cx.emit(ChatEvent::Asks(ChatAsks::Rest));
    }

    pub(super) fn render_back(
        &self,
        id: u64,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self.chat();
        let (text, says) = if id == COMING {
            let text = self.coming.as_deref().unwrap_or_default();
            (text, says(asks_again(text), true, None))
        } else {
            let entry = chat.thread_of(self.place.as_deref()).and_then(|t| t.entry(id));
            let Some((entry, Kind::User { text, .. })) = entry.map(|e| (e, &e.kind)) else {
                return div().into_any_element();
            };
            let outcome = chat.thread.turn(entry.turn).and_then(|turn| turn.outcome);
            let last = chat.thread.entries().last().is_some_and(|e| e.turn == entry.turn);
            let runs = chat.working() && outcome.is_none() && last;
            (text.as_str(), says(asks_again(text), runs, outcome))
        };
        let happened = seen(text, epoch_now_ms()).unwrap_or_default();
        let words: SharedString = says.words.into();
        let stop = says.goes.then(|| {
            let stop = Button::new(("back-stop", id), "Stop")
                .variant(ButtonVariant::Text)
                .size(Size::Compact)
                .on_press(cx.listener(|this, _, _, cx| this.stays_back(cx)));
            let stop = div().debug_selector(|| "chat-back-stop".into()).child(stop);
            Tip::new(("back-stop-tip", id), "It stays at rest (Esc, Esc)", stop).flex_none()
        });
        let colour = hsla(if says.goes { t.text_dim } else { t.text_faint });
        div()
            .debug_selector(|| "chat-back".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(colour)
            .child(icons::icon(icons::RELOAD, 13.0).flex_none().text_color(colour))
            .child(Tip::new(("back-tip", id), happened, div().flex_none().child(words)))
            .children(stop)
            .child(div().flex_1().h(px(1.0)).bg(hsla(t.border)))
            .into_any_element()
    }
}

/// The row of the word to come.
pub(super) const ROW: Row = Row::Back(COMING);

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};
    use serde_json::json;
    use trunkr_chat::claude::Claude;
    use trunkr_chat::engine::Message;
    use trunkr_chat::model::Live;

    use super::super::standing::{Standing, chat};
    use super::*;

    const TOLD: &str = "[Trunkr restarted] Trunkr stopped. First look at what is done.";

    fn line(chat: &mut Standing) -> Option<gpui::Bounds<gpui::Pixels>> {
        chat.with(|_, window, _| window.refresh());
        chat.cx.debug_bounds("chat-back")
    }

    /// WHEN an agent ends before it heard what it was to hear first THEN its next start says that,
    /// and the one after it does not say it once more.
    #[gpui::test]
    fn what_it_never_heard_is_said_by_the_next_start(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let words = "You take over from another agent";
        chat.with(|view, _, cx| {
            view.hears_first(words.into());
            view.meets(Box::new(Claude::new(None, false)));
            view.talk.exited("It ended", epoch_now_ms());
            view.changed(cx);
            view.rest(cx);
            view.starts(view.folder.clone(), None, cx);
            assert_eq!(view.first_words().as_deref(), Some(words));
            view.stands(cx);
            let heard = |view: &ChatView| {
                let all = view.chat().thread.entries().iter();
                all.filter(|e| matches!(&e.kind, Kind::User { text, .. } if text == words)).count()
            };
            assert_eq!(heard(view), 1);
            view.rest(cx);
            assert_eq!(view.first_words(), None);
        });
    }

    /// WHEN the agent starts again THEN its answers show as it gives them now, and not one from
    /// before that had the same number.
    #[gpui::test]
    fn an_answer_of_before_does_not_show_again(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let says = |chat: &mut Standing, text: &str| {
            let content = json!([{"type": "text", "text": text}]);
            chat.hears(&json!({"type": "assistant", "message": {"id": text, "content": content}}));
            chat.with(|view, window, _| {
                window.refresh();
                let id = view.chat().thread.entries().last().unwrap().id;
                let open = !view.folds().open.insert(id);
                (id, format!("{:?}", view.page(id, text)), open)
            })
        };
        let (first, page, _) = says(&mut chat, "one");
        assert!(page.contains("one"), "{page}");
        chat.with(|view, _, cx| view.stands(cx));
        let (now, page, open) = says(&mut chat, "two");
        assert_eq!(first, now, "another number: this shows nothing");
        assert!(page.contains("two") && !open, "{page} {open}");
    }

    /// WHEN an agent is about to go on THEN one line at the end says so, the same line once it was
    /// told, and never the word itself or a second line.
    #[gpui::test]
    fn going_on_is_one_line_and_no_message(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        assert!(line(&mut chat).is_none());
        chat.with(|view, _, cx| view.is_coming(Some(TOLD.into()), cx));
        assert!(line(&mut chat).is_some());
        let rows = |chat: &mut Standing| {
            chat.with(|view, _, _| {
                view.shown.iter().filter(|(r, _)| matches!(r, Row::Back(_))).count()
            })
        };
        assert_eq!(rows(&mut chat), 1);
        chat.with(|view, _, cx| {
            view.talk.come_back(Some(Message::says(TOLD)), 0, epoch_now_ms());
            view.changed(cx);
        });
        assert_eq!((rows(&mut chat), chat.with(|view, _, _| view.chat().working())), (1, true));
        let user = |view: &ChatView| view.shown.iter().any(|(r, _)| matches!(r, Row::User(_)));
        assert!(!chat.with(|view, _, _| user(view)), "as if the user had said it");
        chat.with(|view, _, cx| view.is_coming(None, cx));
        assert_eq!(rows(&mut chat), 1);
        assert!(line(&mut chat).is_some());
        // Its turn is over: it says that it went on, and has nothing to stop.
        chat.hears(&json!({"type": "result", "subtype": "success", "is_error": false}));
        assert_eq!(says(false, false, Some(Outcome::Done)).words, "Restarted, went on");
        assert!(line(&mut chat).is_some());
    }

    /// WHEN Stop is pressed on that line THEN the turn stops, and before there is one the word never
    /// goes out.
    #[gpui::test]
    fn stop_is_on_the_line(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        chat.with(|view, _, cx| {
            view.is_coming(Some(TOLD.into()), cx);
            view.talk.come_back(Some(Message::says(TOLD)), 0, epoch_now_ms());
            view.changed(cx);
        });
        line(&mut chat);
        let at = chat.cx.debug_bounds("chat-back-stop").expect("no Stop").center();
        chat.cx.simulate_click(at, Modifiers::none());
        chat.cx.run_until_parked();
        assert!(chat.with(|view, _, _| view.chat().live == Live::Stopping));
    }
}
