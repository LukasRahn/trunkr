//! Where a popup goes: menus, the open select list and tooltips stay inside the window, 8 px from
//! every edge.

/// A box in window pixels: top-left corner and size.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The top-left corner for a `w` x `h` box wanted at (`x`, `y`) in a `vw` x `vh` window, shifted
/// so it keeps `edge` to every window edge. A box larger than the room is pinned to the top and
/// left edge, where its start stays visible.
pub fn clamp_into_viewport(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    vw: f32,
    vh: f32,
    edge: f32,
) -> (f32, f32) {
    let fit = |pos: f32, size: f32, room: f32| pos.min(room - size - edge).max(edge);
    (fit(x, w, vw), fit(y, h, vh))
}

/// A popup next to `anchor` (a select box, an ⓘ): below it if it fits there, else on the side
/// with more room; then clamped into the window like a menu.
pub fn below_or_above(
    anchor: Rect,
    w: f32,
    h: f32,
    vw: f32,
    vh: f32,
    gap: f32,
    edge: f32,
) -> (f32, f32) {
    let below = anchor.y + anchor.h + gap;
    let above = anchor.y - gap - h;
    // Below if it fits; otherwise the roomier side, which is above whenever above fits.
    let fits_below = below + h <= vh - edge;
    let y = if fits_below || vh - edge - below >= anchor.y - gap - edge { below } else { above };
    clamp_into_viewport(anchor.x, y, w, h, vw, vh, edge)
}

/// Which edge of its button a dropdown menu lines up with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    /// For a button at the right end of its card or of the window: the menu grows to the left.
    Right,
}

/// The gap between a button and the menu that hangs off it.
pub const DROPDOWN_GAP: f32 = 4.0;

/// A menu opened by a click on its button (`anchor`, #674) or by a key in its row: below it if it
/// fits there, else above, its left edge on the anchor's, or its right edge on the anchor's right
/// one. With room for it on neither side it stands beside the anchor, level with it, so what it is
/// about stays in view. Then clamped into the window like a menu.
pub fn dropdown(
    anchor: Rect,
    align: Align,
    w: f32,
    h: f32,
    vw: f32,
    vh: f32,
    edge: f32,
) -> (f32, f32) {
    let x = match align {
        Align::Left => anchor.x,
        Align::Right => anchor.x + anchor.w - w,
    };
    let (right, foot) = (anchor.x + anchor.w + DROPDOWN_GAP, anchor.y + anchor.h + DROPDOWN_GAP);
    let fits = foot + h <= vh - edge || anchor.y - DROPDOWN_GAP - h >= edge;
    let mut beside = [right, anchor.x - DROPDOWN_GAP - w].into_iter();
    match beside.find(|&x| !fits && x >= edge && x + w <= vw - edge) {
        Some(x) => clamp_into_viewport(x, anchor.y, w, h, vw, vh, edge),
        None => below_or_above(Rect { x, ..anchor }, w, h, vw, vh, DROPDOWN_GAP, edge),
    }
}

/// A menu whose BOTTOM edge is wanted at (`x`, `y`), clamped like any menu: the one opened off a
/// control at the bottom of the window (the account button), where hanging down would only ever be
/// clamped back up over the control.
pub fn above_point(x: f32, y: f32, w: f32, h: f32, vw: f32, vh: f32, edge: f32) -> (f32, f32) {
    clamp_into_viewport(x, y - h, w, h, vw, vh, edge)
}

/// A submenu next to its `menu`, its first row level with `row`: right of the menu, overlapping
/// it by 2 px so the pointer never crosses a gap; left of it when the right side has no room;
/// then clamped into the window like a menu.
pub fn beside_menu(
    menu: Rect,
    row: Rect,
    w: f32,
    h: f32,
    vw: f32,
    vh: f32,
    edge: f32,
) -> (f32, f32) {
    const OVERLAP: f32 = 2.0;
    let right = menu.x + menu.w - OVERLAP;
    let x = if right + w > vw - edge { menu.x - w + OVERLAP } else { right };
    // Up by the submenu's own padding, so its first row sits where the parent's row is.
    clamp_into_viewport(x, row.y - crate::chrome::tokens::MENU_PAD, w, h, vw, vh, edge)
}

