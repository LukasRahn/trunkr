//! The two side columns' widths: the sidebar on the left and the right panel (Memory, Files).

/// The stored widths' bounds: what a drag records and what the config carries.
pub const SIDEBAR_MIN_WIDTH: f32 = 200.0;
pub const SIDEBAR_MAX_WIDTH: f32 = 640.0;
/// The sidebar's width until the user drags it, and that in a window narrower than
/// [`SMALL_WINDOW`].
pub const SIDEBAR_WIDTH: f32 = 288.0;
pub const SIDEBAR_WIDTH_SMALL: f32 = 240.0;
pub const SMALL_WINDOW: f32 = 1200.0;
/// What the config holds for a sidebar nobody dragged: the width every sidebar once started with.
pub const SIDEBAR_UNSET: f32 = 220.0;
pub const PANEL_MIN_WIDTH: f32 = 220.0;
pub const PANEL_MAX_WIDTH: f32 = 720.0;
/// The panel's width until the user drags it, by how wide the window is; the first is what the
/// config holds for a panel nobody dragged, as every panel once started with it.
pub const PANEL_WIDTHS: [(f32, f32); 3] = [(0.0, 300.0), (SMALL_WINDOW, 340.0), (1600.0, 400.0)];
pub const PANEL_UNSET: f32 = PANEL_WIDTHS[0].1;
/// What the terminal area keeps before either column may go under its own minimum.
pub const MIN_TERMINAL_WIDTH: f32 = 240.0;
/// What the panel leaves every pane: where one would get less, it lies over them.
pub const MIN_PANE_WIDTH: f32 = 280.0;
/// Less than this of a pane beside a panel that lies over it is only letters cut in half.
const STRIP: f32 = 64.0;

pub fn clamp_sidebar_width(w: f32) -> f32 {
    w.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
}

/// The width the user dragged the sidebar to, of the `stored` one; `None`: it goes by the window.
pub fn chosen_sidebar_width(stored: Option<f64>) -> Option<f32> {
    chosen(stored, SIDEBAR_UNSET).map(clamp_sidebar_width)
}

pub fn stored_sidebar_width(chosen: Option<f32>) -> f64 {
    to_store(chosen, SIDEBAR_UNSET)
}

/// As [`chosen_sidebar_width`], of the panel.
pub fn chosen_panel_width(stored: Option<f64>) -> Option<f32> {
    chosen(stored, PANEL_UNSET).map(clamp_panel_width)
}

pub fn stored_panel_width(chosen: Option<f32>) -> f64 {
    to_store(chosen, PANEL_UNSET)
}

fn chosen(stored: Option<f64>, unset: f32) -> Option<f32> {
    stored.filter(|w| w.is_finite()).map(|w| w as f32).filter(|w| *w != unset)
}

/// What to store for the width `chosen`, in whole pixels. One dragged to just the width that
/// stands for none is a pixel wider.
fn to_store(chosen: Option<f32>, unset: f32) -> f64 {
    match chosen.map(f32::round) {
        None => f64::from(unset),
        Some(width) if width == unset => f64::from(unset + 1.0),
        Some(width) => f64::from(width),
    }
}

/// The sidebar's own width in a window `window` wide.
pub fn sidebar_width_in(window: f32) -> f32 {
    if window < SMALL_WINDOW { SIDEBAR_WIDTH_SMALL } else { SIDEBAR_WIDTH }
}

/// The panel's own width in a window `window` wide.
pub fn panel_width_in(window: f32) -> f32 {
    let fits = PANEL_WIDTHS.into_iter().rev().find(|(from, _)| window >= *from);
    fits.map_or(PANEL_UNSET, |(_, width)| width)
}

pub fn clamp_panel_width(w: f32) -> f32 {
    w.clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH)
}

