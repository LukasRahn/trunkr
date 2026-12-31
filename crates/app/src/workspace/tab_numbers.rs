//! Alt+1 to Alt+9 (Cmd on macOS) for the tabs of the strip, and their numbers on them while Alt alone
//! is held. A program that has all of a terminal to itself keeps these keys: there they are its own,
//! as another window's or a channel's. An agent's screen is none of those.

use gpui::{AnyElement, App, Context, Modifiers, Window, div, prelude::*, px};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::keybindings::TAB_NUMBERS;
use trunkr_ui::{hsla, mono_ms};

use super::{ShowTabNumber, Workspace};

/// The box a number stands in, in place of a tab's first icon.
const SIDE: f32 = 14.0;

impl Workspace {
    /// The tab with this number comes to the front; none with it: nothing.
    pub(super) fn show_tab_number(
        &mut self,
        a: &ShowTabNumber,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.takes_tab_numbers(window, cx) || on_number_pad(a.number) {
            return cx.propagate();
        }
        let index = a.number.checked_sub(1).and_then(|n| self.strip_tabs().get(n).copied());
        let first = index.and_then(|index| self.panes_in_tab(index).first().copied());
        if let Some(first) = first {
            self.show_tab_of(first, window, cx);
        }
    }

    /// Whether the numbers are the tabs' where the keyboard is.
    fn takes_tab_numbers(&self, window: &Window, cx: &App) -> bool {
        let mut keys = self.panes.iter();
        let at = keys.find(|(_, pane)| pane.view.read(cx).focus_handle().is_focused(window));
        at.is_none_or(|(id, pane)| {
            !pane.view.read(cx).has_whole_screen() || self.agent_of(*id, cx).is_some()
        })
    }

    /// Whether `held` alone asks for the numbers on the tabs.
    pub(super) fn asks_for_numbers(&self, held: &Modifiers, window: &Window, cx: &App) -> bool {
        let key = if cfg!(target_os = "macos") { held.platform } else { held.alt };
        key && held.number_of_modifiers() == 1 && self.takes_tab_numbers(window, cx)
    }

    /// The number tab `index` of the strip shows now.
    pub(super) fn tab_number(&self, index: usize) -> Option<usize> {
        if !self.hud.shows_numbers(mono_ms()) {
            return None;
        }
        let at = self.strip_tabs().into_iter().position(|tab| tab == index)?;
        Some(at + 1).filter(|n| *n <= TAB_NUMBERS)
    }
}

/// The number on a tab's chip, as a small key.
pub(super) fn number_cap(index: usize, number: usize, t: &ChromeTheme) -> AnyElement {
    div()
        .debug_selector(move || format!("tab-number-{index}"))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(SIDE))
        .rounded(trunkr_ui::rpx(3.0))
        .bg(hsla(t.text))
        .text_color(hsla(t.ground))
        .text_size(px(10.0))
        .line_height(px(SIDE))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(number.to_string())
        .into_any_element()
}

/// Whether digit `number` is held on the number pad: with Alt that types a character by its number.
fn on_number_pad(number: usize) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_NUMPAD0};
        // SAFETY: it reads the state of a key.
        let state = unsafe { GetKeyState(i32::from(VK_NUMPAD0.0) + number as i32) };
        state < 0
    }
    #[cfg(not(windows))]
    {
        let _ = number;
        false
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, size};

    use super::*;

    /// Tab 1 with two terminals, tab 2 with a page, the first in front and its terminal typed in.
    fn two_tabs(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        cx.update(|window, cx| {
            crate::bind_all_keys(cx);
            view.update(cx, |ws, cx| {
                ws.open_browser_tab("", true, 1, window, cx);
                ws.activate(1, window, cx);
            });
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn in_front(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).tabs.active_index())
    }

    #[cfg(not(target_os = "macos"))]
    const KEYS: [&str; 3] = ["alt-1", "alt-2", "alt-9"];
    #[cfg(target_os = "macos")]
    const KEYS: [&str; 3] = ["cmd-1", "cmd-2", "cmd-9"];

    /// WHEN Alt+2 is pressed THEN the second tab is in front, and the number of no tab does nothing.
    #[gpui::test]
    fn a_number_shows_its_tab(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        cx.simulate_keystrokes(KEYS[1]);
        assert_eq!(in_front(&view, cx), 1);
        cx.simulate_keystrokes(KEYS[0]);
        assert_eq!(in_front(&view, cx), 0);
        cx.simulate_keystrokes(KEYS[2]);
        assert_eq!(in_front(&view, cx), 0);
    }

    /// WHEN a program has the whole terminal THEN these keys are its own.
    #[gpui::test]
    fn a_program_with_the_whole_terminal_keeps_the_numbers(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).feed_output(b"\x1b[?1049h"));
        cx.simulate_keystrokes(KEYS[1]);
        assert_eq!(in_front(&view, cx), 0);
        cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).feed_output(b"\x1b[?1049l"));
        cx.simulate_keystrokes(KEYS[1]);
        assert_eq!(in_front(&view, cx), 1);
    }

    /// WHEN the key alone is held for a moment THEN the tabs show their numbers, until it is up.
    #[gpui::test]
    fn the_numbers_show_while_the_key_is_held(cx: &mut TestAppContext) {
        let (view, cx) = two_tabs(cx);
        let held = if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::alt() };
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |_, cx| cx.notify());
                window.draw(cx).clear(cx);
            });
        };
        cx.simulate_modifiers_change(held);
        draw(cx);
        assert!(cx.debug_bounds("tab-number-0").is_none(), "at once");
        // The clock of the keys held is the real one.
        std::thread::sleep(std::time::Duration::from_millis(450));
        draw(cx);
        assert!(cx.debug_bounds("tab-number-0").is_some());
        assert!(cx.debug_bounds("tab-number-1").is_some());
        cx.simulate_modifiers_change(Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("tab-number-0").is_none());
    }
}
