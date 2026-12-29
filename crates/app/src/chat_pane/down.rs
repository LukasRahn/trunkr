//! The way back to the newest message: a button that comes up once the reader is above it, and that
//! says when something new came meanwhile.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use trunkr_chat::model::Kind;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{Tip, hsla, motion};

use super::ChatView;
use super::stage::{self, Beat, FADE, GLIDE, Paints, Spring, lerp, part};
use crate::icons;

const SIZE: f32 = 30.0;
/// Nearer to the end than this it is no help.
const NEAR: f32 = 48.0;
const NEW: &str = "New";

pub(super) struct Down {
    /// How much of it is there, and of its word.
    there: Spring,
    says: Spring,
    beat: Beat,
    /// The newest entry when the reader left the end, and how long it was.
    left: Option<(u64, usize)>,
}

impl Default for Down {
    fn default() -> Down {
        let (there, says) = (Spring::new(0.0, GLIDE), Spring::new(0.0, FADE));
        Down { there, says, beat: Beat::default(), left: None }
    }
}

impl Down {
    /// Whether something came since the reader left the end; `newest` is the last entry now, and
    /// how long it is.
    fn follows(&mut self, at_end: bool, newest: (u64, usize)) -> bool {
        if at_end {
            self.left = Some(newest);
        }
        newest > *self.left.get_or_insert(newest)
    }

    /// The entries are counted anew.
    pub(super) fn anew(&mut self) {
        self.left = None;
    }

    fn rests(&self) -> bool {
        self.there.rests() && self.says.rests()
    }

    /// `secs` on, or to where it goes at once; whether it goes on after that.
    fn moves(&mut self, shows: bool, says: bool, secs: Option<f32>) -> bool {
        self.there.to = f32::from(u8::from(shows));
        // It goes with the word it has, and comes with the one it needs.
        if shows {
            self.says.to = f32::from(u8::from(says));
        }
        if self.there.now < 0.01 {
            self.says.set(self.says.to);
        }
        for spring in [&mut self.there, &mut self.says] {
            match secs {
                Some(secs) => spring.run(secs),
                None => spring.set(spring.to),
            }
        }
        !self.rests()
    }
}

impl ChatView {
    /// Whether the end is far enough below what is in view to need a way there.
    fn above_the_end(&self) -> bool {
        !self.list.is_following_tail() && !self.glides_to_end() && self.rail.below > NEAR
    }

