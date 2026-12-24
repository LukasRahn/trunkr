//! Floating blocks (#1023): a block a layout node holds over itself, at one of its edges and a
//! third of that edge. UI-free: where a float sits in its node's area ([`spot`]), where a drag
//! lets it go ([`snap`]), and how a `peek` drawer slides ([`Peek`]). The app draws them
//! (`workspace/floats.rs`); the file keeps them in a node's `float` list
//! (`crate::window_layout`).

/// The edge of its node's area a float sits at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// Which third of its edge a float sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Third {
    Start,
    Center,
    End,
}

/// A float's width and height when the file sets none, in pixels.
pub const WIDTH: f32 = 280.0;
pub const HEIGHT: f32 = 160.0;
/// The smallest and the largest width or height a float takes.
pub const MIN_SIZE: f32 = 24.0;
pub const MAX_SIZE: f32 = 2000.0;
/// The most a `peek` shows, in pixels.
pub const MAX_PEEK: f32 = 64.0;
/// The room between a float and its node's edges.
pub const MARGIN: f32 = 8.0;
/// How long a drawer stays out after the pointer left it, in milliseconds.
pub const LINGER_MS: u64 = 600;
/// How far the pointer moves on a float before a press is a drag, in pixels.
pub const DRAG_START: f32 = 4.0;

impl Side {
    pub fn word(self) -> &'static str {
        match self {
            Side::Top => "top",
            Side::Bottom => "bottom",
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    pub fn from_word(word: &str) -> Option<Side> {
        [Side::Top, Side::Bottom, Side::Left, Side::Right].into_iter().find(|s| s.word() == word)
    }

    /// Whether it runs along the width: the top and the bottom.
    fn across(self) -> bool {
        matches!(self, Side::Top | Side::Bottom)
    }
}

impl Third {
    pub fn word(self) -> &'static str {
        match self {
            Third::Start => "start",
            Third::Center => "center",
            Third::End => "end",
        }
    }

    pub fn from_word(word: &str) -> Option<Third> {
        [Third::Start, Third::Center, Third::End].into_iter().find(|t| t.word() == word)
    }

    /// The third of a length that `at` (0 to 1 along it) falls in.
    fn of(at: f32) -> Third {
        if at < 1.0 / 3.0 {
            Third::Start
        } else if at < 2.0 / 3.0 {
            Third::Center
        } else {
            Third::End
        }
    }
}

/// Where a float of `size` (width, height) at `side` and `third` sits in an area of `area`
/// (width, height): its top-left corner from the area's. `peeked`: a drawer that is in, of which
/// only `peek` pixels show at its edge.
pub fn spot(
    side: Side,
    third: Third,
    size: (f32, f32),
    area: (f32, f32),
    peek: Option<f32>,
    peeked: bool,
) -> (f32, f32) {
    let (w, h) = (size.0.min(area.0), size.1.min(area.1));
    let along = |length: f32, mine: f32| match third {
        Third::Start => MARGIN.min((length - mine).max(0.0)),
        Third::Center => ((length - mine) / 2.0).max(0.0),
        Third::End => (length - mine - MARGIN).max(0.0),
    };
    // A drawer lies against its edge, in or out; the others keep the margin from it.
    let gap = if peek.is_some() { 0.0 } else { MARGIN };
    let shows = peek.filter(|_| peeked).map(|p| p.clamp(0.0, MAX_PEEK));
    let near = |mine: f32| shows.map_or(gap, |p| p - mine);
    let far = |length: f32, mine: f32| shows.map_or(length - mine - gap, |p| length - p);
    let (x, y) = match side {
        Side::Top => (along(area.0, w), near(h)),
        Side::Bottom => (along(area.0, w), far(area.1, h)),
        Side::Left => (near(w), along(area.1, h)),
        Side::Right => (far(area.0, w), along(area.1, h)),
    };
    // Out, it is inside the area whole; in, a drawer lies past its edge on purpose.
    if shows.is_some() {
        return (x, y);
    }
    (x.clamp(0.0, (area.0 - w).max(0.0)), y.clamp(0.0, (area.1 - h).max(0.0)))
}

/// Where a float let go with its centre at `at` (from the area's top-left) in an area of `area`
/// springs to: the nearest edge, and the third of that edge the centre is in.
pub fn snap(at: (f32, f32), area: (f32, f32)) -> (Side, Third) {
    let (w, h) = (area.0.max(1.0), area.1.max(1.0));
    let (x, y) = (at.0.clamp(0.0, w), at.1.clamp(0.0, h));
    let sides = [(Side::Left, x), (Side::Right, w - x), (Side::Top, y), (Side::Bottom, h - y)];
    let side = sides.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).map_or(Side::Bottom, |s| s.0);
    let third = if side.across() { Third::of(x / w) } else { Third::of(y / h) };
    (side, third)
}

/// A drawer's state (`peek`): out while the pointer is on it and [`LINGER_MS`] after it left, or
/// once it was slid out ([`Peek::slide`]), else in. Times are the app's monotonic milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Peek {
    on: bool,
    left_at: Option<u64>,
}

