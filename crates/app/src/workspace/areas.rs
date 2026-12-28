//! The window's body under the title bar: the sidebar, the tab strip over the panes, and the right
//! panel in a row. The sidebar and the panel each have their state, drag and narrow-window rule
//! (`SidebarState`, `SidePanel`), and leave out what a pane shows meanwhile (#940). A page (Home, a
//! wizard) stands beside the sidebar, where the other two are otherwise.

use gpui::{
    AnyElement, Context, Div, Entity, MouseDownEvent, StyleRefinement, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::{self, Rect};
use trunkr_core::sidebar::{fit_side_columns, panel_over};
use trunkr_core::window_layout::Block;
use trunkr_ui::{chrome, hsla};

use super::parts::Part;
use super::side_panel::SideTab;
use super::tab_strip;
use super::{CARD_RADIUS, GUTTER, Workspace};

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
        let wide = Self::row_width(window);
        let across = self.panes_across();
        let keys = self.side.has_keys(window, cx);
        let over = self.side.over_at();
        self.side.lay_out(wide, sidebar, across, keys);
        if self.side.over_at() != over {
            // The agents' questions have their places already: the next frame gives them those beside
            // it.
            let workspace = cx.entity_id();
            window.on_next_frame(move |_, cx| cx.notify(workspace));
        }
        let panel = self.side.beside();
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
        let row = self.body_row(left, &t, cx);
        let Some(width) = self.side.shown_width() else {
            return row.child(column).into_any_element();
        };
        // Now, not as it draws: the tabs are told of this frame before that.
        let (_, shown) = self.side_tabs();
        self.side.drawn.insert(shown);
        if panel.is_some() {
            let area = self.cached_part(Part::SidePanel, own.w(px(right)), cx);
            let row = row.child(column).child(self.render_side_divider(&t, cx)).child(area);
            return row.into_any_element();
        }
        // Over the panes, under their tabs. A press beside it takes it away and does what it would.
        let column = column.capture_any_mouse_down(
            cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_over(window, cx)),
        );
        let room = Rect { x: 0.0, y: 0.0, w: middle, h: 1.0 };
        let panes = layout::rects(self.tabs.active(), room).into_iter();
        let starts = panes.map(|(_, at)| at.x).filter(|_| across > 1);
        let width = panel_over(middle, width, starts);
        let area = self.cached_part(Part::SidePanel, own.w_full().h_full(), cx);
        let over = div()
            .absolute()
            .top(px(tab_strip::HEIGHT))
            .right(px(GUTTER))
            .bottom(px(GUTTER))
            .w(px(width))
            .occlude()
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .border(trunkr_ui::line())
            .border_color(hsla(t.border))
            .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
            .child(area)
            .child(self.track_over(cx));
        row.relative().child(column).child(over).into_any_element()
    }

    /// The body while `page` shows: beside the sidebar, over the strip, the panes and the panel;
    /// the introduction over the sidebar too.
    pub(super) fn render_page_body(
        &mut self,
        page: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        self.side.under_page();
        // The introduction has the whole body: nothing beside it asks for a click.
        if self.on_first_steps() {
            return div().flex_1().min_h(px(0.0)).child(page).into_any_element();
        }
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

    /// The body is the sidebar and the panel at their own widths with the panes between them, and the
    /// strip over the panes alone.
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
        assert_eq!(f32::from(right.size.width), 340.0);
        assert!(left.right() < panes.left() && panes.right() < right.left());
        assert_eq!(f32::from(right.right()), 1400.0 - GUTTER);
        let strip = at("area-strip", cx);
        assert_eq!((strip.left(), strip.right()), (panes.left(), panes.right()));
        assert_eq!((strip.top(), strip.bottom()), (left.top(), panes.top()));
        // Narrower than the columns want: the panel gives way, and the pane keeps its 280.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.sidebar.dragged = Some(400.0);
                ws.side.set_width_for_test(500.0);
            })
        });
        cx.simulate_resize(size(px(1100.0), px(900.0)));
        draw(cx);
        let (left, panes) = (at("area-left", cx), at("area-panes", cx));
        assert_eq!((f32::from(left.size.width), f32::from(panes.size.width)), (400.0, 280.0));
        assert_eq!(f32::from(at("area-right", cx).size.width), 1100.0 - 4.0 * GUTTER - 680.0);
    }

    /// Where a pane would get under 280 the panel steps aside; one the user opens there lies over
    /// the panes, which keep all their room, and goes with Esc or a press beside it, not with one
    /// on it.
    #[gpui::test]
    fn a_panel_without_room_lies_over_the_panes(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.sidebar.dragged = Some(400.0);
                ws.side.show(SideTab::Files);
            })
        });
        draw(cx);
        at("area-right", cx);
        cx.simulate_resize(size(px(900.0), px(900.0)));
        draw(cx);
        assert!(cx.debug_bounds("area-right").is_none(), "it covers the panes by itself");
        let alone = at("area-panes", cx);
        let show = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
            draw(cx);
            let panel = at("area-right", cx);
            assert_eq!(at("area-panes", cx), alone, "the panes gave way");
            assert!(panel.left() > alone.left() && panel.right() <= alone.right(), "{panel:?}");
            assert!(panel.top() >= at("area-strip", cx).bottom(), "it covers the tabs");
            panel
        };
        let panel = show(cx);
        cx.simulate_click(
            panel.bottom_right() - gpui::point(px(30.0), px(30.0)),
            Default::default(),
        );
        draw(cx);
        at("area-right", cx);
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("area-right").is_none(), "Esc left it there");
        show(cx);
        let beside = gpui::point(alone.left() + px(10.0), alone.center().y);
        cx.simulate_click(beside, Default::default());
        draw(cx);
        assert!(cx.debug_bounds("area-right").is_none(), "a press beside it left it there");
        // It comes back with its room.
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        draw(cx);
        let panel = at("area-right", cx);
        assert!(at("area-panes", cx).right() < panel.left(), "it lies over them: {panel:?}");
    }

    /// The keyboard in the panel holds it: where its room goes under what is typed there, an agent's
    /// new pane say, it lies over the panes instead of handing the rest of the words to a terminal.
    #[gpui::test]
    fn a_panel_typed_into_stays_without_its_room(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.sidebar.dragged = Some(400.0);
                ws.go_to_panel(&crate::workspace::GoToPanel, window, cx);
            })
        });
        draw(cx);
        let keys = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.read(cx).side.has_keys(window, cx))
        };
        assert!(keys(cx));
        cx.simulate_resize(size(px(900.0), px(900.0)));
        draw(cx);
        cx.run_until_parked();
        at("area-right", cx);
        assert!(keys(cx), "the keyboard left the panel");
    }

    /// A panel the user opened over the panes is there again after what had the row alone, a
    /// document or a maximized pane, gave it back.
    #[gpui::test]
    fn a_panel_opened_over_the_panes_outlasts_a_document(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.simulate_resize(size(px(1000.0), px(900.0)));
        let lay_out = |across: usize, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, _| {
                    ws.side.lay_out(1000.0, Some(260.0), across, false);
                    (ws.side.visible_for_test(), ws.side.beside().is_some())
                })
            })
        };
        assert_eq!(lay_out(3, cx), (false, false));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        assert_eq!(lay_out(3, cx), (true, false), "over the panes");
        assert_eq!(lay_out(1, cx), (true, true), "beside the document");
        assert_eq!(lay_out(3, cx), (true, false), "gone with the document");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_over(window, cx)));
        assert_eq!(lay_out(3, cx), (false, false));
        lay_out(1, cx);
        assert_eq!(lay_out(3, cx), (false, false), "closed by the user, it stays so");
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
        // Room for the panel beside three panes.
        cx.simulate_resize(size(px(1600.0), px(900.0)));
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
