//! What a header button of a block does (#940, the item's `open`): show the block where the
//! layout placed it, drop it down over the panes under the button, or open its window. A dropped
//! block (Memory, Files, the prompts, the workspaces) is the same view as where a layout places
//! it: one view per block in the window. It goes on a click outside it, Esc, a second click on
//! its button, and once a layout gives it a place.

use gpui::{AnyElement, App, Context, MouseDownEvent, Pixels, Point, Window, div, prelude::*, px};
use manifold_core::chrome::ChromeTheme;
use manifold_core::window_layout::{Block, HeaderItem, Kind, Open, Place};
use schemars::JsonSchema;
use serde::Deserialize;

use super::Workspace;
use super::side_panel::SideTab;
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// A header button's click on `block` (`--actions workspace::ShowBlock={"block":"memory"}`): as
/// the header's item for it says, else as the block does by default.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = workspace)]
pub struct ShowBlock {
    pub block: String,
}

/// The drop-down's size, at most; a small window gets less.
const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 560.0;
const MARGIN: f32 = 8.0;
/// How far from the pointer a button's edge is, about: the drop-down lines up with it.
const HALF_BUTTON: f32 = 14.0;

/// A block dropped down under its button.
pub(super) struct Dropped {
    block: Block,
    /// Where the pointer was at the click: under it, the button.
    at: Point<Pixels>,
}

impl Dropped {
    /// `block` at the window's right edge: shown by something else than its button (a path
    /// clicked in a pane shows Files).
    pub(super) fn right(block: Block) -> Dropped {
        Dropped { block, at: gpui::point(px(f32::MAX / 4.0), px(0.0)) }
    }
}

impl Workspace {
    pub(super) fn show_block_action(
        &mut self,
        action: &ShowBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = Block::from_id(&action.block) else {
            log::error!("workspace::ShowBlock: there is no block {:?}", action.block);
            return;
        };
        let place = self.layout.header.iter().find_map(|item| match item {
            HeaderItem::Block(place) if place.block == block => Some(place.clone()),
            _ => None,
        });
        self.press_block(&place.unwrap_or_else(|| Place::of(block)), window, cx);
    }

    /// A header button's click: its block where the layout placed it (a second click while it
    /// shows hides its node), dropped down, or its window. A block with a view of its own (Memory,
    /// Files, the prompts, the workspaces) drops down only while it has no place: one view each.
    pub(super) fn press_block(
        &mut self,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let block = &place.block;
        // A pane shows it: that pane becomes the active one.
        if let Some(pane) = self.block_pane_of(block) {
            self.activate(pane, window, cx);
            return;
        }
        let open = place.open_now();
        let view =
            matches!(block, Block::Memory | Block::Files | Block::Prompts | Block::Workspaces);
        if (open == Open::Place || view) && self.placed(block, window) {
            self.dropped_shut = None;
            if self.block_shown(block, cx) {
                self.hide_placed(block, window, cx);
            } else if self.layout_id.is_some() {
                self.place_block(block, window, cx);
            } else if let Some(tab) = SideTab::of_block(block) {
                self.side.show(tab);
            } else {
                self.toggle_sidebar(&super::ToggleSidebar, window, cx);
            }
            cx.notify();
            return;
        }
        match block {
            Block::Office if open == Open::Window => self.open_office_window(window, cx),
            Block::Sftp if open == Open::Window => self.open_sftp_window(None, window, cx),
            Block::Office => self.open_office(&super::office::OpenOffice, window, cx),
            Block::Sftp => self.open_sftp(&crate::sftp::OpenSftp, window, cx),
            Block::Activity => self.open_activity_list(window.mouse_position(), window, cx),
            Block::Forwards => {
                self.port_forwards_menu(&crate::port_forward::PortForwardsMenu, window, cx)
            }
            Block::Smoke => self.open_smoke_checks(&super::OpenSmokeChecks, window, cx),
            Block::Account => super::sidebar::account_dropdown(window.mouse_position(), window, cx),
            Block::Memory | Block::Files | Block::Prompts | Block::Workspaces => {
                self.drop_down(block.clone(), window, cx)
            }
            _ => {}
        }
    }

