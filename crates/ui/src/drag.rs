//! A drag's chip under the pointer (#475).

use gpui::{AnyView, App, Entity, Pixels, Point, Window, div, prelude::*, px};

/// gpui draws a drag view at the pointer minus the point where its source was grabbed, so a chip
/// smaller than its source (a pane header, a row) trails off to the left by that much. This pads
/// it back under the pointer.
pub struct AtPointer {
    grab: Point<Pixels>,
    chip: AnyView,
}

impl Render for AtPointer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The pointer holds the chip 12 px in from its left end, at the middle of its ~26 px.
        div()
            .pl((self.grab.x - px(12.0)).max(px(0.0)))
            .pt((self.grab.y - px(13.0)).max(px(0.0)))
            .child(self.chip.clone())
    }
}

/// The view for `on_drag`: `.on_drag(value, |v, grab, _, cx| drag_chip(v.clone(), grab, cx))`.
pub fn drag_chip<V: Render>(chip: V, grab: Point<Pixels>, cx: &mut App) -> Entity<AtPointer> {
    let chip = cx.new(|_| chip).into();
    cx.new(|_| AtPointer { grab, chip })
}
