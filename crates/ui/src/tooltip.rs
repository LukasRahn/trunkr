//! Tooltips in the app's look instead of the system's grey one: 300 ms after the pointer arrives,
//! at once when an ⓘ, or the row it explains, gets the keyboard, gone on leaving, on losing focus
//! and on any key (it would lie over what the key opens), and a hover tooltip on a click too
//! (Chromium's `title` does that), until the pointer comes back. The
//! timing is `trunkr_core::timers::TooltipClock`; the tooltip itself is drawn by the window's
//! overlay layer.
//!
//! An element with a tooltip reports to that layer in every frame it is drawn, and its tooltip
//! shows only in a frame with such a report, or the one after: it goes when the element goes (a
//! dialog closed by Esc). In a `cached` view, whose drawing is reused without running it, that
//! one frame has the view drawn again, so the report comes back (#416).
//!
//! A change (the pointer in or out, the delay over) draws again only the view the element is in,
//! never the whole window: a window refresh would make every cached terminal pane render and
//! build its frame again (#201).

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, Bounds, ElementId, Entity, EntityId, InteractiveText, KeyContext,
    Pixels, SharedString, StyleRefinement, StyledText, TextLayout, Window, canvas, div, point,
    prelude::*, px, svg,
};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::timers::{LookClock, TooltipClock};

use crate::button::own_focus;
use crate::overlay::{OverlayHost, TipText, mono_ms};
use crate::{chrome, focus_visible, hsla};

#[derive(Default)]
struct TipState {
    clock: TooltipClock,
    focused: bool,
    /// Drawn before, so there is a frame to ask where the keyboard is.
    drawn: bool,
}

fn state_id(id: &ElementId) -> ElementId {
    ElementId::NamedChild(std::sync::Arc::new(id.clone()), "tip".into())
}

/// Draw `view` (the one the element is in) again once the hover delay is over, so the tooltip
/// appears.
fn repaint_after_delay(delay_ms: u64, view: EntityId, cx: &mut App) {
    cx.spawn(async move |cx| {
        let delay = Duration::from_millis(delay_ms + 10);
        cx.background_executor().timer(delay).await;
        cx.update(|cx| cx.notify(view));
    })
    .detach();
}

/// The widest a tooltip gets, in px, one with a line for each of many facts ([`Tip::made`]), and one
/// beside a column, whose folders and branches are long.
const TIP_WIDTH: f32 = 280.0;
const FACTS_WIDTH: f32 = 360.0;
const COLUMN_WIDTH: f32 = 520.0;

/// Makes a tooltip's text from the box its element has.
type MakeText = Rc<dyn Fn(Bounds<Pixels>, &mut Window, &mut App) -> SharedString>;

/// The view a tooltip shows instead of a text, the same one while it is up.
type MakeLook = Rc<dyn Fn(&mut Window, &mut App) -> Option<AnyView>>;

/// Where a column of rows was drawn last.
pub(crate) type Column = Rc<Cell<Bounds<Pixels>>>;

/// When a tooltip shows and where: only while its text does not fit (`cut`), beside a `column`,
/// `above` its element, at a `word` of it.
#[derive(Default)]
struct How {
    cut: bool,
    column: Option<Column>,
    above: bool,
    word: Option<(TextLayout, Range<usize>)>,
}

/// Where `range` of a text drawn in `all` stands; of one that goes on in the next line, what is in
/// its first.
fn word_in(
    layout: &TextLayout,
    range: &Range<usize>,
    all: Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let from = layout.position_for_index(range.start)?;
    let to = layout.position_for_index(range.end).filter(|to| (to.y - from.y).abs() < px(1.0));
    let right = to.map_or(all.right(), |to| to.x);
    Some(Bounds::from_corners(from, point(right, from.y + layout.line_height())))
}

/// What a tooltip says.
#[derive(Clone)]
enum Said {
    Text(SharedString),
    Made(MakeText),
    Look(MakeLook),
}

