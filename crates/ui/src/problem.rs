//! What went wrong in a dialog, a panel or a page, said there until the next try: a field of the
//! view it belongs to.

use gpui::{App, Div, ElementId, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};

use crate::{IconButton, IconKind, Pressed, cut_text, hsla};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problem(Option<SharedString>);

impl Problem {
    pub fn set(&mut self, text: impl Into<SharedString>) {
        self.0 = Some(text.into());
    }

    /// The next try begins, or the user closed it.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn is_set(&self) -> bool {
        self.0.is_some()
    }

    pub fn text(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// In a dialog: one line tall even when there is nothing to say, so the card does not jump.
    pub fn line(&self, t: &ChromeTheme) -> Div {
        div()
            .mb(px(12.0))
            .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.danger))
            .children(self.0.clone())
    }

    /// In a panel or a page: a row under its header, only while there is something to say. Its ×
    /// runs `on_close`, which clears it.
    pub fn row(
        &self,
        id: &'static str,
        t: &ChromeTheme,
        on_close: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
    ) -> Option<Div> {
        let id = ElementId::from(id);
        let text = cut_text((id.clone(), "text"), self.0.clone()?);
        let close = IconButton::new((id, "close"), IconKind::Nav, "\u{d7}").chrome(*t);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .h(px(28.0))
                .pl(px(12.0))
                .pr(px(4.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.danger))
                .child(text.flex_1())
                .child(close.on_press(on_close)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Problem;
    use trunkr_core::palette::ThemeId;

    #[test]
    fn a_row_shows_only_while_there_is_a_problem() {
        let t = ThemeId::Graphite.chrome();
        let mut problem = Problem::default();
        assert!(problem.row("p", t, |_, _, _| ()).is_none());
        problem.set("Could not reach the server");
        assert!(problem.is_set() && problem.row("p", t, |_, _, _| ()).is_some());
        problem.clear();
        assert!(!problem.is_set() && problem.row("p", t, |_, _, _| ()).is_none());
    }
}
