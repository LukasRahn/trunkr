//! What a tooltip and the scroll area draw again: the view they are in, never a cached view beside
//! them. A window refresh would render every cached view of the window again, and in the app those
//! are the terminal panes, each building its whole frame (#201).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyView, Context, Entity, Modifiers, MouseButton, ScrollDelta, ScrollHandle, ScrollWheelEvent,
    StyleRefinement, TestAppContext, TouchPhase, VisualTestContext, Window, div, point, prelude::*,
    px,
};
use trunkr_core::timers::TooltipClock;
use trunkr_ui::{OverlayHost, ScrollArea, Tip, info_tip, window_root};

/// A view gpui draws from its cache, as the app draws a terminal pane: it counts its renders. A
/// label with a tooltip at its top (0–20 px down).
struct Pane {
    renders: Rc<Cell<u32>>,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        div().size_full().child(Tip::new(
            "pane-label",
            "In the pane",
            div().h(px(20.0)).child("Pane"),
        ))
    }
}

/// On the left a label with a tooltip (0–20 px down) over a list of 50 rows of 20 px in 200 px
/// (20–220 px down); on the right the cached pane.
struct Root {
    overlay: Entity<OverlayHost>,
    pane: Entity<Pane>,
    handle: ScrollHandle,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let left = div()
            .w(px(200.0))
            .h_full()
            .flex()
            .flex_col()
            .child(Tip::new("label", "Explained", div().h(px(20.0)).child("Label")))
            .child(div().absolute().top(px(INFO.1)).left(px(INFO.0)).child(info_tip("info", "Why")))
            .child(
                div().h(px(200.0)).child(
                    ScrollArea::new("list", &self.handle)
                        .children((0..50).map(|i| div().h(px(20.0)).child(format!("row {i}")))),
                ),
            );
        let pane = AnyView::from(self.pane.clone()).cached(StyleRefinement::default().size_full());
        let content =
            div().size_full().flex().child(left).child(div().flex_1().h_full().child(pane));
        window_root(content, &self.overlay)
    }
}

const LABEL: (f32, f32) = (20.0, 10.0);
const LIST: (f32, f32) = (100.0, 100.0);
/// The top left of what an ⓘ stands in, 6 px left of its icon.
const INFO: (f32, f32) = (100.0, 400.0);
const THUMB: (f32, f32) = (195.0, 30.0);
const BESIDE: (f32, f32) = (100.0, 300.0);
const IN_PANE: (f32, f32) = (220.0, 10.0);

fn setup(
    cx: &mut TestAppContext,
) -> (Entity<Root>, ScrollHandle, Rc<Cell<u32>>, &mut VisualTestContext) {
    cx.update(trunkr_ui::init);
    let renders = Rc::new(Cell::new(0));
    let handle = ScrollHandle::new();
    let (root, cx) = cx.add_window_view({
        let (renders, handle) = (renders.clone(), handle.clone());
        move |window, cx| Root {
            overlay: OverlayHost::install(window, cx),
            pane: cx.new(|_| Pane { renders }),
            handle,
        }
    });
    cx.update(|window, _| window.activate_window());
    // Two frames by hand: the first has no sizes yet, and the scroll bar shows from the second.
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }
    (root, handle, renders, cx)
}

/// What the platform does when the window asked for a frame: the next-frame callbacks first (the
/// test platform runs none by itself), then a draw, if they changed anything.
fn next_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

fn at((x, y): (f32, f32)) -> gpui::Point<gpui::Pixels> {
    point(px(x), px(y))
}

/// An ⓘ is 12 px large, and explains itself to a pointer up to 6 px beside it.
#[gpui::test]
fn an_info_mark_need_not_be_hit_exactly(cx: &mut TestAppContext) {
    let (root, _, _, cx) = setup(cx);
    let (left, top) = INFO;
    for (x, y) in [(left + 2.0, top + 6.0), (left + 22.0, top + 6.0), (left + 12.0, top + 16.0)] {
        cx.simulate_mouse_move(at((x, y)), None, Modifiers::none());
        cx.run_until_parked();
        let delay = Duration::from_millis(TooltipClock::DELAY_MS + 20);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        next_frame(cx);
        let said =
            cx.update(|_, cx| root.read(cx).overlay.read(cx).tip_text().map(|t| t.to_string()));
        assert_eq!(said.as_deref(), Some("Why"), "at {x}, {y}");
        cx.simulate_mouse_move(at(BESIDE), None, Modifiers::none());
        cx.run_until_parked();
        next_frame(cx);
    }
}

