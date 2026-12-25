//! The window's body under the title bar: the sidebar, the tab strip over the panes, and the right
//! panel in a row. The sidebar and the panel each have their state, drag and narrow-window rule
//! (`SidebarState`, `SidePanel`), and leave out what a pane shows meanwhile (#940). A page (Home, a
//! wizard) stands beside the sidebar, where the other two are otherwise.

use gpui::{AnyElement, Context, Div, Entity, StyleRefinement, Window, div, prelude::*, px};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::sidebar::fit_side_columns;
use trunkr_core::window_layout::Block;
use trunkr_ui::chrome;

use super::parts::Part;
use super::side_panel::SideTab;
use super::tab_strip;
use super::{GUTTER, Workspace};

impl Workspace {
    /// `tab` shown in the panel, in a narrow window too. Nothing while a pane shows it (#940).
    pub(super) fn show_tab(&mut self, tab: SideTab) {
        if !self.in_pane(tab) {
            self.side.show(tab);
        }
    }

    /// Whether a pane draws what `tab` shows (#940).
    pub(super) fn in_pane(&self, tab: SideTab) -> bool {
        tab.block().is_some_and(|block| self.block_pane_of(block).is_some())
    }

    /// The body, with `panes` under the tab strip between the sidebar and the panel.
    pub(super) fn render_body(
        &mut self,
        panes: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width());
        let panel = self.side.shown_width();
        let wide = Self::row_width(window);
        let (left, right) = fit_side_columns(wide, sidebar, panel, GUTTER);
        let beside = |shown: bool, width: f32| if shown { width + GUTTER } else { 0.0 };
        let middle = wide - beside(sidebar.is_some(), left) - beside(panel.is_some(), right);
        self.strip_width = middle;
        let own = StyleRefinement::default().flex_none();
        let at = own.clone().w_full().h(px(tab_strip::HEIGHT));
        let strip = self.cached_part(Part::Strip, at, cx);
        let panes = panes.debug_selector(|| "area-panes".into());
        let column = div().flex_1().min_w(px(0.0)).min_h(px(0.0)).flex().flex_col();
        let column = column.child(strip).child(panes.flex_1().min_w(px(0.0)).min_h(px(0.0)));
        let mut row = self.body_row(left, &t, cx).child(column);
        if panel.is_some() {
            // Now, not as it draws: the tabs are told of this frame before that.
            let (_, shown) = self.side_tabs();
            self.side.drawn.insert(shown);
            let area = self.cached_part(Part::SidePanel, own.w(px(right)), cx);
            row = row.child(self.render_side_divider(&t, cx)).child(area);
        }
        row.into_any_element()
    }

    /// The body while `page` shows: beside the sidebar, over the strip, the panes and the panel.
    pub(super) fn render_page_body(
        &mut self,
        page: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width());
        let wide = Self::row_width(window);
        let (left, _) = fit_side_columns(wide, sidebar, None, GUTTER);
        let width = if sidebar.is_some() { wide - left - GUTTER } else { wide };
        self.home.update(cx, |home, _| home.width = width);
        if let Some(library) = &self.library {
            library.update(cx, |library, _| library.width = width);
        }
        let page = div().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(page);
        self.body_row(left, &t, cx).child(page).into_any_element()
    }

    /// The body's row, with the sidebar in it while it shows, `left` wide.
    fn body_row(&mut self, left: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let row = div().flex_1().min_h(px(0.0)).flex().px(px(GUTTER)).pb(px(GUTTER));
        if !self.sidebar.visible {
            return row;
        }
        let own = StyleRefinement::default().flex_none().w(px(left));
        let area = self.cached_part(Part::Sidebar, own, cx);
        row.child(area).child(self.render_sidebar_divider(t, cx))
    }

    /// The SFTP browser's view in the main window, made the first frame a pane shows it (#940), in
    /// a tab at the back as well, and gone, with what it holds open, once none does: not while a
    /// file there has unsaved changes (which the quit names) or a transfer waits to ask about a
    /// taken name.
    pub(super) fn make_block_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle() != self.main_window {
            return;
        }
        let sftp = self.pane_shows(Block::Sftp);
        if !sftp && self.sftp_view.as_ref().is_some_and(|v| v.read(cx).can_go(cx)) {
            self.sftp_view = None;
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
    use serde_json::json;
    use trunkr_core::layout::Tabs;
    use trunkr_core::session::Tab;

    /// A window 1400 × 900 of two tabs of browser panes (no shell): a plain one, then one of the
    /// saved workspace `w1`.
    pub(in crate::workspace) fn window(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let saved = json!([{"id": "w1", "name": "Proj", "rootCwd": "/x"}]);
        file.config.insert("workspaces".into(), saved);
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = |title: &str, leaf: &str, workspace: Option<&str>| Tab {
            title: title.into(),
            tree: json!({"type": "leaf", "id": leaf, "browser": {"url": ""}}),
            workspace_id: workspace.map(Into::into),
            open_root: None,
            place: None,
        };
        let tabs = vec![tab("Plain", "pane-1", None), tab("Proj", "pane-2", Some("w1"))];
        let tabs = Tabs::from_session(tabs, 0).unwrap();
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

    /// The body is the sidebar at its own width, the panes, the panel at its 300, left to right, and
    /// the strip over the panes alone.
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
        assert_eq!(f32::from(left.size.width), 288.0);
        assert_eq!(f32::from(right.size.width), 300.0);
        assert!(left.right() < panes.left() && panes.right() < right.left());
        assert_eq!(f32::from(right.right()), 1400.0 - GUTTER);
        let strip = at("area-strip", cx);
        assert_eq!((strip.left(), strip.right()), (panes.left(), panes.right()));
        assert_eq!((strip.top(), strip.bottom()), (left.top(), panes.top()));
        // Narrower than the columns want: they give way as `fit_side_columns` has them, which the
        // dividers' drags use too.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.dragged = Some(400.0)));
        cx.simulate_resize(size(px(900.0), px(900.0)));
        draw(cx);
        let row = 900.0 - 2.0 * GUTTER;
        let (sidebar, panel) =
            trunkr_core::sidebar::fit_side_columns(row, Some(400.0), Some(300.0), GUTTER);
        assert!(panel < 300.0, "nothing gave way at 900");
        let (left, right) = (at("area-left", cx), at("area-right", cx));
        assert!((f32::from(left.size.width) - sidebar).abs() < 0.5, "{left:?} vs {sidebar}");
        assert!((f32::from(right.size.width) - panel).abs() < 0.5, "{right:?} vs {panel}");
    }

    /// A page stands beside the sidebar, over the strip, the panes and the panel; a click on a row
    /// of the sidebar leaves it.
    #[gpui::test]
    fn a_page_keeps_the_sidebar(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.visible = true;
                ws.side.show(SideTab::Files);
                ws.show_home(window, cx);
            })
        });
        draw(cx);
        let (left, page) = (at("area-left", cx), at("area-page", cx));
        assert_eq!(page.left() - left.right(), px(GUTTER));
        assert_eq!(f32::from(page.right()), 1400.0 - GUTTER);
        assert_eq!((page.top(), page.bottom()), (left.top(), left.bottom()));
        for gone in ["area-strip", "area-panes", "area-right"] {
            assert!(cx.debug_bounds(gone).is_none(), "{gone} is under a page");
        }
        let row = at("tab-row-0", cx).center();
        cx.simulate_click(row, gpui::Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds("area-page").is_none(), "the page stayed");
        at("area-strip", cx);
    }

    /// #940: what a pane shows takes no room in the panel: its tab goes meanwhile. Git stays: no
    /// pane shows it.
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
        assert!(cx.debug_bounds("side-tab-memory").is_none(), "its tab stays");
        at("side-tab-git", cx);
    }
}
