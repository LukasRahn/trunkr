//! A terminal's state as bytes (#765): what a pane's holder sends an app that attaches, so a fresh
//! terminal of the same size that parses them shows the same screen, scrollback, cursor and modes.
//! Not kept: the character sets, the scroll region, origin mode, tab stops (a tab's cell is written
//! as a blank), the saved cursor, a link still open at the cursor, urgency hints (DECSET 1042), the
//! primary screen's keyboard modes while the alternate one shows, a wrap at the screen's last row,
//! colours a program changed (OSC 4/10/11) and the title (the holder's state record carries that).
//! A full-screen program redraws those on the resize an attach sends.

use std::fmt::Write as _;
use std::io::Write as _;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Grid, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor};

use crate::notes::{Notes, Painted};

/// The cursor style a pane starts with (`pty::term_config`): only another one is written.
pub(crate) const DEFAULT_CURSOR: CursorStyle =
    CursorStyle { shape: CursorShape::Block, blinking: true };

/// `term` as bytes for a fresh terminal of its size, its links and prompts as `notes` has them.
/// `&mut` only to read the primary screen while the alternate one shows; `term` shows the same
/// afterwards, but that read drops its selection.
pub(crate) fn first_paint<T: EventListener>(term: &mut Term<T>, notes: &Notes) -> Vec<u8> {
    let mut out = Vec::new();
    let mut notes = Painted::new(notes);
    out.extend_from_slice(b"\x1b[0m\x1b[H\x1b[2J\x1b[3J");
    let alt = term.mode().contains(TermMode::ALT_SCREEN);
    if alt {
        // The primary screen is alacritty's inactive grid: swap it in, read it, swap back. The
        // swap back clears the alternate grid, so it is put back from a copy.
        let shown = term.grid().clone();
        term.swap_alt();
        grid(&mut out, term.grid(), &mut notes);
        // Where the primary cursor was: entering the alternate screen saves it, leaving restores it.
        cursor(&mut out, term.grid());
        term.swap_alt();
        *term.grid_mut() = shown;
        // The alternate screen takes the primary cursor's pen along: reset before it is cleared.
        out.extend_from_slice(b"\x1b[?1049h\x1b[m\x1b[H\x1b[2J");
    }
    grid(&mut out, term.grid(), &mut notes);
    cursor(&mut out, term.grid());
    modes(&mut out, *term.mode(), term.cursor_style());
    out
}

/// The grid's scrollback and screen, top to bottom, then its pen at its cursor.
fn grid(out: &mut Vec<u8>, grid: &Grid<Cell>, notes: &mut Painted<'_>) {
    let mut pen = Pen::default();
    let (top, lines, cols) = (grid.topmost_line().0, grid.screen_lines() as i32, grid.columns());
    // Whether the row above went on into this one.
    let mut wrapped = false;
    for line in top..lines {
        let row = &grid[Line(line)];
        let wraps = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
        // A line that goes on is written whole (the terminal wraps it itself), any other up to
        // its last cell that is not a blank in the default look; a row the one above went on
        // into is only reached by writing into it, so one cell at least.
        let end = if wraps {
            cols
        } else {
            let end = (0..cols).rev().find(|&c| !blank(&row[Column(c)])).map_or(0, |c| c + 1);
            if wrapped { end.max(1) } else { end }
        };
        let next_wide =
            line + 1 < lines && grid[Line(line + 1)][Column(0)].flags.contains(Flags::WIDE_CHAR);
        for col in 0..end {
            let cell = &row[Column(col)];
            // A wide char writes its second half itself, and the blank before one that did not
            // fit is its wrap; such a blank without its wide char (one a program moved or erased
            // since) stays a blank.
            let leading = cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
            if second_half(row, col) || (leading && next_wide) {
                continue;
            }
            let prompt = notes.before(out, cell);
            pen.write(out, cell);
            if let Some(failed) = prompt {
                Painted::after(out, failed);
            }
        }
        if wrapped && end < cols {
            // A wrap at the bottom scrolled this row in filled with the pen of that moment.
            pen.reset(out);
            out.extend_from_slice(b"\x1b[K");
        }
        wrapped = wraps;
        if line + 1 < lines && !wraps {
            // The look is reset first: a line feed fills nothing, but the next line's style is
            // its own.
            pen.reset(out);
            out.extend_from_slice(b"\r\n");
        }
    }
    notes.end(out);
    pen.reset(out);
}

