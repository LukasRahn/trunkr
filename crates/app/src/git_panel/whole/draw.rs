//! How many files in one document look: the line at its top, the names beside them, and over the
//! lines of each its own name, which stays at the top while they go by.

use std::ops::Range;

use gpui::{
    AnyElement, AvailableSpace, ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollStrategy, SharedString, Window, canvas, div, point, prelude::*, px, size,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_git::whole::LARGE;
use trunkr_ui::{
    BoxState, Button, MenuFamily, MenuItem, Pressed, Size, Tip, UniformScroll, cut_text, hsla,
    link, open_menu, pressable, rpx, tick_box, ui_font,
};

use super::super::changes::{grouped, letter_mark, name, why_not_open};
use super::super::diff::{DiffDoc, DiffOut, HEAD_ROWS, LINE, LINE_ROW, Look};
use super::super::rows::Spot;
use super::super::{middle, running};
use super::{File, NOTHING, Of, Seen, Then, What};
use crate::icons;
use crate::workspace::nav_button;
use crate::workspace::onboarding::probe;

/// How high the line with a file's name is.
const HEAD: f32 = HEAD_ROWS as f32 * LINE;
/// A name beside the files, and from where on there is room for them.
const NAME: f32 = 28.0;
const WIDE: f32 = 780.0;
/// Narrower than this a file's head leaves out the words of its tick.
const WORDS: f32 = 560.0;

/// What a row of a file's menu does.
type Does = Box<dyn Fn(&mut DiffDoc, &mut Context<DiffDoc>)>;

/// What the line at the top says besides its title, the way to the next change and ×, in the order
/// it comes with the room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Beside {
    /// The way to the next file, where their names do not stand beside them.
    files: bool,
    seen: bool,
    counts: bool,
    about: bool,
    fold: bool,
}

impl Beside {
    fn new(width: f32, names: bool, button: bool) -> Beside {
        let mut left = width - 116.0 - if button { 96.0 } else { 0.0 } - (width / 2.0).min(200.0);
        let mut fits = |takes: f32| {
            left -= takes;
            left >= 0.0
        };
        let files = !names && fits(108.0);
        let [seen, counts, fold, about] = [124.0, 84.0, 30.0, 120.0].map(fits);
        Beside { files, seen, counts, about, fold }
    }
}

impl DiffDoc {
    /// Whether the names stand beside the files.
    fn has_names(&self) -> bool {
        let wide = f32::from(self.width());
        wide >= WIDE && self.whole.as_ref().is_some_and(|whole| whole.files.len() > 1)
    }