/// The tooltip of something in a `column` (a row of the sidebar): right of the column, or left of
/// it where the right side has no room, so it lies over none of its rows, with its own first line,
/// whose middle is `line` below its top, on `row`'s. Only with no room on either side is it below the
/// row or above it.
#[allow(clippy::too_many_arguments)]
pub fn beside_column(
    row: Rect,
    column: Rect,
    line: f32,
    w: f32,
    h: f32,
    vw: f32,
    vh: f32,
    gap: f32,
    edge: f32,
) -> (f32, f32) {
    let (right, left) = (column.x + column.w + gap, column.x - gap - w);
    let x = match () {
        _ if right + w <= vw - edge => right,
        _ if left >= edge => left,
        _ => return below_or_above(row, w, h, vw, vh, gap, edge),
    };
    clamp_into_viewport(x, row.y + row.h / 2.0 - line, w, h, vw, vh, edge)
}

#[cfg(test)]
mod tests {
    use super::{
        Align, Rect, above_point, below_or_above, beside_column, beside_menu, clamp_into_viewport,
        dropdown,
    };

    #[test]
    fn a_rows_tooltip_stands_beside_its_column_level_with_it() {
        // A row of a column that ends at 296, in an 800 x 600 window.
        let row = Rect { x: 16.0, y: 100.0, w: 272.0, h: 32.0 };
        let column = Rect { x: 8.0, y: 40.0, w: 288.0, h: 552.0 };
        let at = |row, w, h| beside_column(row, column, 15.0, w, h, 800.0, 600.0, 6.0, 8.0);
        assert_eq!(at(row, 200.0, 30.0), (302.0, 101.0));
        // More lines grow downwards: the first stays on the row.
        assert_eq!(at(row, 200.0, 62.0), (302.0, 101.0));
        // A button inside the row is as good an anchor as the row.
        assert_eq!(at(Rect { x: 240.0, y: 104.0, w: 24.0, h: 24.0 }, 60.0, 30.0), (302.0, 101.0));
        // At the window's foot it stays inside; with no room beside the column it goes below.
        assert_eq!(at(Rect { y: 560.0, ..row }, 200.0, 62.0), (302.0, 530.0));
        assert_eq!(at(row, 500.0, 30.0), (16.0, 138.0));
        // The column at the window's right edge: left of it.
        let (row, column) = (Rect { x: 512.0, ..row }, Rect { x: 504.0, ..column });
        let (x, y) = beside_column(row, column, 15.0, 200.0, 30.0, 800.0, 600.0, 6.0, 8.0);
        assert_eq!((x, y), (298.0, 101.0));
    }

    /// #674: a menu hangs off its button, not off the click inside it.
    #[test]
    fn a_dropdown_hangs_below_its_button_on_the_edge_asked_for() {
        // A 22 px "⋯" at the right end of a card, a 150 x 100 menu, an 800 x 600 window.
        let more = Rect { x: 600.0, y: 100.0, w: 22.0, h: 22.0 };
        assert_eq!(dropdown(more, Align::Left, 150.0, 100.0, 800.0, 600.0, 8.0), (600.0, 126.0));
        // Right: the menu's right edge (472 + 150) is the button's (600 + 22).
        assert_eq!(dropdown(more, Align::Right, 150.0, 100.0, 800.0, 600.0, 8.0), (472.0, 126.0));
        // No room below: above the button, the same edge.
        let low = Rect { y: 540.0, ..more };
        assert_eq!(dropdown(low, Align::Right, 150.0, 100.0, 800.0, 600.0, 8.0), (472.0, 436.0));
        // A menu wider than the room left of the button stays inside the window.
        let left = Rect { x: 20.0, ..more };
        assert_eq!(dropdown(left, Align::Right, 150.0, 100.0, 800.0, 600.0, 8.0), (8.0, 126.0));
    }

    /// A tall menu of a row in the middle of a low window covers none of the row.
    #[test]
    fn a_dropdown_with_no_room_below_or_above_stands_beside() {
        // A row of a sidebar 240 wide, a 180 x 360 menu, a 900 x 640 window.
        let row = Rect { x: 8.0, y: 340.0, w: 224.0, h: 32.0 };
        let at = |row, w| dropdown(row, Align::Left, w, 360.0, 900.0, 640.0, 8.0);
        assert_eq!(at(row, 180.0), (236.0, 272.0));
        // At the right edge of the window: left of the row.
        assert_eq!(at(Rect { x: 660.0, ..row }, 180.0), (476.0, 272.0));
        // As wide as the window it has no side: over the row, but whole.
        assert_eq!(at(Rect { w: 880.0, ..row }, 180.0), (8.0, 8.0));
    }

