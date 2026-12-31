//! What the user says on a page whose agent is in a terminal: it goes into the agent's prompt, where
//! they read it and press Enter. As in a chat, another answer takes the place of the one before, as
//! long as that alone stands there: only of Claude Code's prompt the screen says so. In any other it
//! goes below.

use std::time::Duration;

use gpui::{Context, Window};
use trunkr_core::layout::PaneId;

use super::Workspace;
use super::send::Put;
use crate::browser_pane::Words;

/// How long the prompt may take to be empty, and how often it is looked at.
const EMPTIES: Duration = Duration::from_millis(900);
const LOOK: Duration = Duration::from_millis(30);

/// The last answer of a page that went into a terminal's prompt.
pub(super) struct Answer {
    text: String,
    /// The one before is on its way out, and this one waits for that.
    waits: bool,
}

impl Workspace {
    /// `words` go from a page into the prompt in terminal `home`. Whether they do.
    pub(super) fn page_words_into_prompt(
        &mut self,
        home: PaneId,
        words: &Words,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = words.text();
        let answers = matches!(words, Words::Answer { .. });
        if answers && let Some(before) = self.browsers.answers.get_mut(&home) {
            if before.waits {
                before.text = text;
                return true;
            }
            let pane = self.panes.get(&home);
            if pane.is_some_and(|pane| pane.view.read(cx).takes_back(&before.text)) {
                *before = Answer { text, waits: true };
                self.answer_once_empty(home, window, cx);
                return true;
            }
        }
        let draft = self.panes.get(&home).is_some_and(|pane| pane.view.read(cx).has_draft());
        let put = if draft { Put::Below } else { Put::Insert };
        let there = self.puts_page_words(home, &text, put, window, cx);
        if there && answers {
            let panes = &self.panes;
            self.browsers.answers.retain(|pane, _| panes.contains_key(pane));
            self.browsers.answers.insert(home, Answer { text, waits: false });
        }
        there
    }

    fn puts_page_words(
        &mut self,
        home: PaneId,
        text: &str,
        put: Put,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let put = self.deliver(home, text, put, window, cx);
        put.inspect_err(|why| trunkr_ui::flash_refused(window, cx, *why)).is_ok()
    }

    /// The answer that waits goes into the prompt in `home` as that is empty; below what is still
    /// there after a moment.
    fn answer_once_empty(&mut self, home: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let holds = |ws: &Workspace, cx: &gpui::App| {
                ws.panes.get(&home).is_some_and(|pane| pane.view.read(cx).has_unsent())
            };
            let mut left = EMPTIES.as_millis() / LOOK.as_millis();
            let mut full = true;
            while full && left > 0 {
                cx.background_executor().timer(LOOK).await;
                full = this.read_with(cx, holds).unwrap_or(false);
                left -= 1;
            }
            let _ = this.update_in(cx, |ws, window, cx| {
                let Some(answer) = ws.browsers.answers.get_mut(&home) else { return };
                answer.waits = false;
                let (text, put) =
                    (answer.text.clone(), if full { Put::Below } else { Put::Insert });
                if !ws.puts_page_words(home, &text, put, window, cx) {
                    ws.browsers.answers.remove(&home);
                }
            });
        })
        .detach();
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{Entity, TestAppContext};
    use trunkr_pulse::{Agent, Key, Status};

    use super::super::all_pages::tests::{page, window};
    use super::super::failover::tests::Cx;
    use super::super::send::tests::{CLAUDE, reports};
    use super::*;

    /// Claude Code's screen with `prompt` in its composer.
    fn screen(prompt: &str) -> String {
        CLAUDE.replacen("\u{276f} ", &format!("\u{276f} {prompt}"), 1)
    }

    fn shows(view: &Entity<Workspace>, prompt: &str, cx: &mut Cx) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| {
                pane.feed_output(b"\x1b[?2004h");
                pane.feed_output(screen(prompt).as_bytes());
                pane.set_status(reports(Agent::Claude, Status::Idle, Key::Ready), cx);
            });
        });
        cx.run_until_parked();
    }

    fn sent(view: &Entity<Workspace>, cx: &mut Cx) -> String {
        cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent())
    }

    /// WHEN the user takes another answer of a page from a terminal THEN it stands in the prompt in
    /// the place of the one before, once that is out of it; below it where the user wrote something
    /// of their own there. None is sent.
    #[gpui::test]
    fn another_answer_takes_the_place_of_the_one_before(cx: &mut TestAppContext) {
        let (view, cx, _two, _data) = window(cx);
        let checkout = page("Checkout", cx).unwrap();
        let take = |what: &str, cx: &mut Cx| {
            let words = Words::Answer { text: what.to_owned(), button: 1, by_mouse: true };
            let there = cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.words_from_page(2, &checkout, &words, window, cx))
            });
            cx.run_until_parked();
            assert!(there, "{what}");
            sent(&view, cx)
        };
        let pasted = |text: &str| format!("\x1b[200~{text}\x1b[201~");
        shows(&view, "", cx);
        sent(&view, cx);
        assert_eq!(take("Checkout: Take A", cx), pasted("Checkout: Take A"));

        shows(&view, "Checkout: Take A", cx);
        let keys = take("Checkout: Take B", cx);
        assert!(keys.starts_with('\u{5}') && !keys.contains("Take"), "it goes first: {keys:?}");
        // The user is quicker than the prompt: their last word counts.
        assert_eq!(take("Checkout: Take C", cx), "");
        shows(&view, "", cx);
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
        assert_eq!(sent(&view, cx), pasted("Checkout: Take C"));

        shows(&view, "Checkout: Take C, please", cx);
        let below = take("Checkout: Take D", cx);
        assert!(below.starts_with("\x1b[200~") && below.ends_with("Checkout: Take D\x1b[201~"));
        assert!(!below.contains('\r'), "{below:?}");
    }
}