    pub(in super::super) fn render_whole_head(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(whole) = &self.whole else { return div() };
        let width = Some(f32::from(self.width())).filter(|width| *width > 0.0);
        let (names, aside) = (self.has_names(), matches!(whole.of, Of::Aside(_)));
        let beside = Beside::new(width.unwrap_or(f32::MAX), names, aside);
        let quiet = |text: String| {
            div().flex_none().text_color(hsla(t.text_dim)).whitespace_nowrap().child(text)
        };
        let count = whole.files.len();
        let several = count > 1;
        let title = cut_text("whole-title", whole.of.title())
            .text_size(px(tokens::UI_FONT_MD))
            .font_weight(FontWeight::SEMIBOLD);
        let about = cut_text("whole-about", whole.of.about())
            .flex_shrink(10_000.0)
            .text_color(hsla(t.text_faint));
        let (added, removed) = whole.lines();
        let files = match count {
            1 => "1 file".to_owned(),
            n => format!("{} files", grouped(n)),
        };
        let counts = div()
            .flex()
            .flex_none()
            .gap(px(6.0))
            .children(several.then(|| quiet(files)))
            .child(sums(added, removed, t));
        let seen = whole.seen();
        let seen = (whole.is_branch() && seen > 0).then(|| {
            let says = match seen == count {
                true => "All looked at".to_owned(),
                false => format!("{} of {} looked at", grouped(seen), grouped(count)),
            };
            quiet(says).debug_selector(|| "whole-seen".into())
        });
        let here = self.here().unwrap_or(0);
        let step = |forward: bool| {
            move |this: &mut Self, cx: &mut Context<Self>| this.step_file(forward, cx)
        };
        let files = (beside.files && several).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.0))
                .child(self.step_button(
                    "whole-prev-file",
                    icons::LEFT,
                    "Previous file (Alt+Left)",
                    here > 0,
                    step(false),
                    t,
                    cx,
                ))
                .child(quiet(format!("{} of {count}", here + 1)))
                .child(self.step_button(
                    "whole-next-file",
                    icons::RIGHT,
                    "Next file (Alt+Right)",
                    here + 1 < count,
                    step(true),
                    t,
                    cx,
                ))
        });
        let changes = self.rows.changes().len() > 1;
        let up = self.step_button(
            "whole-prev-hunk",
            icons::UP,
            "Previous change (Shift+F7)",
            changes,
            |this, cx| this.step_hunk(false, cx),
            t,
            cx,
        );
        let down = self.step_button(
            "whole-next-hunk",
            icons::DOWN,
            "Next change (F7)",
            changes,
            |this, cx| this.step_hunk(true, cx),
            t,
            cx,
        );
        let open = self.any_open();
        let fold = (beside.fold && several).then(|| {
            let (glyph, tip) = match open {
                true => (icons::FOLD, "Fold all files"),
                false => (icons::UNFOLD, "Open all files"),
            };
            self.step_button(
                "whole-fold-all",
                glyph,
                tip,
                true,
                move |this, cx| this.fold_all(open, cx),
                t,
                cx,
            )
        });
        let back = aside.then(|| {
            let back = Button::new("whole-bring-back", "Bring back").size(Size::Compact);
            let back =
                back.on_press(cx.listener(|_, _: &Pressed, _, cx| cx.emit(DiffOut::BringBack)));
            Tip::new("whole-bring-back-tip", "Puts the changes back into the files", back)
                .flex_none()
        });
        let close = self.step_button(
            "whole-close",
            icons::CLOSE,
            "Close (Esc)",
            true,
            |_, cx| cx.emit(DiffOut::Close),
            t,
            cx,
        );
        let left = div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(title)
            .children(beside.about.then_some(about))
            .children(beside.counts.then_some(counts));
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .min_h(px(tokens::ROW_H_TWO))
            .pl(px(crate::doc_head::EDGE))
            .pr(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_XS))
            .child(probe(&self.head_at))
            .child(left)
            .children(seen.filter(|_| beside.seen))
            .children(files)
            .child(div().flex().flex_none().child(up).child(down))
            .children(fold)
            .children(back)
            .child(close)
    }

    /// The names, and beside them the files.
    pub(in super::super) fn render_whole(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = self.render_body(t, window, cx);
        if !self.has_names() {
            return body;
        }
        let wide = (f32::from(self.width()) * 0.24).clamp(200.0, 300.0);
        div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .border_t(trunkr_ui::line())
            .border_color(hsla(t.border))
            .child(self.render_names(wide, t, cx))
            .child(div().flex().flex_col().flex_1().min_w(px(0.0)).h_full().child(body))
            .into_any_element()
    }

    /// The one line in place of all files.
    pub(in super::super) fn instead_of_all(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let whole = self.whole.as_ref()?;
        if !whole.files.is_empty() {
            return None;
        }
        let said = |line: SharedString| {
            middle().child(cut_text("diff-note", line).max_w_full().text_color(hsla(t.text_faint)))
        };
        Some(match &self.failed {
            Some(why) => said(why.clone().into()),
            None if whole.known => said(NOTHING.into()),
            None => {
                let wait = || running("diff-reading", "Reading\u{2026}", t, cx);
                middle().children(self.slow.then(wait))
            }
        })
    }

    // ---- the names -----------------------------------------------------------------------------

    fn render_names(&mut self, wide: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let here = self.here();
        let Some(whole) = &mut self.whole else { return div() };
        if whole.named != here {
            whole.named = here;
            here.iter().for_each(|&n| whole.names.scroll_to_item(n, ScrollStrategy::Nearest));
        }
        let rows = cx.processor(|this: &mut Self, range: Range<usize>, _, cx| {
            let (t, here) = (crate::theme::paper(cx).chrome, this.here());
            range.map(|n| this.render_name(n, here == Some(n), &t, cx)).collect()
        });
        let names = UniformScroll::new("whole-names", &whole.names, whole.files.len(), rows);
        div()
            .debug_selector(|| "whole-names".into())
            .flex_none()
            .w(px(wide))
            .h_full()
            .py(px(tokens::SPACE_XS))
            .border_r(trunkr_ui::line())
            .border_color(hsla(t.border))
            .child(names)
    }

    fn render_name(
        &self,
        n: usize,
        here: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(file) = self.whole.as_ref().and_then(|whole| whole.files.get(n)) else {
            return div().h(px(NAME)).into_any_element();
        };
        let entry = &file.own.entry;
        let seen = file.seen();
        let notes = self.noted.marks.iter().any(|mark| mark.file == n && !mark.sent);
        let end = match seen {
            Seen::Changed => Some(changed_dot(("whole-name-dot", n), t).into_any_element()),
            _ if notes => {
                let note = icons::icon(icons::NOTE, 12.0).text_color(hsla(t.text_dim));
                Some(note.flex_none().into_any_element())
            }
            Seen::Yes => Some(
                icons::icon(icons::CHECK, 12.0)
                    .flex_none()
                    .text_color(hsla(t.text_faint))
                    .into_any_element(),
            ),
            Seen::No => None,
        };
        let row = div()
            .id(("whole-name", n))
            .debug_selector(move || format!("whole-name-{n}"))
            .flex()
            .items_center()
            .gap(px(6.0))
            .size_full()
            .px(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .cursor_pointer()
            .map(|d| match here {
                true => d.bg(hsla(t.bg_active)),
                false => d.hover(|s| s.bg(hsla(t.hover))),
            })
            .child(letter_mark(format!("whole-name-letter-{n}").into(), entry, t))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .when(seen == Seen::Yes, |d| d.opacity(0.55))
                    .child(name(format!("whole-name-text-{n}").into(), entry, t)),
            )
            .children(end)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.unfold(n, cx);
                this.go_to_file(n, cx)
            }));
        div().h(px(NAME)).w_full().px(px(tokens::SPACE_XS)).child(row).into_any_element()
    }

    // ---- the rows that are no lines ------------------------------------------------------------

    pub(in super::super) fn render_among(
        &self,
        spot: Spot,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &look.paper.chrome;
        let row = || div().w_full().h(px(LINE));
        let beside = || {
            row()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .pl(look.columns.gutter)
                .pr(px(tokens::SPACE_SM))
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_SM))
        };
        match spot {
            // Over this row and the next.
            Spot::Head(n) => row()
                .relative()
                .child(self.render_file(n as usize, false, t, cx))
                .into_any_element(),
            Spot::Picture(n, part) => {
                let sheet = self.rows.sheet(n as usize);
                let pictures = sheet.and_then(|sheet| sheet.pictures.as_ref());
                row().children(pictures.map(|p| p.render_part(part, t))).into_any_element()
            }
            Spot::Note(_, note) => match self.noted.marks.get(note as usize) {
                Some(mark) => {
                    let id = mark.id;
                    let colour = if mark.sent { t.text_faint } else { t.text };
                    let sent = mark
                        .sent
                        .then(|| div().flex_none().text_color(hsla(t.text_faint)).child("Sent"));
                    beside()
                        .id(("whole-note", id as usize))
                        .debug_selector(|| "whole-note".into())
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(t.hover)))
                        .child(
                            icons::icon(icons::NOTE, 12.0)
                                .flex_none()
                                .text_color(hsla(t.text_faint)),
                        )
                        .child(
                            cut_text(("whole-note-text", id as usize), one_line(&mark.text))
                                .text_color(hsla(colour)),
                        )
                        .children(sent)
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.show_note(id, cx)),
                        )
                        .into_any_element()
                }
                None => row().into_any_element(),
            },
            Spot::Says(n) => {
                let n = n as usize;
                let file = self.whole.as_ref().and_then(|whole| whole.files.get(n));
                let more = match file.map(|file| &file.what) {
                    Some(What::Waits) => Some("Show"),
                    Some(What::Failed(_)) => Some("Try again"),
                    _ => None,
                };
                let more = more.map(|word| {
                    link(div().id(("whole-read", n)), t)
                        .debug_selector(move || format!("whole-read-{n}"))
                        .flex_none()
                        .child(word)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.read_file(n, None, Then::Shown, cx)
                        }))
                });
                let said = self.said_of(n).unwrap_or_default();
                let said = cut_text(("whole-says", n), said).text_color(hsla(t.text_faint));
                beside().child(said).children(more).into_any_element()
            }
            Spot::More => beside()
                .text_color(hsla(t.text_faint))
                .child("There are more files than are listed")
                .into_any_element(),
            _ => row().into_any_element(),
        }
    }

    /// The line in place of a file's own.
    pub(super) fn said_of(&self, n: usize) -> Option<SharedString> {
        let file = self.whole.as_ref()?.files.get(n)?;
        Some(match &file.what {
            What::Waits if file.own.changed() > LARGE => "Large file".into(),
            What::Waits => "Not read yet".into(),
            What::Reading | What::Soon(_) => "Reading\u{2026}".into(),
            What::Failed(why) => why.clone().into(),
            What::Here(sheet, _) => sheet.diff.note?.into(),
        })
    }

    /// The line with a file's name: among the rows, and `stuck` to the top while its rows go by.
    fn render_file(
        &self,
        n: usize,
        stuck: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(whole) = &self.whole else { return div().into_any_element() };
        let Some(file) = whole.files.get(n) else { return div().into_any_element() };
        let id = |what: &'static str| (what, n * 2 + usize::from(stuck));
        let text = |what: &str| SharedString::from(format!("{what}-{n}-{stuck}"));
        let (entry, folded) = (&file.own.entry, file.is_folded());
        let width = f32::from(self.rows_at.get().size.width);
        let chevron = if folded { icons::RIGHT } else { icons::CHEVRON };
        let notes = self.noted.marks.iter().filter(|mark| mark.file == n).count();
        // Where they do not show under their lines.
        let notes = (folded && notes > 0).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.0))
                .text_color(hsla(t.text_dim))
                .child(icons::icon(icons::NOTE, 12.0))
                .child(notes.to_string())
        });
        let since = (file.seen() == Seen::Changed).then(|| {
            let line = div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_color(hsla(t.text_dim))
                .child(dot(t))
                .child("Changed since");
            Tip::new(id("whole-since"), "It changed after you looked at it", line).flex_none()
        });
        let open = why_not_open(entry).is_none().then(|| {
            let entry = entry.clone();
            let button = nav_button(id("whole-open"), icons::OUTSIDE, t).on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(DiffOut::OpenEntry(Box::new(entry.clone())))
                },
            ));
            let button = Tip::new(id("whole-open-tip"), "Open file", button).flex_none();
            div().flex_none().invisible().group_hover(LINE_ROW, |s| s.visible()).child(button)
        });
        let tick = whole.is_branch().then(|| self.render_seen(n, file, stuck, width, t, cx));
        let (added, removed) = match (&file.what, file.own.lines) {
            (What::Here(sheet, _), _) => (sheet.added, sheet.removed),
            (_, Some(Some((added, removed)))) => (added as usize, removed as usize),
            _ => (0, 0),
        };
        div()
            .id(id("whole-file"))
            .when(!stuck, |d| d.debug_selector(move || format!("whole-file-{n}")))
            .group(LINE_ROW)
            .when(!stuck, |d| d.absolute().top_0().left_0())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .w_full()
            .h(px(HEAD))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_MD))
            .bg(hsla(t.bg_elev))
            .border_b(trunkr_ui::line())
            .border_color(hsla(t.border))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_MD))
            .line_height(px(LINE))
            .cursor_pointer()
            .child(
                icons::icon(chevron, 12.0)
                    .flex_none()
                    .text_color(hsla(t.text_faint))
                    .group_hover(LINE_ROW, |s| s.text_color(hsla(t.text))),
            )
            .child(letter_mark(text("whole-letter"), entry, t))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .child(name(text("whole-path"), entry, t).flex_initial())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(tokens::UI_FONT_SM))
                            .child(sums(added, removed, t)),
                    )
                    .children(notes),
            )
            .text_size(px(tokens::UI_FONT_SM))
            .children(since)
            .children(open)
            .children(tick)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let folded = this.whole_file(n).is_folded();
                this.fold(n, !folded, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.whole_menu(n, e.position, window, cx)
                }),
            )
            .into_any_element()
    }

    /// The tick that says that the user is through with a file.
    fn render_seen(
        &self,
        n: usize,
        file: &File,
        stuck: bool,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let id = |what: &'static str| (what, n * 2 + usize::from(stuck));
        let seen = file.seen() == Seen::Yes;
        let state = if seen { BoxState::Yes } else { BoxState::No };
        let word = width == 0.0 || width >= WORDS;
        let cell = div()
            .id(id("whole-seen-tick"))
            .when(!stuck, |d| d.debug_selector(move || format!("whole-tick-{n}")))
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(26.0))
            .px(px(6.0))
            .rounded(rpx(tokens::RADIUS_XS))
            .text_color(hsla(if seen { t.text_dim } else { t.text }))
            .hover(|s| s.bg(hsla(t.hover_step())))
            .child(tick_box(state, t))
            .children(word.then_some("Looked at"));
        let press = cx.listener(move |this, _: &Pressed, _, cx| {
            cx.stop_propagation();
            this.set_seen(n, !seen, cx)
        });
        let tip = match seen {
            true => "Look at it again (Space)",
            false => "Folds it, and says so when it changes again (Space)",
        };
        let cell = pressable(id("whole-seen-tick"), cell, tokens::RADIUS_XS, press);
        Tip::new(id("whole-seen-tip"), tip, cell).flex_none()
    }

    fn whole_menu(
        &mut self,
        n: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = self.whole_file(n);
        let (folded, seen, any) = (file.is_folded(), file.seen() == Seen::Yes, self.any_open());
        let branch = self.shows_branch().is_some();
        let (entry, why) = (file.own.entry.clone(), why_not_open(&file.own.entry));
        let this = cx.weak_entity();
        let item = |label: &'static str, icon: &'static [u8], does: Does| {
            let this = this.clone();
            let item = MenuItem::item(label, move |_, cx| {
                let _ = this.update(cx, |this, cx| does(this, cx));
            });
            item.icon(icon)
        };
        let open = item(
            "Open file",
            icons::FILE,
            Box::new(move |_, cx| cx.emit(DiffOut::OpenEntry(Box::new(entry.clone())))),
        );
        let mut items = vec![match why {
            Some(why) => open.disabled().tip(why),
            None => open,
        }];
        if branch {
            let does = Box::new(move |this: &mut Self, cx: &mut Context<Self>| {
                this.set_seen(n, !seen, cx)
            });
            items.push(item("Looked at", icons::EYE, does).current(seen).right("Space"));
        }
        items.push(MenuItem::Separator);
        let label = if folded { "Open" } else { "Fold" };
        let fold = item(label, if folded { icons::UNFOLD } else { icons::FOLD }, {
            Box::new(move |this, cx| this.fold(n, !folded, cx))
        });
        items.push(fold.right("Enter"));
        let (label, icon) = match any {
            true => ("Fold all files", icons::FOLD),
            false => ("Open all files", icons::UNFOLD),
        };
        items.push(item(label, icon, Box::new(move |this, cx| this.fold_all(any, cx))));
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    // ---- over the rows -------------------------------------------------------------------------

    /// The name of the file in view, at the top as long as its rows go by; the next one pushes it
    /// out. It is laid out after the rows, so it stands where they are in this very frame.
    pub(in super::super) fn render_stuck(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let head = this.update(cx, |this, cx| this.stuck(cx)).ok().flatten();
                let (up, mut head) = head?;
                // The scrollbar's room is none of the rows'.
                let wide = bounds.size.width;
                let room = size(AvailableSpace::Definite(wide), AvailableSpace::Definite(px(HEAD)));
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
        .right(px(trunkr_ui::GUTTER))
        .h_full()
    }

    /// How far the name at the top is pushed out, and the name. `None`: it stands in its own place.
    fn stuck(&mut self, cx: &mut Context<Self>) -> Option<(f32, AnyElement)> {
        let y = f32::from(-self.list.0.borrow().base_handle.offset().y);
        let (n, up) = stuck_at(y, |row| self.rows.file_at(row), |n| self.rows.start(n))?;
        let t = crate::theme::paper(cx).chrome;
        let head = self.render_file(n, true, &t, cx);
        Some((up, div().occlude().w_full().h(px(HEAD)).child(head).into_any_element()))
    }
}