/// How wide a panel of width `panel` stands beside `across` panes side by side, each of which keeps
/// [`MIN_PANE_WIDTH`]: it gives way down to [`PANEL_UNSET`]. `None`: there is no room for that, so
/// it lies over the panes.
pub fn panel_beside(
    row: f32,
    sidebar: Option<f32>,
    panel: f32,
    divider: f32,
    across: usize,
) -> Option<f32> {
    let panes = across.max(1) as f32 * (MIN_PANE_WIDTH + divider) - divider;
    let room = row - sidebar.map_or(0.0, |width| width + divider) - divider - panes;
    (room >= panel.min(PANEL_UNSET)).then(|| panel.min(room))
}

/// How wide the room of `across` panes side by side is in a row `row` wide: what a sidebar and a panel
/// of these widths (`None`: not shown) leave of it, the panel only where it stands beside the panes.
pub fn room_beside(
    row: f32,
    sidebar: Option<f32>,
    panel: Option<f32>,
    divider: f32,
    across: usize,
) -> f32 {
    let panel = panel.and_then(|width| panel_beside(row, sidebar, width, divider, across));
    let (left, right) = fit_side_columns(row, sidebar, panel, divider);
    let beside = |column: Option<f32>, width: f32| column.map_or(0.0, |_| width + divider);
    row - beside(sidebar, left) - beside(panel, right)
}

/// How wide a panel of width `panel` is while it lies over the panes, whose room is `middle`: as far as
/// the next pane, where only a strip of one would show beside it. `starts`: where the panes begin in
/// that room.
pub fn panel_over(middle: f32, panel: f32, starts: impl IntoIterator<Item = f32>) -> f32 {
    let left = middle - panel;
    // Never all of the room: a press beside the panel takes it away.
    let strip = starts.into_iter().filter(|at| *at > 0.0 && *at < left && *at + STRIP > left);
    (middle - strip.fold(left, f32::min)).min(middle)
}

/// The widths to draw the sidebar and the panel at (`None`: hidden, which takes no room and
/// draws 0), each with a `divider` beside it, in a row `row` wide. The stored widths stay as they
/// are, so a window that is small for a while gets them back when it grows. When the row does not
/// fit, room is taken in this order: the panel down to its minimum, the sidebar down to its
/// minimum, the terminal's minimum down to 0, the panel below its minimum, then the sidebar. The
/// terminal goes before the columns' minimums: below them a column hides the buttons that close it.
pub fn fit_side_columns(
    row: f32,
    sidebar: Option<f32>,
    panel: Option<f32>,
    divider: f32,
) -> (f32, f32) {
    if !row.is_finite() {
        return (0.0, 0.0);
    }
    let stored = |w: Option<f32>| w.filter(|w| w.is_finite()).unwrap_or(0.0).max(0.0);
    let (mut left, mut right) = (stored(sidebar), stored(panel));
    let dividers = (sidebar.is_some() as u8 + panel.is_some() as u8) as f32 * divider;
    let mut over = left + right + dividers + MIN_TERMINAL_WIDTH - row;
    let mut take = |have: f32, floor: f32| {
        let cut = over.min(have - floor).max(0.0);
        over -= cut;
        have - cut
    };
    right = take(right, PANEL_MIN_WIDTH);
    left = take(left, SIDEBAR_MIN_WIDTH);
    take(MIN_TERMINAL_WIDTH, 0.0);
    right = take(right, 0.0);
    left = take(left, 0.0);
    (left, right)
}

/// A drag of the sidebar's divider, beside a panel of stored width `panel` (`None`: hidden). It
/// starts from the width on screen, not from the stored one: a sidebar the window has trimmed moves
/// with the first pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarDrag {
    start_x: f32,
    start_width: f32,
}

impl SidebarDrag {
    /// A press at `x` on the divider of a sidebar stored `width` wide, in a row `row` wide.
    pub fn begin(x: f32, row: f32, width: f32, panel: Option<f32>, divider: f32) -> Self {
        let (start_width, _) = fit_side_columns(row, Some(width), panel, divider);
        SidebarDrag { start_x: x, start_width }
    }

