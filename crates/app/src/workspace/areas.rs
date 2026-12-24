//! The window's body under the title bar: the sidebar, the panes and the right panel in a row. The
//! sidebar and the panel each have their state, drag and narrow-window rule (`SidebarState`,
//! `SidePanel`), and leave out what a pane shows meanwhile (#940).

use gpui::{AnyElement, Context, Div, Entity, Window, div, prelude::*, px};
use manifold_core::sidebar::fit_side_columns;
use manifold_core::window_layout::Block;
use manifold_ui::{chrome, motion};

use super::side_panel::SideTab;
use super::{GUTTER, Workspace};

impl Workspace {
    /// `tab` shown in the panel, in a narrow window too. Nothing while a pane shows it (#940).
    pub(super) fn show_tab(&mut self, tab: SideTab) {
        if self.block_pane_of(tab.block()).is_none() {
            self.side.show(tab);
        }
    }

    /// The body, with `panes` between the sidebar and the panel.
    pub(super) fn render_body(
        &mut self,
        panes: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let tabs: Vec<SideTab> = SideTab::ALL
            .into_iter()
            .filter(|tab| self.block_pane_of(tab.block()).is_none())
            .collect();
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width);
        let panel = self.side.shown_width().filter(|_| !tabs.is_empty());
        let (left, right) = fit_side_columns(Self::row_width(window), sidebar, panel, GUTTER);
        let mut row = div().flex_1().min_h(px(0.0)).flex().px(px(GUTTER)).pb(px(GUTTER));
        // Both fade in when they are shown (`#sidebar`, `#knowledge-panel`).
        if sidebar.is_some() {
            let area = self.render_sidebar(cx).debug_selector(|| "area-left".into());
            let area = area.flex_none().w(px(left));
            row = row
                .child(motion::fade_in(area, "sidebar", cx))
                .child(self.render_sidebar_divider(&t, cx));
        }
        let panes = panes.debug_selector(|| "area-panes".into());
        row = row.child(panes.flex_1().min_w(px(0.0)).min_h(px(0.0)));
        if panel.is_some() {
            let area = self.render_side_panel(&tabs, &t, cx).debug_selector(|| "area-right".into());
            let area = area.flex_none().w(px(right));
            row = row.child(self.render_side_divider(&t, cx)).child(motion::fade_in(
                area,
                "side-panel",
                cx,
            ));
        }
        row.into_any_element()
    }

    /// The Office's and the SFTP browser's views in the main window, made the first frame a pane
    /// shows them (#940), in a tab at the back as well, and gone, with what they hold open, once
    /// none does: the browser's not while a file there has unsaved changes (which the quit names)
    /// or a transfer waits to ask about a taken name.
    pub(super) fn make_block_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle() != self.main_window {
            return;
        }
        let office = self.pane_shows(Block::Office);
        let sftp = self.pane_shows(Block::Sftp);
        if !office {
            self.office_view = None;
        }
        if !sftp && self.sftp_view.as_ref().is_some_and(|v| v.read(cx).can_go(cx)) {
            self.sftp_view = None;
        }
        let Some(main) = window.window_handle().downcast::<Workspace>() else { return };
        if self.office_view.is_none() && office {
            let workspace = cx.entity();
            let office = cx.new(|cx| super::office::Office::new(workspace, main, true, window, cx));
            self.office_view = Some(office);
        }
        if self.sftp_view.is_none() && sftp {
            let workspace = cx.entity().downgrade();
            let make = |window: &mut Window, cx: &mut Context<crate::sftp::SftpWindow>| {
                crate::sftp::SftpWindow::new(workspace, None, true, window, cx)
            };
            self.sftp_view = Some(cx.new(|cx| make(window, cx)));
        }
    }

    /// The SFTP browser a pane of the main window shows (#940).
    pub(crate) fn sftp_view(&self) -> Option<Entity<crate::sftp::SftpWindow>> {
        self.sftp_view.clone()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, size};
    use manifold_core::layout::Tabs;
    use manifold_core::session::Tab;
    use serde_json::json;

    /// A window 1400 × 900 of two tabs of agent panes (no shell): a plain one, then one of the
    /// saved workspace `w1`.
    pub(in crate::workspace) fn window(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let saved = json!([{"id": "w1", "name": "Proj", "rootCwd": "/x"}]);
        file.config.insert("workspaces".into(), saved);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = |title: &str, leaf: &str, workspace: Option<&str>| Tab {
            title: title.into(),
            tree: json!({"type": "leaf", "id": leaf, "acp": {}}),
            workspace_id: workspace.map(Into::into),
            open_root: None,
        };
        let tabs = vec![tab("Plain", "pane-1", None), tab("Proj", "pane-2", Some("w1"))];
        let tabs = Tabs::from_session(tabs, 0, 1).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::new(tabs, vec![], launcher, false, window, cx);
            // The boot screen's fade waits on a timer the test clock never runs: gone at once.
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        draw(cx);
        (view, cx)
    }

    pub(in crate::workspace) fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    pub(in crate::workspace) fn at(id: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"))
    }

    /// The body is the sidebar at its 220, the panes, the panel at its 300, left to right.
    #[gpui::test]
    fn the_body_is_sidebar_panes_and_panel(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.visible = true;
                ws.side.show(SideTab::Files);
                cx.notify();
            })
        });
        draw(cx);
        let (left, panes) = (at("area-left", cx), at("area-panes", cx));
        let right = at("area-right", cx);
        assert_eq!(f32::from(left.origin.x), GUTTER);
        assert_eq!(f32::from(left.size.width), 220.0);
        assert_eq!(f32::from(right.size.width), 300.0);
        assert!(left.right() < panes.left() && panes.right() < right.left());
        assert_eq!(f32::from(right.right()), 1400.0 - GUTTER);
        // Narrower than the columns want: they give way as `fit_side_columns` has them, which the
        // dividers' drags use too.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.width = 400.0));
        cx.simulate_resize(size(px(900.0), px(900.0)));
        draw(cx);
        let row = 900.0 - 2.0 * GUTTER;
        let (sidebar, panel) =
            manifold_core::sidebar::fit_side_columns(row, Some(400.0), Some(300.0), GUTTER);
        assert!(panel < 300.0, "nothing gave way at 900");
        let (left, right) = (at("area-left", cx), at("area-right", cx));
        assert!((f32::from(left.size.width) - sidebar).abs() < 0.5, "{left:?} vs {sidebar}");
        assert!((f32::from(right.size.width) - panel).abs() < 0.5, "{right:?} vs {panel}");
    }

    /// #940: what a pane shows takes no room in the panel: its tab goes meanwhile, and the panel
    /// with the last one.
    #[gpui::test]
    fn the_panel_leaves_out_what_panes_show(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        let open = |block: Block, cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(block, window, cx)));
            draw(cx);
        };
        open(Block::Files, cx);
        assert!(cx.debug_bounds("side-tab-files").is_none(), "its tab stays");
        at("side-tab-memory", cx);
        open(Block::Memory, cx);
        open(Block::Activity, cx);
        assert!(cx.debug_bounds("area-right").is_none(), "a panel of nothing");
    }
}