    /// End goes there too, where it has nothing to do in the message field.
    pub(super) fn end_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let over = self.card.is_some() || self.viewer.is_some();
        let nothing = self.at_composer(window, cx) && self.composer.read(cx).text(cx).is_empty();
        if nothing && !over && self.above_the_end() {
            cx.stop_propagation();
            self.glide_to_end(cx);
        }
    }

    pub(super) fn render_down(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shows = self.above_the_end() && !self.rail.reel.open;
        let thread = self.chat().thread_of(self.place.as_deref());
        let newest = thread.and_then(|thread| thread.entries().last()).map_or((0, 0), |e| {
            (e.id, if let Kind::Text { text, .. } = &e.kind { text.len() } else { 0 })
        });
        let at_end = self.list.is_following_tail();
        let down = &mut self.rail.down;
        let new = down.follows(at_end, newest);
        let secs = down.beat.passed(!down.rests());
        if down.moves(shows, new, motion::moving(cx).then_some(secs)) {
            window.request_animation_frame();
        }
        let (there, says) = (down.there.now, part(down.says.now));
        if there < 0.01 {
            return None;
        }
        let word = stage::wide(NEW, tokens::UI_FONT_SM, false, window) + 5.0;
        let ink = if new { t.accent.visible_on(t.bg_elev) } else { t.text };
        let word = div()
            .w(px(word * says))
            .overflow_hidden()
            .whitespace_nowrap()
            .opacity(says)
            .child(div().pl(px(5.0)).child(NEW));
        let button = div()
            .id("chat-down")
            .debug_selector(|| "chat-down".into())
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .h(px(SIZE))
            .min_w(px(SIZE))
            .px(px(lerp(0.0, 10.0, says)))
            .rounded_full()
            .bg(hsla(t.bg_elev))
            .shadow(Paints::of(t).under_tile(1.0))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.bg_active)))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(icons::icon(icons::DOWN, 15.0).text_color(hsla(ink)))
            .child(word)
            .on_click(cx.listener(|this, _, _, cx| this.glide_to_end(cx)));
        let empty = self.composer.read(cx).text(cx).is_empty();
        let tip = if empty { "Newest (End)" } else { "Newest" };
        let row = div()
            .absolute()
            .bottom(px(lerp(-4.0, tokens::SPACE_SM, there)))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .opacity(part(there));
        Some(row.child(Tip::new("chat-down-tip", tip, button).above()).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext};
    use trunkr_chat::engine::Starting;
    use trunkr_chat::model::{Chat, Sent};
    use trunkr_chat::talk::Talk;

    use super::*;

    /// A chat of sixty prompts with a command after each, and answers.
    fn long(cx: &mut TestAppContext, still: bool) -> (Entity<ChatView>, &mut VisualTestContext) {
        let config =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(crate::config::AppConfig(config));
            cx.set_reduce_motion(still);
        });
        cx.executor().allow_parking();
        let mut chat = Chat::default();
        for n in 0..120u64 {
            chat.thread.begin(Some(n));
            let text = if n % 2 == 0 { format!("Prompt {n}") } else { "/model opus".into() };
            chat.thread.push(
                Some(n),
                "",
                Kind::User { text, images: Vec::new(), sent: Sent::Read },
            );
            let text = format!("Answer {n}\n\nIt has\n\nsome lines.");
            chat.thread.push(Some(n), "", Kind::Text { text, open: false });
        }
        let agent = trunkr_core::agents::find("claude").unwrap();
        let folder = std::env::temp_dir();
        let (view, cx) = cx.add_window_view(|_, cx| ChatView::new(agent, folder, None, 13.0, cx));
        view.update(cx, |view, cx| {
            view.talk = Talk::new(Box::new(Starting::over(chat)));
            view.changed(cx);
        });
        (view, cx)
    }

    /// Draws until nothing moves; where the way down is then.
    fn rests(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        let since = Instant::now();
        let mut frames = 0;
        while frames < 4 || view.update(cx, |view, _| view.moves() || !view.rail.down.rests()) {
            assert!(since.elapsed() < Duration::from_secs(20), "it never rests");
            draw(view, cx);
            std::thread::sleep(Duration::from_millis(4));
            frames += 1;
        }
        cx.debug_bounds("chat-down")
    }

    fn draw(view: &Entity<ChatView>, cx: &mut VisualTestContext) {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    fn follows(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        view.update(cx, |view, _| view.list.is_following_tail())
    }

    /// The row on top.
    fn on_top(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> usize {
        view.update(cx, |view, _| view.list.logical_scroll_top().item_ix)
    }

    /// WHEN the reader is above the end of a long chat THEN the way down shows, also where the rows
    /// between were never drawn, and a click on it goes to the end, where it is gone.
    #[gpui::test]
    fn the_way_down_shows_above_the_end_and_goes_there(cx: &mut TestAppContext) {
        for still in [true, false] {
            let (view, cx) = long(cx, still);
            assert_eq!(rests(&view, cx), None, "it opens at the end");
            // Far away, a room or so, and with the End key.
            for (row, key) in [(9, false), (225, false), (9, true)] {
                view.update(cx, |view, cx| {
                    view.scrolled_by_hand();
                    let at = gpui::ListOffset { item_ix: row, offset_in_item: px(0.0) };
                    view.list.pause_following_tail();
                    view.list.scroll_to(at);
                    cx.notify();
                });
                let button = rests(&view, cx).expect("the way down");
                match key {
                    false => cx.simulate_click(button.center(), Modifiers::default()),
                    true => cx.update(|window, cx| {
                        view.update(cx, |view, cx| {
                            window.focus(&view.composer.focus_handle(cx), cx);
                            view.end_key(window, cx);
                        });
                    }),
                }
                assert!(still || view.update(cx, |view, _| view.glides_to_end()));
                assert_eq!(rests(&view, cx), None);
                assert!(follows(&view, cx), "{row} {key} {still}");
            }
        }
    }

    /// WHEN the user goes from prompt to prompt THEN the commands between are passed over, and it
    /// ends a way down that is not over.
    #[gpui::test]
    fn from_prompt_to_prompt_past_the_commands(cx: &mut TestAppContext) {
        let (view, cx) = long(cx, false);
        rests(&view, cx);
        for _ in 0..3 {
            let was = on_top(&view, cx);
            view.update(cx, |view, cx| view.jump(true, cx));
            rests(&view, cx);
            let top = on_top(&view, cx);
            assert!(top < was);
            view.update(cx, |view, _| {
                let super::super::Row::User(id) = view.shown[top].0 else { panic!("no prompt") };
                let said = &view.chat().thread.entry(id).unwrap().kind;
                assert!(!trunkr_chat::trail::is_command(said));
            });
        }
        let was = on_top(&view, cx);
        view.update(cx, |view, cx| view.glide_to_end(cx));
        // Until it is past that prompt, however fast it is drawn.
        while on_top(&view, cx) <= was {
            draw(&view, cx);
        }
        view.update(cx, |view, cx| view.jump(true, cx));
        assert!(rests(&view, cx).is_some() && !follows(&view, cx) && on_top(&view, cx) >= was);
    }

    /// WHEN something comes while the reader is above the end THEN the button says so, also where
    /// the last answer only grows, until they are at the end again.
    #[test]
    fn it_says_what_came_since_the_reader_left_the_end() {
        let mut down = Down::default();
        assert!(!down.follows(true, (4, 10)) && !down.follows(false, (4, 10)), "nothing yet");
        assert!(down.follows(false, (4, 11)) && down.follows(false, (5, 0)));
        assert!(!down.follows(true, (5, 0)) && !down.follows(false, (5, 0)));
        assert!(down.follows(false, (6, 0)));
        down.anew();
        assert!(!down.follows(false, (2, 0)));
    }

    /// WHEN it comes and goes THEN it comes to rest, and has no word it had before.
    #[test]
    fn it_comes_and_goes_and_rests() {
        let mut down = Down::default();
        assert!(!down.moves(false, false, Some(0.016)));
        for (shows, says) in [(true, true), (false, false), (true, false), (false, false)] {
            let first = down.moves(shows, says, Some(0.016));
            assert!(first && (says || !shows || down.says.now == 0.0));
            assert!((0..200).any(|_| !down.moves(shows, says, Some(0.016))), "it never rests");
            assert_eq!(down.there.now, f32::from(u8::from(shows)));
        }
        assert!(!down.moves(true, true, None) && (down.there.now, down.says.now) == (1.0, 1.0));
    }
}
