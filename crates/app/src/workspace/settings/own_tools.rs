//! What switching Trunkr's own tools off costs, asked before Agent tools' switch does it.

use gpui::{App, Context, Window, div, prelude::*, px};
use serde_json::json;
use trunkr_core::chrome::tokens;
use trunkr_core::mcp_library::WITHOUT_TOOLS;
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, chrome, hsla, open_dialog};

use super::set_setting;

/// The warnings before they go: each thing that stops working, a line of its own.
struct ToolsWarning;

impl Render for ToolsWarning {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let lines = WITHOUT_TOOLS.iter().map(|line| {
            div()
                .flex()
                .gap(px(8.0))
                .child(div().flex_none().text_color(hsla(t.warning)).child("\u{2022}"))
                .child(div().min_w(px(0.0)).child(*line))
        });
        div()
            .debug_selector(|| "mcp-tools-warning".into())
            .mb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .child(
                div()
                    .text_color(hsla(t.text_dim))
                    .child("They are what makes an agent part of Trunkr. Without them:"),
            )
            .children(lines)
            .child(
                div()
                    .mt(px(4.0))
                    .text_color(hsla(t.text_dim))
                    .child("Nothing is deleted, and you can switch them on again here."),
            )
    }
}

/// Switches Trunkr's own tools off, once the user agrees: only "Switch off anyway" does it, Keep
/// is the default and what Esc chooses.
pub(super) fn ask_switch_off(window: &mut Window, cx: &mut App) {
    let keep = Choice::new("Keep", ChoiceKind::Primary, false);
    let off = Choice::new("Switch off anyway", ChoiceKind::Danger, true);
    let mut opts = DialogOptions::new("Switch off Trunkr's own tools?", vec![keep, off]);
    opts.content = Some(cx.new(|_| ToolsWarning).into());
    opts.width = 480.0;
    open_dialog(window, cx, opts, |off, _, cx| {
        if off {
            set_setting(cx, "agentTools", json!(false));
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::config::setting;
    use crate::workspace::settings::Cat;

    /// #629: Trunkr's own tools go only through the warning's "Switch off anyway"; Enter and Esc
    /// keep them. Off, the switch brings them back at once.
    #[gpui::test]
    fn trunkrs_own_tools_go_only_through_the_warning(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_settings_on(Cat::Tools, window, cx))
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        let toggle = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            let at = cx.debug_bounds("set-agent-tools").expect("its switch").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            draw(cx);
        };
        let on =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| setting(cx, "agentTools", true));
        for keep in ["enter", "escape"] {
            toggle(cx);
            assert!(cx.debug_bounds("mcp-tools-warning").is_some(), "off without a warning");
            assert!(on(cx), "off before the answer");
            cx.simulate_keystrokes(keep);
            cx.run_until_parked();
            assert!(on(cx), "{keep} switched them off");
        }
        toggle(cx);
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(!on(cx), "Switch off anyway did not");
        toggle(cx);
        assert!(on(cx), "the switch did not bring them back");
    }
}
