//! Settings › Terminal's font and cursor, over a line that shows them at once: a piece of a
//! terminal, drawn as the panes draw theirs.

use std::time::{Duration, Instant};

use gpui::{AnyElement, App, Context, Entity, SharedString, Task, Window, div, prelude::*, px};
use serde_json::{Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_core::terminal_look::{self, BLINK_KEY, CURSOR_KEY, CursorLook, CursorShape, FONT_KEY};
use trunkr_core::timers::CursorBlink;
use trunkr_ui::{Select, SelectEvent, Size, hsla};

use super::rows::{Line, icheck, irow, irow_with, seg};
use super::{SettingsPanel, set_setting, setting, setting_value};
use crate::pane::glance::Glance;

/// What the live line shows: letters that are easily one for the other, and the colours.
const SAMPLE: &str = "\x1b[32m\u{2713}\x1b[0m 128 passed  \x1b[31m\u{2717}\x1b[0m 1 failed  \
                      \x1b[2m0O 1lI {}[] => !=\x1b[0m\r\n\x1b[36m~/shop\x1b[0m \x1b[1m>\x1b[0m npm test";
const SAMPLE_CELLS: (usize, usize) = (120, 2);

/// Settings' part of the page: the font's list, and the line.
pub(super) struct TerminalText {
    font: Entity<Select>,
    line: Entity<LiveLine>,
}

/// The entry of the list that takes the app's own choice.
const DEFAULT: &str = "Default";

impl TerminalText {
    pub(super) fn new(cx: &mut Context<SettingsPanel>) -> Self {
        let font = font_list(cx);
        if trunkr_ui::mono_fonts::mono_fonts().is_empty() {
            // The list may be open by then, and searched: it fills up as it is.
            let (look, list) = (trunkr_ui::mono_fonts::find(cx), font.downgrade());
            cx.spawn(async move |_, cx| {
                look.await;
                let _ = cx.update(|cx| {
                    let (names, faces, at) = fonts(cx);
                    list.update(cx, |list, cx| list.set_options(names, faces, at, cx))
                });
            })
            .detach();
        }
        TerminalText { font, line: cx.new(|_| LiveLine { since: Instant::now(), turn: None }) }
    }

    /// The line, the font, the cursor and its blinking.
    pub(super) fn rows(&self, t: &ChromeTheme, cx: &App) -> Vec<AnyElement> {
        let look = CursorLook::of(crate::config::settings(cx));
        let shapes = CursorShape::ALL.map(|(shape, name, _)| (name, shape == look.shape));
        let shapes = seg("set-cursor-seg", &shapes, t, |i, cx| {
            set_setting(cx, CURSOR_KEY, json!(CursorShape::ALL[i].2))
        });
        let blinks = icheck("set-cursor-blink", setting(cx, BLINK_KEY, true), |on, _, cx| {
            set_setting(cx, BLINK_KEY, json!(on))
        });
        let picked = terminal_look::font(crate::config::settings(cx));
        let gone = picked.filter(|name| trunkr_ui::has_font(name) == Some(false));
        let line = match gone {
            Some(name) => Some(Line::wrong_whole(format!("{name} is not installed here"))),
            None => row_of("set-term-font").desc.map(Line::from),
        };
        let font = div().w(px(220.0)).child(self.font.clone());
        vec![
            self.line.clone().into_any_element(),
            irow_with("set-term-font", line, font, t),
            irow("set-cursor", shapes, t),
            blinks.into_any_element(),
        ]
    }
}

/// The entries of the list, the font each is written in, and which of them is picked. Before the
/// fonts are known there is the picked one alone.
fn fonts(cx: &App) -> (Vec<SharedString>, Vec<Option<SharedString>>, usize) {
    let picked = terminal_look::font(crate::config::settings(cx));
    let known = trunkr_ui::mono_fonts::mono_fonts();
    let alone = || picked.and_then(trunkr_ui::installed_font).into_iter().collect();
    let all: Vec<&str> = if known.is_empty() { alone() } else { known.to_vec() };
    let at = picked.and_then(|name| all.iter().position(|f| f.eq_ignore_ascii_case(name)));
    let names = [DEFAULT].into_iter().chain(all.iter().copied()).map(SharedString::from);
    let faces = [None].into_iter().chain(all.iter().map(|f| Some((*f).into())));
    (names.collect(), faces.collect(), at.map_or(0, |at| at + 1))
}

/// The list of the fonts, each in itself.
fn font_list(cx: &mut Context<SettingsPanel>) -> Entity<Select> {
    let (names, faces, at) = fonts(cx);
    let own = Some(SharedString::from(trunkr_ui::own_term_font()));
    let list = cx.new(|cx| {
        let list = Select::new(Size::Compact, names, at, cx);
        list.with_ends(vec![own]).with_fonts(faces).with_search("Search fonts", cx)
    });
    cx.subscribe(&list, |_, list, SelectEvent::Changed(i), cx| {
        let name = list.read(cx).option(*i).filter(|_| *i > 0).cloned();
        set_setting(cx, FONT_KEY, name.map_or(Value::Null, |name| json!(name.as_ref())));
    })
    .detach();
    list
}

/// The line. Its cursor blinks while the page shows it.
struct LiveLine {
    since: Instant,
    /// The wait for the cursor's next turn; a line nobody draws starts no other.
    turn: Option<Task<()>>,
}

impl Render for LiveLine {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = CursorLook::of(crate::config::settings(cx));
        let theme = crate::theme::palette(cx).terminal;
        let mut frame = trunkr_term::sample(SAMPLE, SAMPLE_CELLS, &theme, look);
        self.turn = None;
        if look.blinks {
            let since = self.since.elapsed().as_millis() as u64;
            if !CursorBlink::shown(since) {
                frame.cursor = None;
            }
            let wait = Duration::from_millis(CursorBlink::next_toggle_in(since) + 2);
            self.turn = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
        let size = setting_value(cx, "fontSize").and_then(Value::as_f64);
        let size =
            size.map_or(trunkr_core::zoom::DEFAULT_FONT_SIZE, trunkr_core::zoom::clamp_to_range);
        let shown = Glance::of(frame, theme);
        div()
            .debug_selector(|| "set-term-line".into())
            .m(px(tokens::SPACE_MD))
            .px(px(tokens::SPACE_LG))
            .py(px(tokens::SPACE_MD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .bg(hsla(shown.ground()))
            .overflow_hidden()
            .child(shown.draw_focused(size as f32, cx))
    }
}