/// Which file's name is held at the top of a list scrolled down by `y`, and how far the next one
/// pushed it out. `None`: the one at the top stands in its own place.
fn stuck_at(
    y: f32,
    file_at: impl Fn(usize) -> Option<usize>,
    start: impl Fn(usize) -> Option<usize>,
) -> Option<(usize, f32)> {
    let file = file_at((y.max(0.0) / LINE) as usize)?;
    if y <= start(file)? as f32 * LINE + 0.5 {
        return None;
    }
    let next = start(file + 1).map_or(f32::MAX, |next| next as f32 * LINE - y);
    Some((file, (HEAD - next).clamp(0.0, HEAD)))
}

/// `+120 −30` in their colours.
pub(in super::super) fn sums(added: usize, removed: usize, t: &ChromeTheme) -> Div {
    let some = |sign: &str, n: usize, colour| {
        (n > 0).then(|| div().text_color(hsla(colour)).child(format!("{sign}{}", grouped(n))))
    };
    div()
        .flex()
        .flex_none()
        .gap(px(tokens::SPACE_XS))
        .whitespace_nowrap()
        .children(some("+", added, t.added))
        .children(some("\u{2212}", removed, t.danger))
}

/// The sign of what changed after it was looked at.
pub(in super::super) fn dot(t: &ChromeTheme) -> Div {
    div().flex_none().size(px(6.0)).rounded_full().bg(hsla(t.warning))
}