    /// An 80 px menu in 700 x 500.
    #[test]
    fn above_puts_the_bottom_edge_at_the_point() {
        assert_eq!(above_point(20.0, 400.0, 160.0, 80.0, 700.0, 500.0, 8.0), (20.0, 320.0));
        // Too close to the top: still inside the window, not above it.
        assert_eq!(above_point(20.0, 30.0, 160.0, 80.0, 700.0, 500.0, 8.0), (20.0, 8.0));
        // Negative control: the plain menu hangs DOWN from the point.
        assert_eq!(clamp_into_viewport(20.0, 400.0, 160.0, 80.0, 700.0, 500.0, 8.0), (20.0, 400.0));
    }

    #[test]
    fn clamp_keeps_eight_px_to_every_edge() {
        assert_eq!(
            clamp_into_viewport(750.0, 560.0, 160.0, 100.0, 800.0, 600.0, 8.0),
            (632.0, 492.0)
        );
        assert_eq!(clamp_into_viewport(-20.0, -5.0, 160.0, 100.0, 800.0, 600.0, 8.0), (8.0, 8.0));
        // Larger than the room: pinned to the top-left edge.
        assert_eq!(clamp_into_viewport(10.0, 10.0, 900.0, 700.0, 800.0, 600.0, 8.0), (8.0, 8.0));
    }

    #[test]
    fn below_when_it_fits_else_above() {
        let at = |y| Rect { x: 100.0, y, w: 150.0, h: 30.0 };
        assert_eq!(below_or_above(at(100.0), 150.0, 200.0, 800.0, 600.0, 4.0, 8.0), (100.0, 134.0));
        assert_eq!(below_or_above(at(450.0), 150.0, 200.0, 800.0, 600.0, 4.0, 8.0), (100.0, 246.0));
        // Below wins whenever it fits, even with more room above.
        assert_eq!(below_or_above(at(500.0), 150.0, 50.0, 800.0, 600.0, 4.0, 8.0), (100.0, 534.0));
        // Fits neither side: the side with more room (above), then clamped into the window.
        assert_eq!(below_or_above(at(300.0), 150.0, 400.0, 800.0, 600.0, 4.0, 8.0), (100.0, 8.0));
        // Near the right edge it moves left like a menu does.
        let right = Rect { x: 700.0, y: 100.0, w: 90.0, h: 30.0 };
        assert_eq!(below_or_above(right, 150.0, 200.0, 800.0, 600.0, 4.0, 8.0), (642.0, 134.0));
    }

    #[test]
    fn a_submenu_opens_right_of_its_menu_level_with_its_row() {
        let menu = Rect { x: 100.0, y: 50.0, w: 200.0, h: 300.0 };
        let row = Rect { x: 104.0, y: 120.0, w: 192.0, h: 29.0 };
        assert_eq!(beside_menu(menu, row, 180.0, 120.0, 800.0, 600.0, 8.0), (298.0, 114.0));
    }

    #[test]
    fn a_submenu_at_the_right_edge_opens_to_the_left() {
        let menu = Rect { x: 500.0, y: 50.0, w: 200.0, h: 300.0 };
        let row = Rect { x: 504.0, y: 120.0, w: 192.0, h: 29.0 };
        assert_eq!(beside_menu(menu, row, 180.0, 120.0, 800.0, 600.0, 8.0), (322.0, 114.0));
        // Negative control: with room on the right it stays there.
        assert_eq!(beside_menu(menu, row, 90.0, 120.0, 800.0, 600.0, 8.0), (698.0, 114.0));
    }

    #[test]
    fn a_tall_submenu_low_in_the_window_is_pushed_up() {
        let menu = Rect { x: 100.0, y: 300.0, w: 200.0, h: 280.0 };
        let row = Rect { x: 104.0, y: 540.0, w: 192.0, h: 29.0 };
        assert_eq!(beside_menu(menu, row, 180.0, 200.0, 800.0, 600.0, 8.0), (298.0, 392.0));
    }
}