impl Peek {
    /// The pointer came onto the drawer (`true`) or left it, at `now`.
    pub fn hover(&mut self, on: bool, now: u64) {
        if on {
            (self.on, self.left_at) = (true, None);
        } else if self.on {
            (self.on, self.left_at) = (false, Some(now));
        }
    }

    /// Out without the pointer (its block's button, Ctrl+K), until the pointer came onto it and
    /// left; or in at once.
    pub fn slide(&mut self, out: bool) {
        (self.on, self.left_at) = (out, None);
    }

    /// Whether it is out at `now`.
    pub fn out(&self, now: u64) -> bool {
        self.on || self.left_at.is_some_and(|at| now < at + LINGER_MS)
    }

    /// When it goes back in, while it lingers out: the time to draw again.
    pub fn back_at(&self) -> Option<u64> {
        self.left_at.filter(|_| !self.on).map(|at| at + LINGER_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: (f32, f32) = (900.0, 600.0);
    const SIZE: (f32, f32) = (200.0, 100.0);

    #[test]
    fn each_edge_and_third_has_its_spot() {
        let at = |side, third| spot(side, third, SIZE, AREA, None, false);
        assert_eq!(at(Side::Bottom, Third::End), (900.0 - 200.0 - MARGIN, 600.0 - 100.0 - MARGIN));
        assert_eq!(at(Side::Bottom, Third::Start), (MARGIN, 600.0 - 100.0 - MARGIN));
        assert_eq!(at(Side::Top, Third::Center), (350.0, MARGIN));
        assert_eq!(at(Side::Left, Third::Center), (MARGIN, 250.0));
        assert_eq!(at(Side::Right, Third::Start), (900.0 - 200.0 - MARGIN, MARGIN));
    }

    #[test]
    fn a_float_larger_than_its_area_stays_inside() {
        let (x, y) = spot(Side::Right, Third::End, (2000.0, 50.0), AREA, None, false);
        assert!(x >= 0.0 && y >= 0.0);
    }

    /// WHEN the user drags a floating block and lets go THEN it springs to the nearest edge and
    /// third.
    #[test]
    fn a_drop_springs_to_the_nearest_edge_and_third() {
        assert_eq!(snap((850.0, 560.0), AREA), (Side::Bottom, Third::End));
        assert_eq!(snap((450.0, 20.0), AREA), (Side::Top, Third::Center));
        assert_eq!(snap((10.0, 100.0), AREA), (Side::Left, Third::Start));
        assert_eq!(snap((880.0, 300.0), AREA), (Side::Right, Third::Center));
        assert_eq!(snap((100.0, 590.0), AREA), (Side::Bottom, Third::Start));
        // Let go outside the area: its nearest edge still.
        assert_eq!(snap((100.0, 700.0), AREA), (Side::Bottom, Third::Start));
    }

    /// WHEN a floating block has `peek` THEN only that many pixels show until the pointer is on
    /// it.
    #[test]
    fn a_drawer_in_shows_only_its_peek() {
        let peek = Some(6.0);
        let (x, _) = spot(Side::Left, Third::Center, SIZE, AREA, peek, true);
        assert_eq!(x + SIZE.0, 6.0);
        let (x, _) = spot(Side::Right, Third::Center, SIZE, AREA, peek, true);
        assert_eq!(x, AREA.0 - 6.0);
        let (_, y) = spot(Side::Top, Third::Start, SIZE, AREA, peek, true);
        assert_eq!(y + SIZE.1, 6.0);
        let (_, y) = spot(Side::Bottom, Third::Start, SIZE, AREA, peek, true);
        assert_eq!(y, AREA.1 - 6.0);
        // Out: whole, against its edge.
        assert_eq!(spot(Side::Left, Third::Start, SIZE, AREA, peek, false).0, 0.0);
        assert_eq!(spot(Side::Bottom, Third::Start, SIZE, AREA, peek, false).1, 500.0);
    }

    /// WHEN the pointer is on a drawer THEN it slides out, and back a moment after it leaves.
    #[test]
    fn a_drawer_goes_back_a_moment_after_the_pointer_leaves() {
        let mut peek = Peek::default();
        assert!(!peek.out(0));
        peek.hover(true, 100);
        assert!(peek.out(100) && peek.out(10_000));
        assert_eq!(peek.back_at(), None);
        peek.hover(false, 1000);
        assert!(peek.out(1000 + LINGER_MS - 1));
        assert!(!peek.out(1000 + LINGER_MS));
        assert_eq!(peek.back_at(), Some(1000 + LINGER_MS));
        // Back on it before then: out, and stays.
        peek.hover(true, 1200);
        assert!(peek.out(5000));
        // A leave without an enter changes nothing.
        let mut idle = Peek::default();
        idle.hover(false, 10);
        assert!(!idle.out(10));
    }

    #[test]
    fn words_read_back() {
        for side in [Side::Top, Side::Bottom, Side::Left, Side::Right] {
            assert_eq!(Side::from_word(side.word()), Some(side));
        }
        for third in [Third::Start, Third::Center, Third::End] {
            assert_eq!(Third::from_word(third.word()), Some(third));
        }
        assert_eq!(Side::from_word("middle"), None);
    }
}
