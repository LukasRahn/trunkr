//! The window's body drawn from the layout (#940): the layout's tree under the title bar, each
//! row and column sized by [`fit_line`]. In the default layout the nodes `left` and `right` are
//! the sidebar and the right panel, with their state, drags and narrow-window rule as before
//! (`SidebarState`, `SidePanel`). A layout file's nodes each have a [`NodeRun`] of their own: the
//! file says how they start, and `hideBelow` moves them this run. A toggle's click and a
//! divider's drag also write the file (`hidden`, `size`), as the default writes its `ui` keys.

use gpui::{
    AnyElement, Context, Div, Entity, MouseButton, MouseDownEvent, ScrollHandle, Window, div,
    prelude::*, px,
};
use manifold_core::chrome::ChromeTheme;
use manifold_core::layout::Dir;
use manifold_core::layout_edit::{Change, change};
use manifold_core::layout_look::{self, Look, THEME_IS_PICKED};
use manifold_core::window_layout::{
    Block, Child, Divider, Kind, Node, Place, bounds, fit_line, holds_panes,
};
use manifold_ui::{chrome, motion};

use super::side_panel::SideTab;
use super::{Drag, GUTTER, Workspace, sidebar};
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// What one frame's drawing of the body carries along.
pub(super) struct Draw {
    /// The panes' element, until the layout's `panes` takes it (once: the layout has them once).
    panes: Option<Div>,
    t: ChromeTheme,
    /// The look of each node on the way down to the one drawn now, each over the one above it
    /// (#1022); the root's first.
    looks: Vec<Look>,
}

impl Draw {
    /// A drawing without the panes and without a look above it: a float's (#1023).
    pub(super) fn plain(t: ChromeTheme) -> Draw {
        Draw { panes: None, t, looks: Vec::new() }
    }

    /// The look of the node drawn now, over the nodes' above it.
    fn look(&self) -> Look {
        self.looks.last().cloned().unwrap_or_default()
    }
}

/// A layout file's node as the user left it this run (#940).
pub(super) struct NodeRun {
    /// Shown now.
    visible: bool,
    /// While the window is narrower than the node's `hideBelow`: the state from before.
    wide: Option<bool>,
    /// The file's `hidden` it was made from: a file that changes it starts the node anew. A
    /// toggle that wrote the file has it too, so its own write starts nothing anew.
    file_hidden: bool,
    /// The length a divider's drag left it at, until the next version of the file shows.
    size: Option<f32>,
    /// A tabs node's tab picked this run; `None`: its first.
    pub(super) tab: Option<SideTab>,
    /// Where a stack's list is scrolled to.
    pub(super) scroll: ScrollHandle,
}

impl NodeRun {
    fn of(node: &Node) -> NodeRun {
        let (visible, file_hidden) = (!node.hidden, node.hidden);
        let scroll = ScrollHandle::new();
        NodeRun { visible, wide: None, file_hidden, size: None, tab: None, scroll }
    }
}

impl Workspace {
    /// The layout file's nodes in a window `width` wide: each as the user left it this run, or as
    /// the file has it when that is new or the file changed its `hidden` since; each stepped aside
    /// under its `hideBelow`.
    pub(super) fn fit_nodes(&mut self, width: f32) {
        let Some(id) = &self.layout_id else { return };
        let runs = self.nodes.entry(id.clone()).or_default();
        for node in self.layout.nodes() {
            if runs.get(&node.key).is_none_or(|run| run.file_hidden != node.hidden) {
                runs.insert(node.key.clone(), NodeRun::of(node));
            }
            let Some(run) = runs.get_mut(&node.key) else { continue };
            // Without `hideBelow` (0): one that stepped aside under the file's last comes back.
            let below = node.hide_below.unwrap_or(0.0);
            sidebar::step_aside(&mut run.visible, &mut run.wide, width, below);
        }
    }