    /// `block` has a place in this window's layout (the default's sidebar and panel too): in a
    /// layout file, one its body draws (a stack draws only the tabs, the workspaces and the
    /// account).
    fn placed(&self, block: &Block, window: &Window) -> bool {
        let file = self.layout_id.is_some();
        window.window_handle() == self.main_window
            && if file { self.body_draws(block) } else { self.layout.places(block) }
    }

    /// The node that holds `block` hidden: a layout file's by its run, the default's by the
    /// sidebar's or the panel's own toggle.
    fn hide_placed(&mut self, block: &Block, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout_id.is_some() {
            return self.hide_block(block);
        }
        let layout = self.layout.clone();
        match layout.way_to(block).last().and_then(|node| node.id.as_deref()) {
            Some("left") => self.toggle_sidebar(&super::ToggleSidebar, window, cx),
            Some("right") => self.toggle_side_panel(&super::ToggleSidePanel, window, cx),
            _ => {}
        }
    }

    /// Every node on the way to `block` is shown, a tabs node on its tab, a drawer out.
    fn block_shown(&self, block: &Block, cx: &App) -> bool {
        let layout = self.layout.clone();
        let way = layout.way_to(block);
        !way.is_empty()
            && self.drawer_out(&layout, block) != Some(false)
            && way.iter().all(|node| {
                self.node_shown(node)
                    && match &node.kind {
                        // A mod's tab lies over the node with Activity (#941): its tabs are not
                        // shown while it does. A mod the layout places has none (#1198).
                        Kind::Tabs(places) => {
                            let mod_tab = self.side.mod_tab.as_ref();
                            let under_mod = mod_tab
                                .is_some_and(|id| !super::side_panel::placed_mod(&layout, id, cx))
                                && places.iter().any(|p| p.block == Block::Activity);
                            !under_mod
                                && self.shown_side_tab(node, places) == SideTab::of_block(block)
                        }
                        _ => true,
                    }
            })
    }

    /// `block` dropped down under the pointer, or closed again by its button.
    fn drop_down(&mut self, block: Block, window: &Window, cx: &mut Context<Self>) {
        let at = window.mouse_position();
        // The press on the button closed it already (a click outside): this click is its second.
        let shut = self.dropped_shut.take();
        let again = |b: &Block, p: Point<Pixels>| {
            let (dx, dy) = (f32::from(p.x - at.x), f32::from(p.y - at.y));
            *b == block && dx.abs() + dy.abs() < 4.0
        };
        if self.dropped.as_ref().is_some_and(|d| d.block == block)
            || shut.is_some_and(|(b, p)| again(&b, p))
        {
            self.dropped = None;
        } else {
            self.dropped = Some(Dropped { block, at });
        }
        cx.notify();
    }

