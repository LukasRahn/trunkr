//! What a pane draws, read out of alacritty's grid: per row, the background spans and the text
//! segments with their styled runs. Built once per frame under the terminal's lock, then painted
//! without it.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Term, point_to_viewport};
use alacritty_terminal::vte::ansi::{self, Color, NamedColor};
use trunkr_core::contrast::{
    MINIMUM_CONTRAST_RATIO, ensure_contrast_ratio, treat_glyph_as_background_color,
};
use trunkr_core::palette::{Rgb, Theme};

use crate::search::Match;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// A stretch of a segment's text in one style; `len` counts bytes.
#[derive(Clone, PartialEq, Debug)]
pub struct Run {
    pub len: usize,
    pub style: Style,
}

/// Text drawn from cell `col` on, one glyph per cell — or one glyph over two cells when `wide`.
#[derive(Clone, PartialEq, Debug)]
pub struct Segment {
    pub col: usize,
    pub wide: bool,
    /// One [`is_text_sign`]: drawn as text and inside its cell, whichever font has it.
    pub sign: bool,
    pub text: String,
    pub runs: Vec<Run>,
}

/// Cells whose background is not the terminal's own.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Span {
    pub col: usize,
    pub cells: usize,
    pub color: Rgb,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Row {
    pub backgrounds: Vec<Span>,
    pub segments: Vec<Segment>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorShape {
    Block,
    Beam,
    Underline,
    HollowBlock,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cursor {
    pub col: usize,
    pub row: usize,
    pub shape: CursorShape,
    /// It sits on a wide character, so it covers two cells.
    pub wide: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Frame {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    /// The cursor's cell (column, row), also while a program hides the cursor: where an IME
    /// composes. `None` when it is scrolled out of view.
    pub caret: Option<(usize, usize)>,
    /// The terminal's background: the theme's, unless a program changed it (OSC 11).
    pub background: Rgb,
}

/// The visible part of `term` as rows of spans and segments, coloured by `theme`.
pub fn frame<T: EventListener>(term: &Term<T>, theme: &Theme) -> Frame {
    frame_with(term, theme, &[])
}

/// [`frame`], with the cells of `marks` (search matches, in reading order as
/// [`crate::search::visible`] gives them) on the theme's match colour, and the one that is selected,
/// where the search stands, on its strongest.
pub fn frame_with<T: EventListener>(term: &Term<T>, theme: &Theme, marks: &[Match]) -> Frame {
    // The last cell's look: neighbours mostly share theirs, and the contrast is costly.
    let mut last: Option<(Look, (Style, Option<Rgb>))> = None;
    let content = term.renderable_content();
    let offset = content.display_offset;
    let colors = content.colors;
    let mut rows: Vec<RowBuilder> =
        (0..term.screen_lines()).map(|_| RowBuilder::default()).collect();
    let stands = |m: &Match| {
        content.selection.is_some_and(|s| !s.is_block && (s.start, s.end) == (m.start, m.end))
    };
    let on_match = marks.iter().any(stands);
    let mut marks = marks.iter().peekable();

    for indexed in content.display_iter {
        // The cells come in reading order too: a match that ends before this cell is done, and
        // the next one (the earliest end, the earliest start) covers it or none does.
        while marks.next_if(|m| m.end < indexed.point).is_some() {}
        let Some(at) = point_to_viewport(offset, indexed.point) else {
            continue;
        };
        let Some(row) = rows.get_mut(at.line) else {
            continue;
        };
        let cell = indexed.cell;
        // A wide character's second cell is drawn by the character itself. (The cell a wide
        // character left empty at the end of a line, wrapping, still shows its background.)
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let selected = content.selection.is_some_and(|s| s.contains(indexed.point));
        let marked = marks.peek().is_some_and(|m| m.start <= indexed.point);
        let (selected, mark) = match selected && on_match {
            true => (false, Some(theme.search.active_match)),
            false => (selected, marked.then_some(theme.search.matched)),
        };
        let glyph_is_background = treat_glyph_as_background_color(u32::from(cell.c));
        let look = (cell.fg, cell.bg, cell.flags, glyph_is_background, selected, mark);
        let (style, background) = match last {
            Some((seen, resolved)) if seen == look => resolved,
            _ => {
                let resolved = resolve(cell, colors, theme, selected, mark);
                last = Some((look, resolved));
                resolved
            }
        };
        row.push(at.column.0, cell, style, background);
    }

    let at = point_to_viewport(offset, content.cursor.point).filter(|at| at.line < rows.len());
    let caret = at.map(|at| (at.column.0, at.line));
    let shown = at.filter(|_| content.cursor.shape != ansi::CursorShape::Hidden);
    let cursor = shown.map(|at| Cursor {
        col: at.column.0,
        row: at.line,
        shape: match content.cursor.shape {
            ansi::CursorShape::Beam => CursorShape::Beam,
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::HollowBlock => CursorShape::HollowBlock,
            _ => CursorShape::Block,
        },
        wide: term.grid()[content.cursor.point].flags.contains(Flags::WIDE_CHAR),
    });

    Frame {
        rows: rows.into_iter().map(RowBuilder::finish).collect(),
        cursor,
        caret,
        background: lookup(NamedColor::Background as usize, colors, theme),
    }
}

/// All that [`resolve`] reads of a cell and its state: two cells with the same look the same.
type Look = (Color, Color, Flags, bool, bool, Option<Rgb>);

/// How much of the selection colour covers a cell with a background of its own: xterm's `0x80`.
const SELECTION_ALPHA: f64 = 128.0 / 255.0;
/// Dim text is drawn at half opacity (xterm's `DIM_OPACITY`).
const DIM_ALPHA: f64 = 0.5;

/// A cell's text style and its background (`None` = the terminal's own), as xterm's WebGL
/// renderer resolves them (`CellColorResolver`, `TextureAtlas` of @xterm/addon-webgl 0.19):
/// bold brightens the first eight palette colours, inverse swaps, the selection colours the
/// background (blended into a background of the cell's own) and takes dim away, and the text
/// keeps the minimum contrast to the background it ends up on — half of it for dim text, which
/// is then drawn opaque; box drawing and Powerline glyphs keep their colour.
fn resolve(
    cell: &Cell,
    colors: &Colors,
    theme: &Theme,
    selected: bool,
    mark: Option<Rgb>,
) -> (Style, Option<Rgb>) {
    let flags = cell.flags;
    let bold = flags.contains(Flags::BOLD);
    let terminal_bg = lookup(NamedColor::Background as usize, colors, theme);
    let mut fg = match cell.fg {
        Color::Spec(c) => Rgb { r: c.r, g: c.g, b: c.b },
        // Bold draws the first eight in their bright variant, palette index or SGR 30–37 alike
        // (xterm's `drawBoldTextInBrightColors`).
        Color::Indexed(i) if bold && i < 8 => lookup(usize::from(i) + 8, colors, theme),
        Color::Indexed(i) => lookup(usize::from(i), colors, theme),
        Color::Named(n) if bold => lookup(n.to_bright() as usize, colors, theme),
        Color::Named(n) => lookup(n as usize, colors, theme),
    };
    let own_bg = !matches!(cell.bg, Color::Named(NamedColor::Background));
    let mut bg = match cell.bg {
        Color::Named(NamedColor::Background) => None,
        Color::Spec(c) => Some(Rgb { r: c.r, g: c.g, b: c.b }),
        Color::Indexed(i) => Some(lookup(usize::from(i), colors, theme)),
        Color::Named(n) => Some(lookup(n as usize, colors, theme)),
    };
    let inverse = flags.contains(Flags::INVERSE);
    if inverse {
        let behind = bg.unwrap_or(terminal_bg);
        bg = Some(fg);
        fg = behind;
    }
    let mut dim = flags.contains(Flags::DIM);
    let glyph_is_background = treat_glyph_as_background_color(u32::from(cell.c));
    // A search match is a decoration under the selection, which covers it, as in xterm's
    // `CellColorResolver`.
    if !selected && let Some(mark) = mark {
        bg = Some(mark);
    }
    if selected {
        bg = Some(match bg {
            Some(below) => blend(below, theme.selection, SELECTION_ALPHA),
            None => theme.selection,
        });
        dim = false;
        if glyph_is_background {
            // A Powerline arrow is part of the background: it takes the selection too.
            fg = if inverse && !own_bg {
                theme.selection
            } else {
                blend(fg, theme.selection, SELECTION_ALPHA)
            };
        }
    }
    let on = bg.unwrap_or(terminal_bg);
    if flags.contains(Flags::HIDDEN) {
        fg = on;
    } else {
        let lifted = (!glyph_is_background)
            .then(|| {
                let ratio = MINIMUM_CONTRAST_RATIO / if dim { 2.0 } else { 1.0 };
                ensure_contrast_ratio(on, fg, ratio)
            })
            .flatten();
        match lifted {
            Some(c) => fg = c,
            None if dim => fg = blend(on, fg, DIM_ALPHA),
            None => {}
        }
    }
    let style = Style {
        fg,
        bold,
        italic: flags.contains(Flags::ITALIC),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strike: flags.contains(Flags::STRIKEOUT),
    };
    (style, bg)
}

/// `top` with opacity `alpha` over `below`, rounded per channel as JavaScript's `Math.round`
/// (xterm's `rgba.blend`).
fn blend(below: Rgb, top: Rgb, alpha: f64) -> Rgb {
    let ch = |b: u8, t: u8| {
        let delta = (f64::from(t) - f64::from(b)) * alpha;
        (f64::from(b) + (delta + 0.5).floor()) as u8
    };
    Rgb { r: ch(below.r, top.r), g: ch(below.g, top.g), b: ch(below.b, top.b) }
}

/// Colour slot `index` (alacritty's numbering: 0–255, then foreground, background, cursor, the
/// dim eight, bright and dim foreground): what a program set, else the theme's.
fn lookup(index: usize, colors: &Colors, theme: &Theme) -> Rgb {
    if let Some(c) = colors[index] {
        return Rgb { r: c.r, g: c.g, b: c.b };
    }
    const BACKGROUND: usize = NamedColor::Background as usize;
    const CURSOR: usize = NamedColor::Cursor as usize;
    const DIM_BLACK: usize = NamedColor::DimBlack as usize;
    const DIM_WHITE: usize = NamedColor::DimWhite as usize;
    const DIM_FOREGROUND: usize = NamedColor::DimForeground as usize;
    match index {
        0..=255 => theme.indexed(index as u8),
        BACKGROUND => theme.background,
        CURSOR => theme.cursor,
        DIM_BLACK..=DIM_WHITE => theme.ansi[index - DIM_BLACK].dim(),
        DIM_FOREGROUND => theme.foreground.dim(),
        // The foreground, and the bright foreground: xterm.js has no separate one either.
        _ => theme.foreground,
    }
}

#[derive(Default)]
struct RowBuilder {
    backgrounds: Vec<Span>,
    segments: Vec<Segment>,
    /// The segment being extended: the next cell joins it if it is the very next column.
    open: Option<Open>,
}

struct Open {
    segment: Segment,
    next_col: usize,
    /// Bytes up to the last cell worth drawing; trailing blanks are cut there.
    keep: usize,
}

/// Whether `c` is one of the signs that are text by themselves and an emoji only with U+FE0F after
/// them (Unicode's emoji data: `Emoji` without `Emoji_Presentation`): the system's fonts have a
/// wide colour picture for them too. The four that take two cells are left out.
fn is_text_sign(c: char) -> bool {
    matches!(c,
        '\u{a9}' | '\u{ae}' | '\u{203c}' | '\u{2049}' | '\u{2122}' | '\u{2139}'
        | '\u{2194}'..='\u{2199}' | '\u{21a9}'..='\u{21aa}' | '\u{2328}' | '\u{23cf}'
        | '\u{23ed}'..='\u{23ef}' | '\u{23f1}'..='\u{23f2}' | '\u{23f8}'..='\u{23fa}'
        | '\u{24c2}' | '\u{25aa}'..='\u{25ab}' | '\u{25b6}' | '\u{25c0}'
        | '\u{25fb}'..='\u{25fc}' | '\u{2600}'..='\u{2604}' | '\u{260e}' | '\u{2611}'
        | '\u{2618}' | '\u{261d}' | '\u{2620}' | '\u{2622}'..='\u{2623}' | '\u{2626}'
        | '\u{262a}' | '\u{262e}'..='\u{262f}' | '\u{2638}'..='\u{263a}' | '\u{2640}'
        | '\u{2642}' | '\u{265f}'..='\u{2660}' | '\u{2663}' | '\u{2665}'..='\u{2666}'
        | '\u{2668}' | '\u{267b}' | '\u{267e}' | '\u{2692}' | '\u{2694}'..='\u{2697}'
        | '\u{2699}' | '\u{269b}'..='\u{269c}' | '\u{26a0}' | '\u{26a7}'
        | '\u{26b0}'..='\u{26b1}' | '\u{26c8}' | '\u{26cf}' | '\u{26d1}' | '\u{26d3}'
        | '\u{26e9}' | '\u{26f0}'..='\u{26f1}' | '\u{26f4}' | '\u{26f7}'..='\u{26f9}'
        | '\u{2702}' | '\u{2708}'..='\u{2709}' | '\u{270c}'..='\u{270d}' | '\u{270f}'
        | '\u{2712}' | '\u{2714}' | '\u{2716}' | '\u{271d}' | '\u{2721}'
        | '\u{2733}'..='\u{2734}' | '\u{2744}' | '\u{2747}' | '\u{2763}'..='\u{2764}'
        | '\u{27a1}' | '\u{2934}'..='\u{2935}' | '\u{2b05}'..='\u{2b07}')
}

/// U+FE0F: the sign before it is meant as an emoji.
const AS_EMOJI: char = '\u{fe0f}';

impl RowBuilder {
    fn push(&mut self, col: usize, cell: &Cell, style: Style, background: Option<Rgb>) {
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let cells = if wide { 2 } else { 1 };
        if let Some(color) = background {
            match self.backgrounds.last_mut() {
                Some(span) if span.col + span.cells == col && span.color == color => {
                    span.cells += cells
                }
                _ => self.backgrounds.push(Span { col, cells, color }),
            }
        }

        // alacritty keeps a tab as '\t' in the cell it skipped over; drawn, it is no glyph at all
        // and would shift everything after it.
        let blank = cell.flags.intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER);
        let c = if blank || matches!(cell.c, '\0' | '\t') { ' ' } else { cell.c };
        let worth_drawing = c != ' ' || style.underline || style.strike;
        let sign = !wide && is_text_sign(c) && cell.zerowidth().is_none_or(|z| z != [AS_EMOJI]);
        // A wide glyph gets a segment of its own, sized to two cells, and a sign one of its own;
        // so does the text after them.
        let ends = |o: &Open| o.next_col != col || o.segment.wide || o.segment.sign;
        if wide || sign || self.open.as_ref().is_some_and(ends) {
            self.close();
        }
        if self.open.is_none() {
            if !worth_drawing {
                return; // never start a segment with a blank
            }
            self.open = Some(Open {
                segment: Segment { col, wide, sign, text: String::new(), runs: Vec::new() },
                next_col: col,
                keep: 0,
            });
        }
        let open = self.open.as_mut().expect("opened above");
        open.segment.text.push(c);
        // shortcut: combining marks (`cell.zerowidth()`) are dropped — every glyph is forced to
        // the cell width, which would misplace them; draw them separately if they are ever missed.
        match open.segment.runs.last_mut() {
            Some(run) if run.style == style => run.len += c.len_utf8(),
            _ => open.segment.runs.push(Run { len: c.len_utf8(), style }),
        }
        open.next_col = col + cells;
        if worth_drawing {
            open.keep = open.segment.text.len();
        }
    }

    fn close(&mut self) {
        let Some(Open { mut segment, keep, .. }) = self.open.take() else {
            return;
        };
        segment.text.truncate(keep);
        let mut left = keep;
        segment.runs.retain_mut(|run| {
            let fits = left > 0;
            run.len = run.len.min(left);
            left -= run.len;
            fits
        });
        if !segment.text.is_empty() {
            self.segments.push(segment);
        }
    }

    fn finish(mut self) -> Row {
        self.close();
        Row { backgrounds: self.backgrounds, segments: self.segments }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::{Column, Line, Point, Side};
    use alacritty_terminal::selection::{Selection, SelectionType};
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;
    use trunkr_core::contrast::ensure_contrast_ratio;
    use trunkr_core::palette::{GRAPHITE, Rgb, Theme, ThemeId};

    use super::{CursorShape, Frame, frame};

    fn render(cols: usize, lines: usize, bytes: &[u8]) -> Frame {
        render_in(&GRAPHITE, cols, lines, bytes, None)
    }

    /// `bytes` in `theme`, with the cells `selected` (first and last column of row 0) selected.
    fn render_in(
        theme: &Theme,
        cols: usize,
        lines: usize,
        bytes: &[u8],
        selected: Option<(usize, usize)>,
    ) -> Frame {
        let mut term = Term::new(Config::default(), &TermSize::new(cols, lines), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes);
        if let Some((from, to)) = selected {
            let at = |col| Point::new(Line(0), Column(col));
            let mut selection = Selection::new(SelectionType::Simple, at(from), Side::Left);
            selection.update(at(to), Side::Right);
            term.selection = Some(selection);
        }
        frame(&term, theme)
    }

    fn fg(f: &Frame, row: usize, segment: usize, run: usize) -> Rgb {
        f.rows[row].segments[segment].runs[run].style.fg
    }

    /// The text colour of the ASCII character in column `col` of `row`.
    fn fg_at(f: &Frame, row: usize, col: usize) -> Rgb {
        let segment = f.rows[row]
            .segments
            .iter()
            .find(|s| s.col <= col && col < s.col + s.text.len())
            .expect("a character there");
        let mut at = col - segment.col;
        for run in &segment.runs {
            if at < run.len {
                return run.style.fg;
            }
            at -= run.len;
        }
        panic!("column {col} past the runs");
    }

    /// What the text colour `c` becomes on Graphite's background (minimum contrast 4.5).
    fn on_graphite(c: Rgb) -> Rgb {
        ensure_contrast_ratio(GRAPHITE.background, c, 4.5).unwrap_or(c)
    }

    fn texts(f: &Frame, row: usize) -> Vec<(usize, &str)> {
        f.rows[row].segments.iter().map(|s| (s.col, s.text.as_str())).collect()
    }

    #[test]
    fn plain_text_is_one_segment_per_row_without_trailing_blanks() {
        let f = render(20, 3, b"hello\r\nworld  x");
        assert_eq!(texts(&f, 0), vec![(0, "hello")]);
        assert_eq!(texts(&f, 1), vec![(0, "world  x")]);
        assert!(f.rows[2].segments.is_empty());
        assert_eq!(f.rows[0].segments[0].runs[0].style.fg, GRAPHITE.foreground);
        assert_eq!(f.background, GRAPHITE.background);
    }

    #[test]
    fn leading_blanks_move_the_segment_instead_of_being_drawn() {
        let f = render(20, 1, b"   indented");
        assert_eq!(texts(&f, 0), vec![(3, "indented")]);
    }

    #[test]
    fn sgr_colours_become_runs() {
        // red, then 256-colour 196, then truecolor, then default again.
        let f = render(40, 1, b"\x1b[31mR\x1b[38;5;196mI\x1b[38;2;1;2;3mT\x1b[0mD");
        let runs = &f.rows[0].segments[0].runs;
        let fg: Vec<Rgb> = runs.iter().map(|r| r.style.fg).collect();
        // Each as its colour, then lifted to the minimum contrast as xterm does (truecolor too).
        let want = [GRAPHITE.ansi[1], Rgb::hex(0xff0000), Rgb::hex(0x010203), GRAPHITE.foreground];
        assert_eq!(fg, want.map(on_graphite));
        assert_ne!(fg[2], Rgb::hex(0x010203), "#010203 on Graphite's background is lifted");
        assert!(runs.iter().all(|r| r.len == 1));
    }

    #[test]
    fn bold_brightens_the_first_eight_also_as_palette_indexes() {
        // xterm (`drawBoldTextInBrightColors`): SGR 34 and 38;5;4 alike, as both are palette
        // colours below 8 (`TextureAtlas._getForegroundColor`, CM_P16 and CM_P256).
        let f = render(
            20,
            1,
            b"\x1b[1;34mB\x1b[0;1;38;5;4mI\x1b[0;1;38;5;12mJ\x1b[0;1;38;5;9mK\x1b[0;38;5;4mN",
        );
        assert!(f.rows[0].segments[0].runs[0].style.bold);
        let blue = on_graphite(GRAPHITE.ansi[12]);
        assert_eq!([0, 1, 2].map(|col| fg_at(&f, 0, col)), [blue; 3]);
        assert_eq!(fg_at(&f, 0, 3), on_graphite(GRAPHITE.ansi[9]));
        // Without bold, index 4 stays the normal blue.
        assert_eq!(fg_at(&f, 0, 4), on_graphite(GRAPHITE.ansi[4]));
    }

    #[test]
    fn backgrounds_merge_into_spans_and_inverse_swaps() {
        let f = render(20, 1, b"\x1b[42mab\x1b[0m \x1b[7mc");
        let spans = &f.rows[0].backgrounds;
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].col, spans[0].cells, spans[0].color), (0, 2, GRAPHITE.ansi[2]));
        // Inverse: the background becomes the foreground colour and the text the background.
        assert_eq!((spans[1].col, spans[1].color), (3, GRAPHITE.foreground));
        let c = f.rows[0].segments[0].runs.last().unwrap();
        assert_eq!(c.style.fg, GRAPHITE.background);
    }

    #[test]
    fn a_tab_is_drawn_as_blanks() {
        let f = render(20, 1, b"a\tb");
        assert_eq!(texts(&f, 0), vec![(0, "a       b")]);
    }

    #[test]
    fn the_cell_a_wrapping_wide_character_left_keeps_its_background() {
        // Five columns: "abcd" fills four, the wide character does not fit in the fifth and
        // wraps, leaving that cell empty — but it was written on a red background.
        let f = render(5, 2, "\x1b[41mabcd漢".as_bytes());
        let spans: Vec<(usize, usize)> =
            f.rows[0].backgrounds.iter().map(|s| (s.col, s.cells)).collect();
        assert_eq!(spans, vec![(0, 5)]);
        assert_eq!(texts(&f, 0), vec![(0, "abcd")]);
        assert_eq!(texts(&f, 1), vec![(0, "漢")]);
    }

    #[test]
    fn same_coloured_backgrounds_with_a_gap_stay_two_spans() {
        let f = render(20, 1, b"\x1b[41mx\x1b[0m \x1b[41my");
        let spans: Vec<(usize, usize)> =
            f.rows[0].backgrounds.iter().map(|s| (s.col, s.cells)).collect();
        assert_eq!(spans, vec![(0, 1), (2, 1)]);
    }

    #[test]
    fn a_coloured_blank_keeps_its_background_but_draws_no_text() {
        let f = render(20, 1, b"\x1b[41m   \x1b[0m");
        assert!(f.rows[0].segments.is_empty());
        assert_eq!(f.rows[0].backgrounds[0].cells, 3);
    }

    #[test]
    fn wide_characters_get_their_own_segment() {
        let f = render(20, 1, "a漢b".as_bytes());
        let segs = &f.rows[0].segments;
        assert_eq!(texts(&f, 0), vec![(0, "a"), (1, "漢"), (3, "b")]);
        assert!(segs[1].wide && !segs[0].wide && !segs[2].wide);
    }

    /// Claude Code's pause sign and its star are text: a sign of its own each. The same sign asked
    /// for as an emoji, and what is an emoji by itself, are drawn as they were.
    #[test]
    fn a_text_sign_is_told_apart_from_an_emoji() {
        let f = render(20, 1, "a\u{23f8} \u{2733}b \u{26a0}\u{fe0f} \u{1f600}".as_bytes());
        let segs = &f.rows[0].segments;
        let signs: Vec<_> = segs.iter().filter(|s| s.sign).map(|s| s.text.as_str()).collect();
        assert_eq!(signs, ["\u{23f8}", "\u{2733}"]);
        assert_eq!(
            texts(&f, 0),
            [(0, "a"), (1, "\u{23f8}"), (3, "\u{2733}"), (4, "b \u{26a0}"), (8, "\u{1f600}"),]
        );
        assert!(segs[4].wide);
    }

    #[test]
    fn the_cursor_follows_the_text_and_hides_on_request() {
        let f = render(20, 2, b"ab\r\nc");
        let cursor = f.cursor.expect("visible");
        assert_eq!((cursor.col, cursor.row, cursor.shape), (1, 1, CursorShape::Block));
        let hidden = render(20, 2, b"ab\x1b[?25l");
        assert!(hidden.cursor.is_none());
        assert_eq!(hidden.caret, Some((2, 0)));
        let beam = render(20, 2, b"\x1b[6 q").cursor.unwrap();
        assert_eq!(beam.shape, CursorShape::Beam);
    }

    #[test]
    fn a_program_can_recolour_the_background() {
        let f = render(20, 1, b"\x1b]11;rgb:12/34/56\x07");
        assert_eq!(f.background, Rgb::hex(0x123456));
    }

    #[test]
    fn dim_and_underline_reach_the_style() {
        let f = render(20, 1, b"\x1b[2;4mx");
        let style = f.rows[0].segments[0].runs[0].style;
        // xterm draws dim text at half opacity over its background: #d6d6d6 over Graphite's
        // pane surface, #17191d (#754).
        assert_eq!(style.fg, Rgb::hex(0x77787a));
        assert!(style.underline);
        // An underlined blank is still drawn: its underline shows.
        let f = render(20, 1, b"\x1b[4m  ");
        assert_eq!(texts(&f, 0), vec![(0, "  ")]);
    }
    // Minimum contrast 4.5, as xterm's WebGL renderer applies it: against the background the cell
    // really has, half the ratio for dim text, never for box drawing and Powerline glyphs.

    #[test]
    fn text_too_close_to_its_background_is_lifted() {
        // ANSI black (#2a2a2a) on Graphite's background (#17191d).
        let f = render(20, 1, b"\x1b[30mx");
        let lifted = ensure_contrast_ratio(GRAPHITE.background, GRAPHITE.ansi[0], 4.5).unwrap();
        assert_ne!(lifted, GRAPHITE.ansi[0]);
        assert_eq!(fg(&f, 0, 0, 0), lifted);
        // Light: its yellow on #f4f4f3.
        let light = ThemeId::Light.terminal();
        let f = render_in(light, 20, 1, b"\x1b[33mx", None);
        let lifted = ensure_contrast_ratio(light.background, light.ansi[3], 4.5);
        assert_eq!(Some(fg(&f, 0, 0, 0)), lifted);
        // Enough contrast already: unchanged.
        assert_eq!(fg(&render(20, 1, b"x"), 0, 0, 0), GRAPHITE.foreground);
    }

    #[test]
    fn dim_text_needs_only_half_the_ratio_and_is_then_drawn_opaque() {
        let f = render(20, 1, b"\x1b[2;30mx");
        let lifted = ensure_contrast_ratio(GRAPHITE.background, GRAPHITE.ansi[0], 2.25).unwrap();
        assert_eq!(fg(&f, 0, 0, 0), lifted);
        assert_ne!(
            lifted,
            ensure_contrast_ratio(GRAPHITE.background, GRAPHITE.ansi[0], 4.5).unwrap()
        );
    }

    #[test]
    fn box_drawing_and_powerline_glyphs_keep_their_colour() {
        let f = render(20, 1, "\x1b[30m─\x1b[0m \x1b[30m\u{e0b0}".as_bytes());
        assert_eq!(fg(&f, 0, 0, 0), GRAPHITE.ansi[0]);
        let last = f.rows[0].segments.last().unwrap().runs.last().unwrap();
        assert_eq!(last.style.fg, GRAPHITE.ansi[0]);
    }

    #[test]
    fn a_program_set_background_counts() {
        // OSC 11 makes the background the foreground's grey: the text is lifted off it.
        let f = render(20, 1, b"\x1b]11;rgb:d6/d6/d6\x07x");
        let lifted = ensure_contrast_ratio(Rgb::hex(0xd6d6d6), GRAPHITE.foreground, 4.5).unwrap();
        assert_eq!(fg(&f, 0, 0, 0), lifted);
    }

    #[test]
    fn selected_text_is_measured_against_the_selection() {
        let selection = GRAPHITE.selection;
        let f = render_in(&GRAPHITE, 20, 1, b"\x1b[34mx", Some((0, 0)));
        assert_eq!(f.rows[0].backgrounds[0].color, selection);
        let want =
            ensure_contrast_ratio(selection, GRAPHITE.ansi[4], 4.5).unwrap_or(GRAPHITE.ansi[4]);
        assert_eq!(fg(&f, 0, 0, 0), want);
    }

    #[test]
    fn a_selected_cell_with_its_own_background_blends_it_with_the_selection() {
        // xterm: `blend(bg, selection with alpha 0x80)`, rounded per channel with Math.round.
        let f = render_in(&GRAPHITE, 20, 1, b"\x1b[41mx", Some((0, 0)));
        let (bg, sel) = (GRAPHITE.ansi[1], GRAPHITE.selection);
        let mix = |b: u8, s: u8| {
            let delta = (f64::from(s) - f64::from(b)) * (128.0 / 255.0);
            (f64::from(b) + (delta + 0.5).floor()) as u8
        };
        let want = Rgb { r: mix(bg.r, sel.r), g: mix(bg.g, sel.g), b: mix(bg.b, sel.b) };
        assert_eq!(f.rows[0].backgrounds[0].color, want);
    }

    #[test]
    fn search_marks_colour_their_cells_under_the_selection() {
        use super::frame_with;
        use crate::search::Match;
        let mut term = Term::new(Config::default(), &TermSize::new(20, 1), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"ab ab");
        let at = |col| Point::new(Line(0), Column(col));
        let marks = [Match { start: at(0), end: at(1) }, Match { start: at(3), end: at(4) }];
        // The second match is the found one: selected.
        let mut selection = Selection::new(SelectionType::Simple, at(3), Side::Left);
        selection.update(at(4), Side::Right);
        term.selection = Some(selection);
        let f = frame_with(&term, &GRAPHITE, &marks);
        let spans: Vec<(usize, usize, Rgb)> =
            f.rows[0].backgrounds.iter().map(|s| (s.col, s.cells, s.color)).collect();
        assert_eq!(
            spans,
            vec![(0, 2, GRAPHITE.search.matched), (3, 2, GRAPHITE.search.active_match)],
            "the found match stands out from the others"
        );
        // What the user selects is a selection, over a match too.
        let mut selection = Selection::new(SelectionType::Simple, at(1), Side::Left);
        selection.update(at(2), Side::Right);
        term.selection = Some(selection);
        let f = frame_with(&term, &GRAPHITE, &marks);
        assert!(f.rows[0].backgrounds.iter().all(|s| s.color != GRAPHITE.search.active_match));
    }

    #[test]
    fn selection_takes_the_dim_away() {
        let f = render_in(&GRAPHITE, 20, 1, b"\x1b[2mx", Some((0, 0)));
        let want = ensure_contrast_ratio(GRAPHITE.selection, GRAPHITE.foreground, 4.5)
            .unwrap_or(GRAPHITE.foreground);
        assert_eq!(fg(&f, 0, 0, 0), want);
    }
}