    /// The header's toggle of the node `id`, and the sidebar's and the panel's keys for `left`
    /// and `right`, in a layout file: the node shows, or goes, and the file keeps it as `hidden`.
    /// Nothing without that node.
    pub(super) fn toggle_node(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout_id) = self.layout_id.clone() else { return };
        let layout = self.layout.clone();
        let Some(node) = layout.node(id) else { return };
        let runs = self.nodes.entry(layout_id.clone()).or_default();
        let run = runs.entry(node.key.clone()).or_insert_with(|| NodeRun::of(node));
        run.visible = !run.visible;
        // What the file keeps is the setting, which a narrow window leaves be (as the default's
        // `ui.sidebarVisible`).
        let hidden = !run.wide.unwrap_or(run.visible);
        cx.notify();
        if hidden == node.hidden {
            return;
        }
        let key = node.key.as_str();
        if !self.edit_layout(|id, text| change(id, text, key, Change::Hidden(hidden)), window, cx) {
            return;
        }
        // The file comes back as this run has it: its own write starts the node not anew.
        if let Some(run) = self.nodes.get_mut(&layout_id).and_then(|runs| runs.get_mut(key)) {
            run.file_hidden = hidden;
        }
    }

    /// A divider's drag ended (#940): the node `key` of the layout file `layout` keeps the
    /// length the drag left it at, as the file's `size`.
    pub(super) fn write_node_size(
        &mut self,
        layout: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layout_id.as_deref() != Some(layout) {
            return;
        }
        let size = self.nodes.get(layout).and_then(|runs| runs.get(key)?.size);
        let Some(size) = size else { return };
        self.edit_layout(|id, text| change(id, text, key, Change::Size(Some(size))), window, cx);
    }

    /// A divider's drag moved (#940): the node `key` of the layout file `layout` is `size` long.
    /// `false`: no such node shows now, and the drag is over.
    pub(super) fn drag_node(&mut self, layout: &str, key: &str, size: f32) -> bool {
        let shown = self.layout_id.as_deref() == Some(layout);
        let run = self.nodes.get_mut(layout).filter(|_| shown).and_then(|runs| runs.get_mut(key));
        let Some(run) = run else { return false };
        run.size = Some(size);
        true
    }

    /// The layout file `layout` shows in a new version: its sizes are the file's again.
    pub(super) fn forget_dragged_sizes(&mut self, layout: &str) {
        for run in self.nodes.get_mut(layout).into_iter().flat_map(|runs| runs.values_mut()) {
            run.size = None;
        }
    }

    /// The node that holds `block` in a layout file hidden, as its toggle would (#940).
    pub(super) fn hide_block(&mut self, block: &Block) {
        let Some(layout_id) = self.layout_id.clone() else { return };
        let layout = self.layout.clone();
        let Some(node) = layout.way_to(block).pop() else { return };
        // A drawer only goes back in (#1023): its edge stays to slide it out by.
        if self.slide_drawer(&layout, block, false) {
            return;
        }
        let runs = self.nodes.entry(layout_id).or_default();
        runs.entry(node.key.clone()).or_insert_with(|| NodeRun::of(node)).visible = false;
    }

    /// A layout file's `node` as it is this run; `None` in the default.
    pub(super) fn node_run(&self, node: &Node) -> Option<&NodeRun> {
        self.nodes.get(self.layout_id.as_ref()?)?.get(&node.key)
    }

    /// Whether `node` of the layout shows now: `left` while the sidebar shows and `right` while
    /// the panel does in the default, a layout file's node as its [`NodeRun`] says.
    pub(super) fn node_shown(&self, node: &Node) -> bool {
        match (&self.layout_id, node.id.as_deref()) {
            (None, Some("left")) => self.sidebar.visible,
            (None, Some("right")) => self.side.shown_width().is_some(),
            (None, _) => !node.hidden,
            (Some(_), _) => self.node_run(node).map_or(!node.hidden, |run| run.visible),
        }
    }

    /// `tab` shown where the layout places it: the default's panel on it, in a narrow window too;
    /// in a layout file every node on its way shown and its tabs node on it. A layout that places
    /// it nowhere drops Memory, Files and the prompts down at the window's right edge.
    pub(super) fn show_tab(&mut self, tab: SideTab) {
        // A pane shows it now (#940): not the panel too.
        if self.block_pane_of(&tab.block()).is_some() {
            return;
        }
        self.side.mod_tab = None;
        self.show_place_of(tab);
    }

    /// `tab`'s place shown as [`Self::show_tab`] shows it, also while a pane shows `tab`: a mod's
    /// tab sits in Activity's place (#941).
    pub(super) fn show_place_of(&mut self, tab: SideTab) {
        if self.layout_id.is_none() {
            return self.side.show(tab);
        }
        if self.show_block(&tab.block(), Some(tab)) {
            return;
        }
        match tab {
            SideTab::Memory | SideTab::Files | SideTab::Prompts => {
                self.dropped = Some(super::dropdown::Dropped::right(tab.block()));
            }
            _ => log::info!("the layout in use has no place for {tab:?}"),
        }
    }

    /// The tab list on screen (the tour's steps on it, Rename from Home): the sidebar in the
    /// default, every node on the way to `tabs` in a layout file.
    pub(super) fn show_tab_list(&mut self) {
        if self.layout_id.is_none() {
            self.sidebar.visible = true;
        } else {
            self.show_block(&Block::Tabs, None);
        }
    }

    /// In a layout file: every node on the way to `block` shown, its tabs node on `tab` and its
    /// drawer out (#1023).
    /// `false`: no layout file, or it places `block` nowhere.
    pub(super) fn show_block(&mut self, block: &Block, tab: Option<SideTab>) -> bool {
        let Some(layout_id) = self.layout_id.clone() else { return false };
        let layout = self.layout.clone();
        let way = layout.way_to(block);
        let runs = self.nodes.entry(layout_id).or_default();
        for node in &way {
            let run = runs.entry(node.key.clone()).or_insert_with(|| NodeRun::of(node));
            run.visible = true;
            if let Kind::Tabs(places) = &node.kind
                && tab.is_some()
            {
                run.tab = tab;
                // A mod's tab lies over the node with Activity (#941): the picked tab shows.
                if places.iter().any(|p| p.block == Block::Activity) {
                    self.side.mod_tab = None;
                }
            }
        }
        self.slide_drawer(&layout, block, true);
        !way.is_empty()
    }

    /// A click on `tab` in the bar of the tabs node `node`: that node of a layout file, or the
    /// default's panel (shown, as its bar is).
    pub(super) fn pick_side_tab(&mut self, node: &str, tab: SideTab) {
        let run = self.layout_id.as_ref().and_then(|id| self.nodes.get_mut(id)?.get_mut(node));
        match run {
            Some(run) => run.tab = Some(tab),
            None => self.side.show(tab),
        }
        self.side.mod_tab = None;
    }

    /// The body under the title bar, with `panes` where the layout puts them.
    pub(super) fn render_body(
        &mut self,
        panes: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // A block a pane shows takes no room in its place meanwhile.
        let layout = self.layout.without(&self.blocks_in_panes());
        let size = window.viewport_size();
        let width = Self::row_width(window);
        // Arrange's bar lies between the header and the body.
        let bar = if self.arranging() { super::arrange::BAR } else { 0.0 };
        let root_look = self.root_look(cx);
        // The room round the body's cards: the root's gap, else today's.
        let gutter = root_look.gap.unwrap_or(GUTTER);
        let height = f32::from(size.height) - TITLE_BAR_HEIGHT - bar - gutter;
        let width = width + 2.0 * (GUTTER - gutter);
        let mut draw = Draw { panes: Some(panes), t: *chrome(cx), looks: vec![root_look] };
        let root = div().flex_1().min_h(px(0.0)).flex().px(px(gutter)).pb(px(gutter));
        // A body that is a row or a column draws its own look as any other node does.
        let area = self.render_area(&layout.body, (width, height), &mut draw, cx);
        let area = area.map(|area| named(area, &layout.body));
        root.children(area.map(|area| area.flex_1().min_w(px(0.0)).min_h(px(0.0))))
            .into_any_element()
    }

    /// The shown `children` of a row or a column in `line`, in `room` (width, height): a fixed
    /// child at what [`fit_line`] gives it, a growing one sharing the rest, a gap between each two.
    fn render_line(
        &mut self,
        children: &[Node],
        dir: Dir,
        room: (f32, f32),
        mut line: Div,
        draw: &mut Draw,
        cx: &mut Context<Self>,
    ) -> Div {
        let length = match dir {
            Dir::Row => room.0,
            Dir::Column => room.1,
        };
        let fit: Vec<Child> = children
            .iter()
            .map(|node| Child {
                size: self.area_size(node),
                min: bounds(node).0,
                shown: self.area_shown(node),
            })
            .collect();
        let look = draw.look();
        let gap = look.gap.unwrap_or(GUTTER);
        let lengths = fit_line(length, &fit, gap);
        let panes = children.iter().position(holds_panes);
        let mut before: Option<usize> = None;
        for (i, node) in children.iter().enumerate() {
            if !fit[i].shown {
                continue;
            }
            let len = lengths[i];
            let inner = match dir {
                Dir::Row => (len, room.1),
                Dir::Column => (room.0, len),
            };
            let Some(area) = self.render_area(node, inner, draw, cx) else { continue };
            if let Some(before) = before {
                // A layout file's divider resizes a node beside it (#940). Not in Arrange: the
                // covers there take the pointer a divider's drag follows.
                let grip = self.layout_id.as_ref().filter(|_| !self.arranging()).and_then(|_| {
                    let max = |i: usize| bounds(&children[i]).1;
                    let grip = Divider::between(length, &fit, gap, (before, i), panes, &max)?;
                    Some((children[grip.child].key.clone(), grip))
                });
                let between = self.render_gap(&children[before], node, dir, grip, &draw.t, cx);
                let between = between.map(|d| match dir {
                    Dir::Row => d.w(px(gap)),
                    Dir::Column => d.h(px(gap)),
                });
                let divider = look.divider.flatten();
                let between = between.when_some(divider, |d, colour| {
                    d.relative().child(super::look::divider_line(colour, dir == Dir::Row, gap))
                });
                line = line.child(between);
            }
            before = Some(i);
            let area = named(area, node);
            let area = match (fit[i].size, dir) {
                (Some(_), Dir::Row) => area.flex_none().w(px(len)),
                (Some(_), Dir::Column) => area.flex_none().h(px(len)),
                (None, _) => area.flex_1().min_w(px(0.0)).min_h(px(0.0)),
            };
            // The sidebar and the panel fade in when they are shown (`#sidebar`,
            // `#knowledge-panel`); never over the Office or SFTP, whose cached views would draw
            // again at the faded frame's opacity.
            line = match node.id.as_deref() {
                Some("left") if !draws_cached(node) => {
                    line.child(motion::fade_in(area, "sidebar", cx))
                }
                Some("right") if !draws_cached(node) => {
                    line.child(motion::fade_in(area, "side-panel", cx))
                }
                _ => line.child(area),
            };
        }
        line
    }

    /// What `node` draws in `room`, without its length along its line (the line sets that).
    /// `None`: nothing this version draws.
    fn render_area(
        &mut self,
        node: &Node,
        room: (f32, f32),
        draw: &mut Draw,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = draw.t;
        // Its look over the nodes' above it, and what of that it draws round itself (#1022).
        // A theme file's `style` wins on every node for what it sets.
        let resolved = layout_look::over(&draw.look(), &node.look);
        let style = crate::theme::style(cx);
        let resolved = layout_look::with_theme(resolved, style, THEME_IS_PICKED, false);
        let leaf = !matches!(node.kind, Kind::Row(_) | Kind::Column(_));
        let dressed = layout_look::drawn(&resolved, &node.look, leaf);
        let inset = 2.0 * super::look::inset(&dressed);
        // Its floats lie over all of it inside its border (#1023).
        let border = 2.0 * dressed.border.as_ref().map_or(0.0, |b| b.width);
        let over = ((room.0 - border).max(0.0), (room.1 - border).max(0.0));
        let room = ((room.0 - inset).max(0.0), (room.1 - inset).max(0.0));
        draw.looks.push(resolved);
        let area = manifold_ui::with_radius(dressed.radius.filter(|_| leaf), || {
            self.render_area_in(node, room, draw, cx)
        });
        draw.looks.pop();
        let area = area?;
        let name = area_name(node);
        let area = super::look::dress(area, &dressed, &t, name);
        // Its floating blocks over it (#1023).
        if node.floats.is_empty() {
            return Some(area);
        }
        let floats = self.render_floats(node, over, &t, cx);
        Some(area.relative().children(floats))
    }

    /// What `node` draws in `room`, without what its look draws round it.
    pub(super) fn render_area_in(
        &mut self,
        node: &Node,
        room: (f32, f32),
        draw: &mut Draw,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = draw.t;
        let area = match &node.kind {
            Kind::Row(children) => {
                let line = div().flex().flex_row();
                Some(self.render_line(children, Dir::Row, room, line, draw, cx))
            }
            Kind::Column(children) => {
                let line = div().flex().flex_col();
                Some(self.render_line(children, Dir::Column, room, line, draw, cx))
            }
            Kind::Stack(places) => Some(self.render_stack(self.stack_scroll(node), places, cx)),
            Kind::Tabs(places) => {
                let tab = self.shown_side_tab(node, places)?;
                self.side.drawn.insert(tab);
                Some(self.render_side_panel(node, places, tab, &t, cx))
            }
            Kind::Block(place) => match &place.block {
                Block::Panes => draw.panes.take(),
                Block::Editor => Some(self.render_editor(&t, cx)),
                // Alone in a row or a column: a stack of one.
                Block::Tabs | Block::Workspaces | Block::Account => {
                    let place = std::slice::from_ref(place);
                    Some(self.render_stack(self.stack_scroll(node), place, cx))
                }
                // A mod's view where the layout puts it (#1027): a built-in part's shipped mod, or
                // a copy of one.
                Block::Mod(id) if crate::mods::enabled() => Some(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(super::mods::render_mod_tab(id, &t, cx)),
                ),
                block => {
                    let tab = SideTab::of_block(block)?;
                    self.side.drawn.insert(tab);
                    Some(self.render_side_card(tab, &t, cx))
                }
            },
        };
        // Arrange (#940): its blocks' heads and the drops on it lie over it.
        let cover = self.arrange_cover(node, &t, cx);
        Some(area?.children(cover))
    }

    /// The gap between two shown nodes of a line: in the default, the sidebar's grip right of
    /// `left` and the panel's left of `right`; in a layout file, the `grip` of the node it
    /// resizes (that node's key, and what a drag does to it); else room alone.
    fn render_gap(
        &self,
        before: &Node,
        after: &Node,
        dir: Dir,
        grip: Option<(String, Divider)>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.layout_id.is_none() && after.id.as_deref() == Some("right") {
            return self.render_side_divider(t, cx);
        }
        if self.layout_id.is_none() && before.id.as_deref() == Some("left") {
            return self.render_sidebar_divider(t, cx);
        }
        // Its length is the line's gap, which the caller sets.
        let gap = div().flex_none();
        let (Some((key, grip)), Some(layout)) = (grip, self.layout_id.clone()) else { return gap };
        let held = matches!(&self.drags.divider, Some(Drag::Node { key: k, .. }) if *k == key);
        let selector = format!("node-divider-{key}");
        let gap = gap
            .group("divider")
            .debug_selector(move || selector)
            .relative()
            .child(Self::divider_pill(dir, held, t))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let from = f32::from(match dir {
                        Dir::Row => event.position.x,
                        Dir::Column => event.position.y,
                    });
                    let (layout, key) = (layout.clone(), key.clone());
                    this.drags.divider = Some(Drag::Node { layout, key, dir, from, grip });
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        match dir {
            Dir::Row => gap.h_full().cursor_col_resize(),
            Dir::Column => gap.w_full().cursor_row_resize(),
        }
    }

    /// Whether `node` takes room now: shown ([`node_shown`](Self::node_shown)), with something
    /// this version draws. Arrange shows what a toggle or a narrow window hides, so every block
    /// can be dragged.
    fn area_shown(&self, node: &Node) -> bool {
        (self.arranging() || self.node_shown(node)) && drawable(node)
    }

    /// The stored length of `node`: in the default, the sidebar's and the panel's widths for
    /// `left` and `right`; else the layout's size (within the node's bounds, as `parse` clamps
    /// it). `None` grows.
    fn area_size(&self, node: &Node) -> Option<f32> {
        match (&self.layout_id, node.id.as_deref()) {
            (None, Some("left")) => Some(self.sidebar.width),
            (None, Some("right")) => self.side.shown_width().or(node.size),
            // What a divider's drag left it at, until the file that took it shows.
            _ => self.node_run(node).and_then(|run| run.size).or(node.size),
        }
    }
}