    /// The width to store with the pointer at `x`. What the user sees is what is kept: a window
    /// too narrow for the dragged width stops the sidebar, and the stored width with it.
    pub fn width_at(&self, x: f32, row: f32, panel: Option<f32>, divider: f32) -> f32 {
        let wanted = clamp_sidebar_width(self.start_width + x - self.start_x);
        clamp_sidebar_width(fit_side_columns(row, Some(wanted), panel, divider).0)
    }
}

/// A drag of the right panel's divider, the sidebar's mirror: the panel grows to the left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelDrag {
    start_x: f32,
    start_width: f32,
}

impl PanelDrag {
    pub fn begin(x: f32, row: f32, sidebar: Option<f32>, width: f32, divider: f32) -> Self {
        let (_, start_width) = fit_side_columns(row, sidebar, Some(width), divider);
        PanelDrag { start_x: x, start_width }
    }

    pub fn width_at(&self, x: f32, row: f32, sidebar: Option<f32>, divider: f32) -> f32 {
        let wanted = clamp_panel_width(self.start_width - (x - self.start_x));
        clamp_panel_width(fit_side_columns(row, sidebar, Some(wanted), divider).1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_widths_are_bounded() {
        assert_eq!(clamp_sidebar_width(100.0), 200.0);
        assert_eq!(clamp_sidebar_width(220.0), 220.0);
        assert_eq!(clamp_sidebar_width(900.0), 640.0);
        assert_eq!(clamp_panel_width(100.0), 220.0);
        assert_eq!(clamp_panel_width(300.0), 300.0);
        assert_eq!(clamp_panel_width(900.0), 720.0);
    }

    /// The old default is nobody's choice; any other width is the user's, through a save and a load.
    #[test]
    fn a_sidebar_nobody_dragged_goes_by_the_window() {
        assert_eq!([None, Some(220.0), Some(f64::NAN)].map(chosen_sidebar_width), [None; 3]);
        assert_eq!(chosen_sidebar_width(Some(160.0)), Some(200.0));
        for chosen in [None, Some(200.0), Some(219.0), Some(221.0), Some(288.0), Some(640.0)] {
            assert_eq!(chosen_sidebar_width(Some(stored_sidebar_width(chosen))), chosen);
        }
        assert_eq!(chosen_sidebar_width(Some(stored_sidebar_width(Some(220.2)))), Some(221.0));
        assert_eq!([1920.0, 1200.0].map(sidebar_width_in), [288.0; 2]);
        assert_eq!([1199.0, 760.0].map(sidebar_width_in), [240.0; 2]);
    }

    #[test]
    fn a_panel_nobody_dragged_goes_by_the_window() {
        assert_eq!([None, Some(300.0)].map(chosen_panel_width), [None; 2]);
        for chosen in [None, Some(299.0), Some(301.0), Some(720.0)] {
            assert_eq!(chosen_panel_width(Some(stored_panel_width(chosen))), chosen);
        }
        assert_eq!([800.0, 1280.0, 1920.0].map(panel_width_in), [300.0, 340.0, 400.0]);
    }

    /// The panel never takes a pane under its 280: it gives way first, then lies over them.
    #[test]
    fn the_panel_lies_over_panes_it_would_squeeze() {
        let beside = |row, panel, across| panel_beside(row, Some(240.0), panel, 8.0, across);
        // 240 + 8 + 280 + 8 + 300 = 836.
        assert_eq!(beside(836.0, 300.0, 1), Some(300.0));
        assert_eq!(beside(835.0, 300.0, 1), None);
        assert_eq!(beside(836.0, 300.0, 2), None, "two panes of 164");
        assert_eq!(beside(1124.0, 300.0, 2), Some(300.0));
        // A wider one gives way as far as its usual width, a narrower one as it is.
        assert_eq!(beside(900.0, 500.0, 1), Some(364.0));
        assert_eq!(beside(800.0, 220.0, 1), Some(220.0));
        assert_eq!(panel_beside(588.0, None, 300.0, 8.0, 1), Some(300.0));
    }

    #[test]
    fn a_panel_over_the_panes_leaves_no_strip_of_one() {
        assert_eq!(panel_over(640.0, 300.0, [0.0, 320.0]), 320.0);
        assert_eq!(panel_over(640.0, 300.0, [0.0, 200.0]), 300.0, "enough of it to read");
        assert_eq!(panel_over(640.0, 330.0, [0.0, 320.0]), 330.0, "it begins under the panel");
        assert_eq!(panel_over(340.0, 300.0, [0.0]), 300.0, "nothing to press beside it");
        assert_eq!(panel_over(280.0, 300.0, [0.0]), 280.0);
    }

    #[test]
    fn a_narrow_row_takes_the_sidebar_first_then_the_terminal() {
        let fit = |row, width| fit_side_columns(row, Some(width), None, 8.0).0;
        // Room for all: the stored width.
        assert_eq!(fit(1264.0, 220.0), 220.0);
        // 500 + 8 + 240 = 748 in a 700 row: the sidebar gives 48.
        assert_eq!(fit(700.0, 500.0), 452.0);
        // Down to its minimum, then the terminal's 240 go, then the sidebar again.
        assert_eq!(fit(440.0, 500.0), 200.0);
        assert_eq!(fit(200.0, 500.0), 192.0);
        assert_eq!(fit(100.0, 500.0), 92.0);
        // Never below nothing.
        assert_eq!(fit(0.0, 500.0), 0.0);
    }

    /// The panel gives first, the terminal before either minimum.
    #[test]
    fn with_both_columns_the_panel_gives_first() {
        let fit = |row| fit_side_columns(row, Some(300.0), Some(400.0), 8.0);
        // 300 + 8 + 400 + 8 + 240 = 956.
        assert_eq!(fit(2000.0), (300.0, 400.0));
        assert_eq!(fit(900.0), (300.0, 344.0));
        // Panel at 220, then the sidebar down to 200.
        assert_eq!(fit(700.0), (224.0, 220.0));
        // Both at their minimums, then the terminal's 240.
        assert_eq!(fit(500.0), (200.0, 220.0));
        assert_eq!(fit(436.0), (200.0, 220.0));
        // Then the panel below its minimum, then the sidebar.
        assert_eq!(fit(300.0), (200.0, 84.0));
        assert_eq!(fit(100.0), (84.0, 0.0));
        // A hidden column takes no room and draws nothing.
        assert_eq!(fit_side_columns(900.0, None, Some(400.0), 8.0), (0.0, 400.0));
    }

    #[test]
    fn a_drag_starts_from_the_width_on_screen() {
        // Stored 500, drawn 452 in a 700 row (above): the first 10 px left take it to 442 at once,
        // not only after the 48 px the window had already trimmed.
        let drag = SidebarDrag::begin(300.0, 700.0, 500.0, None, 8.0);
        assert_eq!(drag.width_at(290.0, 700.0, None, 8.0), 442.0);
        assert_eq!(drag.width_at(300.0, 700.0, None, 8.0), 452.0);
        // Wider than the row allows stops at what fits; the bounds still hold.
        assert_eq!(drag.width_at(400.0, 700.0, None, 8.0), 452.0);
        assert_eq!(drag.width_at(0.0, 700.0, None, 8.0), 200.0);
        // Room for all: the stored width is the one on screen.
        let wide = SidebarDrag::begin(220.0, 1264.0, 220.0, None, 8.0);
        assert_eq!(wide.width_at(250.0, 1264.0, None, 8.0), 250.0);
        // The panel grows to the left, and a sidebar drag leaves room for it.
        let panel = PanelDrag::begin(1000.0, 1264.0, Some(220.0), 300.0, 8.0);
        assert_eq!(panel.width_at(950.0, 1264.0, Some(220.0), 8.0), 350.0);
        assert_eq!(panel.width_at(1100.0, 1264.0, Some(220.0), 8.0), 220.0);
        let beside = SidebarDrag::begin(220.0, 1000.0, 220.0, Some(300.0), 8.0);
        // 600 wanted: the panel gives 80 (down to its 220) before the sidebar stops at 524.
        assert_eq!(beside.width_at(600.0, 1000.0, Some(300.0), 8.0), 524.0);
    }
}
