//! Put away (#763): a tab out of the sidebar's open tabs while its panes run on, in a short list
//! at the foot of Tabs. It comes back by itself once an agent in it needs the user (a question,
//! an approval, a card its call waits on), and as it was when picked there.

use gpui::{AnyElement, ClickEvent, Context, FontWeight, Window, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::layout::PaneId;
use manifold_pulse::PulseInfo;
use manifold_pulse::display;
use manifold_ui::hsla;

use super::{RowMenu, count, cut_name, dot, group_heading};
use crate::workspace::{PutAwayTab, Workspace};

impl Workspace {
    /// The tab holding `pane` put away (its row's menu); the nearest open tab takes the screen
    /// when it had it. Home, when up, stays.
    pub(super) fn put_away_tab_of(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tab_index_of_pane(pane) {
            self.put_away_at(index, window, cx);
        }
    }

    /// [`PutAwayTab`]: the tab on screen put away.
    pub(in crate::workspace) fn put_away_tab(
        &mut self,
        _: &PutAwayTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.put_away_at(self.tabs.active_index(), window, cx);
    }

    fn put_away_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let shown = index == self.tabs.active_index();
        if self.tabs.put_away(index) && shown {
            if self.page.is_none() {
                self.activate_in_tab(window, cx);
            } else if let Some(id) = self.last_active(self.tabs.active()) {
                // Under Home, which stays: the chords act on the tab on screen.
                self.active = id;
            }
        }
        cx.notify();
    }

    /// The tab holding `pane` back among the open tabs, if it was put away: an agent in it needs
    /// the user. The tab on screen stays.
    pub(in crate::workspace) fn bring_back_tab_of(&mut self, pane: PaneId) {
        if let Some(index) = self.tab_index_of_pane(pane) {
            self.tabs.bring_back(index);
        }
    }

    /// A put-away row picked: its tab back and on screen as it was, the pane active that was, a
    /// pane full-frame still so.
    pub(super) fn bring_back_shown(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tab_index_of_pane(pane) {
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
        }
        cx.notify();
    }

    /// The Put away group: its heading, which folds it, and a row per put-away tab. `tabs` holds
    /// each tab's panes, as the sidebar collected them.
    pub(super) fn away_rows(
        &self,
        tabs: &[Vec<PaneId>],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // As under Tabs: a tab with no pane has no row to show.
        // Nor a private workspace's in screenshot mode (#762).
        let away: Vec<usize> = (0..tabs.len())
            .filter(|&i| self.tabs.is_away(i) && !tabs[i].is_empty())
            .filter(|&i| !self.tab_left_out(i, cx))
            .collect();
        if away.is_empty() {
            return Vec::new();
        }
        let folded = self.sidebar.away_folded;
        let toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.sidebar.away_folded = !this.sidebar.away_folded;
            cx.notify();
        });
        let heading = group_heading("Put away", away.len(), folded, t).on_click(toggle);
        let mut rows = vec![heading.into_any_element()];
        if !folded {
            rows.extend(away.into_iter().map(|i| self.away_row(i, &tabs[i], t, cx)));
        }
        rows
    }

    /// A put-away tab's row, dim as a closed workspace's: its title, its panes' most urgent
    /// status and their count. A click brings it back.
    fn away_row(
        &self,
        index: usize,
        panes: &[PaneId],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let first = panes[0];
        let title = self.shown_tab_title(index, cx);
        let pulses: Vec<Option<PulseInfo>> =
            panes.iter().map(|&id| self.pulse_of(id, cx)).collect();
        let status = display::row_status(pulses.iter().map(Option::as_ref));
        let tail = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(dot(status, t.bg, t))
            .child(count(panes.len(), t));
        let row = div()
            .id(("away-row", index))
            .debug_selector(move || format!("away-row-{index}"))
            .flex_none()
            .h(px(30.0))
            .py(px(2.0))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.bring_back_shown(first, window, cx)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h_full()
                    .pl(px(6.0))
                    .pr(px(4.0))
                    .rounded(manifold_ui::rpx(7.0))
                    .cursor_pointer()
                    .text_size(px(tokens::UI_FONT_SM))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.text_dim))
                    .hover(|s| s.bg(hsla(t.hover)))
                    .child(div().flex_none().size(px(16.0)))
                    .child(cut_name(("away-title", index), title))
                    .child(tail),
            );
        let mut rows = self.with_menu(vec![row.into_any_element()], RowMenu::Away(first), cx);
        rows.pop().unwrap_or_else(|| div().into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::{PaneId, Tabs};
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;
    use manifold_pulse::{PulseInfo, Status};
    use manifold_ui::MenuItem;

    use super::super::RowMenu;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use crate::workspace::{Boot, Workspace};

    /// Tab 0 holds panes 1 and 2 side by side, tab 1 pane 3; tab 0 is on screen.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                (1..=3).map(|id| (id, PaneLaunch::default())).collect();
            let mut tabs = Tabs::new(&ids[..2], 1);
            tabs.open_tab(3, &ids[2].1);
            tabs.select(0);
            // Panes whose shells never started: what is looked at is their status, not output.
            let shells = ids
                .into_iter()
                .map(|(id, launch)| {
                    let none = || "none".to_owned();
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        manifold_core::theme_file::Palette::builtin(ThemeId::default()),
                    )
                    .unwrap();
                    (id, launch, shell)
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = Boot::Gone;
            ws
        });
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    fn put_away(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.put_away_tab_of(pane, window, cx)));
        draw(cx);
    }

    fn set_status(
        view: &Entity<Workspace>,
        id: PaneId,
        status: Status,
        cx: &mut VisualTestContext,
    ) {
        let info = PulseInfo { status, label: "x".into(), ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(info, cx));
        });
        draw(cx);
    }

    /// The labels of a row's menu, a greyed-out one in brackets.
    fn menu(view: &Entity<Workspace>, menu: RowMenu, cx: &mut VisualTestContext) -> Vec<String> {
        let items =
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.row_menu_items(&menu, false, cx)));
        let label = |item: &MenuItem| match item {
            MenuItem::Item { label, disabled: true, .. } => format!("({label})"),
            MenuItem::Item { label, .. } => label.to_string(),
            MenuItem::Separator => "-".to_owned(),
            _ => "?".to_owned(),
        };
        items.iter().map(label).collect()
    }

    /// WHEN a tab is put away THEN it leaves the open tabs and its panes keep running.
    #[gpui::test]
    fn a_put_away_tab_leaves_the_open_tabs_and_its_panes_run_on(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        draw(cx);
        assert!(cx.debug_bounds("pane-row-1").is_some(), "tab 0 lists its panes");
        assert!(menu(&view, RowMenu::Tab(1), cx).contains(&"Put away".to_owned()));
        put_away(&view, 1, cx);
        assert!(cx.debug_bounds("pane-row-1").is_none(), "still among the open tabs");
        assert!(cx.debug_bounds("away-row-0").is_some(), "not in Put away");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.tabs.is_away(0));
            assert_eq!(ws.tabs.active_index(), 1, "the open tab takes the screen");
            assert_eq!(ws.active, 3);
            // Nothing ended: the panes and their tab are all still there.
            assert!(ws.panes.contains_key(&1) && ws.panes.contains_key(&2));
            assert_eq!((ws.tabs.tab_of(1), ws.tabs.tab_of(2)), (Some(0), Some(0)));
        });
        // The last open tab stays: its Put away is greyed out and does nothing.
        assert!(menu(&view, RowMenu::Tab(3), cx).contains(&"(Put away)".to_owned()));
        put_away(&view, 3, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.active_index(), 1));
        assert_eq!(menu(&view, RowMenu::Away(1), cx), ["Bring back", "-", "Close tab"]);
    }

    /// Put away under Home: Home stays, and the chords act on a pane of the open tab.
    #[gpui::test]
    fn put_away_under_home_keeps_home_and_the_active_pane_on_screen(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        put_away(&view, 1, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_some(), "Home went");
            assert_eq!(ws.active, 3, "the active pane is in the put-away tab");
        });
    }

    /// WHEN an agent in a put-away tab comes to need you THEN the tab is back among the open tabs.
    #[gpui::test]
    fn a_put_away_tab_comes_back_when_its_agent_needs_you(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        put_away(&view, 1, cx);
        // Working and done want nothing of the user: it stays away.
        set_status(&view, 2, Status::Working, cx);
        set_status(&view, 2, Status::Done, cx);
        cx.update(|_, cx| assert!(view.read(cx).tabs.is_away(0), "back without being needed"));
        set_status(&view, 2, Status::Waiting, cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.tabs.is_away(0), "still put away");
            // Back in the list, not on the screen: what the user looks at stays.
            assert_eq!((ws.tabs.active_index(), ws.active), (1, 3));
        });
        assert!(cx.debug_bounds("pane-row-2").is_some(), "not among the open tabs");
        assert!(cx.debug_bounds("away-row-0").is_none());
    }

    /// WHEN the user picks a put-away tab THEN it is back as it was.
    #[gpui::test]
    fn a_picked_put_away_tab_is_back_as_it_was(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.maximize_pane(2, window, cx)));
        let before = cx.update(|_, cx| view.read(cx).tabs.tab(0).cloned());
        put_away(&view, 2, cx);
        let row = cx.debug_bounds("away-row-0").expect("its row is drawn");
        cx.simulate_click(row.center(), gpui::Modifiers::none());
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.tabs.is_away(0));
            assert_eq!(ws.tabs.active_index(), 0, "not on screen");
            assert_eq!(ws.tabs.tab(0).cloned(), before, "its layout changed");
            assert_eq!(ws.active, 2, "another pane is active");
            assert_eq!(ws.maximized_in_tab(), Some(2), "the full-frame pane is not");
        });
        assert!(cx.debug_bounds("away-row-0").is_none(), "still in Put away");
    }
}
