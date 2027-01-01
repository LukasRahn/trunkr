//! A vertical scroll area with its bar: a 10 px gutter beside the content while it overflows, a
//! thumb 6 px wide inside it (2 px transparent all round), brighter under the pointer. Drag the
//! thumb, click the gutter to page.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ElementId, ListState, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollHandle, UniformListScrollHandle, WeakFocusHandle, Window,
    canvas, div, list, point, prelude::*, px, uniform_list,
};
use trunkr_core::chrome::ChromeTheme;

use crate::keys::{RowKey, put_keys_at, take_keys_at};
use crate::{chrome, hsla};

/// The gutter's width; it takes room beside the content while the content overflows.
pub const GUTTER: f32 = 10.0;
/// The transparent border around the visible thumb.
const INSET: f32 = 2.0;
/// How wide the thumb is in a margin.
const SLIM: f32 = 4.0;
const MIN_THUMB: f32 = 20.0;
/// The room over and under a control that is scrolled to.
const KEYS_AIR: f32 = 12.0;

/// The thumb's top and length in a track as tall as the `viewport`, for `content` scrolled by
/// `offset`.
pub fn thumb_metrics(viewport: f32, content: f32, offset: f32) -> (f32, f32) {
    if content <= viewport || viewport <= 0.0 {
        return (0.0, viewport.max(0.0));
    }
    let length = (viewport * viewport / content).clamp(MIN_THUMB.min(viewport), viewport);
    let max_offset = content - viewport;
    let top = offset.clamp(0.0, max_offset) / max_offset * (viewport - length);
    (top, length)
}

/// The scroll offset that puts the thumb's top at `top`.
pub fn offset_for_thumb(top: f32, viewport: f32, content: f32) -> f32 {
    let (_, length) = thumb_metrics(viewport, content, 0.0);
    let track = viewport - length;
    if track <= 0.0 {
        return 0.0;
    }
    top.clamp(0.0, track) / track * (content - viewport)
}

/// A click in the gutter below (`down`) or above the thumb: one viewport further.
pub(crate) fn page(offset: f32, viewport: f32, content: f32, down: bool) -> f32 {
    let max = (content - viewport).max(0.0);
    (if down { offset + viewport } else { offset - viewport }).clamp(0.0, max)
}

/// Page Up and Page Down read on in what `handle` scrolls, Home and End go to its ends. Whether it
/// was one of them.
pub fn read_on(handle: &ScrollHandle, key: RowKey) -> bool {
    Handle::Area(handle.clone()).read_on(key)
}

/// [`read_on`] in a [`ListScroll`].
pub fn read_on_list(state: &ListState, key: RowKey) -> bool {
    Handle::List(state.clone()).read_on(key)
}

/// What a bar moves: a scroll area, or a list whose rows have heights of their own.
#[derive(Clone)]
enum Handle {
    Area(ScrollHandle),
    List(ListState),
}

impl Handle {
    fn bounds(&self) -> Bounds<Pixels> {
        match self {
            Handle::Area(handle) => handle.bounds(),
            Handle::List(state) => state.viewport_bounds(),
        }
    }

    fn max_offset(&self) -> Point<Pixels> {
        match self {
            Handle::Area(handle) => handle.max_offset(),
            Handle::List(state) => state.max_offset_for_scrollbar(),
        }
    }

    fn offset(&self) -> Point<Pixels> {
        match self {
            Handle::Area(handle) => handle.offset(),
            Handle::List(state) => state.scroll_px_offset_for_scrollbar(),
        }
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        match self {
            Handle::Area(handle) => handle.set_offset(offset),
            Handle::List(state) => state.set_offset_from_scrollbar(offset),
        }
    }

    fn read_on(&self, key: RowKey) -> bool {
        let handle = self;
        let (mut offset, max) = (handle.offset(), handle.max_offset().y);
        let view = handle.bounds().size.height;
        let turned = |down| page(-f32::from(offset.y), view.into(), (view + max).into(), down);
        offset.y = -match key {
            RowKey::PageUp => px(turned(false)),
            RowKey::PageDown => px(turned(true)),
            RowKey::First => px(0.0),
            RowKey::Last => max,
            _ => return false,
        };
        handle.set_offset(offset);
        true
    }
}

