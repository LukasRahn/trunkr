//! A message of the user's as it is drawn: what they quote beside a line and quieter than what they
//! say, code as code, and the place it is from as a way to it.

use gpui::prelude::FluentBuilder;
use gpui::{App, Div, ParentElement, Styled, div, px, relative};
use trunkr_chat::quotes::{Piece, Place};
use trunkr_core::chrome::tokens;
use trunkr_core::syntax::Lang;
use trunkr_ui::hsla;

use super::rich::{Paper, To};

impl Paper<'_> {
    pub(super) fn own(&self, pieces: &[Piece], cx: &App) -> Div {
        let t = self.t;
        let mut under_a_quote = false;
        div().flex().flex_col().children(pieces.iter().enumerate().map(|(i, piece)| {
            let (el, gap) = match piece {
                Piece::Words(text) => {
                    let gap = if under_a_quote { 6.0 } else { 10.0 };
                    (div().child(self.rich(&trunkr_chat::text::plain(text), false, t.text)), gap)
                }
                Piece::Quote { of, text } => {
                    let lines = div()
                        .border_l_2()
                        .border_color(hsla(t.field_line()))
                        .pl(px(10.0))
                        .children(of.as_ref().map(|of| self.place(of)));
                    let lines = match of {
                        Some(of) => lines.child(
                            div()
                                .text_size(px(self.size - 1.0))
                                .line_height(relative(1.5))
                                .child(self.highlighted(text, Lang::for_path(&of.path), false, cx)),
                        ),
                        None => lines.child(self.rich(
                            &trunkr_chat::text::plain(text),
                            false,
                            t.text_dim,
                        )),
                    };
                    // What was said about the lines before is closer to them than these are.
                    (lines, tokens::SPACE_MD)
                }
            };
            under_a_quote = matches!(piece, Piece::Quote { .. });
            el.when(i > 0, |d| d.mt(px(gap)))
        }))
    }

    /// `src/cart.js:19-24`, which opens the file there.
    fn place(&self, of: &Place) -> Div {
        let run = self.run(of.words.len(), hsla(self.t.text_dim));
        let to = To::File(of.path.clone(), of.line);
        let link = vec![(0..of.words.len(), to, of.words.clone())];
        div().text_size(px(tokens::UI_FONT_XS)).child(self.text(
            of.words.clone().into(),
            vec![run],
            link,
        ))
    }
}