impl Said {
    /// How long the pointer rests before it shows.
    fn delay(&self, now: u64, window: &Window, cx: &App) -> u64 {
        match self {
            Said::Look(_) => OverlayHost::for_window(window, cx)
                .map_or(LookClock::DELAY_MS, |host| host.read(cx).look_delay(now)),
            _ => TooltipClock::DELAY_MS,
        }
    }
}

/// Whether `text`'s first line is wider than `bounds` in the text style drawn there: a box that
/// cuts it shows "…".
pub fn overflows(text: &str, bounds: Bounds<Pixels>, window: &Window) -> bool {
    let line = text.lines().next().unwrap_or_default();
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let run = style.to_run(line.len());
    let line = SharedString::from(line.to_owned());
    window.text_system().shape_line(line, size, &[run], None).width > bounds.size.width + px(0.5)
}

/// Reports to the overlay layer, after layout, whether this tooltip shows and where. Pinned to the
/// element's corner: without insets it would sit below the element's content (its static
/// position), and the tooltip placed above that would cover the element. One with nothing to say
/// does not show.
fn reporter(
    owner: ElementId,
    said: Said,
    state: Entity<TipState>,
    keyboard_focus: bool,
    How { cut, column, above, word }: How,
    chrome: Option<ChromeTheme>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, cx| {
            let at = word.as_ref().and_then(|(layout, range)| word_in(layout, range, bounds));
            let bounds = at.unwrap_or(bounds);
            let now = mono_ms();
            let delay = said.delay(now, window, cx);
            let visible = state.update(cx, |s, _| {
                if s.focused != keyboard_focus {
                    s.focused = keyboard_focus;
                    s.clock.focus(keyboard_focus);
                }
                s.clock.visible_after(delay, now)
            });
            // Nobody pointed at what came under a pointer that rests.
            let visible = visible && (keyboard_focus || !crate::pointer_rests(window, cx));
            let (text, width) = match &said {
                Said::Text(text) => (text.clone(), TIP_WIDTH),
                Said::Made(make) if visible => (make(bounds, window, cx), FACTS_WIDTH),
                Said::Made(_) | Said::Look(_) => (SharedString::default(), FACTS_WIDTH),
            };
            let look = match &said {
                Said::Look(make) if visible && !cx.has_active_drag() => make(window, cx),
                _ => None,
            };
            let visible = visible
                && (look.is_some()
                    || !text.is_empty() && (!cut || overflows(&text, bounds, window)));
            let view = window.current_view();
            let column = column.as_ref().map(|column| column.get());
            let width = if column.is_some() { COLUMN_WIDTH } else { width };
            let tip = visible.then_some(TipText { text, look, width, column, above });
            if let Some(host) = OverlayHost::for_window(window, cx)
                && host.update(cx, |h, cx| h.report_tip(&owner, tip, bounds, view, chrome, cx))
            {
                // A notify while drawing does not draw again by itself. The next frame draws the
                // layer, and this view, whose report keeps the tooltip in that frame.
                let host = host.entity_id();
                window.on_next_frame(move |_, cx| {
                    cx.notify(host);
                    cx.notify(view);
                });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The ⓘ after a label: its explanation as a tooltip, by pointer or keyboard (Tab).
#[derive(IntoElement)]
pub struct InfoTip {
    id: ElementId,
    text: SharedString,
    focus: Option<gpui::FocusHandle>,
    row: Option<SharedString>,
    chrome: Option<ChromeTheme>,
}

pub fn info_tip(id: impl Into<ElementId>, text: impl Into<SharedString>) -> InfoTip {
    InfoTip { id: id.into(), text: text.into(), focus: None, row: None, chrome: None }
}

/// Marks `el` as the row `name`: an ⓘ made [`InfoTip::of_row`] explains what has the keyboard in it.
pub fn explained_row<E: InteractiveElement>(el: E, name: impl Into<SharedString>) -> E {
    let mut context = KeyContext::default();
    context.add(name);
    el.key_context(context)
}

impl InfoTip {
    /// Draws the ⓘ and its tooltip in `t`, not the window's chrome (#815: a card that asks for a
    /// yes keeps the base theme's colours).
    pub fn chrome(mut self, t: ChromeTheme) -> Self {
        self.chrome = Some(t);
        self
    }

    /// The ⓘ of a row ([`explained_row`]) with a control in it: Tab goes to that control alone, and
    /// what the ⓘ says shows while it is there.
    pub fn of_row(mut self, name: impl Into<SharedString>) -> Self {
        self.row = Some(name.into());
        self
    }

    /// Use this focus handle instead of the ⓘ's own (to focus it from outside).
    pub fn focus_handle(mut self, handle: &gpui::FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }
}

impl RenderOnce for InfoTip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let state = window.use_keyed_state(state_id(&self.id), cx, |_, _| TipState::default());
        let (focus, keyboard) = match &self.row {
            Some(row) => {
                // gpui has no context to tell before the window's first frame.
                let drawn = state.update(cx, |s, _| std::mem::replace(&mut s.drawn, true));
                let there = drawn
                    && window.last_input_was_keyboard()
                    && window.context_stack().iter().any(|context| context.contains(row));
                (None, there)
            }
            None => {
                let focus = self.focus.unwrap_or_else(|| own_focus(&self.id, window, cx));
                let keyboard = focus_visible(&focus, window);
                (Some(focus), keyboard)
            }
        };
        let hover_state = state.clone();
        let view = window.current_view();
        // An SVG, not the ⓘ character: Linux fonts often lack it (#530). An SVG takes its own
        // colour, so the hover reaches it through the group.
        let icon = svg()
            .data(INFO_ICON)
            .flex_none()
            .size(px(12.0))
            .text_color(hsla(if keyboard { t.text_dim } else { t.text_faint }))
            .group_hover("info-tip", |s| s.text_color(hsla(t.text_dim)));
        div()
            .id(self.id.clone())
            .group("info-tip")
            .when_some(focus, |d, focus| d.track_focus(&focus))
            .relative()
            .flex()
            .items_center()
            // 24 px to point at, in the room the icon and its gap take.
            .p(px(6.0))
            .my(px(-6.0))
            .mr(px(-6.0))
            .on_hover(move |inside: &bool, _, cx| {
                hover_state.update(cx, |s, _| s.clock.hover(*inside, mono_ms()));
                cx.notify(view);
                if *inside {
                    repaint_after_delay(TooltipClock::DELAY_MS, view, cx);
                }
            })
            .child(icon)
            .child(reporter(
                self.id,
                Said::Text(self.text),
                state,
                keyboard,
                // What it explains goes on below it, which stays readable.
                How { above: self.row.is_some(), ..How::default() },
                self.chrome,
            ))
    }
}

/// A circle with an i, on the app's 24px line-icon grid.
const INFO_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>"#;

/// Any element with a tooltip on hover. The tip's own box is the flex item in a row, so a child
/// that should shrink with an ellipsis needs it styled too: `.flex_1().min_w(px(0.0))`.
#[derive(IntoElement)]
pub struct Tip {
    id: ElementId,
    said: Said,
    child: AnyElement,
    style: StyleRefinement,
    how: How,
    chrome: Option<ChromeTheme>,
}

/// Text on one line that ends in "…" when its box is too narrow, and then shows itself whole as a
/// tooltip on hover. Style it like the text it replaces (`.flex_1()`, a size, a colour, or
/// `.text_ellipsis_start()` for a path).
pub fn cut_text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Tip {
    let text = text.into();
    Tip::new(id, text.clone(), text)
        .when_cut()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

impl Tip {
    pub fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        child: impl IntoElement,
    ) -> Self {
        Tip::says(id.into(), Said::Text(text.into()), child.into_any_element())
    }

    /// A tooltip whose text is made only while it shows, from the box its element then has: for one
    /// with many facts, which nobody should gather for every element in every frame. It is wider,
    /// a line for each.
    pub fn made(
        id: impl Into<ElementId>,
        child: impl IntoElement,
        text: impl Fn(Bounds<Pixels>, &mut Window, &mut App) -> SharedString + 'static,
    ) -> Self {
        Tip::says(id.into(), Said::Made(Rc::new(text)), child.into_any_element())
    }

    /// A look inside what the element stands for: the view `look` makes, which has to be the same
    /// one while it is up. It comes a little later than a text does, and at once after another one;
    /// it goes when something is dragged.
    pub fn look(
        id: impl Into<ElementId>,
        child: impl IntoElement,
        look: impl Fn(&mut Window, &mut App) -> Option<AnyView> + 'static,
    ) -> Self {
        Tip::says(id.into(), Said::Look(Rc::new(look)), child.into_any_element())
    }

    fn says(id: ElementId, said: Said, child: AnyElement) -> Self {
        let style = StyleRefinement::default();
        Tip { id, said, child, style, how: How::default(), chrome: None }
    }

    /// Draws the tooltip in `t`, not the window's chrome (#815, as [`InfoTip::chrome`]).
    pub fn chrome(mut self, t: ChromeTheme) -> Self {
        self.chrome = Some(t);
        self
    }

    /// The tooltip stands beside `column` (where the list its element is in was drawn), level with
    /// the element, so it covers none of the rows.
    pub fn beside(mut self, column: &Column) -> Self {
        self.how.column = Some(column.clone());
        self
    }

    /// The tooltip stands above the element, clear of what is under it.
    pub fn above(mut self) -> Self {
        self.how.above = true;
        self
    }

    /// Shows only while the text does not fit: the child is the tip's text, cut with "…" by this
    /// box (see [`cut_text`]).
    pub fn when_cut(mut self) -> Self {
        self.how.cut = true;
        self
    }
}

impl Styled for Tip {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Tip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(state_id(&self.id), cx, |_, _| TipState::default());
        let hover_state = state.clone();
        let click_state = state.clone();
        let view = window.current_view();
        let said = self.said.clone();
        // Over the child, not around it: behind one that `occlude()`s (every button in the title
        // bar's drag area) it would never count as hovered (#1183). It blocks nothing itself.
        let over = div()
            .id("tip-over")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_hover(move |inside: &bool, window, cx| {
                let now = mono_ms();
                hover_state.update(cx, |s, _| s.clock.hover(*inside, now));
                cx.notify(view);
                if *inside {
                    repaint_after_delay(said.delay(now, window, cx), view, cx);
                }
            })
            // A click hides it, so it does not cover the menu the click opens (the account menu).
            .on_any_mouse_down(move |_, _, cx| {
                click_state.update(cx, |s, _| s.clock.escape());
                cx.notify(view);
            })
            .child(reporter(self.id.clone(), self.said, state, false, self.how, self.chrome));
        let mut wrapper = div();
        *wrapper.style() = self.style;
        wrapper.id(self.id.clone()).relative().child(self.child).child(over)
    }
}