/// Scrolls just enough to show `row`, as it was drawn last, with `over` and `under` px of the list
/// free beside it. Whether it moved.
pub fn show_row(handle: &ScrollHandle, row: Bounds<Pixels>, over: f32, under: f32) -> bool {
    let (view, mut offset) = (handle.bounds(), handle.offset());
    let (top, end) = (view.top() + px(over), view.bottom() - px(under));
    if row.bottom() > end {
        offset.y -= row.bottom() - end;
    } else if row.top() < top {
        offset.y += top - row.top();
    }
    offset.y = offset.y.max(-handle.max_offset().y).min(px(0.0));
    let moves = offset != handle.offset();
    handle.set_offset(offset);
    moves
}

/// A dragged thumb: where the pointer and the thumb's top were when the drag began.
#[derive(Clone, Copy)]
struct Drag {
    pointer_y: Pixels,
    thumb_top: f32,
}

/// Content that scrolls vertically, with the scrollbar beside it while it overflows. The caller
/// keeps the `ScrollHandle` (to scroll to an entry, for example).
#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    handle: ScrollHandle,
    children: Vec<AnyElement>,
    fit: bool,
    stable: bool,
    margin: bool,
    pad: (f32, f32),
    chrome: Option<ChromeTheme>,
}

impl ScrollArea {
    /// Fills its parent.
    pub fn new(id: impl Into<ElementId>, handle: &ScrollHandle) -> Self {
        ScrollArea {
            id: id.into(),
            handle: handle.clone(),
            children: Vec::new(),
            fit: false,
            stable: false,
            margin: false,
            pad: (0.0, 0.0),
            chrome: None,
        }
    }

    /// Draws its bar in `t` instead of the window's theme: a card that asks for a yes keeps the
    /// base theme's colours under a theme file (#815).
    pub fn chrome(mut self, t: ChromeTheme) -> Self {
        self.chrome = Some(t);
        self
    }

    /// Keeps the gutter's room while nothing overflows too (`scrollbar-gutter: stable`): the rows
    /// keep their width when the bar comes and goes.
    pub fn stable_gutter(mut self) -> Self {
        self.stable = true;
        self
    }

    /// The bar lies in the margin of 8 px the content itself keeps free at its right, instead of
    /// beside it: the rows keep their width when it comes and goes, and nothing is lost to it. It is
    /// slimmer, so it touches no row.
    pub fn bar_in_margin(mut self) -> Self {
        self.margin = true;
        self
    }

    /// Room between the content and the gutter, and after the last child (that room is a child
    /// of its own, after the caller's, so their indices for `ScrollHandle::scroll_to_item` stay).
    pub fn padding(mut self, right: f32, bottom: f32) -> Self {
        self.pad = (right, bottom);
        self
    }

    /// As tall as its content, but shrinking (and scrolling) inside a parent with a maximum
    /// height, like a menu.
    pub fn fit(mut self) -> Self {
        self.fit = true;
        self
    }
}

impl ParentElement for ScrollArea {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let content = div()
            .id("content")
            .flex_1()
            .min_w(px(0.0))
            .when(!self.fit, |d| d.h_full())
            .overflow_y_scroll()
            .track_scroll(&self.handle)
            .pr(px(self.pad.0))
            .children(self.children)
            .when(self.pad.1 > 0.0, |d| d.child(div().h(px(self.pad.1))));
        let t = self.chrome.unwrap_or(*chrome(cx));
        let bar = Bar {
            id: self.id,
            handle: Handle::Area(self.handle),
            fit: self.fit,
            stable: self.stable,
            margin: self.margin,
            t,
        };
        bar.beside(content, window, cx)
    }
}

/// Makes the rows of a range.
type Rows = Box<dyn Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement>>;

/// [`ScrollArea`] for any number of rows of one height: only those in view are made. It fills its
/// parent. The caller keeps the handle.
#[derive(IntoElement)]
pub struct UniformScroll {
    id: ElementId,
    handle: UniformListScrollHandle,
    count: usize,
    rows: Rows,
}

impl UniformScroll {
    pub fn new(
        id: impl Into<ElementId>,
        handle: &UniformListScrollHandle,
        count: usize,
        rows: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> Self {
        UniformScroll { id: id.into(), handle: handle.clone(), count, rows: Box::new(rows) }
    }
}

impl RenderOnce for UniformScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let content = uniform_list("content", self.count, self.rows)
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .track_scroll(&self.handle);
        let handle = Handle::Area(self.handle.0.borrow().base_handle.clone());
        let bar =
            Bar { id: self.id, handle, fit: false, stable: false, margin: false, t: *chrome(cx) };
        bar.beside(content, window, cx)
    }
}

/// Makes one row.
type Row = Box<dyn FnMut(usize, &mut Window, &mut App) -> AnyElement>;