    /// Esc closes the drop-down first.
    pub(super) fn close_dropped(&mut self, cx: &mut Context<Self>) -> bool {
        self.dropped_shut = None;
        let open = self.dropped.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// The dropped block over the panes, under its button.
    pub(super) fn render_dropped(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let block = self.dropped.as_ref()?.block.clone();
        // A layout that places it, or a pane, shows it now: never two of it on screen.
        if self.placed(&block, window) || self.block_pane_of(&block).is_some() {
            self.dropped = None;
            return None;
        }
        let x = f32::from(self.dropped.as_ref()?.at.x);
        let view = window.viewport_size();
        let (w, h) = (f32::from(view.width), f32::from(view.height));
        let width = WIDTH.min(w - 2.0 * MARGIN).max(0.0);
        // Right edges in line for a button on the right, as the tools' menus hang.
        let left = if x > w / 2.0 { x + HALF_BUTTON - width } else { x - HALF_BUTTON };
        let left = left.clamp(MARGIN, (w - width - MARGIN).max(MARGIN));
        let top = TITLE_BAR_HEIGHT + 4.0;
        let height = HEIGHT.min(h - top - MARGIN).max(0.0);
        let body = match &block {
            Block::Workspaces => {
                let workspaces = [Place::of(Block::Workspaces)];
                self.render_stack(None, &workspaces, cx).size_full().into_any_element()
            }
            block => {
                let tab = SideTab::of_block(block)?;
                self.side.drawn.insert(tab);
                let body = self.side_body(tab, t, cx)?;
                super::side_panel::side_card(t).size_full().child(body).into_any_element()
            }
        };
        let id = block.id();
        let dropped = div()
            .id("dropdown")
            .debug_selector(move || format!("dropdown-{id}"))
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .occlude()
            .on_mouse_down_out(cx.listener(move |ws, e: &MouseDownEvent, window, cx| {
                // A press in a menu or a dialog it opened (on the overlay) is no click outside.
                let overlay = manifold_ui::OverlayHost::for_window(window, cx);
                if overlay.is_some_and(|o| o.read(cx).menu_open() || o.read(cx).dialog_count() > 0)
                {
                    return;
                }
                if let Some(dropped) = ws.dropped.take() {
                    ws.dropped_shut = Some((dropped.block, e.position));
                    cx.notify();
                }
            }))
            .child(body);
        Some(dropped.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
    use manifold_core::window_layout::Kind;

    use super::super::Workspace;
    use super::super::areas::tests::{at, draw, use_file, window};
    use super::super::side_panel::SideTab;

    /// The keys in the workspace, as while a pane has them: its actions and its Esc reach it.
    fn focus_pane(view: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let focus = cx.update(|_, cx| view.read(cx).focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        draw(cx);
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let center = at(id, cx).center();
        cx.simulate_click(center, Modifiers::none());
        draw(cx);
    }

    fn shown(id: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(id).is_some()
    }

    /// The tab the tabs node `id` shows.
    fn tab_of(view: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) -> Option<SideTab> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let layout = ws.layout.clone();
            let node = layout.node(id).expect("the node");
            let Kind::Tabs(places) = &node.kind else { panic!("{id} is no tabs node") };
            ws.shown_side_tab(node, places)
        })
    }

    /// #940: a header button shows its block where the layout placed it, on its
    /// tab; a second click while that tab shows hides the node again. Nothing drops down.
    #[gpui::test]
    fn a_header_button_shows_its_block_where_the_layout_placed_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space","memory","files"],
            "body":{"row":["panes",{"id":"notes","tabs":["files","memory"],"hidden":true}]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        assert!(!shown("area-notes", cx));
        click("tool-memory", cx);
        assert!(shown("area-notes", cx), "the Memory button did not show its place");
        assert_eq!(tab_of(&view, "notes", cx), Some(SideTab::Memory));
        click("tool-files", cx);
        assert_eq!(tab_of(&view, "notes", cx), Some(SideTab::Files), "not on Files' tab");
        assert!(shown("area-notes", cx));
        click("tool-files", cx);
        assert!(!shown("area-notes", cx), "a second click did not hide it");
        assert!(!shown("dropdown-files", cx) && !shown("dropdown-memory", cx), "it dropped down");
    }

    /// #941: a mod's tab lies over the node with Activity: a header button of a block there shows
    /// its tab (the mod's tab gives way) instead of hiding the node.
    #[gpui::test]
    fn a_header_button_under_a_mods_tab_shows_its_tab(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space","files"],
            "body":{"row":["panes",{"id":"right","tabs":["activity","files"]}]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        click("tool-files", cx);
        assert_eq!(tab_of(&view, "right", cx), Some(SideTab::Files));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.mod_tab = Some("ci".into())));
        click("tool-files", cx);
        assert!(shown("area-right", cx), "the button hid the node under the mod's tab");
        let mod_tab = cx.update(|_, cx| view.read(cx).side.mod_tab.clone());
        assert_eq!(mod_tab, None, "the mod's tab stayed in front");
        // #1198: one the layout places lies over nothing: the click hides the node.
        let placed = text.replace(r#"["panes","#, r#"["panes","mod:ci","#);
        use_file(&view, &placed, cx);
        click("tool-files", cx);
        if !shown("area-right", cx) {
            click("tool-files", cx);
        }
        assert!(shown("area-right", cx));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.mod_tab = Some("ci".into())));
        click("tool-files", cx);
        assert!(!shown("area-right", cx), "the click did nothing");
    }

    /// #940: a block the layout places nowhere drops down over the panes under its
    /// button, and goes on a second click on the button, Esc, or a click outside.
    #[gpui::test]
    fn a_header_button_drops_its_block_down_when_it_has_no_place(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space","files","workspaces"],"body":{"row":["panes"]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        click("tool-files", cx);
        assert!(shown("dropdown-files", cx), "Files did not drop down");
        let (button, dropped) = (at("tool-files", cx), at("dropdown-files", cx));
        assert!(dropped.top() >= button.bottom(), "not under its button: {dropped:?}");
        let beside = dropped.left() <= button.right() && dropped.right() >= button.left();
        assert!(beside, "not in line with its button: {button:?} {dropped:?}");
        click("tool-files", cx);
        assert!(!shown("dropdown-files", cx), "its button did not close it");
        click("tool-files", cx);
        assert!(shown("dropdown-files", cx), "its button did not open it again");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(!shown("dropdown-files", cx), "Esc did not close it");
        click("tool-workspaces", cx);
        assert!(shown("dropdown-workspaces", cx), "the workspaces did not drop down");
        cx.simulate_click(point(px(100.0), px(850.0)), Modifiers::none());
        draw(cx);
        assert!(!shown("dropdown-workspaces", cx), "a click outside did not close it");
    }

    /// #940: a drop-down goes once a layout places its block, which then shows there: never two
    /// of it on screen. A stack, which draws only the tabs, the workspaces and the account, is no
    /// place: Memory listed in one drops down, and the stack stays.
    #[gpui::test]
    fn a_drop_down_goes_once_its_block_has_a_place(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let header = r#""header":["brand","space","files","memory"]"#;
        let stack = r#""body":{"row":[{"id":"left","stack":["tabs","memory"]},"panes"]}"#;
        use_file(&view, &format!("{{{header},{stack}}}"), cx);
        focus_pane(&view, cx);
        click("tool-memory", cx);
        assert!(shown("dropdown-memory", cx), "Memory in a stack did not drop down");
        assert!(shown("area-left", cx), "the stack went");
        cx.simulate_keystrokes("escape");
        click("tool-files", cx);
        assert!(shown("dropdown-files", cx));
        let placed = r#""body":{"row":["panes",{"id":"notes","block":"files"}]}"#;
        use_file(&view, &format!("{{{header},{placed}}}"), cx);
        assert!(!shown("dropdown-files", cx), "Files is on screen twice");
        assert!(shown("area-notes", cx));
    }

    /// #940: a press in a menu the drop-down opened (a file's, say) leaves it open.
    #[gpui::test]
    fn a_menu_over_the_drop_down_leaves_it_open(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space","files"],"body":{"row":["panes"]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        click("tool-files", cx);
        // A menu far from the drop-down's box, as a file's menu can fall.
        let items = vec![manifold_ui::MenuItem::item("Rename", |_, _| {})];
        let at = point(px(60.0), px(700.0));
        cx.update(|window, cx| {
            manifold_ui::open_dropdown(window, cx, manifold_ui::MenuFamily::Context, at, items)
        });
        draw(cx);
        click("menu-row-0", cx);
        assert!(shown("dropdown-files", cx), "the menu's press closed the drop-down");
    }

    /// #940: `"open": "window"` opens the Office's own window even where the layout places it.
    #[gpui::test]
    fn open_window_opens_the_office_window_even_where_it_is_placed(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space",{"block":"office","open":"window"}],
            "body":{"row":["panes",{"block":"office","size":400}]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        click("tool-office", cx);
        assert_eq!(cx.update(|_, cx| cx.windows().len()), windows + 1, "no window of its own");
        assert!(cx.update(|_, cx| view.read(cx).open.office.is_some()));
    }

    /// #940: an item's `open` wins over the block's own click: Activity set to `place` shows its
    /// place instead of today's list.
    #[gpui::test]
    fn an_items_open_wins_over_the_blocks_own(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space",{"block":"activity","open":"place"}],
            "body":{"row":["panes",{"id":"act","block":"activity","hidden":true}]}}"#;
        use_file(&view, text, cx);
        focus_pane(&view, cx);
        click("tool-activity", cx);
        assert!(shown("area-act", cx), "Activity's button did not show its place");
    }

    /// #940: the account in the header is its avatar button.
    #[gpui::test]
    fn the_header_shows_the_account_as_its_avatar(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space","account"],"body":{"row":["panes"]}}"#;
        use_file(&view, text, cx);
        let avatar = at("tool-account", cx);
        assert!(avatar.size.width <= px(28.0), "not the avatar alone: {avatar:?}");
        assert!(!shown("account-btn", cx), "the sidebar's account row is drawn");
    }
}