/// What names `node`'s area for the tests: its id, else its block's.
pub(super) fn area_name(node: &Node) -> Option<String> {
    node.id.clone().or_else(|| match &node.kind {
        Kind::Block(place) => Some(place.block.id()),
        _ => None,
    })
}

/// `area` findable by tests as `area-<id>`: the node's id, else its block's.
fn named(area: Div, node: &Node) -> Div {
    match area_name(node) {
        Some(name) => area.debug_selector(move || format!("area-{name}")),
        None => area,
    }
}

impl Workspace {
    /// The Office's and the SFTP browser's views in the main window, made the first frame a
    /// layout file draws them in the body (#940), and gone, with what they hold open, once the
    /// layout in use no longer does: the browser's not while a file there has unsaved changes
    /// (which the quit names) or a transfer waits to ask about a taken name.
    pub(super) fn make_block_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle() != self.main_window {
            return;
        }
        // A pane of it holds its view too, in a tab at the back as well.
        let office = self.body_draws(&Block::Office) || self.pane_shows(&Block::Office);
        let sftp = self.body_draws(&Block::Sftp) || self.pane_shows(&Block::Sftp);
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

    /// The SFTP browser a layout file placed in the main window (#940).
    pub(crate) fn sftp_view(&self) -> Option<Entity<crate::sftp::SftpWindow>> {
        self.sftp_view.clone()
    }

