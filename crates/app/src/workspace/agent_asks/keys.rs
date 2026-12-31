//! The cards by key. A card never takes the keyboard by itself: the shortcut that goes to what waits
//! leads there ([`Workspace::next_waiting`]), to its No first. A key then answers as a click does
//! ([`Workspace::press`]): not in the first moment after the keyboard came or the card moved, and
//! with a yes only once all of its text was on screen.

use std::time::Instant;

use gpui::{App, Context, KeyDownEvent, Window, px};
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::PaneId;

use super::{AgentAsk, offers_once};
use crate::workspace::Workspace;
use crate::workspace::settings::config_of;

impl Workspace {
    /// The pane whose card has the keyboard.
    pub(in crate::workspace) fn card_with_keys(&self, window: &Window) -> Option<PaneId> {
        let on =
            |a: &&AgentAsk| [&a.no, &a.once_focus, &a.yes].iter().any(|f| f.is_focused(window));
        self.asks.iter().find(on).map(|a| a.pane)
    }

    /// The card the shortcut leads to first: the active pane's, else the one that came up first.
    pub(in crate::workspace) fn first_card(&self) -> Option<PaneId> {
        let own = self.asks.iter().find(|a| a.pane == self.active);
        own.or(self.asks.first()).map(|a| a.pane)
    }

    /// The shortcut, on the card it leads to. It is none of Settings'.
    pub(super) fn chord_to_card(&self, pane: PaneId, cx: &App) -> Option<String> {
        let leads = self.first_card() == Some(pane) && self.open.settings.is_none();
        let bindings = leads.then(|| crate::resolved_bindings(config_of(cx)))?;
        bindings.chord(KeyAction::NextWaiting).map(str::to_owned)
    }

    /// The keyboard to pane `pane`'s card, whose buttons wait as they do when it comes up.
    pub(in crate::workspace) fn go_to_card(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.card_with_keys(window) == Some(pane) {
            return;
        }
        if let Some(ask) = self.asks.iter().find(|a| a.pane == pane) {
            ask.sight.shown.set(Instant::now());
            window.focus(&ask.no, cx);
            cx.notify();
        }
    }

    /// A key in pane `pane`'s card: Tab and the arrows beside each other go from button to button, up
    /// and down through its text, and Esc leads back without an answer. As long as there is more to
    /// read, Tab reads on: its yes is not to be had yet.
    pub(super) fn card_key(
        &mut self,
        pane: PaneId,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, held) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        let Some(ask) = self.asks.iter().find(|a| a.pane == pane) else { return };
        if held.control || held.alt || held.platform {
            return;
        }
        let unread = !ask.sight.seen.borrow().whole();
        let back = key == "left" || key == "tab" && held.shift;
        let page = self.home.read(cx).page_scroll.clone();
        let scroll = match ask.at_pane {
            _ if ask.at_home => &page,
            Some(true) => &ask.scroll,
            _ => &ask.stacked,
        };
        let page = scroll.bounds().size.height * 0.8;
        let by = match key {
            "escape" => {
                cx.stop_propagation();
                return self.keys_home(window, cx);
            }
            "up" => -px(40.0),
            "down" => px(40.0),
            "pageup" => -page,
            "pagedown" => page,
            "tab" | "right" if unread && !back => page,
            "tab" | "right" | "left" => px(0.0),
            _ => return,
        };
        cx.stop_propagation();
        if by != px(0.0) {
            let mut to = scroll.offset();
            to.y = (to.y - by).min(px(0.0)).max(-scroll.max_offset().y);
            scroll.set_offset(to);
            return cx.notify();
        }
        let once = offers_once(&ask.card).then_some(&ask.once_focus);
        // A notice has its Cancel alone.
        let yes = [once, Some(&ask.yes)]
            .into_iter()
            .flatten()
            .filter(|_| ask.countdown.is_none() && !unread);
        let buttons: Vec<_> = [&ask.no].into_iter().chain(yes).collect();
        let at = buttons.iter().position(|button| button.is_focused(window)).unwrap_or(0);
        let to = (at + if back { buttons.len() - 1 } else { 1 }) % buttons.len();
        window.focus(buttons[to], cx);
    }
}
