//! What the keys of the message field do besides writing: a stop that takes two, and with nothing
//! written the queue, the effort and what the agent may do. `trunkr_core::chat_keys` names them for
//! the Keyboard page.

use std::time::Duration;

use gpui::{
    AnimationExt, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Styled,
    Task, Window, div, px, relative,
};
use trunkr_chat::claude::ULTRACODE;
use trunkr_chat::model::Phase;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::motion::Curve;
use trunkr_ui::{flash_refused, hsla, shadow, text_input_actions as text};

use super::{ChatEvent, ChatView};
use crate::pane::ChatAsks;

/// How long the first Esc counts.
const AGAIN: Duration = Duration::from_millis(1800);

/// The first Esc of a stop, until it no longer counts.
pub(super) struct Esc {
    /// Another one is another line.
    n: u64,
    _ends: Task<()>,
}

impl ChatView {
    /// Whether nothing is written: then some keys are for what stands around the field.
    pub(super) fn field_is_empty(&self, cx: &App) -> bool {
        self.composer.read(cx).text(cx).is_empty() && self.has_no_draft(cx)
    }

    /// Whether a key in the empty field is the chat's.
    fn takes_empty(&self, window: &Window, cx: &Context<Self>) -> bool {
        let over = self.covered(cx) || self.popup.is_some();
        self.at_composer(window, cx) && !over && self.field_is_empty(cx)
    }

    /// Whether there is something to stop: its turn, or that it goes on after a restart.
    pub(super) fn can_stop(&self) -> bool {
        self.chat().working() || self.coming.is_some()
    }

