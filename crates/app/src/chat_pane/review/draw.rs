//! How the sheet over a chat looks: the line at its top, the names of the files, their rows one
//! under the other with the name of the one in view held at the top, and the way out.

use std::ops::Range;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, Context, CursorStyle, DispatchPhase, Div,
    Entity, HitboxBehavior, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, ScrollStrategy,
    StatefulInteractiveElement, Styled, StyledText, WeakEntity, Window, canvas, div, list, point,
    px, quad, relative, size,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::diff_lines::DiffKind;
use trunkr_ui::{
    Button, ButtonVariant, GUTTER, IconButton, IconKind, MenuFamily, MenuItem, Pressed, Size, Tip,
    UniformScroll, chrome, cut_text, hsla, mono_font, open_menu, rpx, thumb_metrics, ui_font,
};

use super::super::entry::counts;
use super::super::stage::{How, MORPH, lerp, part, smooth};
use super::*;
use crate::files_panel::doc::token_style;
use crate::icons;

/// The line at the top.
const TOP: f32 = 44.0;
/// The line with the button that sends.
const FOOT: f32 = 52.0;
/// A file's name on the left, and from where on there is room for them.
const NAME: f32 = 30.0;
const WIDE: f32 = 640.0;
/// The room for the sign that a note can be written.
const PLUS: f32 = 24.0;
const SIGN: f32 = 16.0;
/// How much of its colour is behind a changed line, and behind one that is picked.
const CHANGED: f32 = 0.13;
const HELD: f32 = 0.09;
/// A note is no wider.
const NOTE: f32 = 580.0;
/// The group of a row's parts.
const ROW: &str = "review-row";

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let still = cx.reduce_motion();
        let secs = self.stage.begin(still, !self.opens.rests() || self.glide.is_some());
        match still {
            true => self.opens.set(self.opens.to),
            false => self.opens.run(secs),
        }
        let glides = self.glides(secs);
        if self.shuts && self.is_shut() {
            cx.emit(Out::Shut);
        }
        if let Some(card) = self.card.as_mut().filter(|card| card.wants_keys) {
            card.wants_keys = false;
            let keys = card.keys(cx);
            window.focus(&keys, cx);
            self.shows_card = 2;
        }
        self.shows_card();
        let writes = self.card.as_ref().is_some_and(|c| c.keys(cx).contains_focused(window, cx));
        self.held = self.held_lines();
        let body = self.of.body.get();
        let (wide, high) = (f32::from(body.size.width), f32::from(body.size.height));
        let many = self.files.len() > 1;
        let names = (many && wide >= WIDE)
            .then(|| self.render_names((wide * 0.26).clamp(190.0, 300.0), &t, cx));
        let top = self.render_top(wide, many && names.is_none(), &t, cx);
        let foot = self.render_foot(&t, cx);
        let rows = self.render_rows(&t, cx);
        let p = part(self.opens.now);
        let rests = self.opens.rests() && !self.shuts;
        // The pane's own lower corners: nothing cuts the sheet off there.
        let end = trunkr_ui::inner_rpx(tokens::RADIUS_MD);
        let inside = div()
            .flex()
            .flex_col()
            .child(top)
            .child(div().flex().flex_1().min_h(px(0.0)).w_full().children(names).child(rows))
            // The lines end over the round corners: a changed one's ground would lie in them.
            .child(div().flex_none().w_full().min_h(end).children(foot));
        let sheet = div()
            .id("chat-review")
            .debug_selector(|| "chat-review".into())
            .track_focus(&self.focus)
            .key_context(if writes { WRITES } else { CONTEXT })
            .map(|d| self.with_keys(d, cx))
            .absolute()
            .occlude()
            .overflow_hidden()
            .bg(hsla(t.bg))
            .text_color(hsla(t.text))
            .font_family(ui_font())
            .cursor_default();
        if self.stage.end() || glides || !self.opens.rests() || self.shows_card > 0 {
            window.request_animation_frame();
        }
        if rests {
            return sheet.inset_0().rounded_b(end).child(inside.size_full());
        }
        // It grows out of the line at the turn's end, and what is in it stands where it will be.
        let line = self.of.line;
        let from = f32::from(line.top() - body.top()).clamp(0.0, high);
        let to = f32::from(line.bottom() - body.top()).clamp(from, high);
        let left = f32::from(line.left() - body.left()).clamp(0.0, wide);
        let right = f32::from(line.right() - body.left()).clamp(left, wide);
        let (x, y) = (lerp(left, 0.0, p), lerp(from, 0.0, p));
        sheet
            .left(px(x))
            .top(px(y))
            .w(px(lerp(right, wide, p) - x))
            .h(px(lerp(to, high, p) - y))
            .rounded_t(rpx(lerp(tokens::RADIUS_MD, 0.0, p)))
            .rounded_b(end)
            .child(
                inside
                    .absolute()
                    .left(px(-x))
                    .top(px(-y))
                    .w(px(wide))
                    .h(px(high))
                    .opacity(smooth(0.1, 0.7, p)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_t(rpx(lerp(tokens::RADIUS_MD, 0.0, p)))
                    .rounded_b(end)
                    .border_1()
                    .border_color(hsla(t.border_active).opacity(1.0 - smooth(0.6, 1.0, p))),
            )
    }
}