/// Whether column `col` of `row` is the second half of the wide char before it.
fn second_half(row: &Row<Cell>, col: usize) -> bool {
    col > 0
        && row[Column(col)].flags.contains(Flags::WIDE_CHAR_SPACER)
        && row[Column(col - 1)].flags.contains(Flags::WIDE_CHAR)
}

/// Whether `cell` shows nothing and has the default look: what a trimmed line ends with.
fn blank(cell: &Cell) -> bool {
    matches!(cell.c, ' ' | '\0' | '\t')
        && cell.fg == Color::Named(NamedColor::Foreground)
        && cell.bg == Color::Named(NamedColor::Background)
        && !cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
}

/// The cursor where it is, the pending wrap of one at the last column, and the program's pen.
fn cursor(out: &mut Vec<u8>, grid: &Grid<Cell>) {
    let mut at = grid.cursor.point;
    let wrap = grid.cursor.input_needs_wrap;
    // Only writing the last column arms the wrap: that cell is written again, a wide char's
    // second half by writing the char.
    if wrap && second_half(&grid[at.line], at.column.0) {
        at.column = Column(at.column.0 - 1);
    }
    let _ = write!(out, "\x1b[{};{}H", at.line.0 + 1, at.column.0 + 1);
    if wrap {
        let mut pen = Pen::default();
        pen.write(out, &grid[at.line][at.column]);
        pen.reset(out);
    }
    let _ = write!(out, "\x1b[{}m", sgr(&grid.cursor.template));
}

/// The modes that differ from a fresh terminal's, and a cursor style a program set.
fn modes(out: &mut Vec<u8>, mode: TermMode, style: CursorStyle) {
    let fresh = TermMode::default();
    let private = [
        (TermMode::SHOW_CURSOR, 25),
        (TermMode::APP_CURSOR, 1),
        (TermMode::LINE_WRAP, 7),
        (TermMode::MOUSE_REPORT_CLICK, 1000),
        (TermMode::MOUSE_DRAG, 1002),
        (TermMode::MOUSE_MOTION, 1003),
        (TermMode::FOCUS_IN_OUT, 1004),
        (TermMode::UTF8_MOUSE, 1005),
        (TermMode::SGR_MOUSE, 1006),
        (TermMode::ALTERNATE_SCROLL, 1007),
        (TermMode::BRACKETED_PASTE, 2004),
    ];
    for (flag, number) in private {
        if mode.contains(flag) != fresh.contains(flag) {
            let set = if mode.contains(flag) { 'h' } else { 'l' };
            let _ = write!(out, "\x1b[?{number}{set}");
        }
    }
    if mode.contains(TermMode::INSERT) {
        out.extend_from_slice(b"\x1b[4h");
    }
    if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
        out.extend_from_slice(b"\x1b[20h");
    }
    if mode.contains(TermMode::APP_KEYPAD) {
        out.extend_from_slice(b"\x1b=");
    }
    let keyboard = (mode & TermMode::KITTY_KEYBOARD_PROTOCOL).bits() >> 18;
    if keyboard != 0 {
        let _ = write!(out, "\x1b[>{keyboard}u");
    }
    if style != DEFAULT_CURSOR {
        let shape = match style.shape {
            CursorShape::Underline => 3,
            CursorShape::Beam => 5,
            _ => 1,
        };
        let _ = write!(out, "\x1b[{} q", shape + u8::from(!style.blinking));
    }
}