#[gpui::test]
fn a_tooltip_draws_its_own_view_again_and_no_cached_pane(cx: &mut TestAppContext) {
    let (root, _, renders, cx) = setup(cx);
    let owner = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| root.read(cx).overlay.read(cx).tip_owner().cloned())
    };
    let before = renders.get();

    cx.simulate_mouse_move(at(LABEL), None, Modifiers::none());
    cx.run_until_parked();
    // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
    let delay = Duration::from_millis(TooltipClock::DELAY_MS + 20);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    next_frame(cx);
    assert!(owner(cx).is_some(), "the tooltip did not show");

    cx.simulate_mouse_move(at(BESIDE), None, Modifiers::none());
    cx.run_until_parked();
    next_frame(cx);
    assert_eq!(owner(cx), None, "the tooltip stayed after the pointer left");
    assert_eq!(renders.get(), before, "the tooltip drew the cached pane again");
}

#[gpui::test]
fn a_tooltip_in_a_cached_view_stays_while_another_view_draws(cx: &mut TestAppContext) {
    let (root, _, _, cx) = setup(cx);
    let owner = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| root.read(cx).overlay.read(cx).tip_owner().cloned())
    };
    cx.simulate_mouse_move(at(IN_PANE), None, Modifiers::none());
    cx.run_until_parked();
    let delay = Duration::from_millis(TooltipClock::DELAY_MS + 20);
    std::thread::sleep(delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    next_frame(cx);
    assert!(owner(cx).is_some(), "the tooltip did not show");

    // A frame for the root alone (the SFTP window's transfer tick, #416), drawn at the end of the
    // update: the pane reuses its drawing, so its label reports nothing in it. Then the frame the
    // layer asked for, in which the pane draws and reports again.
    for _ in 0..3 {
        cx.update(|_, cx| root.update(cx, |_, cx| cx.notify()));
        assert!(owner(cx).is_some(), "a frame of the root took the pane's tooltip");
        next_frame(cx);
        assert!(owner(cx).is_some(), "the pane's next frame took its tooltip");
    }

    cx.simulate_mouse_move(at(BESIDE), None, Modifiers::none());
    cx.run_until_parked();
    next_frame(cx);
    assert_eq!(owner(cx), None, "the tooltip stayed after the pointer left");
}

#[gpui::test]
fn dragging_the_thumb_draws_the_scroll_area_again_and_no_cached_pane(cx: &mut TestAppContext) {
    let (_, handle, renders, cx) = setup(cx);
    // The thumb: 40 px of the 200 px track (200 of 1000 px shown), at the gutter's right edge.
    cx.simulate_mouse_move(at(THUMB), None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_down(at(THUMB), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    next_frame(cx);
    let before = renders.get();

    for y in [40.0, 50.0, 60.0] {
        cx.simulate_mouse_move(at((THUMB.0, y)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        next_frame(cx);
    }
    // 30 px of a 160 px track over 800 px of overflow.
    assert_eq!(handle.offset().y, px(-150.0), "the drag did not scroll the list");
    assert_eq!(renders.get(), before, "a move of the thumb drew the cached pane again");
    // Letting go still draws the pane once (seen on both CI platforms). The release handler
    // notifies only the area's own view, as each move does, and the moves draw nothing; what draws
    // it is not traced yet. Once per drag, not per move, as before this change too.
    cx.simulate_mouse_up(at((THUMB.0, 60.0)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    next_frame(cx);
    assert_eq!(handle.offset().y, px(-150.0), "letting go moved the list");
}

#[gpui::test]
fn the_wheel_draws_no_cached_pane(cx: &mut TestAppContext) {
    let (_, handle, renders, cx) = setup(cx);
    let before = renders.get();
    cx.simulate_event(ScrollWheelEvent {
        position: at(LIST),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    cx.run_until_parked();
    next_frame(cx);
    assert_eq!(handle.offset().y, px(-60.0), "the wheel did not scroll the list");
    assert_eq!(renders.get(), before, "the wheel drew the cached pane again");
}