fn changed_dot(id: (&'static str, usize), t: &ChromeTheme) -> Tip {
    let cell = div().flex().items_center().justify_center().size(px(12.0)).child(dot(t));
    Tip::new(id, "It changed after you looked at it", cell).flex_none()
}

/// A note's text in one line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN the lines of a file go by, THEN its name stays at the top until the next one pushes it
    /// out.
    #[test]
    fn the_name_of_the_file_in_view_stays() {
        // Three files: rows 0 to 9, 10 to 11 (folded), 12 and on.
        let starts = [0, 10, 12];
        let file = |row: usize| starts.iter().rposition(|start| *start <= row);
        let at = |rows: f32| stuck_at(rows * LINE, file, |n| starts.get(n).copied());
        assert_eq!(at(0.0), None);
        assert_eq!(at(3.0), Some((0, 0.0)));
        assert_eq!(at(9.0), Some((0, LINE)));
        assert_eq!(at(10.0), None);
        // A folded one is pushed out by the next as it goes.
        assert_eq!(at(10.5), Some((1, LINE / 2.0)));
        assert_eq!(at(40.0), Some((2, 0.0)));
        assert_eq!(at(-1.0), None);
    }

    #[test]
    fn the_line_at_the_top_adds_only_what_leaves_the_title_its_room() {
        let all = Beside { files: false, seen: true, counts: true, about: true, fold: true };
        assert_eq!(Beside::new(f32::MAX, true, false), all);
        assert_eq!(Beside::new(760.0, false, false), Beside { files: true, about: false, ..all });
        assert_eq!(Beside::new(380.0, false, false), Beside::default());
    }
}