/// [`ScrollArea`] for many rows of any height: only those in view are made, and the rows' own state
/// says how many there are. It fills its parent, and its gutter's room is always there: rows that
/// wrap keep their width.
#[derive(IntoElement)]
pub struct ListScroll {
    id: ElementId,
    state: ListState,
    row: Row,
}

impl ListScroll {
    pub fn new(
        id: impl Into<ElementId>,
        state: &ListState,
        row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        ListScroll { id: id.into(), state: state.clone(), row: Box::new(row) }
    }
}

impl RenderOnce for ListScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let content = list(self.state.clone(), self.row).flex_1().min_w(px(0.0)).h_full();
        let handle = Handle::List(self.state);
        let bar =
            Bar { id: self.id, handle, fit: false, stable: true, margin: false, t: *chrome(cx) };
        bar.beside(content, window, cx)
    }
}

/// The scrollbar all kinds draw, and what it needs to follow.
struct Bar {
    id: ElementId,
    handle: Handle,
    fit: bool,
    stable: bool,
    margin: bool,
    t: ChromeTheme,
}

impl Bar {
    /// `inside`, which scrolls by the handle, with the bar beside it while it overflows.
    fn beside(self, inside: impl IntoElement, window: &mut Window, cx: &mut App) -> AnyElement {
        let t = self.t;
        let handle = self.handle.clone();
        // Sizes from the last frame; the first frame has none and shows no bar yet.
        let viewport = handle.bounds().size.height.as_f32();
        let max = handle.max_offset().y.as_f32().max(0.0);
        let offset = (-handle.offset().y.as_f32()).clamp(0.0, max);
        let content = viewport + max;
        let overflows = max > 0.5;
        let left = if self.margin { GUTTER - INSET - SLIM } else { INSET };
        let (top, length) = thumb_metrics(viewport, content, offset);
        let drag = window.use_keyed_state(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "drag".into()),
            cx,
            |_, _| None::<Drag>,
        );
        let dragging = *drag.read(cx);
        // What changes the bar draws again the view it is in, never the whole window: a window
        // refresh would make every cached terminal pane render again (#201).
        let view = window.current_view();

