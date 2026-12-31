//! A text to read: selected with the mouse and copied, as tall as it is.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, HighlightStyle, Pixels, Point, Window,
    canvas, div, prelude::*, px,
};

use crate::text_input::TextInput;

/// A text of several lines, in the style of what is around it. Long lines wrap. It is as tall as its
/// rows, and where its parent leaves it less, it scrolls: give it a parent that is a flex column.
pub struct ReadText {
    input: Entity<TextInput>,
    /// How many rows it was drawn with.
    rows: usize,
}

/// The least it shrinks to, in rows.
const LEAST: usize = 3;

impl ReadText {
    pub fn new(text: &str, cx: &mut Context<Self>) -> Self {
        ReadText { input: cx.new(|cx| TextInput::reading(text, cx)), rows: 0 }
    }

    pub fn content<'a>(&self, cx: &'a App) -> &'a str {
        self.input.read(cx).content()
    }

    /// Draws what was `found` in its styles, in the text's order. `here`: the part that is stepped to,
    /// which is marked too.
    pub fn show_found(
        &mut self,
        found: Vec<(Range<usize>, HighlightStyle)>,
        here: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |input, cx| {
            input.set_highlights(found, cx);
            input.set_found(here, cx);
        });
    }

    /// Marks `part` as a drag over it does; an empty one marks nothing.
    pub fn mark(&mut self, part: Range<usize>, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.select(part, cx));
    }

    pub fn marked(&self, cx: &App) -> Range<usize> {
        self.input.read(cx).selection()
    }

    /// Where in the window its first row was drawn last.
    pub fn top(&self, cx: &App) -> Option<Pixels> {
        self.input.read(cx).drawn_at(0, None)
    }

    /// The same of the row the byte `at` is in.
    pub fn row_top(&self, at: usize, window: &Window, cx: &App) -> Option<Pixels> {
        self.input.read(cx).drawn_at(at, Some(window))
    }

    /// The byte at a place in the window.
    pub fn at(&self, place: Point<Pixels>, window: &Window, cx: &App) -> usize {
        self.input.read(cx).index_at(place, window)
    }
}

impl Focusable for ReadText {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for ReadText {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rows = self.input.read(cx).row_count(window);
        let line = window.line_height();
        // Drawn in another width than last time, the text may take other rows.
        let this = cx.entity();
        let look = move |_: Bounds<Pixels>, _: (), window: &mut Window, cx: &mut App| {
            let rows = this.read(cx).input.read(cx).row_count(window);
            if this.read(cx).rows != rows {
                window.on_next_frame(move |_, cx| this.update(cx, |_, cx| cx.notify()));
            }
        };
        div()
            .relative()
            .w_full()
            .h(line * self.rows as f32)
            .min_h(line * self.rows.min(LEAST) as f32)
            .child(self.input.clone())
            .child(canvas(|_, _, _| (), look).absolute().size(px(0.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext, point};

    /// It takes the rows its text needs in the width it has, is selected and copied, and no key
    /// changes it.
    #[gpui::test]
    fn a_text_to_read_is_copied_and_never_changed(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let long = "one two three four five six seven eight nine ten";
        let (text, cx) = cx.add_window_view(|_, cx| ReadText::new(&format!("{long}\nlast"), cx));
        cx.simulate_resize(gpui::size(px(120.0), px(400.0)));
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
        assert!(text.update(cx, |text, _| text.rows) > 2, "it wraps");
        let at = point(px(5.0), px(5.0));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.simulate_keystrokes("secondary-a secondary-c");
        let copied = |cx: &mut gpui::VisualTestContext| {
            cx.read_from_clipboard().and_then(|item| item.text())
        };
        assert_eq!(copied(cx), Some(format!("{long}\nlast")));
        cx.simulate_keystrokes("backspace x enter secondary-x secondary-v delete");
        let now = text.update(cx, |text, cx| text.input.read(cx).text());
        assert_eq!(now, format!("{long}\nlast"));
    }
}
