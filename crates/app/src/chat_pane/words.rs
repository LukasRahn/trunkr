//! A few words of a conversation where its chat is not: the look into a pane and the list of earlier
//! ones show what was said last as the chat itself does. They only show it: a link in them leads
//! nowhere.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, Div, WeakEntity, div, prelude::*, px, relative};
use trunkr_chat::model::prefix;
use trunkr_chat::text::{Block, parse, plain};
use trunkr_core::chrome::tokens;
use trunkr_core::markdown::Rich;
use trunkr_ui::{chrome, hsla};

use super::rich::Paper;

/// The most lines and bytes of a message of the user's that show.
const MINE_LINES: usize = 12;
const MINE_BYTES: usize = 900;

enum Word {
    Mine(Rich),
    Theirs(Vec<Block>),
}

/// What was said, in its order.
#[derive(Clone)]
pub(crate) struct Words(Rc<Vec<Word>>);

impl Words {
    /// `said`: whether it was the user, and the words.
    pub(crate) fn new<S: AsRef<str>>(said: impl IntoIterator<Item = (bool, S)>) -> Words {
        let word = |(mine, text): (bool, S)| {
            let text = text.as_ref().trim();
            (!text.is_empty()).then(|| match mine {
                true => Word::Mine(plain(&cut(text))),
                false => Word::Theirs(parse(text)),
            })
        };
        Words(Rc::new(said.into_iter().filter_map(word).collect()))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// They, `size` px large in a place `room` px wide. As tall as they are.
    pub(crate) fn draw(&self, size: f32, room: f32, cx: &App) -> Div {
        let t = chrome(cx);
        let paper = Paper {
            t,
            size,
            view: WeakEntity::new_invalid(),
            texts: Rc::default(),
            row: (u8::MAX, 1),
            index: usize::MAX,
            span: None,
            find: None,
            part: Cell::new(0),
            whole: true,
            pictures: HashMap::new(),
            stills: HashMap::new(),
            room,
            about: None,
            of_file: false,
            moved: None,
            stretch: None,
        };
        let word = |word: &Word| match word {
            Word::Mine(text) => div().w_full().flex().justify_end().child(
                div()
                    .min_w(px(0.0))
                    .max_w(px(room * 0.86))
                    .px(px(tokens::SPACE_MD))
                    .py(px(tokens::SPACE_SM))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                    .bg(hsla(t.bg_active))
                    .child(paper.rich(text, false, t.text)),
            ),
            Word::Theirs(blocks) => paper.blocks(blocks, cx),
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_MD))
            .text_size(px(size))
            .line_height(relative(1.5))
            .text_color(hsla(t.text))
            .children(self.0.iter().map(word))
    }
}

/// `text`, or its beginning and `…`.
fn cut(text: &str) -> String {
    let lines = text.lines().take(MINE_LINES).collect::<Vec<_>>().join("\n");
    let shown = prefix(&lines, MINE_BYTES);
    match shown.len() < text.trim_end().len() {
        true => format!("{}\u{2026}", shown.trim_end()),
        false => shown.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_shows_its_beginning() {
        assert_eq!(cut("one\ntwo"), "one\ntwo");
        assert_eq!(cut(&"a\n".repeat(20)).lines().count(), MINE_LINES);
        let long = cut(&"\u{e4}".repeat(MINE_BYTES));
        assert!(long.ends_with('\u{2026}') && long.len() <= MINE_BYTES + 3);
        assert!(Words::new([(true, "  "), (false, "")]).is_empty());
    }
}