/// Text with links in it, `links` their byte ranges: a click on one calls `on_click` with its
/// place in `links`, and while the pointer is on one its target (`None`: none) shows as its
/// tooltip. A link's label can say anything; the tooltip says where a click goes (#510).
#[derive(IntoElement)]
pub struct LinkText {
    id: ElementId,
    text: StyledText,
    links: Vec<(Range<usize>, LinkTip)>,
    on_click: OnLinkClick,
}

/// What shows while the pointer is on a link.
#[derive(Clone, Default)]
pub enum LinkTip {
    #[default]
    None,
    Text(SharedString),
    /// As [`Tip::look`].
    Look(MakeLook),
}

impl LinkTip {
    pub fn look(look: impl Fn(&mut Window, &mut App) -> Option<AnyView> + 'static) -> Self {
        LinkTip::Look(Rc::new(look))
    }

    fn said(&self) -> Option<Said> {
        match self {
            LinkTip::None => None,
            LinkTip::Text(text) => Some(Said::Text(text.clone())),
            LinkTip::Look(look) => Some(Said::Look(look.clone())),
        }
    }
}

/// What a click on a link does, given its place in [`LinkText`]'s links.
type OnLinkClick = Box<dyn Fn(usize, &mut Window, &mut App)>;

pub fn link_text(
    id: impl Into<ElementId>,
    text: StyledText,
    links: Vec<(Range<usize>, Option<SharedString>)>,
    on_click: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> LinkText {
    let tip = |says: Option<SharedString>| says.map_or(LinkTip::None, LinkTip::Text);
    let links = links.into_iter().map(|(range, says)| (range, tip(says))).collect();
    link_text_with(id, text, links, on_click)
}

/// [`link_text`] whose links may show what they lead to.
pub fn link_text_with(
    id: impl Into<ElementId>,
    text: StyledText,
    links: Vec<(Range<usize>, LinkTip)>,
    on_click: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> LinkText {
    LinkText { id: id.into(), text, links, on_click: Box::new(on_click) }
}

impl RenderOnce for LinkText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = Arc::new(self.id.clone());
        let named = |what: SharedString| ElementId::NamedChild(id.clone(), what);
        // The character under the pointer as the text last said; none once the pointer left.
        let under = window.use_keyed_state(named("under".into()), cx, |_, _| None::<usize>);
        let at = *under.read(cx);
        let link = at.and_then(|ix| self.links.iter().position(|(r, _)| r.contains(&ix)));
        let tip = link.and_then(|n| Some((n, self.links[n].1.said()?)));
        let word = link.map(|n| (self.text.layout().clone(), self.links[n].0.clone()));
        let ranges = self.links.into_iter().map(|(range, _)| range).collect();
        let (moved, left) = (under.clone(), under);
        let text = InteractiveText::new(self.id, self.text)
            .on_click(ranges, self.on_click)
            .on_hover(move |ix, _, _, cx| moved.update(cx, |s, _| *s = ix));
        // Only the link under the pointer has a tooltip, one of its own: moved to another link,
        // the tooltip waits its delay again.
        let text = match tip {
            Some((n, said)) => {
                let id = named(format!("tip-{n}").into());
                let mut tip = Tip::says(id, said, text.into_any_element());
                tip.how.word = word;
                tip.into_any_element()
            }
            None => text.into_any_element(),
        };
        let view = window.current_view();
        div()
            .id(named("links".into()))
            .on_hover(move |inside: &bool, _, cx| {
                if !*inside {
                    left.update(cx, |s, _| *s = None);
                    cx.notify(view);
                }
            })
            .child(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::palette::ThemeId;

    /// #815: a tooltip given a chrome carries it to the bubble, which the overlay draws.
    #[test]
    fn a_tip_takes_a_given_chrome() {
        let t = *ThemeId::Light.chrome();
        assert_eq!(Tip::new("t", "Tip", div()).chrome(t).chrome, Some(t));
        assert_eq!(info_tip("i", "Info").chrome(t).chrome, Some(t));
        assert_eq!(Tip::new("t", "Tip", div()).chrome, None);
    }
    /// WHEN a text wraps at any width THEN its question mark never begins a row (our change to
    /// gpui's line wrapper, `vendor/README.md`), and an address may still break before one.
    #[gpui::test]
    fn a_question_mark_stays_with_its_word(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let rows = |text: &'static str, wide: f32, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| {
                let run = window.text_style().to_run(text.len());
                let (size, wide) = (gpui::px(13.0), Some(gpui::px(wide)));
                let lines = window.text_system().shape_text(text.into(), size, &[run], wide, None);
                let line = lines.unwrap().remove(0);
                let starts = line.wrap_boundaries().iter().map(|b| {
                    let glyph = &line.runs()[b.run_ix].glyphs[b.glyph_ix];
                    text[glyph.index..].to_owned()
                });
                starts.collect::<Vec<_>>()
            })
        };
        // Wide enough for its longest word.
        for wide in 60..300 {
            let rows = rows("Rename this pane to Cart totals?", wide as f32, cx);
            assert!(!rows.iter().any(|row| row.starts_with('?')), "{wide}: {rows:?}");
        }
        let cut = (60..300).any(|wide| {
            let rows = rows("Open example.org/find?query=cart now?", wide as f32, cx);
            rows.iter().any(|row| row.starts_with("?query"))
        });
        assert!(cut, "a long address has no break");
    }
}