        let gutter_handle = handle.clone();
        let thumb_drag = drag.clone();
        let gutter = div()
            .id("gutter")
            .relative()
            .when(self.margin, |d| d.absolute().top_0().right_0())
            .flex_none()
            .w(px(GUTTER))
            .h_full()
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                let local = (e.position.y - gutter_handle.bounds().origin.y).as_f32();
                let to = page(offset, viewport, content, local > top + length);
                gutter_handle.set_offset(point(px(0.0), px(-to)));
                cx.notify(view);
            })
            .child(
                div()
                    .id("thumb")
                    .absolute()
                    .left(px(0.0))
                    .top(px(top))
                    .w(px(GUTTER))
                    .h(px(length))
                    .group("thumb")
                    .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        // Draw again, so the frame installs the drag's move and up handlers. gpui
                        // also redraws on a press over an element with an id; don't rely on it.
                        thumb_drag.update(cx, |d, cx| {
                            *d = Some(Drag { pointer_y: e.position.y, thumb_top: top });
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .absolute()
                            .top(px(INSET))
                            .bottom(px(INSET))
                            .left(px(left))
                            .right(px(INSET))
                            .rounded(crate::rpx(5.0 - INSET))
                            .bg(hsla(if dragging.is_some() { t.scroll_hover } else { t.scroll }))
                            .group_hover("thumb", |s| s.bg(hsla(t.scroll_hover))),
                    ),
            );

        // A control that gets the keyboard out of view is scrolled to, once.
        let to_keys = handle.clone();
        let was_at = window.use_keyed_state(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "keys".into()),
            cx,
            |_, _| None::<(WeakFocusHandle, usize)>,
        );
        let before = Rc::new(RefCell::new(None));
        let begins = before.clone();

        let watch = handle.clone();
        let drag_end = drag.clone();
        div()
            .id(self.id)
            .relative()
            .flex()
            .when(!self.fit, |d| d.size_full())
            .when(self.fit, |d| d.w_full().min_h(px(0.0)).flex_shrink(1.0))
            .child(
                canvas(move |_, _, _| _ = begins.replace(take_keys_at()), |_, _, _, _| {}).size_0(),
            )
            .child(inside)
            .child(
                canvas(
                    move |_, window, cx| {
                        let here = take_keys_at();
                        let on = here.as_ref().map(|(on, _)| on.clone());
                        let moved =
                            was_at.update(cx, |was, _| std::mem::replace(was, on.clone()) != on);
                        // A list's rows come and go: it is not led to one.
                        if let (Some((_, at)), Handle::Area(to_keys)) = (&here, &to_keys)
                            && moved
                            && show_row(to_keys, *at, KEYS_AIR, KEYS_AIR)
                        {
                            window.on_next_frame(move |_, cx| cx.notify(view));
                        }
                        put_keys_at(here.or(before.take()));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0(),
            )
            .when(overflows, |d| d.child(gutter))
            .when(!overflows && self.stable, |d| d.child(div().flex_none().w(px(GUTTER))))
            .child(
                // After layout: if the content started or stopped overflowing, or was scrolled
                // (wheel, scroll_to_bottom), draw again so the bar follows. While the thumb is
                // dragged, follow the pointer anywhere.
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        let now_overflows = watch.max_offset().y.as_f32() > 0.5;
                        let now_offset = -watch.offset().y.as_f32();
                        if now_overflows != overflows || (now_offset - offset).abs() > 0.5 {
                            // A notify while drawing is dropped; ask for the next frame.
                            window.on_next_frame(move |_, cx| cx.notify(view));
                        }
                        let Some(d) = dragging else { return };
                        let moving = watch.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                            let new_top = d.thumb_top + (e.position.y - d.pointer_y).as_f32();
                            let to = offset_for_thumb(new_top, viewport, content);
                            moving.set_offset(point(px(0.0), px(-to)));
                            cx.notify(view);
                        });
                        let ending = drag_end.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                            ending.update(cx, |d, _| *d = None);
                            cx.notify(view);
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, TestAppContext};
    use std::cell::Cell;

    struct List {
        handle: UniformListScrollHandle,
        /// The rows made last.
        made: Rc<Cell<(usize, usize)>>,
    }

    impl Render for List {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let made = self.made.clone();
            let row = |_| div().h(px(20.0)).child("row").into_any_element();
            div().size_full().child(UniformScroll::new(
                "list",
                &self.handle,
                5000,
                move |rows, _, _| {
                    // The list makes its first row alone to measure it.
                    if rows.len() > 1 {
                        made.set((rows.start, rows.end));
                    }
                    rows.map(row).collect()
                },
            ))
        }
    }

    /// Of thousands of rows only those in view are made, and the bar beside them moves them.
    #[gpui::test]
    fn a_long_list_makes_the_rows_in_view(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let made = Rc::new(Cell::default());
        let list = List { handle: UniformListScrollHandle::new(), made: made.clone() };
        let (_, cx) = cx.add_window_view(|_, _| list);
        cx.simulate_resize(gpui::size(px(200.0), px(200.0)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                cx.run_until_parked();
            }
        };
        draw(cx);
        let (first, last) = made.get();
        assert!(first == 0 && (10..20).contains(&last), "{first}..{last}");
        // Under the thumb: a page down.
        let gutter = gpui::point(px(200.0 - GUTTER / 2.0), px(190.0));
        cx.simulate_click(gutter, Modifiers::none());
        draw(cx);
        assert_eq!(made.get().0, 10);
    }

    #[test]
    fn the_thumb_shows_the_visible_part() {
        assert_eq!(thumb_metrics(100.0, 400.0, 0.0), (0.0, 25.0));
        assert_eq!(thumb_metrics(100.0, 400.0, 300.0), (75.0, 25.0));
        assert_eq!(thumb_metrics(100.0, 400.0, 150.0), (37.5, 25.0));
        // Nothing to scroll: the thumb fills the track (and the caller hides the bar).
        assert_eq!(thumb_metrics(100.0, 80.0, 0.0), (0.0, 100.0));
        // Very long content: never shorter than 20 px, still reaching the bottom.
        assert_eq!(thumb_metrics(100.0, 100_000.0, 0.0), (0.0, 20.0));
        assert_eq!(thumb_metrics(100.0, 100_000.0, 99_900.0), (80.0, 20.0));
    }

    #[test]
    fn dragging_the_thumb_maps_back_to_an_offset() {
        assert_eq!(offset_for_thumb(37.5, 100.0, 400.0), 150.0);
        assert_eq!(offset_for_thumb(-10.0, 100.0, 400.0), 0.0);
        assert_eq!(offset_for_thumb(500.0, 100.0, 400.0), 300.0);
    }

    #[test]
    fn a_click_in_the_gutter_pages() {
        assert_eq!(page(0.0, 100.0, 400.0, true), 100.0);
        assert_eq!(page(250.0, 100.0, 400.0, true), 300.0);
        assert_eq!(page(50.0, 100.0, 400.0, false), 0.0);
    }
}