    /// A header button's block where a layout file places it in the main window (#940): its node
    /// shown, on its tab. `false`: no such place, and the block opens as before (its window).
    pub(crate) fn place_block(
        &mut self,
        block: &Block,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Home or the workspace wizard covers the body: the block opens as before.
        if window.window_handle() != self.main_window || self.page.is_some() {
            return false;
        }
        // A pane shows it now: that pane becomes the active one.
        if let Some(pane) = self.block_pane_of(block) {
            self.activate(pane, window, cx);
            return true;
        }
        if !self.body_draws(block) {
            return false;
        }
        self.make_block_views(window, cx);
        cx.notify();
        self.show_block(block, SideTab::of_block(block))
    }
}

impl Workspace {
    /// Whether a layout file's body draws `block`: placed (a float too, #1023), and not in a
    /// stack, which draws only the tabs, the workspaces and the account.
    pub(super) fn body_draws(&self, block: &Block) -> bool {
        fn draws(node: &Node, block: &Block) -> bool {
            let floats = node.floats.iter().any(|f| f.place().block == *block);
            floats
                || match &node.kind {
                    Kind::Block(p) => p.block == *block,
                    Kind::Row(c) | Kind::Column(c) => c.iter().any(|n| draws(n, block)),
                    Kind::Tabs(p) => p.iter().any(|p| p.block == *block),
                    Kind::Stack(p) => {
                        let listed =
                            matches!(block, Block::Tabs | Block::Workspaces | Block::Account);
                        listed && p.iter().any(|p| p.block == *block)
                    }
                }
        }
        self.layout_id.is_some() && draws(&self.layout.body, block)
    }
}

/// Whether `node` draws the Office or the SFTP browser, which are cached views.
fn draws_cached(node: &Node) -> bool {
    let cached = |p: &Place| matches!(p.block, Block::Office | Block::Sftp);
    node.floats.iter().any(|f| cached(f.place()))
        || match &node.kind {
            Kind::Block(p) => cached(p),
            Kind::Row(c) | Kind::Column(c) => c.iter().any(draws_cached),
            Kind::Tabs(p) | Kind::Stack(p) => p.iter().any(cached),
        }
}

