//! Draws a row of the history's lanes ([`trunkr_git::graph`]): straight lines and quarter bends, and
//! the commit's dot over them.

use gpui::{
    BorderStyle, Bounds, ContentMask, Hsla, PathBuilder, Pixels, Window, fill, point, px, quad,
    size,
};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::syntax::Kind;
use trunkr_core::theme_file::Palette;
use trunkr_git::graph::{COLOURS, COLUMNS, Edge, Part, Row};
use trunkr_ui::hsla;

/// From one column to the next, and from the left edge to the first one and the last one to the
/// text.
const LANE: f32 = 12.0;
const EDGE: f32 = 10.0;

/// How wide a line is, before it is rounded to whole pixels of the screen.
const LINE: f32 = 1.5;

/// The dots. The one checked out has a ring around it.
const COMMIT: f32 = 8.0;
const MERGE: f32 = 6.0;
const RING: f32 = 13.0;
/// One whose column is not shown, and how far it stands from the text.
const BEYOND: f32 = 4.0;
const BESIDE: f32 = 8.0;

/// The kinds of code whose colours the lines take, the best to tell apart first. Not a number's: in
/// some themes that is the colour of a state.
const KINDS: [Kind; 10] = [
    Kind::Function,
    Kind::Variable,
    Kind::String,
    Kind::Literal,
    Kind::Attr,
    Kind::Keyword,
    Kind::Meta,
    Kind::Heading,
    Kind::Tag,
    Kind::Comment,
];

/// Two colours closer than this, over all three parts, look the same on a line this thin.
const APART: i32 = 45;

/// What the lines are drawn in.
#[derive(Clone, Copy)]
pub(super) struct Look {
    lanes: [Hsla; COLOURS as usize],
    text: Hsla,
    dim: Hsla,
    /// How many columns are shown.
    columns: u16,
    /// The room these take, with the edges.
    width: f32,
}

/// What a row's dot stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dot {
    Commit,
    /// The one checked out.
    Head,
    /// What is not committed yet.
    Changes,
}

impl Look {
    /// For a history of `widest` columns in a list `room` wide.
    pub(super) fn new(palette: &Palette, t: &ChromeTheme, widest: u16, room: f32) -> Look {
        let lanes = lanes(palette, t).map(hsla);
        let columns = columns(widest, room);
        let beside = if widest > columns { BEYOND } else { 0.0 };
        let width = EDGE * 2.0 + LANE * f32::from(columns - 1) + beside;
        Look { lanes, text: hsla(t.text), dim: hsla(t.text_faint), columns, width }
    }

    pub(super) fn width(&self) -> f32 {
        self.width
    }

    pub(super) fn colour(&self, lane: u8) -> Hsla {
        self.lanes[usize::from(lane % COLOURS)]
    }
}

/// The colour of each line. The current branch's is the text's own: the plain line at the left, in
/// every theme. The others are the code's, those first that differ from each other.
fn lanes(palette: &Palette, t: &ChromeTheme) -> [Rgba; COLOURS as usize] {
    let mut found = vec![t.text_dim];
    let mut rest = Vec::new();
    for colour in KINDS.map(|kind| palette.syntax_colour(kind)) {
        let close = |other: &Rgba| {
            let parts = [(colour.r, other.r), (colour.g, other.g), (colour.b, other.b)];
            parts.iter().map(|&(a, b)| (i32::from(a) - i32::from(b)).abs()).sum::<i32>() < APART
        };
        if found.iter().any(close) { rest.push(colour) } else { found.push(colour) }
    }
    found.extend(rest);
    std::array::from_fn(|at| found[at])
}

/// How many of a history's columns fit beside its texts in a list `width` wide.
fn columns(widest: u16, width: f32) -> u16 {
    let fit = (width * 0.24 - EDGE * 2.0) / LANE + 1.0;
    widest.clamp(1, COLUMNS).min((fit as u16).max(3))
}

