//! A few lines as a terminal would show them, with no program behind them: for Settings.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::Processor;
use trunkr_core::palette::Theme;
use trunkr_core::terminal_look::CursorLook;

use crate::frame::{Frame, frame};

/// `text`, a program's output, on a screen of `columns` by `lines`, the cursor behind it looking
/// like `cursor`.
pub fn sample(
    text: &str,
    (columns, lines): (usize, usize),
    theme: &Theme,
    cursor: CursorLook,
) -> Frame {
    let default_cursor_style = crate::pty::cursor_style(cursor);
    let config = Config { default_cursor_style, ..Config::default() };
    let mut term = Term::new(config, &TermSize::new(columns, lines), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, text.as_bytes());
    frame(&term, theme)
}

#[cfg(test)]
mod tests {
    use trunkr_core::palette::ThemeId;
    use trunkr_core::terminal_look::CursorShape;

    use super::*;

    #[test]
    fn the_cursor_stands_behind_the_text_in_its_shape() {
        let look = CursorLook { shape: CursorShape::Bar, blinks: true };
        let shown = sample("ok\r\n$ ", (20, 2), ThemeId::Graphite.terminal(), look);
        let cursor = shown.cursor.unwrap();
        assert_eq!((cursor.col, cursor.row, cursor.shape), (2, 1, crate::CursorShape::Beam));
    }
}
