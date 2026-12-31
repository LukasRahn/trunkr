//! The parts of the window chrome drawn as cached views of their own (#226): each pane's card,
//! the title bar, the sidebar, the tab strip and the right panel. gpui never caches the root view,
//! so without them every frame of the window laid out every card's header and every row again, also
//! a frame that only moved one blinking line.
//!
//! A part draws from the workspace, so every notify of the workspace draws every part again,
//! as before. Only two kinds of frame leave the other parts as they were: a blink step, which
//! notifies just the parts it moves, and a pane's own notify (its output), which reaches its
//! card alone, the card being the pane view's parent.
//!
//! So a part draws nothing of an entity that is no view in it, unless a change of that one
//! notifies the workspace or a view in the part: gpui would draw the window, and the part as it
//! was. A fade goes inside the part: a cached view is painted again at the opacity it had.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Div, Entity, Render, StyleRefinement, WeakEntity, Window, div, prelude::*,
};
use trunkr_core::layout::PaneId;
use trunkr_ui::{chrome, motion};

use super::Workspace;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Card(PaneId),
    TitleBar,
    Sidebar,
    Strip,
    SidePanel,
}

pub(super) struct PartView {
    workspace: WeakEntity<Workspace>,
    part: Part,
    /// How often it was drawn, for the tests.
    #[cfg(test)]
    pub(super) draws: usize,
}

impl Render for PartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.draws += 1;
        }
        let part = self.part;
        // A press on a button in here leaves the keyboard where it is too, in a terminal mostly.
        // A field takes it itself.
        fn keeps_keys(area: Div) -> Div {
            area.capture_any_mouse_down(|_, window, _| window.prevent_default())
        }
        let drawn = self.workspace.update(cx, |ws, cx| match part {
            Part::Card(id) => ws.render_card(id, cx),
            Part::TitleBar => {
                let t = *chrome(cx);
                ws.render_title_bar(&t, window, cx).into_any_element()
            }
            Part::Sidebar => {
                let area = keeps_keys(ws.render_sidebar(cx)).debug_selector(|| "area-left".into());
                area.size_full().into_any_element()
            }
            Part::Strip => {
                let t = *chrome(cx);
                keeps_keys(ws.render_tab_strip(&t, window, cx)).into_any_element()
            }
            // Beside the panes it slides in, as the sidebar does (`gliding`); over them it fades in.
            Part::SidePanel => {
                let t = *chrome(cx);
                let area = keeps_keys(ws.render_side_panel(&t, cx));
                let area = area.debug_selector(|| "area-right".into());
                match ws.side.shown_width().is_some() && ws.side.beside().is_none() {
                    true => motion::fade_in(area.size_full(), "side-panel", cx).into_any_element(),
                    false => area.size_full().into_any_element(),
                }
            }
        });
        drawn.unwrap_or_else(|_| div().into_any_element())
    }
}

/// The parts, each made when it is first drawn.
#[derive(Default)]
pub(super) struct Parts {
    pub(super) views: HashMap<Part, Entity<PartView>>,
    /// How often the window drew the workspace, for the tests.
    #[cfg(test)]
    pub(super) frames: usize,
}

impl Workspace {
    /// `part` as a cached view laid out at `style`, which must be its root's own size: a cached
    /// view is not measured. No window control area inside a part: gpui does not replay those
    /// when it reuses the view, so the window would stop answering to them (#248).
    pub(super) fn cached_part(
        &mut self,
        part: Part,
        style: StyleRefinement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let workspace = cx.weak_entity();
        let view = self.parts.views.entry(part).or_insert_with(|| {
            cx.new(|_| PartView {
                workspace,
                part,
                #[cfg(test)]
                draws: 0,
            })
        });
        view.clone().cached(style).into_any_element()
    }

