//! The strips under a browser pane's bar, each one line on the bar's ground: what the page asks,
//! the pop-up it did not get, the element to pick ([`super::pick`]), "Find on page" and its
//! downloads. They are the app's own drawing, never over the page's, so a page cannot paint one;
//! and they take no more of a small pane than leaves the page [`STAGE_LEAST`].

use trunkr_core::page_asks::Piece;
use trunkr_ui::plain_font;

use super::asks::answer_button;
use super::bar::bar_button;
use super::*;

/// A strip's height: a compact control with 3 px over and under it.
const STRIP_H: f32 = tokens::CTL_H_SM + 6.0;
/// What the strips leave of the stage; one that does not fit waits.
const STAGE_LEAST: f32 = 80.0;
/// Under this the count of matches goes.
const FIND_ROOMY: f32 = 260.0;

/// The find field's width in a wide pane: what belongs to it stays beside it.
const FIND_WIDEST: f32 = 420.0;

/// How the matches of "Find on page" are, once the engine has said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Found {
    /// The one that shows, from 1.
    pub at: usize,
    pub of: usize,
}

pub(super) fn strip(t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(STRIP_H))
        .px(px(tokens::SPACE_SM))
        .gap(px(tokens::SPACE_SM))
        .bg(hsla(t.bg))
        .font_family(ui_font())
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
}

/// A line with hosts in it on one row. Where it does not fit, a long host loses its beginning
/// first, as its end says whose site it is, and that end always shows; then the words lose their
/// end, and a short host is the last to go. The whole line shows on hover while it is cut.
pub(super) fn host_line(id: &'static str, pieces: &[Piece]) -> Tip {
    /// What stays of a long host, in letters and in width.
    const LEAST: (usize, f32) = (20, 130.0);
    let whole: String = pieces.iter().map(Piece::text).collect();
    let row = div().flex().children(pieces.iter().map(|piece| {
        let part = div().min_w(px(0.0)).overflow_hidden().child(piece.text().to_owned());
        match piece {
            Piece::Host(host) if host.chars().count() > LEAST.0 => {
                part.min_w(px(LEAST.1)).flex_shrink(1e8).text_ellipsis_start()
            }
            Piece::Host(_) => part.flex_shrink(1.0).text_ellipsis_start(),
            Piece::Words(_) => part.flex_shrink(1e4).text_ellipsis(),
        }
    }));
    Tip::new(id, whole, row).when_cut().min_w(px(0.0)).overflow_hidden().whitespace_nowrap()
}

impl BrowserPane {
    /// How high the bar and the strips under it are.
    pub(crate) fn head_h(&self) -> f32 {
        super::bar::BAR_H + self.strips as f32 * STRIP_H
    }

    /// Everything under the bar, in a box of this size: the strips that fit, then the stage.
    pub(super) fn render_below(
        &mut self,
        room: gpui::Size<Pixels>,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut left = f32::from(room.height) - STAGE_LEAST;
        let mut fits = || {
            left -= STRIP_H;
            left >= 0.0
        };
        let asks = self.asking.front().is_some_and(|ask| !ask.is_card()) && fits();
        let question = asks.then(|| self.render_question(window, cx));
        let blocked = (self.has_blocked() && fits()).then(|| self.render_blocked(t, cx));
        let rows = self.pick.rows(room.width.into());
        let pick = (rows > 0 && (0..rows).all(|_| fits()))
            .then(|| self.render_pick(room.width.into(), t, cx));
        let notes = match &self.own {
            Some(own) if own.compare.is_some() => 1,
            Some(own) => own.notes.rows(),
            None => 0,
        };
        let notes = if (0..notes).all(|_| fits()) { notes } else { 0 };
        let own = (notes > 0).then(|| {
            let wide = room.width.into();
            self.render_compare_strip(wide, t, cx).or_else(|| self.render_notes(wide, t, cx))
        });
        let find = (self.finding && fits()).then(|| self.render_find(room.width.into(), t, cx));
        let rows = (0..self.downloads.strips(usize::MAX).len()).take_while(|_| fits()).count();
        let downloads = self.render_downloads(room.width.into(), rows, t, cx);
        let one = [question.is_some(), blocked.is_some(), find.is_some()];
        let picks = if pick.is_some() { self.pick.rows(room.width.into()) } else { 0 };
        self.strips = one.into_iter().filter(|shown| *shown).count() + picks + notes + rows;
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(question)
            .children(blocked)
            .children(pick.flatten())
            .children(own.flatten())
            .children(find)
            .children(downloads)
            .child(self.render_stage(room.width.into(), t, window, cx))
    }

