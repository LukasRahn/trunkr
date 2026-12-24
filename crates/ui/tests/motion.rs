//! The motion setting (#192) in a real gpui window (gpui's test platform): Off, and System while
//! the OS asks for reduced motion, stop every animation; each speed scales the durations; and a
//! click during an entrance still lands, moving or not.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Context, Entity, FocusHandle, Modifiers, Pixels, Point, TestAppContext, VisualTestContext,
    Window, div, point, prelude::*, px,
};
use manifold_core::motion::{Mode, Motion, Speed};
use manifold_ui::{OverlayHost, confirm, motion, window_root};

struct Root {
    overlay: Entity<OverlayHost>,
    focus: FocusHandle,
}

impl Root {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let overlay = OverlayHost::install(window, cx);
        overlay.update(cx, |h, _| h.set_root_focus(focus.clone()));
        Root { overlay, focus }
    }
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window_root(div().track_focus(&self.focus).size_full(), &self.overlay)
    }
}

fn setup(cx: &mut TestAppContext, m: Motion) -> (Entity<Root>, &mut VisualTestContext) {
    cx.update(|cx| {
        manifold_ui::init(cx);
        motion::set(cx, m);
        motion::set_os_reduced(cx, false);
    });
    let (root, vcx) = cx.add_window_view(Root::new);
    vcx.update(|window, _| window.activate_window());
    frame(vcx);
    (root, vcx)
}

/// Draws a frame, as the platform does when the window asks for one.
fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

fn dialogs(root: &Entity<Root>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| root.read(cx).overlay.read(cx).dialog_count())
}

/// On the backdrop, beside the centred card.
const BESIDE: Point<Pixels> = Point { x: px(6.0), y: px(6.0) };

fn open_confirm(cx: &mut VisualTestContext, answer: Rc<RefCell<Vec<bool>>>) {
    cx.update(|window, cx| {
        confirm(window, cx, "Title", "Body", "Delete", "Cancel", move |yes, _, _| {
            answer.borrow_mut().push(yes)
        })
    });
    frame(cx);
}

fn with(mode: Mode, speed: Speed) -> Motion {
    Motion { mode, speed }
}

#[gpui::test]
fn off_and_a_reduced_system_stop_every_animation(cx: &mut TestAppContext) {
    cx.update(|cx| {
        motion::set(cx, with(Mode::System, Speed::Normal));
        motion::set_os_reduced(cx, false);
        assert!(motion::moving(cx) && !cx.reduce_motion());
        assert_eq!(motion::ms(cx, 150), 150);

        motion::set_os_reduced(cx, true);
        assert!(!motion::moving(cx) && cx.reduce_motion(), "System follows the OS");
        assert_eq!(motion::ms(cx, 150), 0);

        motion::set(cx, with(Mode::On, Speed::Normal));
        assert!(motion::moving(cx) && !cx.reduce_motion(), "On ignores the OS");

        motion::set_os_reduced(cx, false);
        motion::set(cx, with(Mode::Off, Speed::Fast));
        assert!(!motion::moving(cx) && cx.reduce_motion());
        assert_eq!(motion::duration(cx, 150), Duration::ZERO);
    });
}

/// #1138: a test keeps the OS's wish it set when a window gets the focus, whatever the machine
/// it runs on asks for.
#[gpui::test]
fn a_test_keeps_the_os_wish_it_set(cx: &mut TestAppContext) {
    for reduced in [false, true] {
        cx.update(|cx| {
            motion::set(cx, with(Mode::System, Speed::Normal));
            motion::set_os_reduced(cx, reduced);
            motion::refresh_os(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(motion::moving(cx), !reduced, "the machine's wish came in"));
    }
}

#[gpui::test]
fn every_duration_follows_the_speed(cx: &mut TestAppContext) {
    cx.update(|cx| {
        motion::set_os_reduced(cx, false);
        for (speed, want) in [(Speed::Slow, 225), (Speed::Normal, 150), (Speed::Fast, 90)] {
            motion::set(cx, with(Mode::On, speed));
            assert_eq!(motion::ms(cx, 150), want, "{speed:?}");
            assert_eq!(motion::duration(cx, 150), Duration::from_millis(want));
            assert_eq!(
                motion::animation(cx, 150, motion::Curve::EASE).duration.as_millis(),
                u128::from(want)
            );
        }
        // Never 0 long, even while nothing moves: gpui divides by it.
        motion::set(cx, with(Mode::Off, Speed::Fast));
        assert_eq!(
            motion::animation(cx, 150, motion::Curve::EASE).duration,
            Duration::from_millis(1)
        );
    });
}

#[gpui::test]
fn a_click_during_a_slow_entrance_still_lands(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx, with(Mode::On, Speed::Slow));
    let answer = Rc::new(RefCell::new(Vec::new()));
    // One frame into a 240 ms fade: the backdrop is still nearly clear, and takes the click.
    open_confirm(cx, answer.clone());
    assert_eq!(dialogs(&root, cx), 1);
    cx.simulate_click(BESIDE, Modifiers::none());
    frame(cx);
    assert_eq!(dialogs(&root, cx), 0, "the click during the fade was lost");
    assert_eq!(*answer.borrow(), vec![false]);
}

#[gpui::test]
fn the_card_takes_a_click_on_it_moving_or_with_motion_off(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx, Motion::default());
    let centre = cx.update(|window, _| {
        let size = window.viewport_size();
        point(size.width / 2.0, size.height / 2.0)
    });
    let mut open = 0;
    for m in [with(Mode::On, Speed::Slow), with(Mode::Off, Speed::Normal)] {
        cx.update(|_, cx| motion::set(cx, m));
        open_confirm(cx, Rc::default());
        open += 1;
        // The card, moving or not, is where it ends: a click on its middle is not the backdrop.
        cx.simulate_click(centre, Modifiers::none());
        frame(cx);
        assert_eq!(dialogs(&root, cx), open, "{m:?}: the click went through the card");
    }
}