    /// The workspace changed: every part is drawn again.
    pub(super) fn notify_parts(&self, cx: &mut Context<Self>) {
        for view in self.parts.views.values() {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Only `part` is drawn again, if it is drawn at all.
    pub(super) fn notify_part(&self, part: Part, cx: &mut Context<Self>) {
        if let Some(view) = self.parts.views.get(&part) {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// The cards of panes that are gone go too.
    pub(super) fn retain_parts(&mut self) {
        let panes = &self.panes;
        self.parts.views.retain(|part, _| match part {
            Part::Card(id) => panes.contains_key(id),
            Part::TitleBar | Part::Sidebar | Part::Strip | Part::SidePanel => true,
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use crate::pulse::PulseSettings;
    use async_channel::Sender;
    use gpui::{TestAppContext, VisualTestContext, px, size};
    use serde_json::json;
    use std::time::Duration;
    use trunkr_core::layout::Tabs;
    use trunkr_core::session::Tab;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_pulse::state::AgentState;
    use trunkr_term::{Before, Terminal};

    /// Terminal 1 in the tab in front and terminal 2 in the one behind it, and what wakes each
    /// after output.
    pub(in crate::workspace) fn two_tabs(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, [Sender<()>; 2], &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
            cx.set_global(PulseSettings(json!({"enabled": true})));
            motion::set(cx, motion::Motion { mode: motion::Mode::On, ..Default::default() });
        });
        cx.executor().allow_parking();
        let tab = |leaf: &str| Tab {
            title: String::new(),
            tree: json!({"type": "leaf", "id": leaf}),
            workspace_id: None,
            open_root: None,
            place: None,
        };
        let tabs = Tabs::from_session(vec![tab("pane-1"), tab("pane-2")], 0).unwrap();
        let (wakes, shells): (Vec<_>, Vec<_>) = (1..=2)
            .map(|id| {
                let (wake, woken) = async_channel::bounded(1);
                let theme = *trunkr_core::palette::ThemeId::default().terminal();
                let none = (Before::default(), Vec::new());
                let terminal = Terminal::printed_on(none.0, none.1, theme, wake.clone()).unwrap();
                (wake, (id, PaneLaunch::default(), Shell::attached_for_test(terminal, woken)))
            })
            .unzip();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, _| window.record_painted_text(true));
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        cx.run_until_parked();
        (view, wakes.try_into().unwrap(), cx)
    }

    /// Terminal `id` prints `text`.
    pub(in crate::workspace) fn print(
        view: &Entity<Workspace>,
        wakes: &[Sender<()>; 2],
        id: PaneId,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|_, cx| view.read(cx).panes[&id].view.read(cx).feed_output(text.as_bytes()));
        let _ = wakes[id as usize - 1].try_send(());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
    }

    /// The tab of terminal `id` comes to the front.
    pub(in crate::workspace) fn show_tab_of(
        view: &Entity<Workspace>,
        id: PaneId,
        cx: &mut VisualTestContext,
    ) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(id, window, cx)));
        cx.run_until_parked();
    }

    /// How often the window drew the workspace, and how often `parts`.
    fn draws<const N: usize>(
        view: &Entity<Workspace>,
        parts: [Part; N],
        cx: &mut VisualTestContext,
    ) -> (usize, [usize; N]) {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let of = |part| ws.parts.views.get(&part).map_or(0, |view| view.read(cx).draws);
            (ws.parts.frames, parts.map(of))
        })
    }

    fn shows(text: &str, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| window.painted_text().iter().any(|line| line.text.contains(text)))
    }

    /// What a terminal nobody sees prints draws nothing, but what it tells is heard; shown
    /// again, it has its newest text.
    #[gpui::test]
    fn a_hidden_terminals_output_draws_nothing(cx: &mut TestAppContext) {
        let (view, wakes, cx) = two_tabs(cx);
        let before = draws(&view, [], cx);
        print(&view, &wakes, 1, "in front\r\n", cx);
        assert!(draws(&view, [], cx) > before && shows("in front", cx), "it is not drawn at all");

        // Its first output ends the start's screen, and is over.
        print(&view, &wakes, 2, "hello\r\n", cx);
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        let before = draws(&view, [], cx);
        for line in 0..5 {
            print(&view, &wakes, 2, &format!("line {line}\r\n"), cx);
        }
        assert_eq!(draws(&view, [], cx), before, "its output drew the window");
        let state = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).pane_state(2, cx));
        assert_eq!(state(cx), None);
        print(&view, &wakes, 2, "\x1b]0;\u{280b} shop\x07", cx);
        assert_eq!(state(cx), Some(AgentState::Working), "its title was not heard");
        assert!(draws(&view, [], cx) > before, "nor drawn in its row");

        assert!(!shows("line 4", cx));
        show_tab_of(&view, 2, cx);
        assert!(shows("line 4", cx), "an old picture of it");
        print(&view, &wakes, 2, "line 5\r\n", cx);
        assert!(shows("line 5", cx), "its output is not drawn any more");
    }

    /// The output of a terminal on screen draws its card alone, not the sidebar, the strip,
    /// the panel or the title bar.
    #[gpui::test]
    fn output_draws_its_own_card_alone(cx: &mut TestAppContext) {
        let (view, wakes, cx) = two_tabs(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.side.show(crate::workspace::side_panel::SideTab::Files);
                cx.notify();
            })
        });
        // Its first output ends what waits for one, and is over.
        print(&view, &wakes, 1, "first\r\n", cx);
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        let rest = [Part::TitleBar, Part::Sidebar, Part::Strip, Part::SidePanel];
        let (_, before) = draws(&view, rest, cx);
        assert!(before.iter().all(|&draws| draws > 0), "{before:?}: one is not on screen");
        let (_, [card]) = draws(&view, [Part::Card(1)], cx);
        print(&view, &wakes, 1, "second\r\n", cx);
        assert!(draws(&view, [Part::Card(1)], cx).1[0] > card && shows("second", cx));
        assert_eq!(draws(&view, rest, cx).1, before);
    }
}
