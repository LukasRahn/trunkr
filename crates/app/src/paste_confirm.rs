//! The question before a paste that would send several lines (Electron's `paste-confirm.ts`,
//! #1030 there): a shell runs each line, an agent takes each as a prompt of its own, and neither
//! can be taken back. A control key in it asks too. Which pastes ask is `manifold_core::paste`.

use gpui::{
    App, Context, IntoElement, Render, SharedString, Window, div, prelude::*, px, relative,
};
use manifold_core::chrome::tokens;
use manifold_core::paste::{
    PREVIEW_LINE_LENGTH, PREVIEW_LINES, paste_line_count, paste_preview_lines, show_controls,
};
use manifold_ui::{Choice, ChoiceKind, DialogOptions, chrome, hsla, open_dialog};

/// The answers: "Always paste" is "paste, and stop asking" — the caller turns the question off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Cancel,
    Always,
    Paste,
}

/// The first lines of the paste (`.paste-pre`) and how many more there are (`.paste-more`).
struct Preview {
    lines: SharedString,
    hidden: usize,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let more = match self.hidden {
            0 => None,
            1 => Some("+1 more line".to_owned()),
            n => Some(format!("+{n} more lines")),
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .max_h(px(160.0))
                    .overflow_hidden()
                    .bg(hsla(t.bg_active))
                    .border_1()
                    .border_color(hsla(t.border_active))
                    .rounded(manifold_ui::rpx(8.0))
                    .text_color(hsla(t.text_dim))
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(relative(1.45))
                    .font_family(manifold_ui::mono_font())
                    .child(self.lines.clone()),
            )
            .children(more.map(|more| {
                div()
                    .mb(px(8.0))
                    .text_color(hsla(t.text_dim))
                    .text_size(px(tokens::UI_FONT_SM))
                    .child(more)
            }))
    }
}

/// Asks before pasting `text`; `controls`: it holds control keys the program reads as typed.
/// `on_answer` gets the choice (Esc and the backdrop: Cancel).
pub fn confirm_multiline_paste(
    window: &mut Window,
    cx: &mut App,
    text: &str,
    controls: bool,
    on_answer: impl FnOnce(Answer, &mut Window, &mut App) + 'static,
) {
    let lines = paste_line_count(text);
    // Shown before the preview trims a line's end, which would take a trailing ^K or ^L away.
    let preview = paste_preview_lines(&show_controls(text), PREVIEW_LINES, PREVIEW_LINE_LENGTH);
    let hidden = lines.saturating_sub(preview.len());
    let content = cx.new(|_| Preview { lines: preview.join("\n").into(), hidden });
    // A single line asks only for its control keys.
    let (title, body) = if lines > 1 {
        (format!("Paste {lines} lines?"), lines_body(text, controls))
    } else {
        ("Paste control keys?".to_owned(), "They act as typed keys.")
    };
    let mut opts = DialogOptions::new(
        title,
        vec![
            Choice::new("Cancel", ChoiceKind::Normal, Answer::Cancel),
            Choice::new("Always paste", ChoiceKind::Normal, Answer::Always),
            Choice::new("Paste", ChoiceKind::Danger, Answer::Paste),
        ],
    );
    opts.body = Some(body.into());
    opts.content = Some(content.into());
    opts.dismiss = 0;
    opts.focus = 0;
    open_dialog(window, cx, opts, on_answer);
}

/// What the question over several lines says happens (#1188): a last line without a newline is
/// typed and not run.
fn lines_body(text: &str, controls: bool) -> &'static str {
    match (text.ends_with('\n') || text.ends_with('\r'), controls) {
        (true, false) => "Each line is sent with Enter.",
        (true, true) => "Each line is sent with Enter; control keys act as typed.",
        (false, false) => "Each line but the last is sent with Enter.",
        (false, true) => "Each line but the last is sent with Enter; control keys act as typed.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1188: WHEN the paste dialog shows THEN its text says what happens to a last
    /// line without a newline.
    #[test]
    fn the_paste_question_says_a_last_line_is_only_typed() {
        assert_eq!(lines_body("a\nb\n", false), "Each line is sent with Enter.");
        assert_eq!(lines_body("a\nb", false), "Each line but the last is sent with Enter.");
        assert!(lines_body("a\nb", true).ends_with("control keys act as typed."));
    }
}
