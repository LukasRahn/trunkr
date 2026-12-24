//! The scroll area in a real gpui window (gpui's test platform: real layout and hit testing, and,
//! like a real platform, a frame only when something asked for one).

use gpui::{
    Context, Modifiers, MouseButton, ScrollHandle, TestAppContext, VisualTestContext, Window, div,
    point, prelude::*, px,
};
use manifold_ui::ScrollArea;

/// 50 rows of 20 px in a 300 × 200 box: the thumb is 40 px tall at the box's right edge.
struct Root {
    handle: ScrollHandle,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(300.0)).h(px(200.0)).child(
            ScrollArea::new("list", &self.handle)
                .children((0..50).map(|i| div().h(px(20.0)).child(format!("row {i}")))),
        )
    }
}

/// Draws a frame, as the platform does when the window asks for one.
fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn the_thumb_follows_the_pointer_from_the_first_move(cx: &mut TestAppContext) {
    cx.update(manifold_ui::init);
    let handle = ScrollHandle::new();
    let (_, cx) = cx.add_window_view({
        let handle = handle.clone();
        move |_, _| Root { handle }
    });
    // The bar shows from the second frame on: the first has no sizes yet.
    frame(cx);
    frame(cx);
    let on_thumb = point(px(295.0), px(10.0));
    cx.simulate_mouse_move(on_thumb, None, Modifiers::none());
    cx.run_until_parked();

    // No frame by hand from here on: only what the press itself asks for gets drawn.
    cx.simulate_mouse_down(on_thumb, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(px(295.0), px(30.0)), Some(MouseButton::Left), Modifiers::none());
    cx.run_until_parked();
    // 20 px of a 160 px track over 800 px of overflow.
    assert_eq!(handle.offset().y, px(-100.0), "the first move after the press moved nothing");

    cx.simulate_mouse_up(point(px(295.0), px(30.0)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(point(px(295.0), px(60.0)), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(handle.offset().y, px(-100.0), "the drag went on after the release");
}