    /// The first Esc only says what the next one does.
    pub(super) fn esc_stops(&mut self, cx: &mut Context<Self>) {
        if self.esc.take().is_some() {
            return self.stays_back(cx);
        }
        let ends = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AGAIN).await;
            let _ = this.update(cx, |this, cx| {
                this.esc = None;
                cx.notify();
            });
        });
        self.esc = Some(Esc { n: epoch_now_ms(), _ends: ends });
        cx.notify();
    }

    /// Over the stop, while the next Esc would press it.
    pub(super) fn render_esc(&self, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let esc = self.esc.as_ref().filter(|_| self.can_stop())?;
        let words = div()
            .debug_selector(|| "chat-esc-again".into())
            .px(px(10.0))
            .py(px(4.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border_active))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child("Esc again to stop");
        let still = cx.reduce_motion();
        // In fast, there as long as it counts, and out as it ends.
        let whole = gpui::Animation::new(AGAIN).with_easing(|part| part);
        let shows = move |part: f32| match still {
            true => 1.0,
            false => (part / 0.07).min((1.0 - part) / 0.09).clamp(0.0, 1.0),
        };
        let words = words.with_animation(("chat-esc", esc.n), whole, move |el, part| {
            let shown = shows(part);
            el.opacity(shown).top(px(4.0 * (1.0 - Curve::EASE_OUT.at(shown))))
        });
        let at = div().absolute().right_0().bottom(relative(1.0)).pb(px(tokens::SPACE_XS));
        Some(at.child(div().relative().child(words)).into_any_element())
    }

    /// The message that waits longest goes now, into what the agent does.
    pub(super) fn send_next(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.talk.queue().first().map(|queued| queued.id) else { return };
        cx.emit(ChatEvent::Typed);
        self.talk.send_now(id, epoch_now_ms());
        if matches!(self.chat().phase, Phase::Ended(_)) {
            cx.emit(ChatEvent::Asks(ChatAsks::Restart));
        }
        self.changed(cx);
        self.go_to_end(cx);
    }

    /// The message that waits last stands in the empty field, and waits no more. `false`: none does.
    pub(super) fn takes_last_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.recalled.is_some() || !self.takes_empty(window, cx) {
            return false;
        }
        let Some(id) = self.talk.queue().last().map(|queued| queued.id) else { return false };
        self.edit_queued(id, window, cx);
        true
    }

    pub(super) fn harder(
        &mut self,
        _: &text::SelectUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_effort(true, window, cx);
    }

    pub(super) fn easier(
        &mut self,
        _: &text::SelectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_effort(false, window, cx);
    }

    /// One level up or down. Ultracode is the picker's to turn on, and one step down turns it off.
    fn step_effort(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.takes_empty(window, cx) {
            return;
        }
        cx.stop_propagation();
        let (levels, _, ultra) = self.levels();
        if ultra {
            if !up {
                self.toggle_ultracode(cx);
            }
            return;
        }
        let now = self.chat().effort.clone().filter(|effort| effort != ULTRACODE);
        let at = now.and_then(|now| levels.iter().position(|level| *level == now));
        let to = match at {
            Some(at) => at.checked_add_signed(if up { 1 } else { -1 }),
            // The agent has not said where it is: the middle is a good start.
            None => Some(levels.len() / 2),
        };
        if let Some(level) = to.and_then(|to| levels.get(to)).cloned() {
            self.pick_effort(&level, cx);
        } else if levels.is_empty() && !self.chat().models.is_empty() {
            flash_refused(window, cx, "This model has no effort to pick");
        }
    }

    /// The next of what the agent may do, but never Full access: that is a click's alone.
    pub(super) fn next_mode(&mut self, cx: &mut Context<Self>) {
        let chat = self.chat();
        let modes: Vec<&str> =
            chat.modes.iter().filter(|mode| !mode.full).map(|mode| mode.id.as_str()).collect();
        let at = modes.iter().position(|id| chat.mode.as_deref() == Some(id));
        let next = at.map_or(0, |at| (at + 1) % modes.len());
        if let Some(id) = modes.get(next).map(|id| (*id).to_owned()) {
            self.pick_mode(&id, false, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use trunkr_chat::engine::Message;
    use trunkr_chat::model::{Kind, Live};

    use super::super::standing::{Standing, chat};
    use super::*;

    fn says(chat: &mut Standing, text: &str) {
        chat.with(|view, _, cx| {
            view.talk.submit(Message::says(text), false, epoch_now_ms());
            view.changed(cx);
        });
    }

    fn waits(chat: &mut Standing) -> Vec<String> {
        chat.with(|view, _, _| view.talk.queue().iter().map(|q| q.message.text.clone()).collect())
    }

    /// WHEN Esc is pressed while the agent works THEN it goes on and the next Esc is said to stop
    /// it; that one does, but not once the first is a while ago.
    #[gpui::test]
    fn a_stop_takes_two(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        says(&mut chat, "work");
        let stops =
            |chat: &mut Standing| chat.with(|view, _, _| view.chat().live == Live::Stopping);
        chat.keys("escape");
        assert!(!stops(&mut chat));
        assert!(chat.cx.debug_bounds("chat-esc-again").is_some());
        chat.cx.executor().advance_clock(AGAIN);
        chat.cx.run_until_parked();
        chat.keys("escape");
        assert!(!stops(&mut chat), "the first one was long ago");
        chat.keys("escape");
        assert!(stops(&mut chat));
        assert!(chat.with(|view, _, _| view.esc.is_none()));
    }

    /// WHEN the field is empty THEN Up takes the last waiting message back, once, and Ctrl+Enter
    /// sends the first; with words in it neither is about the queue.
    #[gpui::test]
    fn an_empty_field_has_the_queue_at_hand(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        for text in ["work", "one", "two", "three"] {
            says(&mut chat, text);
        }
        chat.keys("up");
        assert_eq!(chat.field(), "three");
        assert_eq!(waits(&mut chat), ["one", "two"], "it waits no more");
        chat.keys("up");
        assert_eq!((chat.field().as_str(), waits(&mut chat).len()), ("three", 2));
        chat.with(|view, _, cx| view.composer.update(cx, |area, cx| area.set_text("", cx)));
        // Cmd+Enter is the pane's on a Mac.
        chat.keys("ctrl-enter");
        assert_eq!(waits(&mut chat), ["two"]);
        let last = chat.with(|view, _, _| {
            view.chat().thread.entries().iter().rev().find_map(|entry| match &entry.kind {
                Kind::User { text, .. } => Some(text.clone()),
                _ => None,
            })
        });
        assert_eq!(last.as_deref(), Some("one"));
    }

    /// WHEN Shift and the arrows are pressed in an empty field THEN the effort steps, and in a
    /// written one they choose text. Shift+Tab goes through the modes and never into Full access.
    #[gpui::test]
    fn effort_and_mode_are_a_key_away(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let now = |chat: &mut Standing| {
            chat.with(|view, _, _| (view.chat().effort.clone(), view.chat().mode.clone()))
        };
        chat.with(|view, _, cx| view.pick_effort("medium", cx));
        chat.keys("shift-up");
        assert_eq!(now(&mut chat).0.as_deref(), Some("high"));
        chat.keys("shift-up shift-up shift-up");
        assert_eq!(now(&mut chat).0.as_deref(), Some("max"), "Ultracode takes a click");
        chat.keys("shift-down");
        assert_eq!(now(&mut chat).0.as_deref(), Some("high"));
        let mut seen = Vec::new();
        for _ in 0..5 {
            chat.keys("shift-tab");
            seen.extend(now(&mut chat).1);
        }
        assert_eq!(seen, ["acceptEdits", "plan", "auto", "default", "acceptEdits"]);
        chat.with(|view, _, cx| view.composer.update(cx, |area, cx| area.set_text("a", cx)));
        chat.keys("shift-up");
        assert_eq!(now(&mut chat).0.as_deref(), Some("high"));
    }
}