    /// What the page asks. It draws in the base theme's colours and font, as every question for a
    /// yes: a theme's file cannot hide its words.
    fn render_question(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = crate::theme::asking_chrome(cx);
        self.asking.is_up(window);
        let Some(ask) = self.asking.front() else { return div().into_any_element() };
        let (yes, no) = ask.choices();
        let line = host_line("bp-ask-line", &self.ask_pieces(ask)).chrome(t).flex_1();
        let strip = strip(&t)
            .debug_selector(|| "bp-ask".into())
            .child(line)
            .child(answer_button("bp-ask-yes", yes, true, t, cx))
            .child(answer_button("bp-ask-no", no, false, t, cx));
        plain_font(strip).into_any_element()
    }

    /// "Find on page": the text, how many there are, the match before and the next one, and its
    /// close. Enter finds the next, Shift+Enter the one before, Esc closes.
    fn render_find(&self, width: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let dim = t.text_dim;
        let some = self.found.is_none_or(|found| found.of > 0);
        let step = |id: &'static str, glyph: &'static [u8], tip: &'static str, back: bool| {
            let find = cx.listener(move |this, _: &Pressed, _, cx| this.find_next(back, cx));
            bar_button(id, glyph, tip.into(), some, dim, t, find)
        };
        let close = cx.listener(|this, _: &Pressed, window, cx| this.close_find(window, cx));
        let close =
            bar_button("bp-find-close", icons::CLOSE, "Close (Esc)".into(), true, dim, t, close);
        let count = self.found.map(|found| match found.of {
            0 => "No match".to_owned(),
            of => format!("{} of {of}", found.at.max(1)),
        });
        let count = count.filter(|_| width >= FIND_ROOMY).map(|count| {
            div()
                .debug_selector(|| "bp-found".into())
                .flex_none()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(count)
        });
        strip(t)
            .debug_selector(|| "bp-find".into())
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    // Both end a word that is still being composed first.
                    _ if this.find.read(cx).is_composing(cx) => return,
                    "escape" => this.close_find(window, cx),
                    "enter" => this.find_next(e.keystroke.modifiers.shift, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(div().flex_1().min_w(px(60.0)).max_w(px(FIND_WIDEST)).child(self.find.clone()))
            .children(count)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .child(step("bp-find-prev", icons::CHEVRON_UP, "Previous (Shift+Enter)", true))
                    .child(step("bp-find-next", icons::CHEVRON, "Next (Enter)", false))
                    .child(close),
            )
    }

    /// "Find on page": its strip opens under the bar and takes the keys, its last text selected.
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.url.is_empty() || self.popup.is_some() {
            return;
        }
        self.finding = true;
        self.release_keys();
        window.focus(&self.find.focus_handle(cx), cx);
        self.find.update(cx, |f, cx| f.select_all(cx));
        self.find_again(cx);
        cx.notify();
    }

    /// The strip's text changed, or the page did: its first match.
    pub(super) fn find_again(&mut self, cx: &mut Context<Self>) {
        self.set_found(None, cx);
        if self.finding {
            #[cfg(page)]
            self.with_page(|p| p.end_find());
            self.find_next(false, cx);
        }
    }

    /// The next match of the strip's text, or the one before.
    pub(super) fn find_next(&self, _back: bool, cx: &App) {
        let _text = self.find.read(cx).text(cx);
        #[cfg(page)]
        self.with_page(|p| p.find(&_text, !_back));
    }

    /// What the engine says of the matches; a text without one is marked.
    pub(super) fn set_found(&mut self, found: Option<Found>, cx: &mut Context<Self>) {
        let found = found.filter(|_| !self.find.read(cx).text(cx).is_empty());
        self.found = found;
        let none = found.is_some_and(|found| found.of == 0);
        self.find.update(cx, |f, cx| f.set_invalid(none, cx));
        cx.notify();
    }

    /// The strip goes, and the page has the keys again.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = false;
        self.found = None;
        #[cfg(page)]
        self.with_page(|p| p.end_find());
        window.focus(&self.focus, cx);
        self.keys_to_page(window, cx);
    }
}
