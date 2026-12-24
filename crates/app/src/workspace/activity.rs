//! The pane activity dot (Electron's `.pane-activity` and `activity.ts`): a pane on screen that
//! prints while another pane has the keys gets a 7 px accent dot in its header, until it is
//! looked at. The pane with the keys is being watched, and a pane off screen (another tab, under
//! Home, in its own window) marks nothing. Showing a tab again counts as looking at all of it.

use std::collections::HashSet;

use gpui::{AnimationExt, AnyElement, App, Context, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::layout::{PaneId, TabKey};
use manifold_ui::hsla;
use manifold_ui::motion::{self, Curve};

/// The dot's size, and its one ring's length (`pane-dot-pulse`).
const DOT: f32 = 7.0;
/// The room between the status mark and the dot (#773).
const GAP: f32 = 5.0;
const PULSE_MS: u64 = 700;

use super::Workspace;

/// The marked panes, all of them in the tab shown when they were marked.
#[derive(Default)]
pub(super) struct Activity {
    marked: HashSet<PaneId>,
    /// The tab the marks belong to.
    tab: Option<TabKey>,
}

impl Activity {
    /// `pane` printed. It is marked unless it is `active` or not `on_screen`; `shown` is the tab
    /// on screen. True when that changed what the header shows.
    fn output(
        &mut self,
        pane: PaneId,
        active: PaneId,
        shown: Option<TabKey>,
        on_screen: bool,
    ) -> bool {
        if pane == active || !on_screen {
            return false;
        }
        self.tab_shown(shown);
        self.marked.insert(pane)
    }

    /// `pane` was looked at (it took the keys, or it is gone). True when it was marked.
    pub(super) fn seen(&mut self, pane: PaneId) -> bool {
        self.marked.remove(&pane)
    }

    /// The tab `shown` is on screen: the marks of another one are seen.
    fn tab_shown(&mut self, shown: Option<TabKey>) {
        if self.tab != shown {
            self.marked.clear();
            self.tab = shown;
        }
    }

    fn is_marked(&self, pane: PaneId) -> bool {
        self.marked.contains(&pane)
    }
}

impl Workspace {
    pub(super) fn shown_tab(&self) -> Option<TabKey> {
        self.tabs.tab_key(self.tabs.active_index())
    }

    /// A batch of output from pane `id`.
    pub(super) fn pane_output(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let on_screen = self.page.is_none()
            && !self.detached.panes.contains_key(&id)
            && self.tabs.tab_of(id) == Some(self.tabs.active_index());
        let shown = self.shown_tab();
        if self.activity.output(id, self.active, shown, on_screen) {
            cx.notify();
        }
    }

    /// Pane `id` took the keys or went: its dot goes.
    pub(super) fn pane_seen(&mut self, id: PaneId) {
        self.activity.seen(id);
    }

    /// The active tab is on screen (again).
    pub(super) fn tab_seen(&mut self) {
        let shown = self.shown_tab();
        self.activity.tab_shown(shown);
    }

    /// The header's dot: its 7 px are always there, so the header does not move when it shows,
    /// a gap apart from the status mark before it so the two do not read as a pair (#773).
    /// A marked pane's dot fades and grows in, then rings once (`pane-dot-pulse`).
    pub(super) fn render_activity(&self, id: PaneId, t: &ChromeTheme, cx: &App) -> AnyElement {
        let on = self.activity.is_marked(id) && self.activity.tab == self.shown_tab();
        let slot = div()
            .relative()
            .flex_none()
            .ml(px(GAP))
            .size(px(DOT))
            .flex()
            .items_center()
            .justify_center();
        if !on {
            return slot.into_any_element();
        }
        let accent = t.accent;
        let steps = vec![
            motion::animation(cx, tokens::FADE_MS, Curve::EASE),
            motion::animation(cx, PULSE_MS, Curve::EASE_OUT),
        ];
        slot.with_animations(("activity-on", id as usize), steps, move |slot, step, d| {
            // In: from 60 % of its size and clear; then the ring grows 7 px and fades.
            let (grown, ring) = if step == 0 { (d, None) } else { (1.0, Some(d)) };
            let size = DOT * (0.6 + 0.4 * grown);
            let dot = div().size(px(size)).rounded_full().bg(hsla(accent)).opacity(grown);
            slot.children(ring.map(|r| {
                let spread = 7.0 * r;
                div()
                    .absolute()
                    .top(px(-spread))
                    .left(px(-spread))
                    .size(px(DOT + 2.0 * spread))
                    .rounded_full()
                    .bg(hsla(accent.with_alpha(0.7 * (1.0 - r))))
            }))
            .child(dot)
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::Activity;
    use manifold_core::layout::Tabs;
    use manifold_core::shell::PaneLaunch;

    #[test]
    fn a_pane_on_screen_without_the_keys_is_marked_until_seen() {
        let mut tabs = Tabs::new(&[(1, PaneLaunch::default()), (2, PaneLaunch::default())], 3);
        tabs.open_tab(3, &PaneLaunch::default());
        let (a, b) = (tabs.tab_key(0), tabs.tab_key(1));
        assert_ne!(a, b);
        let mut act = Activity::default();
        // The watched pane, and a pane off screen, mark nothing.
        assert!(!act.output(1, 1, a, true));
        assert!(!act.output(2, 1, a, false));
        assert!(!act.is_marked(2));
        // Another pane on screen is marked once.
        assert!(act.output(2, 1, a, true));
        assert!(!act.output(2, 1, a, true));
        assert!(act.is_marked(2));
        // It takes the keys: seen.
        assert!(act.seen(2));
        assert!(!act.is_marked(2));
        // Marks belong to the tab shown: showing another one sees them all.
        act.output(2, 1, a, true);
        act.tab_shown(b);
        assert!(!act.is_marked(2));
        act.tab_shown(a);
        assert!(!act.is_marked(2));
    }
}
