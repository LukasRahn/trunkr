//! The right-click menu of the message field: what a text field has anywhere, and the way from what
//! was written to a saved prompt.

use gpui::{Action, Context, Focusable, MouseDownEvent, Window};
use trunkr_ui::{MenuFamily, MenuItem, open_menu, text_input_actions as text};

use super::ChatView;
use crate::icons;

/// The keys that do the same, as a menu names them.
const KEYS: [&str; 4] = if cfg!(target_os = "macos") {
    ["\u{2318}X", "\u{2318}C", "\u{2318}V", "\u{2318}A"]
} else {
    ["Ctrl+X", "Ctrl+C", "Ctrl+V", "Ctrl+A"]
};

impl ChatView {
    pub(super) fn field_press(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.popup = None;
        self.close_card(window, cx);
        let items = self.field_menu(cx);
        open_menu(window, cx, MenuFamily::Context, e.position, items);
        cx.notify();
    }

    fn field_menu(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let input = self.composer.read(cx).input().read(cx);
        let (written, marked) = (!input.text().is_empty(), !input.selection().is_empty());
        let row = |name, icon, key: &'static str, works: bool, act: &'static dyn Action| {
            let does = move |this: &mut ChatView, window: &mut Window, cx: &mut Context<Self>| {
                this.in_the_field(act.boxed_clone(), window, cx)
            };
            let row = self.entry(name, icon, cx, does).right(key);
            if works { row } else { row.disabled() }
        };
        let mut items = vec![
            row("Cut", icons::CUT, KEYS[0], marked, &text::Cut),
            row("Copy", icons::COPY, KEYS[1], marked, &text::Copy),
            row("Paste", icons::PASTE, KEYS[2], true, &text::Paste),
            row("Select all", icons::SELECT_ALL, KEYS[3], written, &text::SelectAll),
        ];
        let words = self.in_field(cx).whole();
        if !words.is_empty() {
            items.extend([MenuItem::Separator, self.saves_prompt(words, cx)]);
        }
        items
    }

    /// `act` as its key does it: a paste may be a picture, or a sheet over the field.
    fn in_the_field(&mut self, act: Box<dyn Action>, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.composer.focus_handle(cx), cx);
        window.dispatch_action(act, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{ClipboardItem, TestAppContext};

    use super::super::standing::{Standing, chat};
    use super::*;

    /// WHEN the field is right-clicked THEN its menu does what the keys do, and offers to keep what
    /// was written as a prompt; what cannot be done now is dim.
    #[gpui::test]
    fn the_field_has_a_menu(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let rows = |chat: &mut Standing| -> Vec<(String, bool)> {
            let items = chat.with(|view, _, cx| view.field_menu(cx));
            let row = |item: &MenuItem| match item {
                MenuItem::Item { label, disabled, .. } => Some((label.to_string(), !disabled)),
                _ => None,
            };
            items.iter().filter_map(row).collect()
        };
        let is = |name: &str, on: bool| (name.to_owned(), on);
        assert_eq!(
            rows(&mut chat),
            [is("Cut", false), is("Copy", false), is("Paste", true), is("Select all", false)]
        );
        chat.cx.simulate_input("Fix it");
        chat.with(|view, window, cx| view.in_the_field(Box::new(text::SelectAll), window, cx));
        let all = rows(&mut chat);
        assert!(all[..4].iter().all(|(_, on)| *on), "{all:?}");
        assert_eq!(all.last(), Some(&is("Save as prompt\u{2026}", true)));
        // Wherever the keys were, a paste is the field's: a long one stands over it.
        chat.with(|view, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("a line\n".repeat(40)));
            window.blur(cx);
            view.in_the_field(Box::new(text::Paste), window, cx);
        });
        assert_eq!(chat.field(), "Fix it");
        chat.with(|view, _, _| assert_eq!(view.pasted.len(), 1));
    }
}