/// Whether this version draws anything of `node`.
pub(super) fn drawable(node: &Node) -> bool {
    let mods = crate::mods::enabled();
    manifold_core::window_layout::drawn(node, &|block| {
        SideTab::of_block(block).is_some() || (mods && matches!(block, Block::Mod(_)))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, size};
    use manifold_core::layout::Tabs;
    use manifold_core::session::Tab;
    use manifold_core::theme_style::Style;
    use manifold_core::window_layout::parse;
    use serde_json::json;
    use std::collections::HashSet;
    use std::rc::Rc;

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

    fn use_layout(view: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
        let layout = parse("test", text).layout.unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.layout = Rc::new(layout);
                cx.notify();
            })
        });
        draw(cx);
    }

    /// The layout file `test` in use: its nodes get state of their own.
    pub(in crate::workspace) fn use_file(
        view: &Entity<Workspace>,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        let layout = parse("test", text).layout.unwrap();
        cx.update(|_, cx| {
            // In use as a pick makes it, so a switch of tabs keeps it (#940).
            crate::layout_files::set_in_use(cx, Some("test"));
            view.update(cx, |ws, cx| {
                ws.layout = Rc::new(layout);
                ws.layout_id = Some("test".into());
                cx.notify();
            })
        });
        draw(cx);
    }

    fn resize(width: f32, cx: &mut VisualTestContext) {
        cx.simulate_resize(size(px(width), px(900.0)));
        draw(cx);
    }

    fn shown(area: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(area).is_some()
    }

    pub(in crate::workspace) fn at(id: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"))
    }

    /// A theme with this `style` (and `image` behind the panes) in use.
    fn use_style(style: Style, image: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            manifold_ui::set_style(&style, None);
            let mut theme = crate::theme::ActiveTheme::builtin(Default::default());
            theme.style = style;
            let empty = || gpui::Image::from_bytes(gpui::ImageFormat::Png, Vec::new());
            theme.image = image.then(|| std::sync::Arc::new(empty()));
            cx.set_global(theme);
        });
    }

    /// #940: `preview_layout`'s boxes are where the window draws each area; #1022: with a
    /// look's gap, padding and border too, the body's own included, and as a theme's `style`
    /// leaves them.
    #[gpui::test]
    fn the_previews_boxes_are_where_the_window_draws(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let plain = r#"{"body":{"row":[{"id":"side","stack":["tabs"],"size":240},
            {"column":["panes",{"block":"activity","size":240}]},
            {"id":"right","tabs":["files","memory"],"size":320}]}}"#;
        let looked = r##"{"look":{"gap":14,"border":"#202020"},"body":{"row":[
            {"id":"side","stack":["tabs"],"size":240},
            {"column":["panes",{"block":"activity","size":240}],
             "look":{"padding":6,"gap":3,"border":{"width":2}}},
            {"id":"right","tabs":["files","memory"],"size":320}]}}"##;
        let body = r##"{"body":{"row":[{"id":"side","stack":["tabs"],"size":240},
            {"column":["panes",{"block":"activity","size":240}]},
            {"id":"right","tabs":["files","memory"],"size":320}],
            "look":{"padding":20,"border":{"width":4},"background":"#101010"}}}"##;
        let wide = Style { border_width: Some(3.0), ..Style::default() };
        let none = Style::default();
        for (text, style) in [(plain, &none), (looked, &none), (body, &none), (looked, &wide)] {
            use_style(style.clone(), false, cx);
            use_file(&view, text, cx);
            let (layout, size) =
                cx.update(|window, cx| (view.read(cx).layout.clone(), window.viewport_size()));
            let (w, h) = (f32::from(size.width), f32::from(size.height));
            let panel = |b: &Block| SideTab::of_block(b).is_some();
            let (placed, aside) = manifold_core::window_layout::boxes(&layout, w, h, &panel, style);
            assert!(aside.is_empty(), "{aside:?}");
            let areas = ["area-side", "area-panes", "area-activity", "area-right"];
            assert_eq!(placed.len(), areas.len(), "{placed:?}");
            for (b, area) in placed.iter().zip(areas) {
                let at = at(area, cx);
                let drawn =
                    [at.origin.x, at.origin.y, at.size.width, at.size.height].map(f32::from);
                let want = [b.x, b.y, b.w, b.h];
                let near = drawn.iter().zip(want).all(|(d, w)| (d - w).abs() < 1.0);
                assert!(near, "{area}: drawn {drawn:?}, previewed {want:?}");
            }
        }
    }

    /// #1022: WHEN a layout's root sets a background gradient THEN the window shows
    /// it under every block that sets none. Review: it gives way to what a theme lays there.
    #[gpui::test]
    fn the_roots_gradient_lies_under_every_block(cx: &mut TestAppContext) {
        use manifold_core::theme_style::{Background, Fill, Fit};
        let (view, cx) = window(cx);
        let text = r##"{"look":{"background":{"gradient":["#0f172a","#1e3a8a"],"angle":135}},
            "body":{"row":[{"id":"side","stack":["tabs"],"size":240},"panes",
            {"id":"right","tabs":["files"],"size":300}]}}"##;
        use_file(&view, text, cx);
        let ground = at("look-bg-root", cx);
        assert_eq!(ground.origin, gpui::point(px(0.0), px(0.0)));
        assert_eq!(ground.size, cx.update(|window, _| window.viewport_size()));
        for (area, own) in [
            ("area-side", "look-bg-side"),
            ("area-panes", "look-bg-panes"),
            ("area-right", "look-bg-right"),
        ] {
            assert!(ground.contains(&at(area, cx).center()), "{area} is not on it");
            assert!(!shown(own, cx), "{area} paints one of its own over it");
        }
        let picture = Background {
            file: "sky.png".into(),
            fit: Fit::Cover,
            opacity: 1.0,
            size: None,
            bytes: None,
        };
        let fill = Fill::Colour(manifold_core::chrome::Rgba::hex(0x123456));
        let picture = Style { background: Some(picture), ..Style::default() };
        let fill = Style { ground: Some(fill), ..Style::default() };
        for (style, image) in [(picture, true), (fill, false)] {
            use_style(style, image, cx);
            draw(cx);
            assert_eq!(shown("ground-image", cx), image);
            assert!(!shown("look-bg-root", cx), "it covers the theme's, picture: {image}");
        }
    }

    /// How far what `area` holds lies inside its edge; 0 where no look is drawn round it.
    fn inset(area: &'static str, held: &'static str, cx: &mut VisualTestContext) -> f32 {
        let outer = at(area, cx);
        cx.debug_bounds(held).map_or(0.0, |held| f32::from(held.left() - outer.left()))
    }

    /// #1022: WHEN a block sets its own background or border THEN that block shows
    /// it and its neighbours keep the root's.
    #[gpui::test]
    fn a_blocks_own_look_stays_its_own(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r##"{"look":{"background":"#0f172a","border":{"width":2}},"body":{"row":[
            {"id":"side","stack":["tabs"],"size":240,
             "look":{"background":"#7c2d12","border":{"width":5,"colour":"#f97316"}}},
            "panes",{"id":"right","tabs":["files"],"size":300}]}}"##;
        use_file(&view, text, cx);
        assert_eq!(inset("area-side", "look-in-side", cx), 5.0, "not the border it set");
        assert_eq!(inset("area-right", "look-in-right", cx), 2.0, "not the root's");
        assert_eq!(inset("area-panes", "look-in-panes", cx), 2.0, "not the root's");
        let (own, side) = (at("look-bg-side", cx), at("area-side", cx));
        assert!(side.contains(&own.center()) && own.size.width == side.size.width - px(10.0));
        assert!(!shown("look-bg-right", cx) && !shown("look-bg-panes", cx), "a neighbour has it");
        assert!(shown("look-bg-root", cx), "the root's is gone");
    }

    /// Review (#1022), decided: a theme's `style` wins over a block's own look, not only over
    /// the file's.
    #[gpui::test]
    fn the_themes_line_wins_over_a_blocks_own(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_style(Style { border_width: Some(3.0), ..Style::default() }, false, cx);
        let text = r#"{"body":{"row":[{"id":"side","stack":["tabs"],"size":240,
            "look":{"border":{"width":1}}},"panes"]}}"#;
        use_file(&view, text, cx);
        assert_eq!(inset("area-side", "look-in-side", cx), 3.0);
    }

    /// #1022: WHEN a layout sets `windowBlur` with translucent colours THEN the
    /// window asks the system to blur the desktop behind it (the blur itself is the system's),
    /// and no more once a layout without it shows.
    #[gpui::test]
    fn window_blur_asks_for_a_blurred_window(cx: &mut TestAppContext) {
        use gpui::WindowBackgroundAppearance as Ground;
        let (view, cx) = window(cx);
        let asked =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).browsers.appearance);
        assert_eq!(asked(cx), None, "a window starts opaque");
        let blurred = r##"{"look":{"windowBlur":true,"background":"#0f172a99"},
            "body":{"row":["panes"]}}"##;
        use_file(&view, blurred, cx);
        assert_eq!(asked(cx), Some(Ground::Blurred));
        use_file(&view, r##"{"look":{"background":"#0f172a99"},"body":{"row":["panes"]}}"##, cx);
        assert_eq!(asked(cx), Some(Ground::Opaque));
    }

    /// #940: with no layout file the body is today's: the sidebar at its 220, the panes, the
    /// panel at its 300, left to right.
    #[gpui::test]
    fn the_default_body_is_todays(cx: &mut TestAppContext) {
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

    /// #940: a layout with Files at the right and no sidebar draws just that.
    #[gpui::test]
    fn a_layout_puts_files_right_without_a_sidebar(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space"],
            "body":{"row":["panes",{"tabs":["files"],"size":300}]}}"#;
        use_layout(&view, text, cx);
        assert!(cx.debug_bounds("area-left").is_none(), "a sidebar is drawn");
        assert!(at("side-tab-files", cx).left() > at("area-panes", cx).right());
    }

    /// #940: a column puts Activity under the panes, at the height its layout gives it.
    #[gpui::test]
    fn activity_can_sit_under_the_panes(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"column":["panes",{"block":"activity","size":300}]}}"#;
        use_layout(&view, text, cx);
        let (panes, activity) = (at("area-panes", cx), at("area-activity", cx));
        assert!(activity.top() > panes.bottom(), "Activity is not under the panes");
        assert_eq!(f32::from(activity.size.height), 300.0);
    }

    /// Review focus: a saved workspace's open tab is listed under Workspaces while the layout has
    /// them, and under Tabs when it has none, so it is never out of reach.
    #[gpui::test]
    fn without_workspaces_their_tabs_list_under_tabs(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let both = r#"{"body":{"row":[{"stack":["tabs"]},"panes",{"stack":["workspaces"]}]}}"#;
        use_layout(&view, both, cx);
        let panes = at("area-panes", cx);
        assert!(at("tab-row-1", cx).left() > panes.right(), "not under Workspaces");
        use_layout(&view, r#"{"body":{"row":[{"stack":["tabs"]},"panes"]}}"#, cx);
        let panes = at("area-panes", cx);
        assert!(at("tab-row-1", cx).right() < panes.left(), "not under Tabs");
    }

    /// #940: a layout file's `left` starts as the file says, whatever the sidebar's setting, and
    /// the sidebar's key shows it at the file's size; the sidebar's own state stays as it was.
    #[gpui::test]
    fn a_file_layouts_left_follows_the_file(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = true));
        let text = r#"{"body":{"row":[
            {"id":"left","stack":["tabs"],"size":400,"hidden":true},"panes"]}}"#;
        use_file(&view, text, cx);
        assert!(!shown("area-left", cx), "the file hides it");
        let key = super::super::ToggleSidebar;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_sidebar(&key, window, cx)));
        draw(cx);
        assert_eq!(f32::from(at("area-left", cx).size.width), 400.0);
        cx.update(|_, cx| assert!(view.read(cx).sidebar.visible, "the sidebar's state changed"));
    }

    /// #940: a header toggle hides any node of a layout file, and shows it again.
    #[gpui::test]
    fn any_node_toggles_from_the_header(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"header":["brand","space",{"toggle":"notes"}],
            "body":{"row":["panes",{"id":"notes","tabs":["files","memory"],"size":300}]}}"#;
        use_file(&view, text, cx);
        assert!(shown("area-notes", cx));
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, gpui::Modifiers::none());
        draw(cx);
        assert!(!shown("area-notes", cx), "the toggle did not hide it");
        let toggle = at("toggle-notes", cx).center();
        cx.simulate_click(toggle, gpui::Modifiers::none());
        draw(cx);
        assert!(shown("area-notes", cx), "the toggle did not show it again");
    }

    /// #940: a node steps aside in a window narrower than its `hideBelow` and
    /// comes back in a wider one; its key still shows it while the window is narrow.
    #[gpui::test]
    fn a_node_steps_aside_below_its_width_and_comes_back(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",
            {"id":"right","tabs":["files"],"size":300,"hideBelow":1000}]}}"#;
        use_file(&view, text, cx);
        assert!(shown("area-right", cx), "not shown at 1400");
        resize(900.0, cx);
        assert!(!shown("area-right", cx), "not aside at 900");
        resize(1200.0, cx);
        assert!(shown("area-right", cx), "not back at 1200");
        resize(900.0, cx);
        assert!(!shown("area-right", cx));
        // A save without `hideBelow` brings it back.
        let plain = r#"{"body":{"row":["panes",{"id":"right","tabs":["files"],"size":300}]}}"#;
        use_file(&view, plain, cx);
        assert!(shown("area-right", cx), "a removed hideBelow keeps it aside");
        use_file(&view, text, cx);
        assert!(!shown("area-right", cx), "not aside at 900 again");
        let key = super::super::ToggleSidePanel;
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_side_panel(&key, window, cx)));
        draw(cx);
        assert!(shown("area-right", cx), "its key does not show it at 900");
    }

    /// #940: a toggle lasts through a save that keeps the node's `hidden`; a save that changes
    /// it wins over the toggle.
    #[gpui::test]
    fn a_reload_that_changes_hidden_wins_over_a_toggle(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let file = |size: u32, hidden: bool| {
            format!(
                r#"{{"body":{{"row":["panes",
                {{"id":"side","tabs":["files"],"size":{size},"hidden":{hidden}}}]}}}}"#
            )
        };
        use_file(&view, &file(300, false), cx);
        let toggle = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_node("side", window, cx)));
            draw(cx);
        };
        toggle(cx);
        use_file(&view, &file(320, false), cx);
        assert!(!shown("area-side", cx), "a save that kept hidden undid the toggle");
        toggle(cx);
        assert!(shown("area-side", cx));
        use_file(&view, &file(320, true), cx);
        assert!(!shown("area-side", cx), "the file's new hidden did not win");
    }

    fn drawn(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> HashSet<SideTab> {
        cx.update(|_, cx| view.read(cx).side.drawn.clone())
    }

    /// #940: a layout file's tabs node opens on its first tab, not the panel's, and keeps the
    /// one picked in its bar whatever the panel's tab does.
    #[gpui::test]
    fn a_tabs_node_keeps_its_own_tab(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Memory)));
        let text = r#"{"body":{"row":["panes",{"tabs":["files","memory"],"size":300}]}}"#;
        use_file(&view, text, cx);
        assert!(drawn(&view, cx).contains(&SideTab::Files), "not on its first");
        let memory = at("side-tab-memory", cx).center();
        cx.simulate_click(memory, gpui::Modifiers::none());
        draw(cx);
        assert!(drawn(&view, cx).contains(&SideTab::Memory), "the click did not switch it");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.show(SideTab::Files)));
        draw(cx);
        assert!(drawn(&view, cx).contains(&SideTab::Memory), "the panel's tab moved it");
    }

    /// #940: two stacks of a layout file each scroll with a handle of their own.
    #[gpui::test]
    fn two_stacks_scroll_on_their_own(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":[{"stack":["tabs"]},"panes",{"stack":["workspaces"]}]}}"#;
        use_file(&view, text, cx);
        cx.update(|_, cx| {
            let runs = &view.read(cx).nodes["test"];
            let (a, b) = (runs["body.row[0]"].scroll.bounds(), runs["body.row[2]"].scroll.bounds());
            assert!(!a.is_empty() && !b.is_empty(), "a stack scrolls with another handle");
            assert!(a.right() < b.left(), "{a:?} {b:?}");
        });
    }

    /// #940: a bare `workspaces` block in a row lists the saved workspaces, as a stack of one.
    #[gpui::test]
    fn a_bare_workspaces_block_lists_the_saved_workspaces(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"body":{"row":["panes",{"block":"workspaces","size":240}]}}"#, cx);
        assert_eq!(f32::from(at("area-workspaces", cx).size.width), 240.0);
        assert!(at("tab-row-1", cx).left() > at("area-panes", cx).right(), "not listed there");
    }

    /// #940: Show Files finds Files where the layout put it: its hidden column shown, its tabs
    /// node on Files.
    #[gpui::test]
    fn show_side_tab_finds_files_where_the_layout_put_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",{"id":"side","hidden":true,"size":300,
            "column":[{"tabs":["memory","files"]},"activity"]}]}}"#;
        use_file(&view, text, cx);
        assert!(!shown("area-side", cx));
        let show = super::super::ShowSideTab { tab: "files".into() };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_side_tab(&show, window, cx)));
        draw(cx);
        assert!(shown("area-side", cx), "its column stayed hidden");
        let drawn = drawn(&view, cx);
        assert!(drawn.contains(&SideTab::Files) && !drawn.contains(&SideTab::Memory), "{drawn:?}");
    }

    /// Review: the tour's steps on the tab list and Rename from Home show it in a layout file
    /// that hides it.
    #[gpui::test]
    fn the_tab_list_shows_where_the_layout_put_it(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":[{"id":"side","stack":["tabs"],"hidden":true},"panes"]}}"#;
        use_file(&view, text, cx);
        assert!(!shown("area-side", cx));
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.show_tab_list();
                cx.notify();
            })
        });
        draw(cx);
        assert!(shown("area-side", cx), "the tab list stayed hidden");
    }

    /// #940: WHEN a layout places the port forwards, the smoke tests or the prompts in the body
    /// THEN they show there, each where this build offers it.
    #[gpui::test]
    fn a_layout_file_places_forwards_smoke_and_prompts(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text =
            r#"{"body":{"row":["panes",{"tabs":["forwards","smoke","prompts"],"size":300}]}}"#;
        use_file(&view, text, cx);
        for (block, tab) in [
            (Block::Forwards, "side-tab-forwards"),
            (Block::Smoke, "side-tab-smoke"),
            (Block::Prompts, "side-tab-prompts"),
        ] {
            let offered = SideTab::of_block(&block).is_some();
            assert_eq!(cx.debug_bounds(tab).is_some(), offered, "{tab}");
        }
        let prompts = at("side-tab-prompts", cx).center();
        cx.simulate_click(prompts, gpui::Modifiers::none());
        draw(cx);
        assert!(shown("prompts-column", cx), "a click on its tab does not show it");
    }

    /// #940: a block this build does not offer (its flag off) takes no room; the others do.
    #[test]
    fn a_block_its_flag_hides_takes_no_room() {
        let node = |block: &str| {
            let text = format!(r#"{{"body":{{"row":["panes",{{"block":"{block}"}}]}}}}"#);
            let layout = parse("t", &text).layout.unwrap();
            let Kind::Row(nodes) = layout.body.kind else { panic!("not a row") };
            nodes[1].clone()
        };
        assert!(drawable(&node("prompts")));
        let forwards = manifold_core::flags::Flags::this_build().port_forwards;
        assert_eq!(drawable(&node("forwards")), forwards);
        assert_eq!(drawable(&node("smoke")), super::super::smoke_checks_offered());
        assert!(drawable(&node("office")) && drawable(&node("sftp")));
        assert_eq!(drawable(&node("mod:clock")), crate::mods::enabled(), "a mod draws its view");
    }

    /// #940: WHEN a layout places the Office or the SFTP browser in the body THEN it shows there
    /// in the main window, and no window of its own opens.
    #[gpui::test]
    fn the_office_and_the_sftp_browser_show_in_the_body(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        let text = r#"{"body":{"row":["panes",{"tabs":["office","sftp"],"size":500}]}}"#;
        use_file(&view, text, cx);
        assert!(shown("office-view", cx), "the office is not in the body");
        let sftp = at("side-tab-sftp", cx).center();
        cx.simulate_click(sftp, gpui::Modifiers::none());
        draw(cx);
        assert!(shown("sftp-view", cx), "the SFTP browser is not in the body");
        assert_eq!(cx.update(|_, cx| cx.windows().len()), windows, "a window opened");
    }

    /// #940: the Office and SFTP show in the body only where it draws them: not from a stack
    /// (which draws the tabs, the workspaces and the account), not while Home covers the body.
    /// There their buttons open the windows, as before.
    #[gpui::test]
    fn office_and_sftp_show_only_where_the_body_draws_them(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let placed = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let office = ws.place_block(&Block::Office, window, cx);
                    (office, ws.place_block(&Block::Sftp, window, cx))
                })
            })
        };
        use_file(&view, r#"{"body":{"row":[{"stack":["tabs","office","sftp"]},"panes"]}}"#, cx);
        assert_eq!(placed(cx), (false, false), "a stack draws neither");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.office_view.is_none() && ws.sftp_view.is_none(), "a view nobody sees");
        });
        use_file(&view, r#"{"body":{"row":["panes",{"tabs":["office","sftp"]}]}}"#, cx);
        assert_eq!(placed(cx), (true, true));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        draw(cx);
        assert_eq!(placed(cx), (false, false), "Home covers the body");
    }

    /// #940: the Office's and SFTP's views go, with what they hold open, once the layout in use
    /// no longer places them.
    #[gpui::test]
    fn the_placed_views_go_with_their_place(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"body":{"row":["panes",{"tabs":["office","sftp"]}]}}"#, cx);
        let views = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.office_view.is_some(), ws.sftp_view.is_some())
            })
        };
        assert_eq!(views(cx), (true, true));
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.layout = Rc::new(manifold_core::window_layout::default_layout());
                ws.layout_id = None;
                cx.notify();
            })
        });
        draw(cx);
        assert_eq!(views(cx), (false, false), "the default keeps them");
    }

    /// #940: Esc in the office a layout placed closes nothing: it has no window of its own.
    #[gpui::test]
    fn esc_in_the_placed_office_closes_nothing(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"body":{"row":["panes",{"block":"office","size":500}]}}"#, cx);
        let office = cx.update(|_, cx| view.read(cx).office_view.clone()).expect("the office");
        cx.update(|window, cx| {
            let focus = office.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(shown("office-view", cx), "Esc took the office away");
    }

    /// #940: WHEN the header's Office or SFTP button is clicked and the layout places that block
    /// THEN it shows there, its window staying shut.
    #[gpui::test]
    fn the_header_buttons_show_the_placed_office_and_browser(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",{"id":"o","block":"office","hidden":true},
            {"id":"s","block":"sftp","hidden":true}]}}"#;
        use_file(&view, text, cx);
        assert!(!shown("area-o", cx) && !shown("area-s", cx));
        view.update_in(cx, |ws, window, cx| {
            ws.open_office(&super::super::office::OpenOffice, window, cx);
            ws.open_sftp(&crate::sftp::OpenSftp, window, cx);
        });
        draw(cx);
        assert!(shown("area-o", cx), "the Office button did not show its place");
        assert!(shown("area-s", cx), "the SFTP button did not show its place");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.open.office.is_none() && ws.sftp_window().is_none(), "a window opened");
        });
    }

    /// #941: a mod's tab in front of the node with Activity gives way to what a header button
    /// shows there, and that block reads as hidden while the mod's tab covers it.
    #[gpui::test]
    fn a_mods_tab_gives_way_to_the_office_its_button_shows(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",{"id":"right","tabs":["activity","office"]}]}}"#;
        use_file(&view, text, cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.side.mod_tab = Some("ci".into())));
        view.update_in(cx, |ws, window, cx| {
            ws.open_office(&super::super::office::OpenOffice, window, cx);
        });
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.side.mod_tab, None, "the mod's tab stayed in front");
            assert!(ws.open.office.is_none(), "a window opened");
        });
    }
}
