//! The end of a pane's screen as something else shows it: its last lines, small, as they are.

use std::rc::Rc;

use gpui::{App, ContentMask, IntoElement, Pixels, Size, Styled as _, canvas, px};
use trunkr_core::chrome::Rgba;
use trunkr_core::palette::{Rgb, Theme};
use trunkr_term::{Frame, Row};

use super::{Fonts, TerminalView, cell_size, paint};

/// How small a screen's letters get, and how large, on a tile, and how many letters its lines are
/// taken to have at least.
const SMALLEST: f32 = 6.0;
const LARGEST: f32 = 12.0;
const NARROW: usize = 60;

/// The last lines of a pane's screen, in the pane's colours and font.
#[derive(Clone)]
pub(crate) struct Glance {
    frame: Frame,
    theme: Theme,
    fonts: Rc<Fonts>,
}

impl PartialEq for Glance {
    fn eq(&self, other: &Self) -> bool {
        (&self.frame, &self.theme) == (&other.frame, &other.theme)
            && Rc::ptr_eq(&self.fonts, &other.fonts)
    }
}

impl TerminalView {
    /// The last lines of what the pane shows, at most `lines` of them; `None`: it shows nothing.
    pub(crate) fn glance(&self, lines: usize) -> Option<Glance> {
        let mut frame = self.terminal.frame();
        frame.rows = last_lines(frame.rows, lines);
        (frame.cursor, frame.caret) = (None, None);
        let (theme, fonts) = (self.terminal.theme(), self.fonts.clone());
        (!frame.rows.is_empty()).then_some(Glance { frame, theme, fonts })
    }

    /// All of the pane's screen as it is, down to the last line that says something; `None`: it
    /// shows nothing.
    pub(crate) fn small(&self) -> Option<Glance> {
        let mut frame = self.terminal.frame();
        let last = frame.rows.iter().rposition(|row| !is_blank(row))?;
        frame.rows.truncate(last + 1);
        (frame.cursor, frame.caret) = (None, None);
        Some(Glance { frame, theme: self.terminal.theme(), fonts: self.fonts.clone() })
    }
}

fn is_blank(row: &Row) -> bool {
    row.segments.iter().all(|s| s.text.trim().is_empty())
}

/// The last `lines` of `rows`, without the blank ones below them; a gap between two of them is one
/// line tall, as a program with a field at the foot of its screen has all of its room there.
fn last_lines(rows: Vec<Row>, lines: usize) -> Vec<Row> {
    let blank = is_blank;
    let mut last: Vec<Row> = Vec::new();
    for row in rows.into_iter().rev() {
        if last.len() == lines {
            break;
        }
        if !blank(&row) || last.last().is_some_and(|below| !blank(below)) {
            last.push(row);
        }
    }
    if last.last().is_some_and(blank) {
        last.pop();
    }
    last.reverse();
    last
}

impl Glance {
    /// `frame`, taken in `theme`, in the terminals' font as it is now.
    pub(crate) fn of(frame: Frame, theme: Theme) -> Glance {
        Glance { frame, theme, fonts: Rc::new(Fonts::now()) }
    }

    /// What they say.
    pub(crate) fn text(&self) -> String {
        let row = |row: &Row| row.segments.iter().map(|s| s.text.as_str()).collect::<String>();
        self.frame.rows.iter().map(row).collect::<Vec<_>>().join("\n")
    }

    /// The colour they stand on.
    pub(crate) fn ground(&self) -> Rgba {
        let Rgb { r, g, b } = self.frame.background;
        Rgba { r, g, b, a: 1.0 }
    }

    /// As much of the lines as a place of `wide` by `high` px has: they as wide as that where they
    /// can still be read as text, else cut at the right, and of more lines than fit the last ones.
    pub(crate) fn draw_within(
        &self,
        (wide, high): (f32, f32),
        cx: &App,
    ) -> impl IntoElement + use<> {
        let cells = |row: &Row| {
            let ends = row.segments.iter().map(|s| {
                let cells = s.text.chars().count() * if s.wide { 2 } else { 1 };
                s.col + cells
            });
            ends.max().unwrap_or_default()
        };
        let text = cx.text_system();
        let most = self.frame.rows.iter().map(cells).max().unwrap_or_default().max(NARROW);
        let one = f32::from(cell_size(100.0, text).width) / 100.0;
        let font = (wide / (most as f32 * one)).clamp(SMALLEST, LARGEST);
        // In half points: a line that grows by a letter does not turn all of it into another size.
        let font = (font * 2.0).floor() / 2.0;
        let fits = (high / f32::from(cell_size(font, text).height)).floor().max(1.0) as usize;
        let mut shown = self.clone();
        // A program with its field at the foot of its screen leaves a gap that says nothing.
        if shown.frame.rows.len() > fits {
            shown.frame.rows = last_lines(shown.frame.rows, fits);
        }
        shown.draw(font, cx)
    }

    /// The lines at `font_size`, as tall as they are and cut at the right.
    pub(crate) fn draw(&self, font_size: f32, cx: &App) -> impl IntoElement + use<> {
        self.draw_as(false, font_size, cx)
    }

    /// The same with the cursor of a pane that has the keyboard.
    pub(crate) fn draw_focused(&self, font_size: f32, cx: &App) -> impl IntoElement + use<> {
        self.draw_as(true, font_size, cx)
    }

    fn draw_as(&self, focused: bool, font_size: f32, cx: &App) -> impl IntoElement + use<> {
        let cell: Size<Pixels> = cell_size(font_size, cx.text_system());
        let height = cell.height * self.frame.rows.len() as f32;
        let Glance { frame, theme, fonts } = self.clone();
        let draw = move |bounds, (), window: &mut gpui::Window, cx: &mut App| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint(bounds, (frame, &theme), &fonts, cell, px(font_size), focused, window, cx)
            });
        };
        canvas(|_, _, _| (), draw).w_full().h(height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_term::Segment;

    /// No blank line at either end, and of a gap one line.
    #[test]
    fn the_last_lines_are_the_last_that_say_something() {
        let rows = |texts: &[&str]| -> Vec<Row> {
            let segment = |text: &str| Segment {
                col: 0,
                wide: false,
                sign: false,
                text: text.into(),
                runs: Vec::new(),
            };
            texts.iter().map(|t| Row { segments: vec![segment(t)], ..Row::default() }).collect()
        };
        let last = |texts: &[&str], lines| -> Vec<String> {
            let text = |row: Row| row.segments[0].text.clone();
            last_lines(rows(texts), lines).into_iter().map(text).collect()
        };
        let screen = ["a", "b", "", " ", "", "c", "d", "", ""];
        assert_eq!(last(&screen, 12), ["a", "b", "", "c", "d"]);
        assert_eq!(last(&screen, 3), ["c", "d"]);
        assert_eq!(last(&screen, 1), ["d"]);
        assert!(last(&["", " "], 12).is_empty());
    }
}