/// The look last written, so a run of cells in the same one is written once.
#[derive(Default)]
struct Pen {
    sgr: String,
}

impl Pen {
    fn write(&mut self, out: &mut Vec<u8>, cell: &Cell) {
        let sgr = sgr(cell);
        if sgr != self.sgr {
            let _ = write!(out, "\x1b[{sgr}m");
            self.sgr = sgr;
        }
        let c = if matches!(cell.c, '\0' | '\t') { ' ' } else { cell.c };
        let mut buf = [0; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        for z in cell.zerowidth().unwrap_or_default() {
            out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
        }
    }

    fn reset(&mut self, out: &mut Vec<u8>) {
        if !self.sgr.is_empty() {
            out.extend_from_slice(b"\x1b[m");
            self.sgr.clear();
        }
    }
}

/// `cell`'s look as one SGR's parameters, from a reset: `""` for the default look.
fn sgr(cell: &Cell) -> String {
    let mut s = String::new();
    let f = cell.flags;
    let flags = [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
        (Flags::UNDERLINE, "4"),
        (Flags::DOUBLE_UNDERLINE, "4:2"),
        (Flags::UNDERCURL, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
    ];
    for (flag, code) in flags {
        if f.contains(flag) {
            let _ = write!(s, ";{code}");
        }
    }
    color(&mut s, cell.fg, 30, 90, 38, NamedColor::Foreground);
    color(&mut s, cell.bg, 40, 100, 48, NamedColor::Background);
    if let Some(c) = cell.underline_color() {
        color(&mut s, c, 0, 0, 58, NamedColor::Foreground);
    }
    if s.is_empty() { s } else { format!("0{s}") }
}

/// `color` as SGR parameters: `base`+n for the 8 colours, `bright`+n for their bright ones,
/// `ext`;5;n or `ext`;2;r;g;b otherwise. Nothing for `default`.
fn color(s: &mut String, color: Color, base: u8, bright: u8, ext: u8, default: NamedColor) {
    match color {
        Color::Named(n) if n == default => {}
        Color::Named(n) if (n as usize) < 8 && base != 0 => {
            let _ = write!(s, ";{}", base + n as u8);
        }
        Color::Named(n) if (n as usize) < 16 && bright != 0 => {
            let _ = write!(s, ";{}", bright + n as u8 - 8);
        }
        Color::Named(n) if (n as usize) < 16 => {
            let _ = write!(s, ";{ext};5;{}", n as usize);
        }
        // Dim colours and the cursor's are alacritty's own, never a program's.
        Color::Named(_) => {}
        Color::Indexed(i) => {
            let _ = write!(s, ";{ext};5;{i}");
        }
        Color::Spec(rgb) => {
            let _ = write!(s, ";{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    use super::*;

    const COLS: usize = 20;
    const LINES: usize = 5;

    fn term() -> Term<VoidListener> {
        let config = Config { scrolling_history: 100, ..Config::default() };
        Term::new(config, &TermSize::new(COLS, LINES), VoidListener)
    }

    fn feed(t: &mut Term<VoidListener>, bytes: &[u8]) {
        Processor::<StdSyncHandler>::new().advance(t, bytes);
    }

    fn fed(bytes: &[u8]) -> Term<VoidListener> {
        let mut t = term();
        feed(&mut t, bytes);
        t
    }

    /// Every cell of the scrollback and the screen as the grid holds it (wraps, underline kinds
    /// and colours and combining marks included), the cursor, the modes and the pen.
    fn seen(t: &Term<VoidListener>) -> String {
        seen_but(t, Flags::empty())
    }

    /// [`seen`] without the cell flags `ignored`.
    fn seen_but(t: &Term<VoidListener>, ignored: Flags) -> String {
        let g = t.grid();
        let mut s = String::new();
        for line in g.topmost_line().0..g.screen_lines() as i32 {
            for col in 0..g.columns() {
                let cell = &g[Line(line)][Column(col)];
                let flags = cell.flags.difference(ignored);
                let (fg, bg, under) = (cell.fg, cell.bg, cell.underline_color());
                let _ = write!(s, "{:?}", (cell.c, cell.zerowidth(), fg, bg, flags, under));
            }
            s.push('\n');
        }
        let c = &g.cursor;
        let _ = write!(
            s,
            "{:?} wrap={} pen={:?}\n{:?}\n{:?}",
            c.point,
            c.input_needs_wrap,
            sgr(&c.template),
            t.mode(),
            t.cursor_style()
        );
        s
    }

    /// The round trip: `bytes` into a terminal, its first paint into a fresh one, both the same.
    #[track_caller]
    fn round_trip(bytes: &[u8]) {
        round_trip_but(bytes, Flags::empty());
    }

    /// [`round_trip`], but for the cell flags `ignored`: what a blank that was half of a wide char
    /// is marked shows nowhere.
    #[track_caller]
    fn round_trip_but(bytes: &[u8], ignored: Flags) {
        let mut a = fed(bytes);
        let paint = first_paint(&mut a, &Notes::default());
        let b = fed(&paint);
        let (got, want) = (seen_but(&b, ignored), seen_but(&a, ignored));
        assert_eq!(got, want, "paint: {:?}", String::from_utf8_lossy(&paint));
    }

    #[test]
    fn text_scrollback_and_cursor() {
        let mut s = String::new();
        for i in 0..30 {
            let _ = write!(s, "line {i}\r\n");
        }
        s.push_str("$ half");
        round_trip(s.as_bytes());
    }

    #[test]
    fn colours_and_styles() {
        round_trip(
            b"\x1b[1;31mred\x1b[0m \x1b[3;4:3;58;5;9;38;5;200mcurl\x1b[0m \x1b[7;48;2;1;2;3mrgb\
              \x1b[0m\r\n\x1b[2;9;95mdim\x1b[0m \x1b[8mhid\x1b[0m\x1b[44m  \x1b[0m\r\n\x1b[32mpen",
        );
    }

    #[test]
    fn wrapped_wide_and_combined() {
        round_trip("0123456789012345678901234\r\n界界界界界界界界界界界\r\ne\u{301}".as_bytes());
    }

    #[test]
    fn a_wide_char_that_does_not_fit_the_last_column_wraps_whole() {
        round_trip("1234567890123456789界x".as_bytes());
    }

    /// The blank before it stays where the wide char that did not fit was erased since.
    #[test]
    fn the_blank_before_an_erased_wide_char_stays() {
        round_trip_but("1234567890123456789界\x1b[2K".as_bytes(), Flags::LEADING_WIDE_CHAR_SPACER);
    }

    /// Deleting a wide char's first half (DCH) leaves its second: the text after it stays put.
    #[test]
    fn the_second_half_of_a_deleted_wide_char_stays_a_blank() {
        round_trip_but("界abc\r\x1b[P".as_bytes(), Flags::WIDE_CHAR_SPACER);
    }

    /// A wrap into a row that is blank: the rows below stay where they are.
    #[test]
    fn a_wrap_into_a_blank_row() {
        round_trip(b"12345678901234567890 \r\nnext");
    }

    /// The paint wraps the line at its bottom, which scrolls a row in filled with the pen.
    #[test]
    fn a_wrap_in_a_colour_leaves_the_rest_of_its_next_row_default() {
        let mut s = String::new();
        for i in 0..10 {
            let _ = write!(s, "line {i}\r\n");
        }
        s.push_str("\x1b[2J\x1b[H\x1b[44m1234567890123456789012345\x1b[0m");
        round_trip(s.as_bytes());
    }

    #[test]
    fn a_line_that_ends_at_the_last_column_keeps_its_pending_wrap() {
        round_trip(b"12345678901234567890");
    }

    #[test]
    fn a_pending_wrap_after_a_wide_char_keeps_the_char() {
        round_trip("123456789012345678界".as_bytes());
    }

    /// A cell's link is a word of ours: one that is none stands for nothing, and is not painted.
    #[test]
    fn a_link_that_is_no_word_of_ours_is_not_painted() {
        let mut s = format!("\x1b]8;;https://x/{}\x1b\\", "y".repeat(100_000));
        for _ in 0..100 {
            s.push_str("a\r\n");
        }
        let paint = first_paint(&mut fed(s.as_bytes()), &Notes::default());
        assert!(paint.len() < 1000, "{} bytes of paint for 100 letters", paint.len());
        assert!(!String::from_utf8_lossy(&paint).contains("https"));
    }

    #[test]
    fn modes_and_cursor_style() {
        round_trip(b"\x1b[?1h\x1b[?2004h\x1b[?1006h\x1b[?1002h\x1b[?1004h\x1b[?25l\x1b[4 q\x1b=x");
    }

    #[test]
    fn the_alternate_screen_and_the_primary_one_under_it() {
        let a = fed(b"shell\r\nprompt$ \x1b[?1049h\x1b[2;3Hin vim\x1b[?1049l");
        let primary = seen(&a);
        let mut a = fed(b"shell\r\nprompt$ \x1b[?1049h\x1b[2;3Hin vim");
        let paint = first_paint(&mut a, &Notes::default());
        let mut b = fed(&paint);
        assert_eq!(seen(&b), seen(&a), "the alternate screen");
        // Leaving it shows the same primary screen as the original had.
        feed(&mut b, b"\x1b[?1049l");
        assert_eq!(seen(&b), primary, "the primary screen under it");
    }

    /// #1153: WHEN an app attaches again to a kept terminal with the Kitty keyboard protocol on
    /// THEN the keys still follow it: the first paint turns the same flags on, on the screen that
    /// shows, and leaving the alternate screen turns them off again.
    #[test]
    fn the_kitty_keyboard_flags_come_with_the_first_paint() {
        let kitty = || {
            let config = Config { kitty_keyboard: true, ..Config::default() };
            Term::new(config, &TermSize::new(COLS, LINES), VoidListener)
        };
        let flags = |t: &Term<VoidListener>| (*t.mode() & TermMode::KITTY_KEYBOARD_PROTOCOL).bits();
        for (bytes, on_alt) in [(&b"$ \x1b[>1u"[..], false), (b"$ \x1b[?1049h\x1b[>1u", true)] {
            let mut a = kitty();
            feed(&mut a, bytes);
            assert_eq!(flags(&a), TermMode::DISAMBIGUATE_ESC_CODES.bits());
            let paint = first_paint(&mut a, &Notes::default());
            let mut b = kitty();
            feed(&mut b, &paint);
            assert_eq!(flags(&b), flags(&a), "paint: {:?}", String::from_utf8_lossy(&paint));
            if on_alt {
                feed(&mut b, b"\x1b[?1049l");
                assert_eq!(flags(&b), 0, "the shell under it gets plain keys");
            }
        }
    }

    #[test]
    fn the_primary_pen_stays_out_of_the_alternate_screen() {
        round_trip(b"\x1b[41m\x1b[?1049h\x1b[m hello");
    }

    #[test]
    fn reading_the_alternate_screen_changes_nothing() {
        let bytes = b"x\x1b[41m\x1b[?1049h\x1b[3;3Hvim";
        let (mut a, mut twin) = (fed(bytes), fed(bytes));
        let _ = first_paint(&mut a, &Notes::default());
        assert_eq!(seen(&a), seen(&twin), "the alternate screen");
        for t in [&mut a, &mut twin] {
            feed(t, b"\x1b[?1049l");
        }
        assert_eq!(seen(&a), seen(&twin), "the primary screen under it");
    }
}