/// Draws `row` over `bounds`, which stand on `ground`.
pub(super) fn paint_row(
    row: &Row,
    dot: Dot,
    look: &Look,
    ground: Hsla,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let snap = |at: f32| (at * scale).round() / scale;
    let line = ((LINE * scale).round().max(1.0)) / scale;
    // The middle of a column's line, whose edges lie on whole pixels.
    let x = |column: u16| {
        let left = f32::from(bounds.left()) + EDGE + LANE * f32::from(column) - line / 2.0;
        px(snap(left) + line / 2.0)
    };
    let (top, bottom) = (bounds.top(), bounds.bottom());
    let middle = px(snap(f32::from(top) + f32::from(bounds.size.height) / 2.0));
    // A little longer than the row, so no seam shows between two.
    let over = px(0.5);
    let room = Bounds::from_corners(
        point(bounds.left(), top - over),
        point(bounds.right(), bottom + over),
    );
    window.with_content_mask(Some(ContentMask { bounds: room }), |window| {
        for edge in row.edges.iter().filter(|edge| edge.from.min(edge.to) < look.columns) {
            let colour = look.colour(edge.colour);
            let (from, to) = (x(edge.from), x(edge.to));
            if edge.from == edge.to {
                let (start, end) = match edge.part {
                    Part::Through => (top - over, bottom + over),
                    Part::In => (top - over, middle),
                    Part::Out => (middle, bottom + over),
                };
                let at = point(from - px(line / 2.0), start);
                window.paint_quad(fill(Bounds::new(at, size(px(line), end - start)), colour));
            } else {
                bend(edge, (from, to), (top - over, middle, bottom + over), line, colour, window);
            }
        }
        let is_shown = row.column < look.columns;
        let at = if is_shown { x(row.column) } else { bounds.right() - px(BESIDE) };
        paint_dot(row, dot, look, ground, (at, middle), window);
    });
}

/// A line that changes its column: it leaves upright and arrives level, or the other way round.
fn bend(
    edge: &Edge,
    (from, to): (Pixels, Pixels),
    (top, middle, bottom): (Pixels, Pixels, Pixels),
    line: f32,
    colour: Hsla,
    window: &mut Window,
) {
    let mut path = PathBuilder::stroke(px(line));
    match edge.part {
        Part::Through | Part::In => {
            path.move_to(point(from, top));
            path.curve_to(point(to, middle), point(from, middle));
        }
        Part::Out => {
            path.move_to(point(from, middle));
            path.curve_to(point(to, bottom), point(to, middle));
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, colour);
    }
}

fn paint_dot(
    row: &Row,
    dot: Dot,
    look: &Look,
    ground: Hsla,
    (x, y): (Pixels, Pixels),
    window: &mut Window,
) {
    let mut circle = |across: f32, inside: Hsla, edge: f32, colour: Hsla| {
        let half = px(across / 2.0);
        let bounds = Bounds::new(point(x - half, y - half), size(half * 2.0, half * 2.0));
        window.paint_quad(quad(bounds, half, inside, px(edge), colour, BorderStyle::default()));
    };
    let colour = look.colour(row.colour);
    if row.column >= look.columns {
        return circle(BEYOND, look.dim, 0.0, look.dim);
    }
    match dot {
        Dot::Changes => {
            circle(COMMIT + 3.0, ground, 0.0, ground);
            circle(COMMIT + 1.0, ground, LINE, colour);
        }
        Dot::Head => {
            circle(RING + 2.0, ground, 0.0, ground);
            circle(RING, ground, LINE, look.text);
            circle(MERGE + 1.0, look.text, 0.0, look.text);
        }
        Dot::Commit => {
            let across = if row.merge { MERGE } else { COMMIT };
            circle(across + 3.0, ground, 0.0, ground);
            circle(across, colour, 0.0, colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::palette::ThemeId;

    /// Side by side no two lines look alike as long as the theme has the colours, and the current
    /// branch's is never one of the others.
    #[test]
    fn the_lines_beside_each_other_differ_in_every_theme() {
        for id in ThemeId::ALL {
            let lanes = lanes(&Palette::builtin(id), id.chrome());
            let first: Vec<Rgba> = lanes[..5].to_vec();
            for (at, colour) in first.iter().enumerate() {
                assert!(!first[..at].contains(colour), "{id:?}: {first:?}");
            }
        }
    }

    #[test]
    fn a_narrow_panel_shows_few_columns_and_a_wide_one_ten() {
        assert_eq!([1, 3, 8, 40].map(|widest| columns(widest, 300.0)), [1, 3, 5, 5]);
        assert_eq!([8, 40].map(|widest| columns(widest, 640.0)), [8, 10]);
        assert_eq!(columns(9, 0.0), 3, "not drawn yet");
        assert_eq!(columns(0, 300.0), 1);
    }
}