impl Review {
    fn with_keys<E: InteractiveElement>(&self, d: E, cx: &mut Context<Self>) -> E {
        d.on_action(cx.listener(|this, _: &CloseChanges, _, cx| {
            match this.pick.is_some_and(|pick| pick.from != pick.to) {
                // What is picked goes first.
                true => {
                    this.pick = None;
                    cx.notify();
                }
                false => this.close(cx),
            }
        }))
        .on_action(cx.listener(|this, _: &LeaveChanges, _, cx| this.close(cx)))
        .on_action(cx.listener(|this, _: &PrevFile, _, cx| this.step_file(false, cx)))
        .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step_file(true, cx)))
        .on_action(cx.listener(|this, _: &PrevChange, _, cx| this.step_change(false, cx)))
        .on_action(cx.listener(|this, _: &NextChange, _, cx| this.step_change(true, cx)))
        .on_action(cx.listener(|this, _: &LineUp, _, cx| this.step_line(false, false, cx)))
        .on_action(cx.listener(|this, _: &LineDown, _, cx| this.step_line(true, false, cx)))
        .on_action(cx.listener(|this, _: &MoreUp, _, cx| this.step_line(false, true, cx)))
        .on_action(cx.listener(|this, _: &MoreDown, _, cx| this.step_line(true, true, cx)))
        .on_action(cx.listener(|this, _: &PageUp, _, cx| this.page(false, cx)))
        .on_action(cx.listener(|this, _: &PageDown, _, cx| this.page(true, cx)))
        .on_action(cx.listener(|this, _: &ToStart, _, cx| this.jump(false, cx)))
        .on_action(cx.listener(|this, _: &ToEnd, _, cx| this.jump(true, cx)))
        .on_action(cx.listener(|this, _: &WriteNote, _, cx| this.write(cx)))
        .on_action(cx.listener(|this, _: &CopyLines, _, cx| this.copy(cx)))
        .on_action(cx.listener(|this, _: &OpenHere, _, cx| this.open_here(cx)))
        .on_action(cx.listener(|this, _: &SendNotes, window, cx| this.send(window, cx)))
        .on_action(cx.listener(|this, _: &SaveNote, window, cx| this.save_card(window, cx)))
        .on_action(cx.listener(|this, _: &LeaveNote, window, cx| this.drop_card(window, cx)))
    }

    /// Once the card is as high as it is, all of it comes into view.
    fn shows_card(&mut self) {
        if self.shows_card == 0 {
            return;
        }
        self.shows_card -= 1;
        let at = self.items.iter().position(|item| *item == Item::Card);
        if let Some(at) = at.filter(|_| self.shows_card == 0) {
            self.keep_in_view(at);
        }
    }

    // ---- around the rows -----------------------------------------------------------------------

    fn render_top(
        &mut self,
        wide: f32,
        steps: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let added = self.files.iter().map(|f| f.added).sum();
        let removed = self.files.iter().map(|f| f.removed).sum();
        let files = match self.files.len() {
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        };
        let faint = || div().flex_none().text_color(hsla(t.text_faint));
        let button =
            |id: &'static str, icon, tip: &'static str, does: fn(&mut Self, &mut Context<Self>)| {
                let button = IconButton::svg(id, IconKind::Nav, icon)
                    .on_press(cx.listener(move |this, _: &Pressed, _, cx| does(this, cx)));
                Tip::new((id, 1_u64), tip, button)
            };
        let here = self.here() + 1;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(TOP))
            .pl(px(tokens::SPACE_LG))
            .pr(px(tokens::SPACE_SM))
            .border_b(trunkr_ui::line())
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_SM))
            .child(div().flex_none().font_weight(gpui::FontWeight::MEDIUM).child("Changes"))
            .when_some(self.of.when.clone().filter(|_| wide > 420.0), |d, when| {
                d.child(faint().child(when))
            })
            .when(!steps && self.files.len() > 1, |d| d.child(faint().child(files)))
            .when(self.files.len() > 1, |d| d.child(counts(added, removed, t)))
            .child(div().flex_1())
            .when(steps, |d| {
                let of = format!("{here} of {}", self.files.len());
                d.child(button(
                    "review-before",
                    icons::LEFT,
                    "File before (Alt+Left)",
                    |this, cx| this.step_file(false, cx),
                ))
                .child(faint().child(of))
                .child(button(
                    "review-after",
                    icons::RIGHT,
                    "Next file (Alt+Right)",
                    |this, cx| this.step_file(true, cx),
                ))
            })
            .when(self.of.git, |d| {
                d.child(button("review-git", icons::GIT_DIFF, "All changes in Git", |_, cx| {
                    cx.emit(Out::Git)
                }))
            })
            .child(button("review-close", icons::CLOSE, "Close (Esc)", |this, cx| this.close(cx)))
    }

    fn render_names(&mut self, wide: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let here = self.here();
        if self.named.replace(here) != Some(here) {
            self.names.scroll_to_item(here, ScrollStrategy::Nearest);
        }
        let offset = self.names.0.borrow().base_handle.offset().y;
        let y = self.stage.glide("name", here as f32 * NAME);
        let rows = cx.processor(|this: &mut Self, range: Range<usize>, _, cx| {
            let t = *chrome(cx);
            range.map(|at| this.render_name(at, &t, cx)).collect()
        });
        let plate = div()
            .absolute()
            .left(px(tokens::SPACE_XS))
            .right(px(tokens::SPACE_XS))
            .top(px(y) + offset)
            .h(px(NAME))
            .rounded(rpx(tokens::RADIUS_XS))
            .bg(hsla(t.bg_active));
        div()
            .debug_selector(|| "review-names".into())
            .flex_none()
            .w(px(wide))
            .h_full()
            .py(px(tokens::SPACE_XS))
            .border_r(trunkr_ui::line())
            .border_color(hsla(t.border))
            .child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(plate)
                    .child(UniformScroll::new("review-names", &self.names, self.files.len(), rows)),
            )
    }

    fn render_name(&mut self, at: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(file) = self.files.get(at) else { return div().into_any_element() };
        let colour = if file.gone { t.text_faint } else { t.text };
        div()
            .id(("review-name", at))
            .debug_selector(move || format!("review-name-{at}"))
            .flex()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .h(px(NAME))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(6.0))
                    .child(
                        cut_text(("review-name-text", at), file.name.clone())
                            .min_w(px(0.0))
                            .flex_shrink(1.0)
                            .text_color(hsla(colour)),
                    )
                    .child(
                        cut_text(("review-name-folder", at), file.folder.clone())
                            .flex_1()
                            // The name goes before it.
                            .flex_shrink(8.0)
                            .min_w(px(0.0))
                            .text_color(hsla(t.text_faint)),
                    ),
            )
            .when(self.waits(at), |d| {
                d.child(div().flex_none().size(px(5.0)).rounded_full().bg(hsla(t.text)))
            })
            .child(counts(file.added, file.removed, t))
            .on_click(cx.listener(move |this, _, _, cx| {
                (this.pick, this.stood) = (None, None);
                this.go_to_file(at, cx)
            }))
            .into_any_element()
    }

    fn render_foot(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.count(cx);
        let high = self.stage.go("foot", if count > 0 { FOOT } else { 0.0 }, MORPH, How::default());
        if count == 0 && high < 1.0 {
            return None;
        }
        let words =
            if count == 1 { "Send 1 note".to_owned() } else { format!("Send {count} notes") };
        let key = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        let send = Button::new("review-send", words)
            // While a note is written its own button is the one that counts.
            .variant(match self.card {
                Some(_) => ButtonVariant::Standard,
                None => ButtonVariant::Primary,
            })
            .size(Size::Compact)
            .disabled(count == 0)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.send(window, cx)));
        let send = Tip::new("review-send-tip", format!("Your next message ({key})"), send).above();
        Some(
            div().flex_none().relative().w_full().h(px(high)).overflow_hidden().child(
                div()
                    .debug_selector(|| "review-foot".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(FOOT))
                    .flex()
                    .items_center()
                    .justify_end()
                    .px(px(tokens::SPACE_LG))
                    .border_t(trunkr_ui::line())
                    .border_color(hsla(t.border))
                    .child(send),
            ),
        )
    }

    // ---- the rows ------------------------------------------------------------------------------

    fn render_rows(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let area = div()
            .debug_selector(|| "review-rows".into())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden();
        if self.files.is_empty() {
            let words = "Nothing is changed any more";
            return area
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(words);
        }
        area.child(list(self.list.clone(), cx.processor(Self::render_item)).size_full())
            .child(self.render_stuck(cx))
            .child(self.render_bar(t, cx))
            .child(self.mouse(cx))
    }

    fn render_item(&mut self, at: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let Some(item) = self.items.get(at).copied() else { return div().into_any_element() };
        let quiet = |id: (&'static str, usize), words: &'static str, tip: &'static str| {
            let line = div().text_color(hsla(t.text_faint)).child(words);
            div()
                .flex()
                .items_center()
                .h(px(30.0))
                .pl(px(tokens::SPACE_LG))
                .text_size(px(tokens::UI_FONT_XS))
                .child(Tip::new(id, tip, line))
        };
        match item {
            Item::Head(file) => self.render_head(file, false, &t, cx).into_any_element(),
            Item::Row(file, row) => match self.files[file].rows[row].kind {
                DiffKind::Hunk => self.render_place(file, row, &t),
                _ => self.render_line(file, row, &t, cx),
            },
            Item::Later(_, row) => quiet(
                ("review-later", row),
                "After other changes",
                "Something else changed the file in between, so these lines stand on their own",
            )
            .mt(px(tokens::SPACE_XS))
            .into_any_element(),
            Item::Note(id) => self.render_note(id, &t, cx),
            Item::Card => self.render_card(&t, cx),
            Item::Blank(file) => {
                let tip = "The agent changed the file and did not say which lines";
                quiet(("review-blank", file), "No lines to show", tip).into_any_element()
            }
            Item::Cut(file) => {
                let tip = "The change is too long to be shown whole";
                quiet(("review-cut", file), "There is more", tip).into_any_element()
            }
            Item::Air(_) => div().h(px(tokens::SPACE_XL)).into_any_element(),
            Item::More => {
                let tip = "Only what the agent edited itself is known. Commands ran that may have \
                           written files too";
                quiet(("review-more", 0), "Commands may have changed more", tip)
                    .gap(px(tokens::SPACE_MD))
                    .when(self.of.git, |d| {
                        d.child(
                            trunkr_ui::link(div().id("review-all"), &t)
                                .child("All changes in Git")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Out::Git))),
                        )
                    })
                    .mb(px(tokens::SPACE_XL))
                    .into_any_element()
            }
        }
    }

    /// The line with a file's name: among the rows, and `stuck` to the top while its rows go by.
    fn render_head(&self, at: usize, stuck: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let Some(file) = self.files.get(at) else { return div() };
        let name = |what: &'static str| (what, at * 2 + usize::from(stuck));
        let says = match (file.disk, file.gone, file.new) {
            (_, true, _) => Some(("deleted", "The turn deleted it", t.text_faint)),
            (Disk::Gone, ..) => {
                Some(("not there any more", "It was moved or deleted since", t.text_faint))
            }
            (Disk::Changed, ..) => Some((
                "changed since",
                "The file is not as the turn left it. Its lines may stand elsewhere",
                t.text_faint,
            )),
            (_, _, true) => Some(("new", "The turn made it", t.text_faint)),
            _ => None,
        };
        let there = !file.gone && file.disk != Disk::Gone;
        div()
            .when(!stuck, |d| d.debug_selector(move || format!("review-file-{at}")))
            .group(ROW)
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .w_full()
            .h(px(HEAD))
            .pl(px(tokens::SPACE_LG))
            .pr(px(tokens::SPACE_LG))
            .bg(hsla(t.bg))
            .border_b(trunkr_ui::line())
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_SM))
            .child(
                cut_text(name("review-head-name"), file.name.clone())
                    .min_w(px(0.0))
                    .flex_shrink(1.0)
                    .font_weight(gpui::FontWeight::MEDIUM),
            )
            .when(!file.folder.is_empty(), |d| {
                d.child(
                    cut_text(name("review-head-folder"), file.folder.clone())
                        .min_w(px(0.0))
                        .flex_shrink(8.0)
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint)),
                )
            })
            .child(div().text_size(px(tokens::UI_FONT_XS)).child(counts(
                file.added,
                file.removed,
                t,
            )))
            .when_some(says, |d, (words, tip, colour)| {
                let words = div()
                    .flex_none()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(colour))
                    .child(words);
                d.child(Tip::new(name("review-head-says"), tip, words))
            })
            .child(div().flex_1())
            .when(there, |d| {
                let open = IconButton::svg(name("review-open"), IconKind::Nav, icons::OUTSIDE)
                    .on_press(cx.listener(move |this, _: &Pressed, _, cx| this.open_file(at, cx)));
                let open = Tip::new(name("review-open-tip"), "Open file (O)", open);
                d.child(div().flex_none().invisible().group_hover(ROW, |s| s.visible()).child(open))
            })
    }

    /// Where the lines under it stand.
    fn render_place(&self, file: usize, row: usize, t: &ChromeTheme) -> AnyElement {
        let line = div().flex().text_color(hsla(t.text_faint));
        let Some(inside) = self.files[file].place(row) else {
            // The numbers say the rest.
            return line
                .items_center()
                .justify_end()
                .h(px(self.row_high()))
                .w(px(PLUS + self.numbers_wide()))
                .text_size(px(self.of.size - 1.0))
                .child("\u{22ef}")
                .into_any_element();
        };
        line.items_end()
            .h(px(28.0))
            .pb(px(3.0))
            .pl(px(PLUS + self.numbers_wide() + SIGN + tokens::SPACE_SM))
            .pr(px(tokens::SPACE_LG))
            .text_size(px(tokens::UI_FONT_XS))
            .child(cut_text(("review-place", file * 100_000 + row), inside))
            .into_any_element()
    }

    /// How wide the numbers are, those of all files alike.
    fn numbers_wide(&self) -> f32 {
        self.digits as f32 * (self.of.size - 1.0) * 0.61 + 2.0
    }

    fn render_line(
        &self,
        f: usize,
        r: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = &self.files[f];
        let row = &file.rows[r];
        let (sign, colour) = match row.kind {
            DiffKind::Add => ("+", Some(t.added)),
            DiffKind::Del => ("\u{2212}", Some(t.danger)),
            _ => ("", None),
        };
        let paper = crate::theme::paper(cx);
        let line = file.lines.as_ref().and_then(|lines| lines.get(r));
        let text = match line {
            Some(line) => {
                let styles = line.tokens.iter();
                let styles = styles.map(|k| (k.range.clone(), token_style(&paper, k.kind)));
                let styles = with_words(styles.collect(), line, row.kind, t);
                StyledText::new(line.text.clone()).with_highlights(styles)
            }
            // Its colours are on their way.
            None => StyledText::new(plain(&row.text)),
        };
        let number = row.new_line.or(row.old_line);
        let held = match &self.held {
            Some((file, lines)) => *file == f && lines.hold(row),
            None => self.pick.is_some_and(|pick| pick.holds(f, r)),
        };
        let mark = self.marks.iter().find(|mark| {
            mark.file == f && mark.rows.is_some_and(|(from, to)| (from..=to).contains(&r))
        });
        let mark = mark.filter(|mark| mark.lines.hold(row));
        let bar = mark.map(|mark| {
            let colour = if mark.sent { t.text_faint } else { t.text };
            div().absolute().left(px(8.0)).top_0().bottom_0().w(px(2.0)).bg(hsla(colour))
        });
        let high = px(self.row_high());
        let takes = number.is_some() && row.kind != DiffKind::Meta;
        let plus = (takes && self.pick.is_none_or(|pick| !pick.held)).then(|| {
            let plus = div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(16.0))
                .rounded(rpx(4.0))
                .bg(hsla(t.bg_active))
                .child(icons::icon(icons::PLUS, 12.0).text_color(hsla(t.text)));
            let plus = match self.card.is_none() {
                true => Tip::new(
                    ("review-plus", f * 100_000 + r),
                    "Write a note. Drag for more lines",
                    plus,
                )
                .into_any_element(),
                // Over an open card it would hide what is written there.
                false => plus.into_any_element(),
            };
            div().invisible().group_hover(ROW, |s| s.visible()).child(plus)
        });
        let gutter = div()
            .relative()
            .flex()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(PLUS))
                    .h(high)
                    .children(plus),
            )
            .children(bar)
            .child(
                div()
                    .flex_none()
                    .w(px(self.numbers_wide()))
                    .text_right()
                    .text_color(hsla(t.text_faint))
                    .children(number.map(|n| n.to_string())),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(SIGN))
                    .text_right()
                    .text_color(colour.map_or(hsla(t.text_faint), hsla))
                    .child(sign),
            )
            .when(takes, |d| {
                d.debug_selector(move || format!("review-gutter-{f}-{r}"))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.press(f, r, By::Gutter, cx)
                        }),
                    )
            });
        div()
            .group(ROW)
            .relative()
            .flex()
            .w_full()
            .min_h(high)
            .font_family(mono_font())
            .text_size(px(self.of.size - 1.0))
            .line_height(high)
            .when_some(colour, |d, colour| d.bg(hsla(colour).opacity(CHANGED)))
            .when(held, |d| d.child(div().absolute().inset_0().bg(hsla(t.text).opacity(HELD))))
            .child(gutter)
            .child(
                div()
                    .debug_selector(move || format!("review-line-{f}-{r}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .pl(px(tokens::SPACE_SM))
                    .pr(px(tokens::SPACE_LG))
                    .cursor_text()
                    .when(row.kind == DiffKind::Meta, |d| d.text_color(hsla(t.text_faint)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.press(f, r, By::Text, cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            this.menu(f, r, e.position, window, cx)
                        }),
                    )
                    .child(text),
            )
            .into_any_element()
    }

    /// What can be done with the lines under the pointer.
    fn menu(
        &mut self,
        file: usize,
        row: usize,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pick.is_some_and(|pick| pick.holds(file, row)) {
            self.pick = Some(Pick { file, from: row, to: row, by: By::Text, held: false });
        }
        let this = cx.weak_entity();
        let entry = |label: &'static str,
                     icon,
                     key: &'static str,
                     does: fn(&mut Self, &mut Context<Self>)| {
            let this = this.clone();
            MenuItem::item(label, move |_, cx| {
                let _ = this.update(cx, does);
            })
            .icon(icon)
            .right(key)
        };
        let copy = if cfg!(target_os = "macos") { "Cmd+C" } else { "Ctrl+C" };
        let there = !self.files[file].gone && self.files[file].disk != Disk::Gone;
        let mut items = vec![
            entry("Write a note", icons::NOTE, "N", |this, cx| this.write(cx)),
            entry("Copy", icons::COPY, copy, |this, cx| this.copy(cx)),
        ];
        if there {
            items.push(entry("Open file", icons::OUTSIDE, "O", |this, cx| this.open_here(cx)));
        }
        open_menu(window, cx, MenuFamily::Context, at, items);
        cx.notify();
    }

    // ---- notes ---------------------------------------------------------------------------------

    /// The room a note stands in: beside the numbers of the lines it is about.
    fn beside(&self) -> Div {
        div()
            .flex()
            .w_full()
            .pl(px(PLUS + self.numbers_wide() + SIGN))
            .pr(px(tokens::SPACE_LG))
            .py(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .line_height(relative(tokens::LINE_HEIGHT))
    }

    fn render_note(&self, id: u64, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(mark) = self.marks.iter().find(|mark| mark.id == id) else {
            return div().into_any_element();
        };
        let words = match (mark.sent, mark.rows.is_none()) {
            (true, _) => Some("sent"),
            (false, true) => Some("Line is gone"),
            _ => None,
        };
        let colour = if mark.sent { t.text_dim } else { t.text };
        self.beside()
            .child(
                div()
                    .id(("review-note", id as usize))
                    .debug_selector(|| "review-note".into())
                    .flex()
                    .items_start()
                    .gap(px(tokens::SPACE_SM))
                    .max_w(px(NOTE))
                    .min_w(px(0.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(rpx(tokens::RADIUS_SM))
                    .border(trunkr_ui::line())
                    .border_color(hsla(t.border))
                    .bg(hsla(t.bg_elev))
                    .cursor_pointer()
                    .hover(|s| s.border_color(hsla(t.border_active)))
                    .child(
                        icons::icon(icons::NOTE, 13.0)
                            .flex_none()
                            .mt(px(3.0))
                            .text_color(hsla(t.text_faint)),
                    )
                    .child(div().min_w(px(0.0)).text_color(hsla(colour)).child(mark.text.clone()))
                    .children(
                        words.map(|words| {
                            div().flex_none().text_color(hsla(t.text_faint)).child(words)
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.open_note(id, cx))),
            )
            .into_any_element()
    }

    fn render_card(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = &self.card else { return div().into_any_element() };
        let over = card.over(cx);
        let said = match over {
            0 if card.row.is_none() => Some(("Line is gone".to_owned(), t.text_faint)),
            0 => None,
            n => Some((format!("{n} too many characters"), t.warning.readable_on(t.bg_elev))),
        };
        let button = |id: &'static str, label: &'static str, variant| {
            Button::new(id, label).variant(variant).size(Size::Compact)
        };
        let save = button("review-save", "Save", ButtonVariant::Primary)
            .disabled(card.is_blank(cx) || over > 0)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.save_card(window, cx)));
        let cancel = button("review-cancel", "Cancel", ButtonVariant::Ghost)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.drop_card(window, cx)));
        let delete = card.id.map(|_| {
            button("review-delete", "Delete", ButtonVariant::Ghost)
                .on_press(cx.listener(|this, _: &Pressed, window, cx| this.delete_note(window, cx)))
        });
        let key = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
        self.beside()
            .child(
                div()
                    .id("review-card")
                    .debug_selector(|| "review-card".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .max_w(px(NOTE))
                    .gap(px(tokens::SPACE_SM))
                    .p(px(tokens::SPACE_SM))
                    .rounded(rpx(tokens::RADIUS_SM))
                    .border(trunkr_ui::line())
                    .border_color(hsla(t.border_active))
                    .bg(hsla(t.bg_elev))
                    .child(card.area.clone())
                    .child(
                        // A press beside its buttons leaves the note the keyboard.
                        div()
                            .capture_any_mouse_down(|_, window, _| window.prevent_default())
                            .flex()
                            .items_center()
                            .gap(px(tokens::SPACE_XS))
                            .children(delete)
                            .child(div().flex_1().min_w(px(0.0)).truncate().children(said.map(
                                |(words, colour)| div().text_color(hsla(colour)).child(words),
                            )))
                            .child(cancel)
                            .child(Tip::new("review-save-tip", key, save)),
                    ),
            )
            .into_any_element()
    }

    // ---- over the rows -------------------------------------------------------------------------

    /// The name of the file in view, at the top as long as its rows go by; the next one pushes it
    /// out. It is laid out after the rows, so it stands where they are in this very frame.
    fn render_stuck(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let head = this.update(cx, |this, cx| this.stuck(cx)).ok().flatten();
                let (up, head) = head?;
                let mut head = head.into_any_element();
                let room = size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::Definite(px(HEAD)),
                );
                head.layout_as_root(room, window, cx);
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    head.prepaint_at(bounds.origin - point(px(0.0), px(up)), window, cx)
                });
                Some(head)
            },
            |bounds, head: Option<AnyElement>, window, cx| {
                let Some(mut head) = head else { return };
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    head.paint(window, cx)
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// How far the name at the top is pushed out, and the name.
    fn stuck(&mut self, cx: &mut Context<Self>) -> Option<(f32, Div)> {
        let top = self.list.logical_scroll_top();
        let (view, file) = (self.list.viewport_bounds(), self.file_at(top.item_ix));
        // Where the name among the rows is in its own place, that one is enough.
        if self.items.get(top.item_ix) == Some(&Item::Head(file)) && top.offset_in_item <= px(0.0) {
            return None;
        }
        let next = self.items.iter().skip(top.item_ix + 1).position(|i| matches!(i, Item::Head(_)));
        let next = next.and_then(|at| self.list.bounds_for_item(top.item_ix + 1 + at));
        let up = next.map_or(0.0, |b| (HEAD - f32::from(b.top() - view.top())).clamp(0.0, HEAD));
        let t = *chrome(cx);
        Some((up, self.render_head(file, true, &t, cx).occlude()))
    }

    fn render_bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (this, list, held) = (cx.weak_entity(), self.list.clone(), self.thumb.is_some());
        let (rests, over) = (hsla(t.scroll), hsla(t.scroll_hover));
        canvas(
            move |bounds, window, _| {
                let view = f32::from(list.viewport_bounds().size.height);
                let most = f32::from(list.max_offset_for_scrollbar().y);
                let now = -f32::from(list.scroll_px_offset_for_scrollbar().y);
                (most > 0.5).then(|| {
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::BlockMouse);
                    (thumb_metrics(view, view + most, now), hitbox)
                })
            },
            move |bounds, bar, window, _| {
                let Some(((top, long), hitbox)) = bar else { return };
                let colour = if held || hitbox.is_hovered(window) { over } else { rests };
                let at = bounds.origin + point(px(2.0), px(top + 2.0));
                let thumb = Bounds::new(at, size(bounds.size.width - px(4.0), px(long - 4.0)));
                window.paint_quad(quad(
                    thumb,
                    rpx(3.0),
                    colour,
                    px(0.0),
                    gpui::transparent_black(),
                    BorderStyle::default(),
                ));
                window.set_cursor_style(CursorStyle::Arrow, &hitbox);
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    let mine = phase == DispatchPhase::Bubble && e.button == MouseButton::Left;
                    if !mine || !hitbox.is_hovered(window) {
                        return;
                    }
                    cx.stop_propagation();
                    let y = f32::from(e.position.y - bounds.top());
                    let on = (top..=top + long).contains(&y);
                    let _ = this.update(cx, |this, cx| {
                        this.thumb = Some(if on { y - top } else { long / 2.0 });
                        this.list.scrollbar_drag_started();
                        this.scroll_bar_to(y, cx);
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .w(px(GUTTER))
        .h_full()
    }

    /// Follows a drag, wherever the pointer goes.
    fn mouse(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let drags = |this: &WeakEntity<Self>, cx: &App| {
            let this = this.upgrade();
            this.is_some_and(|this: Entity<Self>| {
                let this = this.read(cx);
                this.thumb.is_some() || this.pick.is_some_and(|pick| pick.held)
            })
        };
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let ends = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || !drags(&this, cx) {
                        return;
                    }
                    let held = e.pressed_button == Some(MouseButton::Left);
                    let _ = this.update(cx, |this, cx| match held {
                        true => this.drag(e.position.y, cx),
                        // It went up outside of the window.
                        false => this.leave(cx),
                    });
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    let up = phase == DispatchPhase::Capture && e.button == MouseButton::Left;
                    if up && drags(&ends, cx) {
                        let _ = ends.update(cx, |this, cx| this.leave(cx));
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// A row's text before its colours are there.
fn plain(row: &str) -> String {
    let text = row.get(1..).unwrap_or_default().replace('\t', "    ");
    trunkr_chat::claude::visible(trunkr_chat::model::prefix(&text, 2000)).to_string()
}
