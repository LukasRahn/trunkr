//! The sidebar (Electron's `clean-sidebar.ts` and `styles/80-sidebar.css`): one line
//! per tab, its panes under it joined by tree lines while it has more than one, the saved
//! workspaces, and the account button at its foot. Nothing moves when the mouse crosses a row: a
//! row's dot and count trade places with its buttons. A dot is the most urgent agent status of
//! its panes, and a pane row says its state in a word too. An open workspace is listed once,
//! under Workspaces (gotcha #19).

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, Window, div, prelude::*, px,
};
use manifold_account::AuthStatus;
use manifold_account::copy::SyncShown;
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::doc_tabs::{DocKind, DocRow};
use manifold_core::home::{MenuRow, pin_row};
use manifold_core::keybindings::Action as KeyAction;
use manifold_core::layout::{self, Dir, PaneId, TabKey};
use manifold_core::onboarding::COMMUNITY_DISCORD_URL;
use manifold_core::path_links::ws_link_key;
use manifold_core::sidebar::{SidebarDrag, clamp_sidebar_width};
use manifold_core::window_layout::{Block, Node, Place};
use manifold_core::workspaces;
use manifold_pulse::PulseInfo;
use manifold_pulse::display::{self, RowStatus};
use manifold_ui::{
    Align, HoverLook, MenuFamily, MenuItem, Tip, chrome, hovering, hsla, menu_anchor,
    open_dropdown, open_dropdown_above, open_menu, turn, ui_font,
};
use serde_json::Value;

use super::home::{set_hidden, set_pinned};
use super::{CARD_RADIUS, Drag, GUTTER, PaneDrag, Rename, Renamed, Workspace};
use crate::config::AppConfig;
use crate::icons::{self, icon};

mod header_tabs;
mod put_away;

/// Below this window width the sidebar and the right panel step aside on their own: at 220 px
/// the sidebar left two panes side by side too little room for their names (#532).
pub(super) const NARROW_WINDOW: f32 = 800.0;

/// A column shown or not (`visible`) in a window `width` wide: on the way under `below` it goes
/// and its setting waits in `kept`; on the way back the setting returns, whatever the toggle did
/// meanwhile. The sidebar's and the right panel's under [`NARROW_WINDOW`], a layout file's node's
/// under its `hideBelow` (#940).
pub(super) fn step_aside(visible: &mut bool, kept: &mut Option<bool>, width: f32, below: f32) {
    let narrow = width < below;
    if narrow && kept.is_none() {
        *kept = Some(std::mem::replace(visible, false));
    } else if !narrow && let Some(setting) = kept.take() {
        *visible = setting;
    }
}

/// The sidebar: shown or not, how wide, where its list is, and what is folded in it.
pub(super) struct SidebarState {
    /// Drawn now. A narrow window hides it; the toggle still shows it there.
    pub(super) visible: bool,
    /// While the window is narrower than [`NARROW_WINDOW`]: the setting from before, which the
    /// config keeps and a wide window gets back.
    wide: Option<bool>,
    /// The width as the user set it; a narrow window draws it narrower
    /// ([`fit_side_columns`](manifold_core::sidebar::fit_side_columns)) and gives this back
    /// when it grows.
    pub(super) width: f32,
    /// Where the list is scrolled to.
    scroll: gpui::ScrollHandle,
    /// Where the active tab's row was drawn last, the tab the list last brought into view, and
    /// the one whose row is being drawn to be (#1187): a tab made active is scrolled to once.
    active_row: Rc<Cell<Bounds<Pixels>>>,
    in_view: Cell<Option<usize>>,
    /// The list's size when it last brought a tab into view.
    in_view_at: Cell<gpui::Size<Pixels>>,
    to_view: Cell<Option<usize>>,
    /// Frames its row was looked for and not drawn: one more is waited for, then none.
    unseen: Cell<u8>,
    /// The tabs whose pane list the user folded, by key, so a fold stays with its tab through
    /// a reorder or a close (#891). Session-only.
    pub(super) folded: HashSet<TabKey>,
    /// The Hidden group is unfolded. Session-only, folded at start (#1228).
    hidden_open: bool,
    /// The Closed group is folded. Session-only, open at start.
    closed_folded: bool,
    /// The Put away group (#763) is folded. Session-only, open at start.
    away_folded: bool,
}

impl SidebarState {
    /// As the config left it: shown or not, and its width (`ui.sidebarVisible`,
    /// `ui.sidebarWidth`). Saving them comes with the session (#13).
    pub(super) fn load(cx: &App) -> Self {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let visible = ui.and_then(|u| u.get("sidebarVisible")).and_then(|v| v.as_bool());
        let width = ui.and_then(|u| u.get("sidebarWidth")).and_then(|v| v.as_f64());
        Self {
            visible: visible.unwrap_or(true),
            wide: None,
            width: clamp_sidebar_width(width.unwrap_or(220.0) as f32),
            scroll: gpui::ScrollHandle::new(),
            active_row: Rc::default(),
            in_view: Cell::new(None),
            in_view_at: Cell::default(),
            to_view: Cell::new(None),
            unseen: Cell::new(0),
            folded: HashSet::new(),
            hidden_open: false,
            closed_folded: false,
            away_folded: false,
        }
    }

    /// For a window `width` wide: on the way under [`NARROW_WINDOW`] the sidebar goes and its
    /// setting is kept aside; on the way back the setting returns, whatever the toggle did
    /// meanwhile.
    pub(super) fn fit_window(&mut self, width: f32) {
        step_aside(&mut self.visible, &mut self.wide, width, NARROW_WINDOW);
    }

    /// Shown or not as the config keeps it (`ui.sidebarVisible`), which a narrow window leaves be.
    pub(super) fn setting(&self) -> bool {
        self.wide.unwrap_or(self.visible)
    }
}

/// A tab row being dragged to another place in the list.
#[derive(Clone)]
struct DraggedTab {
    /// By key: a tab closing during the drag moves the indices.
    key: TabKey,
    title: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        div()
            .flex()
            .items_center()
            .h(px(26.0))
            .px(px(8.0))
            .rounded(manifold_ui::rpx(7.0))
            .bg(hsla(tab_fill(true, &t, cx).unwrap_or(t.bg_active)))
            .border_1()
            .border_color(hsla(t.border))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_SM))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.text))
            .child(self.title.clone())
    }
}

impl Workspace {
    /// Where a layout file's stack `node` keeps its list's scroll; `None` in the default.
    pub(super) fn stack_scroll(&self, node: &Node) -> Option<(SharedString, &gpui::ScrollHandle)> {
        let run = self.node_run(node)?;
        Some((format!("stack-{}", node.key).into(), &run.scroll))
    }

    /// A tab made active out of the list's view is scrolled to (#1187): the frame after the
    /// switch, once its row was drawn, the list moves just enough to show it whole.
    fn keep_active_tab_in_view(&self, handle: &gpui::ScrollHandle, cx: &mut Context<Self>) {
        let (active, side) = (self.tabs.active_index(), &self.sidebar);
        // A list that changed size (the window shrank) looks again.
        let size = handle.bounds().size;
        if side.in_view.get() == Some(active) && side.in_view_at.get() == size {
            return;
        }
        let again = |cx: &mut Context<Self>| {
            let this = cx.entity();
            cx.defer(move |cx| this.update(cx, |_, cx| cx.notify()));
        };
        if side.to_view.get() != Some(active) {
            // This frame draws its row; the next one knows where.
            side.to_view.set(Some(active));
            side.active_row.set(Bounds::default());
            side.unseen.set(0);
            return again(cx);
        }
        let (row, view) = (side.active_row.get(), handle.bounds());
        if row.is_empty() || view.is_empty() {
            // One frame more, then given up (the sidebar hidden, the tab under a group).
            if side.unseen.get() == 0 {
                side.unseen.set(1);
                return again(cx);
            }
            side.in_view.set(Some(active));
            side.in_view_at.set(size);
            return;
        }
        side.in_view.set(Some(active));
        side.in_view_at.set(size);
        let mut offset = handle.offset();
        if row.bottom() > view.bottom() {
            offset.y -= row.bottom() - view.bottom();
        } else if row.top() < view.top() {
            offset.y += view.top() - row.top();
        }
        handle.set_offset(offset);
    }

    /// A stack of blocks in one card (#940): the default layout's `left` is today's sidebar, its
    /// tabs and workspaces in one list that scrolls, the account at its foot. `scroll`: where its
    /// list keeps its scroll (a layout file's stack its own, [`Workspace::stack_scroll`]); `None`:
    /// the sidebar's.
    pub(super) fn render_stack(
        &self,
        scroll: Option<(SharedString, &gpui::ScrollHandle)>,
        places: &[Place],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = *chrome(cx);
        let mut list_body = div().flex().flex_col().pt(px(4.0)).px(px(6.0)).pb(px(8.0));
        let tabs: Vec<Vec<PaneId>> =
            (0..self.tabs.count()).map(|index| self.panes_in_tab(index)).collect();
        // A tab that shows a saved workspace is that workspace's row, under Workspaces, while the
        // layout lists the workspaces; else it is under Tabs, so no open tab is out of reach.
        let all = !self.layout.has(&Block::Workspaces);
        for place in places {
            match place.block {
                Block::Tabs => list_body = self.tab_list(list_body, &tabs, all, &t, cx),
                Block::Workspaces => {
                    list_body = list_body.children(self.workspace_rows(&tabs, &t, cx))
                }
                _ => {}
            }
        }
        // Only the stack that lists the tabs follows the active one.
        if places.iter().any(|p| p.block == Block::Tabs) {
            let handle = scroll.as_ref().map_or(&self.sidebar.scroll, |(_, s)| *s);
            self.keep_active_tab_in_view(handle, cx);
        }
        let list = match scroll {
            Some((id, scroll)) => manifold_ui::ScrollArea::new(id, scroll),
            None => manifold_ui::ScrollArea::new("sidebar-list", &self.sidebar.scroll),
        };
        let list = list.child(list_body);
        let account = places.iter().any(|p| p.block == Block::Account).then(|| {
            div()
                .relative()
                .flex_none()
                .p(px(6.0))
                .border_t_1()
                .border_color(hsla(t.border_soft()))
                .child(super::onboarding::probe(&self.onboarding.spots.account))
                .child(account_button(false, &t, cx))
        });
        div()
            .relative()
            .flex()
            .flex_col()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border(manifold_ui::line())
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            // A theme's fill (#997) under the list.
            .children(crate::theme::style(cx).sidebar.as_ref().map(|fill| {
                // Inside the card's line: its radius less the line.
                let corners = gpui::Corners::all(manifold_ui::inner_rpx(CARD_RADIUS));
                manifold_ui::fill_layer(fill, corners).debug_selector(|| "sidebar-fill".into())
            }))
            // The tour's sidebar step points at the stack with the tabs.
            .when(places.iter().any(|p| p.block == Block::Tabs), |d| {
                d.child(super::onboarding::probe(&self.onboarding.spots.sidebar))
            })
            .child(div().flex_1().min_h(px(0.0)).child(list))
            .children(account)
    }

    /// The `tabs` block's rows (#940): the plain tabs with their panes, the documents and Put
    /// away, under Tabs; with `all`, the saved workspaces' open tabs among them.
    fn tab_list(
        &self,
        mut list: Div,
        tabs: &[Vec<PaneId>],
        all: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        // A put-away tab is in Put away (#763).
        let plain: Vec<usize> = (0..tabs.len())
            .filter(|&i| (all || self.saved_workspace_of(i, cx).is_none()) && !self.tabs.is_away(i))
            .collect();
        let docs = self.side.doc_rows();
        let away = self.away_rows(tabs, t, cx);
        if !plain.is_empty() || !docs.is_empty() || !away.is_empty() {
            list = list.child(section("Tabs", t));
        }
        for index in plain {
            if tabs[index].is_empty() {
                continue;
            }
            let rows = self.tab_rows(index, &tabs[index], t, cx);
            list = list.children(self.with_menu(rows, RowMenu::Tab(tabs[index][0]), cx));
        }
        for doc in docs {
            list = list.child(self.doc_row(doc, t, cx));
        }
        list.children(away)
    }

    /// The gap beside the sidebar: its resize grip, with the dividers' pill.
    pub(super) fn render_sidebar_divider(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let held = matches!(self.drags.divider, Some(Drag::Sidebar(_)));
        div()
            .group("divider")
            .relative()
            .flex_none()
            .w(px(GUTTER))
            .h_full()
            .cursor_col_resize()
            .child(Self::divider_pill(Dir::Row, held, t))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let (row, panel) = (Self::row_width(window), this.side.shown_width());
                    let x = event.position.x.into();
                    let drag = SidebarDrag::begin(x, row, this.sidebar.width, panel, GUTTER);
                    this.drags.divider = Some(Drag::Sidebar(drag));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// A tab's row, and its pane rows while it lists them: a tab of one pane IS its row.
    fn tab_rows(
        &self,
        index: usize,
        panes: &[PaneId],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Under a document no tab row is the active one: the document's row is.
        let active_tab = index == self.tabs.active_index() && self.side.front().is_none();
        let lists = panes.len() > 1;
        let key = self.tabs.tab_key(index);
        let folded = key.is_some_and(|key| self.sidebar.folded.contains(&key));
        let listing = lists && !folded;
        // The active row is filled only while it does not list its panes; while it does, its
        // active pane's row carries the fill.
        let filled = active_tab && !listing;
        let fill = tab_fill(filled, t, cx);
        let ground = fill.unwrap_or(t.bg);
        // A card points at a pane of this tab, which lists no rows of its own (#688).
        let pointed = self.pointed_pane();
        let lit = !listing && pointed.is_some_and(|p| panes.contains(&p));
        let title = self.shown_tab_title(index, cx);
        let hover = t.hover;
        let own = panes.to_vec();
        // Clicks name the tab by a pane in it (see `select_tab_of`).
        let first = panes[0];
        let workspace = self.saved_workspace_of(index, cx);
        let warning = workspace.as_ref().and_then(|id| {
            let key = ws_link_key(id);
            self.saved.missing.contains(&key).then(|| {
                let tag = relink_tag(t, true).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.relink(key.clone(), cx);
                    },
                ));
                Tip::new(
                    ("open-workspace-relink", index),
                    "This workspace's folder is missing on this device. Click to re-link",
                    tag,
                )
            })
        });
        let slot = if lists {
            twisty(index, folded, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    // Folding must not also select the row.
                    cx.stop_propagation();
                    if let Some(key) = key
                        && !this.sidebar.folded.remove(&key)
                    {
                        this.sidebar.folded.insert(key);
                    }
                    cx.notify();
                }))
                .into_any_element()
        } else {
            div()
                .flex_none()
                .size(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(icons::SHELL, 14.0).text_color(hsla(t.text_faint)))
                .into_any_element()
        };
        let close_tab = cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.close_tab_of(first, window, cx);
        });
        let close = nav_button(("close-tab", index), 22.0, icons::CLOSE, t).on_click(close_tab);
        let buttons = div()
            .flex()
            .gap(px(2.0))
            .children(workspace.as_ref().map(|id| {
                let id = id.clone();
                Tip::new(
                    ("new-workspace-pane-tip", index),
                    "New pane",
                    nav_button(("new-workspace-pane", index), 22.0, icons::PLUS, t).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.new_workspace_pane(
                                &super::NewWorkspacePane { id: id.clone() },
                                window,
                                cx,
                            );
                        }),
                    ),
                )
            }))
            .child(close);
        let pulses: Vec<Option<PulseInfo>> =
            panes.iter().map(|&id| self.pulse_of(id, cx)).collect();
        let status = display::row_status(pulses.iter().map(Option::as_ref));
        let rest = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            // A dot per tab, its panes' most urgent status. Hidden, not gone, while each pane has
            // its own: the count keeps its place.
            .child(dot(status, ground, t).when(listing, |d| d.invisible()))
            .child(count(panes.len(), t));
        let row = div()
            .id(("tab-row", index))
            .debug_selector(move || format!("tab-row-{index}"))
            .group("nav-row")
            .relative()
            .when(active_tab, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            .flex_none()
            .h(px(30.0))
            .py(px(2.0))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_tab_of(first, window, cx)
            }))
            // Not while a name is being typed (`draggable = false`).
            .when_some(
                self.tabs.tab_key(index).filter(|_| self.renaming.is_none() && workspace.is_none()),
                |d, key| {
                    d.on_drag(DraggedTab { key, title: title.clone() }, |tab, grab, _, cx| {
                        manifold_ui::drag_chip(tab.clone(), grab, cx)
                    })
                },
            )
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                if let Some(from) = this.tabs.index_of_key(dragged.key) {
                    this.move_tab(from, index, cx)
                }
            }))
            // A pane header let go here moves that pane into this tab (`moveSession`).
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.move_pane_to_tab_of(dragged.pane, first, window, cx)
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
                    .text_size(px(tokens::UI_FONT_SM))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.text))
                    .when_some(fill, |d, fill| d.bg(hsla(fill)))
                    .when(!filled, |d| d.group_hover("nav-row", |s| s.bg(hsla(hover_on(fill, t)))))
                    // Lit while a header from another tab is over it: only those move.
                    .drag_over::<PaneDrag>(move |s, drag, _, _| {
                        if own.contains(&drag.pane) { s } else { s.bg(hsla(hover)) }
                    })
                    .when(lit, |d| d.child(pointed_ring(7.0, ("tab-row-lit", index), t)))
                    .child(slot)
                    .child(self.tab_title(index, first, title, cx))
                    .children(warning)
                    .child(swap("nav-row", 46.0, rest, buttons)),
            );
        let mut rows = vec![row.into_any_element()];
        if listing {
            let last = panes.len() - 1;
            for (at, &id) in panes.iter().enumerate() {
                let active = active_tab && id == self.active;
                rows.push(self.pane_row(id, active, at == last, t, cx).into_any_element());
            }
        }
        rows
    }

    /// A pane under its tab's row: a click shows it full-frame (or the layout again, on the one
    /// that fills the frame), × closes it the way Alt+W does, in two presses. A pane in its own
    /// window has the window icon instead of ×: closing that window brings it home.
    fn pane_row(
        &self,
        id: PaneId,
        active: bool,
        last: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let line = hsla(t.border_soft());
        let close_pane = cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // The second click of a double-click is no confirmation.
            if event.click_count() < 2 {
                this.select_tab_of(id, window, cx);
                this.activate(id, window, cx);
                this.close_press(id, window, cx);
            }
        });
        let close =
            nav_button(("close-pane", id), PANE_CLOSE, icons::CLOSE, t).on_click(close_pane);
        let info = self.pulse_of(id, cx);
        let status = display::row_status([info.as_ref()]);
        let kind = self.pane_mark(id, info.as_ref());
        let detached = self.detached.panes.contains_key(&id);
        let shown_word = display::status_word(info.as_ref());
        // Only the active pane's row carries the tab's fill; the others are no tabs.
        let fill = active.then(|| tab_fill(true, t, cx)).flatten();
        let ground = fill.unwrap_or(t.bg);
        // A docked row with only its mark in the tail keeps the rest of the ×'s room free at the
        // name's end, and its time takes that room (both hide on hover): so the time sits beside
        // the mark as it does beside a word (#838).
        let spare = if shown_word.is_none() && !detached { PANE_CLOSE - MARK } else { 0.0 };
        // How long its agent's state has held (#753): the first to give way, whole or not at all
        // (#838), never a shorter number; hidden with the word while the mouse is on the row.
        let age_text = display::is_agent(info.as_ref())
            .then(|| self.state_age(id, manifold_ui::mono_ms()))
            .flatten();
        let age = age_text.clone().map(|age| {
            div()
                .debug_selector(move || format!("pane-row-age-{id}"))
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .ml(px(-spare))
                .when(!detached, |d| d.group_hover("nav-pane", |s| s.invisible()))
                .child(age)
        });
        let label = self.shown_pane_label(id, cx);
        // A torn-off row's hover hides nothing, so its name's tooltip says the time too, always:
        // the row cannot tell when its time went to the hidden line (#838).
        let name = match age_text.filter(|_| detached) {
            Some(age) => Tip::new(("pane-row-name", id), format!("{label} · {age}"), label)
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
            None => cut_name(("pane-row-name", id), label),
        };
        let own_window = detached.then(|| {
            icon(icons::WINDOW, 12.0)
                .debug_selector(move || format!("pane-row-window-{id}"))
                .text_color(hsla(t.text_faint))
        });
        // The name, its window icon and the time on one line that wraps: a time with no room
        // beside the name's first 40 px goes to a second line, out of sight, and the name takes
        // its room (#838). The line is the row's height, so nothing moves when the time goes.
        let lead = div()
            .debug_selector(move || format!("pane-row-lead-{id}"))
            .flex()
            .flex_wrap()
            .items_center()
            .flex_1()
            .min_w(px(if detached { 40.0 + 6.0 + 12.0 } else { 40.0 + spare }))
            .h(px(ROW_LINE))
            .line_height(px(ROW_LINE))
            .overflow_hidden()
            .gap_x(px(6.0))
            .child(name.min_w(px(40.0)).mr(px(spare)))
            .children(own_window)
            .children(age);
        let rest = div()
            .flex()
            .min_w(px(0.0))
            .items_center()
            .gap(px(6.0))
            .children(shown_word.map(|w| word(id, w, status, ground, t)))
            // A badge stands in for the mark: "Needs approval" keeps its room (#752).
            .when(status.and_then(RowStatus::badge).is_none(), |d| d.child(dot(status, ground, t)));
        let tail = if detached { rest } else { swap("nav-pane", PANE_CLOSE - spare, rest, close) };
        // In a narrow sidebar the word gives way (cut, whole in its tip) before the name's first
        // 40 px: the row that wants a look still says which pane it is.
        let tail = tail.flex_shrink(1.0).debug_selector(move || format!("pane-row-tail-{id}"));
        div()
            .id(("pane-row", id))
            // The pane's own menu (#578), on the pane: its tab comes up and it is the active one.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_pane_row_menu(id, e.position, window, cx);
                }),
            )
            .group("nav-pane")
            .relative()
            .flex_none()
            .ml(px(24.0))
            .h(px(28.0))
            .py(px(3.0))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.maximize_pane(id, window, cx)
            }))
            // The tree lines, left of the row: down from the row above (to the middle on the last
            // row), and a branch to this one.
            .child(
                div()
                    .absolute()
                    .left(px(-10.0))
                    .top(px(0.0))
                    .w(px(1.0))
                    .h(px(if last { 14.0 } else { 28.0 }))
                    .bg(line),
            )
            .child(div().absolute().left(px(-10.0)).top(px(14.0)).w(px(8.0)).h(px(1.0)).bg(line))
            .child(
                div()
                    .debug_selector(move || format!("pane-row-{id}"))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h_full()
                    .pl(px(6.0))
                    .pr(px(4.0))
                    .rounded(manifold_ui::rpx(6.0))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(if active { t.text } else { t.text_dim }))
                    .when_some(fill, |d, fill| d.bg(hsla(fill)))
                    .when(!active, |d| d.group_hover("nav-pane", |s| s.bg(hsla(t.hover))))
                    .when(self.pointed_pane() == Some(id), |d| {
                        d.child(pointed_ring(6.0, ("pane-row-lit", id as usize), t))
                    })
                    .child(icon(kind, 14.0).text_color(hsla(t.text_faint)))
                    .child(lead)
                    .child(tail),
            )
    }
}

impl Workspace {
    /// The mark pane `id` shows in its sidebar row and in Ctrl+K: what it is, an agent by its
    /// own mark (#755, #990), else a shell.
    pub(super) fn pane_mark(&self, id: PaneId, info: Option<&PulseInfo>) -> &'static [u8] {
        if self.is_browser(id) {
            icons::GLOBE
        } else if let Some(place) = self.block_of(id) {
            super::block_pane::block_glyph(&place.block)
        } else if self.panes.get(&id).is_some_and(|p| p.launch.ssh.is_some()) {
            icons::SERVER
        } else if let Some(own) = icons::agent_icon(info) {
            own
        } else {
            icons::SHELL
        }
    }

    /// An open document (#1215): a click brings it in front of the panes, × closes it (its panel
    /// asks first about unsaved changes). No dot, no count, no rename and no drag: it is a file or
    /// a note, not a set of sessions.
    fn doc_row(&self, doc: DocRow, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let kind = doc.kind;
        let (key, glyph) = match kind {
            DocKind::File => (0usize, icons::FILE),
            DocKind::Note => (1, icons::NOTE),
        };
        let close = nav_button(("close-doc", key), 22.0, icons::CLOSE, t).on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_doc(kind, window, cx);
            },
        ));
        let fill = tab_fill(doc.active, t, cx);
        let row =
            div()
                .id(("doc-row", key))
                .group("nav-row")
                .flex_none()
                .h(px(30.0))
                .py(px(2.0))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_doc(kind, window, cx)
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
                        .text_size(px(tokens::UI_FONT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(t.text))
                        .when_some(fill, |d, fill| d.bg(hsla(fill)))
                        .when(!doc.active, |d| {
                            d.group_hover("nav-row", |s| s.bg(hsla(hover_on(fill, t))))
                        })
                        .child(
                            div()
                                .flex_none()
                                .size(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(glyph, 14.0).text_color(hsla(t.text_faint))),
                        )
                        .child(name(doc.info.title.clone().into()))
                        .child(swap("nav-row", 22.0, div(), close)),
                );
        // Its path, as screenshot mode shows one (#762, #944).
        let tip = super::screenshot::shown_path(&doc.info.tip, cx).unwrap_or(doc.info.title);
        Tip::new(("doc-tip", key), tip, row).into_any_element()
    }

    /// A tab row's title: the inline field while it is being renamed, else the name, which a
    /// double-click renames (`clean-sidebar.ts`'s `rename`).
    fn tab_title(
        &self,
        index: usize,
        first: PaneId,
        title: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(Rename { field, .. }) =
            self.renaming.as_ref().filter(|r| r.what == Renamed::Tab(first))
        {
            // `.sb-edit`: as wide as the name was.
            return div().flex_1().min_w(px(0.0)).child(field.clone()).into_any_element();
        }
        div()
            .id(("tab-title", index))
            .flex_1()
            .min_w(px(0.0))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    cx.stop_propagation();
                    this.begin_rename_tab(first, window, cx);
                }
            }))
            .child(cut_name(("tab-title-text", index), title))
            .into_any_element()
    }
}

/// Which menu a row's right click opens (`sidebar-menus.ts`).
#[derive(Clone)]
enum RowMenu {
    /// A plain tab, named by a pane in it.
    Tab(PaneId),
    /// An open workspace and a pane of its tab.
    Open(String, PaneId),
    /// A closed workspace; `true` in the Hidden group.
    Closed(String, bool),
    /// A put-away tab (#763), named by a pane in it.
    Away(PaneId),
}

type Act = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

impl Workspace {
    /// The saved workspace tab `index` shows, if it shows one that still exists.
    fn saved_workspace_of(&self, index: usize, cx: &gpui::App) -> Option<String> {
        let id = self.tabs.tab(index)?.workspace_id.clone()?;
        let config = &cx.try_global::<AppConfig>()?.0.config;
        workspaces::find(config, &id).map(|_| id)
    }

    /// The saved workspaces the sidebar lists, most recently opened first: whether there is any,
    /// then the open ones, the closed ones and the hidden closed ones. Screenshot mode lists no
    /// private one, open or closed (#762); a put-away one is in Put away, under Tabs (#763).
    pub(super) fn listed_workspaces(&self, cx: &App) -> (bool, Vec<Value>, Vec<Value>, Vec<Value>) {
        let mut saved = cx
            .try_global::<AppConfig>()
            .map(|c| workspaces::recent(&c.0.config))
            .unwrap_or_default();
        if super::screenshot::on(cx) {
            saved.retain(|w| !workspaces::is_private(w));
        }
        let id_of = |w: &Value| w["id"].as_str().unwrap_or_default().to_owned();
        let none = saved.is_empty();
        saved.retain(|w| {
            self.tabs.tab_of_workspace(&id_of(w)).is_none_or(|i| !self.tabs.is_away(i))
        });
        let (open, closed): (Vec<Value>, Vec<Value>) =
            saved.into_iter().partition(|w| self.tabs.tab_of_workspace(&id_of(w)).is_some());
        let (hidden, closed): (Vec<Value>, Vec<Value>) =
            closed.into_iter().partition(workspaces::is_hidden);
        (none, open, closed, hidden)
    }

    /// The saved workspaces under their heading (`buildSidebarModel`): the open ones first, each
    /// with its panes like a tab, then the closed ones, most recently opened first. The hidden ones
    /// that are closed come last, under a heading that folds them and starts folded (#1228).
    fn workspace_rows(
        &self,
        tabs: &[Vec<PaneId>],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let id_of = |w: &Value| w["id"].as_str().unwrap_or_default().to_owned();
        let (none, open, closed, hidden) = self.listed_workspaces(cx);
        let add = nav_button("new-workspace", 22.0, icons::PLUS, t).on_click(cx.listener(
            |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.new_workspace(&super::NewWorkspace, window, cx);
            },
        ));
        let heading = section("Workspaces", t).child(div().flex_1()).child(add);
        let mut rows = vec![heading.into_any_element()];
        if none {
            rows.push(
                div()
                    .pt(px(2.0))
                    .px(px(8.0))
                    .pb(px(8.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .child("No workspaces yet. Create one with +.")
                    .into_any_element(),
            );
        }
        for w in &open {
            let id = id_of(w);
            // As under Tabs: a tab with no pane has no row to show (`tab_rows` takes its first).
            let Some(index) = self.tabs.tab_of_workspace(&id).filter(|&i| !tabs[i].is_empty())
            else {
                continue;
            };
            let row = self.tab_rows(index, &tabs[index], t, cx);
            rows.extend(self.with_menu(row, RowMenu::Open(id, tabs[index][0]), cx));
        }
        // "Closed" has its heading only with open ones above to set it apart from.
        let headed = !closed.is_empty() && !open.is_empty();
        if headed {
            let toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.sidebar.closed_folded = !this.sidebar.closed_folded;
                cx.notify();
            });
            let folded = self.sidebar.closed_folded;
            let heading = group_heading("Closed", closed.len(), folded, t).on_click(toggle);
            rows.push(heading.into_any_element());
        }
        if !headed || !self.sidebar.closed_folded {
            for (n, w) in closed.iter().enumerate() {
                rows.push(self.closed_row(w, n + 1, false, t, cx));
            }
        }
        if !hidden.is_empty() {
            let open = self.sidebar.hidden_open;
            let toggle = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.sidebar.hidden_open = !this.sidebar.hidden_open;
                cx.notify();
            });
            let heading = group_heading("Hidden", hidden.len(), !open, t).on_click(toggle);
            rows.push(heading.into_any_element());
            if open {
                for (n, w) in hidden.iter().enumerate() {
                    rows.push(self.closed_row(w, closed.len() + n + 1, true, t, cx));
                }
            }
        }
        rows
    }

    /// A closed workspace's row (`closedRow`), the `n`th closed one: dim, its name and how many
    /// panes it saves, or the re-link tag when its folder is missing on this device. A click opens
    /// it.
    fn closed_row(
        &self,
        w: &Value,
        n: usize,
        hidden: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = w["id"].as_str().unwrap_or_default().to_owned();
        let title: SharedString = super::screenshot::closed_name(w, n, cx).into();
        let key = ws_link_key(&id);
        let tail = if self.saved.missing.contains(&key) {
            relink_tag(t, false)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.relink(key.clone(), cx);
                }))
                .into_any_element()
        } else {
            count(workspaces::saved_panes(w), t).into_any_element()
        };
        let open = id.clone();
        let row = div()
            .id(SharedString::from(format!("ws-{id}")))
            .flex_none()
            .h(px(30.0))
            .py(px(2.0))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_or_focus(&open, window, cx)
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
                    // The slot stays empty: a closed workspace has no panes to fold.
                    .child(div().flex_none().size(px(16.0)))
                    .child(cut_name(SharedString::from(format!("ws-name-{id}")), title))
                    .child(tail),
            );
        let mut rows =
            self.with_menu(vec![row.into_any_element()], RowMenu::Closed(id, hidden), cx);
        rows.pop().unwrap_or_else(|| div().into_any_element())
    }

    /// `rows` with the first one opening `menu` on a right click.
    fn with_menu(
        &self,
        mut rows: Vec<AnyElement>,
        menu: RowMenu,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if rows.is_empty() {
            return rows;
        }
        let first = rows.remove(0);
        let wrapped = div()
            .flex_none()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_row_menu(&menu, e.position, window, cx);
                }),
            )
            .child(first);
        rows.insert(0, wrapped.into_any_element());
        rows
    }

    fn open_row_menu(
        &mut self,
        menu: &RowMenu,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.row_menu_items(menu, false, cx);
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    /// Workspace `id`'s menu for Home (#582): the sidebar's, open or closed as it is now.
    #[cfg(test)]
    pub(super) fn workspace_menu_items(&self, id: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        self.workspace_menu_items_as(id, None, cx)
    }

    /// [`Self::workspace_menu_items`], its remove question naming the workspace `name` where Home
    /// shows it so (#961), else as the sidebar names it.
    pub(super) fn workspace_menu_items_as(
        &self,
        id: &str,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let pane =
            self.tabs.tab_of_workspace(id).and_then(|i| self.panes_in_tab(i).first().copied());
        let menu = match pane {
            Some(pane) => RowMenu::Open(id.to_owned(), pane),
            None => {
                let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
                let found = config.and_then(|c| workspaces::find(c, id));
                RowMenu::Closed(id.to_owned(), found.is_some_and(workspaces::is_hidden))
            }
        };
        self.row_menu_items_as(&menu, true, name, cx)
    }

    /// The row menus of `sidebar-menus.ts`: a plain tab's, an open workspace's, a closed one's and
    /// a hidden one's (#582), and a put-away tab's (#763). No shortcuts: a chord acts on the
    /// active tab, not on this row. From Home (`home`), the rows that act on an open workspace's
    /// tab switch to it first.
    fn row_menu_items(&self, menu: &RowMenu, home: bool, cx: &mut Context<Self>) -> Vec<MenuItem> {
        self.row_menu_items_as(menu, home, None, cx)
    }

    /// [`Self::row_menu_items`], Remove workspace… asking by `name` where given (#961).
    fn row_menu_items_as(
        &self,
        menu: &RowMenu,
        home: bool,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let this = cx.weak_entity();
        let item = |label: &'static str, f: Act| {
            let this = this.clone();
            MenuItem::item(label, move |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| f(ws, window, cx));
            })
        };
        // Greyed out on the last open tab: the screen shows one.
        let put_away = |pane: PaneId| {
            let put =
                Box::new(move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    ws.put_away_tab_of(pane, window, cx)
                });
            let row = item("Put away", put);
            let can = self.tab_index_of_pane(pane).is_some_and(|i| self.tabs.can_put_away(i));
            if can { row } else { row.disabled() }
        };
        let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()).unwrap_or_default();
        match menu.clone() {
            RowMenu::Tab(pane) => {
                // A plain tab with a pane in it, one too (#642; Electron's `canSaveAsWorkspace`
                // wanted two). One whose panes are all out in windows of their own has nothing to
                // save: the click would do nothing.
                let tab = self.tab_index_of_pane(pane).and_then(|i| self.tabs.tab(i));
                let can_save = tab.is_some_and(|t| {
                    t.workspace_id.is_none() && !layout::panes(&t.tree).is_empty()
                });
                let save = item(
                    "Save as workspace\u{2026}",
                    Box::new(move |ws, window, cx| ws.prompt_save_tab(pane, window, cx)),
                );
                vec![
                    item(
                        "Rename",
                        Box::new(move |ws, window, cx| ws.begin_rename_tab(pane, window, cx)),
                    ),
                    if can_save { save } else { save.disabled() },
                    put_away(pane),
                    MenuItem::Separator,
                    item(
                        "Close tab",
                        Box::new(move |ws, window, cx| ws.close_tab_of(pane, window, cx)),
                    ),
                ]
            }
            RowMenu::Open(id, pane) => {
                let remove = id.clone();
                let (add, shown) = (id.clone(), id.clone());
                let mut items = vec![
                    item(
                        "New pane",
                        Box::new(move |ws, window, cx| {
                            // It selects the tab, which takes Home away too.
                            ws.new_workspace_pane(
                                &super::NewWorkspacePane { id: add.clone() },
                                window,
                                cx,
                            );
                        }),
                    ),
                    item(
                        "Rename",
                        Box::new(move |ws, window, cx| {
                            // From Home: its tab, and the sidebar its field lives in.
                            if home {
                                ws.open_or_focus(&shown, window, cx);
                                ws.show_tab_list();
                            }
                            ws.begin_rename_tab(pane, window, cx)
                        }),
                    ),
                    menu_row(pin_row(&config, &id), &id, cx),
                    super::screenshot::private_row(&config, &id, cx),
                ];
                items.extend(self.workspace_layout_row(&config, &id, cx));
                items.extend(self.about_row(&id, cx));
                items.extend(self.mcp_servers_row(&id, cx));
                // "Sync Claude memory" (#280): this device's switch for its memory notes.
                items.extend(crate::sync::memory_switch(Some(&format!("ws:{id}")), cx));
                items.extend([
                    put_away(pane),
                    MenuItem::Separator,
                    item(
                        "Close workspace",
                        Box::new(move |ws, window, cx| ws.close_tab_of(pane, window, cx)),
                    ),
                    item(
                        "Remove workspace\u{2026}",
                        Box::new(move |ws, window, cx| {
                            ws.confirm_remove_as(remove.clone(), name.clone(), window, cx)
                        }),
                    )
                    .danger(),
                ]);
                items
            }
            RowMenu::Closed(id, hidden) => {
                let (open, remove) = (id.clone(), id.clone());
                let mut items = vec![item(
                    "Open",
                    Box::new(move |ws, window, cx| ws.open_or_focus(&open, window, cx)),
                )];
                // No Pin in the Hidden group: hiding dropped it, and a pin brings it back.
                if !hidden {
                    items.push(menu_row(pin_row(&config, &id), &id, cx));
                }
                let hide = if hidden { MenuRow::Show } else { MenuRow::Hide };
                items.push(menu_row(hide, &id, cx));
                items.push(super::screenshot::private_row(&config, &id, cx));
                items.extend(self.workspace_layout_row(&config, &id, cx));
                items.extend(self.about_row(&id, cx));
                items.extend(self.mcp_servers_row(&id, cx));
                // "Sync Claude memory" (#280): this device's switch for its memory notes.
                items.extend(crate::sync::memory_switch(Some(&format!("ws:{id}")), cx));
                items.push(MenuItem::Separator);
                items.push(
                    item(
                        "Remove workspace\u{2026}",
                        Box::new(move |ws, window, cx| {
                            ws.confirm_remove_as(remove.clone(), name.clone(), window, cx)
                        }),
                    )
                    .danger(),
                );
                items
            }
            RowMenu::Away(pane) => {
                let saved =
                    self.tab_index_of_pane(pane).and_then(|i| self.saved_workspace_of(i, cx));
                let close = if saved.is_some() { "Close workspace" } else { "Close tab" };
                vec![
                    item(
                        "Bring back",
                        Box::new(move |ws, window, cx| ws.bring_back_shown(pane, window, cx)),
                    ),
                    MenuItem::Separator,
                    item(close, Box::new(move |ws, window, cx| ws.close_tab_of(pane, window, cx))),
                ]
            }
        }
    }
}

impl Workspace {
    /// "MCP servers…" of a saved workspace's menu (#631, with the MCP library): which of the
    /// installed servers its agents get. Its value says how many it chose, or "All".
    fn mcp_servers_row(&self, id: &str, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !manifold_core::flags::Flags::this_build().mcp_library {
            return None;
        }
        let chosen = crate::mcp_library::workspace_choice(cx, id);
        let value = chosen.map_or_else(|| "All".to_owned(), |chosen| chosen.len().to_string());
        let (id, this) = (id.to_owned(), cx.weak_entity());
        let row = MenuItem::item("MCP servers\u{2026}", move |window, cx| {
            let _ = this.update(cx, |ws, cx| ws.ask_mcp_servers(&id, window, cx));
        });
        Some(row.right(value))
    }
}

/// A Pin / Hide / Show row (`pinMenuItem`, `hideMenuItem`): Pin to Home is a ✓ switch, greyed
/// out with "Home full" when Home holds no more.
fn menu_row(row: MenuRow, id: &str, cx: &Context<Workspace>) -> MenuItem {
    let (id, this) = (id.to_owned(), cx.weak_entity());
    let item = MenuItem::item(row.label(), move |window, cx| {
        match row {
            MenuRow::Pin => set_pinned(&id, true, window, cx),
            MenuRow::Unpin => set_pinned(&id, false, window, cx),
            MenuRow::Hide => set_hidden(&id, true, window, cx),
            MenuRow::Show => set_hidden(&id, false, window, cx),
            MenuRow::PinFull => {}
        }
        let _ = this.update(cx, |_, cx| cx.notify());
    });
    match row {
        MenuRow::Pin => item.current(false),
        MenuRow::Unpin => item.current(true),
        MenuRow::PinFull => item.current(false).disabled().right("Home full"),
        MenuRow::Hide | MenuRow::Show => item,
    }
}

/// A synced workspace whose folder is missing on this device (gotcha #20): a danger-tinted tag
/// that re-links on click (`.sb-warn-tag`).
fn relink_tag(t: &ChromeTheme, compact: bool) -> Stateful<Div> {
    div()
        .id("relink")
        .flex_none()
        // The ⚠ alone sits tighter (`.nav-relink-compact`).
        .px(px(if compact { 4.0 } else { 5.0 }))
        .rounded(manifold_ui::rpx(4.0))
        .border_1()
        .border_color(hsla(t.danger.with_alpha(0.45)))
        .bg(hsla(t.danger.with_alpha(0.14)))
        .hover(|s| s.bg(hsla(t.danger.with_alpha(0.26))))
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(gpui::relative(1.5))
        .text_color(hsla(t.danger))
        .child(if compact { "\u{26a0}" } else { "\u{26a0} re-link" })
}

/// The heading of a group of rows that folds them (`.nav-closed`): chevron, word, count, and a
/// line to the edge.
fn group_heading(label: &'static str, rows: usize, folded: bool, t: &ChromeTheme) -> Stateful<Div> {
    let chevron = icon(icons::CHEVRON, 12.0)
        .text_color(hsla(t.text_faint))
        .group_hover("nav-closed", |s| s.text_color(hsla(t.text_dim)));
    // It turns as the group folds and unfolds (`.nav-closed svg`'s transition).
    let chevron = turn(
        SharedString::from(format!("turn-{label}")),
        chevron,
        folded,
        -std::f32::consts::FRAC_PI_2,
    );
    div()
        .id(label)
        .group("nav-closed")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .w_full()
        .h(px(28.0))
        .mt(px(4.0))
        .pl(px(8.0))
        .pr(px(6.0))
        .rounded(manifold_ui::rpx(7.0))
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .hover(|s| s.text_color(hsla(t.text_dim)))
        .child(chevron)
        .child(label)
        .child(count(rows, t))
        .child(div().flex_1().h(px(1.0)).bg(hsla(t.border_soft())))
}

/// The accent ring around the row of the pane a card points at (#688): over the row, so it moves
/// nothing in it.
fn pointed_ring(radius: f32, id: (&'static str, usize), t: &ChromeTheme) -> Div {
    div()
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(manifold_ui::rpx(radius))
        .border_1()
        .border_color(hsla(t.accent))
}

/// A row's count (`.nav-count`).
fn count(n: usize, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(n.to_string())
}

/// A section heading: "TABS", "WORKSPACES", as Settings' and Home's (`settings::eyebrow`).
fn section(label: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(32.0))
        .pl(px(8.0))
        .pr(px(4.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(label.to_uppercase())
}

/// [`name`] for a row without a tooltip of its own: the whole name on hover while it is cut.
fn cut_name(id: impl Into<gpui::ElementId>, text: SharedString) -> Tip {
    manifold_ui::cut_text(id, text).flex_1()
}

fn name(text: SharedString) -> Div {
    div().flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(text)
}

/// What a tab's row is filled with (#1199): the theme's `activeTab`, else `bgActive`, for the
/// current one, the theme's `tab`, else nothing, for the others.
pub(super) fn tab_fill(active: bool, t: &ChromeTheme, cx: &App) -> Option<Rgba> {
    let style = crate::theme::style(cx);
    if active { Some(style.active_tab.unwrap_or(t.bg_active)) } else { style.tab }
}

/// The tint under the mouse on a row filled with `fill`, which it replaces.
fn hover_on(fill: Option<Rgba>, t: &ChromeTheme) -> Rgba {
    fill.map_or(t.hover, |fill| t.hover.with_alpha(1.0).mix(fill, t.hover.a))
}

/// A mark's `colour` on the row's ground: on a theme's own tab colour it stands out, filled marks
/// too (#1199); on the window's own colours it stays as it is.
fn on_fill(colour: Rgba, on: Rgba, t: &ChromeTheme) -> Rgba {
    if on == t.bg || on == t.bg_active { colour } else { colour.visible_on(on) }
}

/// A status mark (`.nav-dot`): its state's shape in its colour (#752), a hollow ring while
/// quiet, so the marks of a list line up. `on`: the row's ground.
fn dot(status: Option<RowStatus>, on: Rgba, t: &ChromeTheme) -> Div {
    let colour = on_fill(status.map_or(t.text_faint, |s| t.state(s.dot_color())), on, t);
    div().flex_none().child(manifold_ui::mark(super::pulse::mark_shape(status), colour, on, MARK))
}

/// A row's mark: big enough that its shape reads.
const MARK: f32 = 7.0;

/// A pane row's line: its 28 px less its padding.
const ROW_LINE: f32 = 22.0;

/// A pane row's ×: what its tail keeps room for.
const PANE_CLOSE: f32 = 20.0;

/// A pane row's word for its state (`.nav-word`): faint while its agent works, in the status's
/// colour for what wants a look, the badge the header and Activity show while it waits on the
/// user (#752); capped so a long label cannot push the row.
fn word(
    pane: PaneId,
    text: String,
    status: Option<RowStatus>,
    on: Rgba,
    t: &ChromeTheme,
) -> AnyElement {
    // Readable on the row's own ground: an active row's is darker on the light themes.
    if let Some((words, c)) = status.and_then(RowStatus::badge) {
        // Cut first, as the word is: the name keeps its 40 px.
        return manifold_ui::badge(t.state(c), on)
            .debug_selector(move || format!("pane-row-badge-{pane}"))
            .flex_shrink(1.0)
            .min_w(px(0.0))
            // The word's 96 px and the badge's padding.
            .max_w(px(106.0))
            .overflow_hidden()
            .child(manifold_ui::cut_text(("pane-row-word", pane), words))
            .into_any_element();
    }
    let colour =
        status.and_then(RowStatus::word_color).map_or(t.text_faint, |c| t.state(c).readable_on(on));
    // Room for "Needs approval" whole; the name gives way first.
    manifold_ui::cut_text(("pane-row-word", pane), text)
        .max_w(px(96.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(colour))
        .into_any_element()
}

/// A row's tail: what it shows at rest, and its buttons in the same place while the mouse is on
/// the row (`group`), so the name keeps its box. `min` is the wider of the two.
fn swap(group: &'static str, min: f32, rest: Div, acts: impl IntoElement) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_end()
        .min_w(px(min))
        .h_full()
        .child(rest.group_hover(group, |s| s.invisible()))
        .child(
            div()
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .h_full()
                .flex()
                .items_center()
                .invisible()
                .group_hover(group, |s| s.visible())
                .child(acts),
        )
}

/// A row's × or ＋ (`.nav-btn`).
fn nav_button(
    id: impl Into<gpui::ElementId>,
    side: f32,
    glyph: &'static [u8],
    t: &ChromeTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .group("nav-btn")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(manifold_ui::rpx(5.0))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(t.bg_active)))
        .child(
            icon(glyph, 14.0)
                .text_color(hsla(t.text_faint))
                .group_hover("nav-btn", |s| s.text_color(hsla(t.text))),
        )
}

/// The chevron that folds a row's panes: down while they show, turned while folded.
fn twisty(index: usize, folded: bool, t: &ChromeTheme) -> Stateful<Div> {
    let chevron = icon(icons::CHEVRON, 12.0)
        .text_color(hsla(t.text_faint))
        .group_hover("twisty", |s| s.text_color(hsla(t.text)));
    // It turns as the row folds and unfolds (`.nav-closed svg`'s transition).
    let chevron = turn(("twisty-turn", index), chevron, folded, -std::f32::consts::FRAC_PI_2);
    div()
        .id(("twisty", index))
        .debug_selector(move || format!("twisty-{index}"))
        .group("twisty")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .rounded(manifold_ui::rpx(4.0))
        .cursor_pointer()
        .child(chevron)
}

/// The account button (`.sb-me`): avatar · name · one status line · ▾, at the foot of the
/// sidebar and of Home's actions. A click opens its menu (`openAccountMenu`, #579): the account,
/// its sync, Settings and help, the same at both feet.
pub(super) fn account_button(home: bool, t: &ChromeTheme, cx: &App) -> Tip {
    let mut m = crate::account::button_model(cx);
    // Screenshot mode names no one while it hides user names (#762, #944).
    if super::screenshot::hides(cx, super::screenshot::Kind::Users) && m.initial.is_some() {
        (m.name, m.initial) = ("Account".into(), Some("A".into()));
    }
    let line = || div().overflow_hidden().whitespace_nowrap().text_ellipsis();
    // With Premium, the ring around it (#695).
    let ring = m.premium.as_ref().map(|_| if home { "home-account-ring" } else { "account-ring" });
    let avatar = crate::account::avatar(m.initial.clone(), ring, 26.0, tokens::UI_FONT_SM, t);
    let tip = m.tip();
    let id = if home { "home-account-btn" } else { "account-btn" };
    let button = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .relative()
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .min_w(px(0.0))
        .px(px(9.0))
        .py(px(7.0))
        .rounded(manifold_ui::rpx(6.0))
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_MD))
        .on_click(|e: &ClickEvent, window, cx| account_menu(e.position(), window, cx))
        // The menu opens off the button itself, not off the click (Electron's `openAccountMenu`),
        // and a press on it closes the menu (#860).
        .child(menu_anchor(Align::Left))
        .child(avatar)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(line().text_color(hsla(t.text)).child(m.name))
                .child(
                    line()
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(m.sub),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("▾"),
        );
    // Its fill and text ease in (`.sb-me`'s transition).
    let look = HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text);
    let button = hovering(id, button, look);
    Tip::new(if home { "home-account-tip" } else { "account-tip" }, tip, button)
}

/// The account menu hanging below the header's avatar (#940).
pub(super) fn account_dropdown(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    open_dropdown(window, cx, MenuFamily::Context, at, account_menu_items(cx));
}

/// The account as the header shows it (#940): the avatar alone, its menu hanging below it; not
/// `own`, the header item's `open` decides (`ShowBlock`).
pub(super) fn header_account_button(own: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    let mut m = crate::account::button_model(cx);
    if super::screenshot::hides(cx, super::screenshot::Kind::Users) && m.initial.is_some() {
        (m.name, m.initial) = ("Account".into(), Some("A".into()));
    }
    let ring = m.premium.as_ref().map(|_| "header-account-ring");
    let avatar = crate::account::avatar(m.initial.clone(), ring, 22.0, tokens::UI_FONT_XS, t);
    let id = "tool-account";
    let button = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .occlude()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(manifold_ui::rpx(7.0))
        .cursor_pointer()
        .child(menu_anchor(Align::Right))
        .on_click(move |e: &ClickEvent, window, cx| {
            if own {
                return account_dropdown(e.position(), window, cx);
            }
            let block = manifold_core::window_layout::Block::Account.id();
            window.dispatch_action(Box::new(super::ShowBlock { block }), cx);
        })
        .child(avatar);
    let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
    Tip::new("tool-account-tip", m.tip(), button).flex_none().into_any_element()
}

/// The account menu (#579): a context menu opened UPWARD off the button pressed at `at`, its
/// bottom edge 4 px above the button's top and its left edge on the button's, as the button sits
/// at the bottom of the window. The same at Home's foot.
fn account_menu(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let items = account_menu_items(cx);
    open_dropdown_above(window, cx, MenuFamily::Context, at, items);
}

/// A row that dispatches `action`, for the rows whose work lives in the workspace.
fn dispatch(action: Box<dyn Action>) -> impl Fn(&mut Window, &mut App) + 'static {
    move |window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

/// The account menu's rows: who you are and your sync first (what needs you, then the way to the
/// Sync page), the account's and the app's Settings, the release notes and a bug report, and
/// Log out last, which asks. Signed out: the ways in. The tools are the title bar's (#579).
fn account_menu_items(cx: &App) -> Vec<MenuItem> {
    // Read on every open, so a rebinding shows here too (`withChord`).
    let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
    let state = crate::account::state(cx);
    let settings = MenuItem::item("Settings", dispatch(Box::new(super::settings::OpenSettings)));
    let settings = match bindings.chord(KeyAction::Settings) {
        Some(chord) => settings.right(chord.to_owned()),
        None => settings,
    };
    let mut help = Vec::new();
    // No notes bundled: no row that shows nothing.
    if !manifold_core::onboarding::CHANGELOG.is_empty() {
        help.push(MenuItem::item(
            "What's new",
            dispatch(Box::new(super::onboarding::ShowWhatsNew)),
        ));
    }
    help.push(MenuItem::item("Report a bug", |_, cx| cx.open_url(COMMUNITY_DISCORD_URL)));
    if state.status == AuthStatus::LoggedOut {
        let mut items = vec![
            MenuItem::Head("Not signed in".into()),
            MenuItem::Note("For Sync and the leaderboard".into()),
            MenuItem::Separator,
            MenuItem::item("Sign in\u{2026}", dispatch(Box::new(crate::account_card::SignIn))),
            MenuItem::item(
                "Create account\u{2026}",
                dispatch(Box::new(crate::account_card::Register)),
            ),
            MenuItem::Separator,
            settings,
            MenuItem::Separator,
        ];
        items.extend(help);
        return items;
    }
    let name = crate::account::button_model(cx).name;
    // Screenshot mode names no one while it hides user names (#762, #944).
    let masked = super::screenshot::hides(cx, super::screenshot::Kind::Users);
    let head = if masked { "Account".to_owned() } else { name.clone() };
    let mut items = vec![MenuItem::Head(head.into())];
    let email = state.email.clone().filter(|e| !masked && !e.is_empty() && *e != name);
    if let Some(email) = email {
        items.push(MenuItem::Note(email.into()));
    }
    items.push(MenuItem::Separator);
    // What needs you first: an unlock, a conflict; else Sync now with the last sync's time.
    let shown = crate::sync::shown(cx);
    match shown {
        Some(SyncShown::Locked) => {
            items.push(MenuItem::item("Unlock sync\u{2026}", crate::sync_dialogs::unlock))
        }
        Some(SyncShown::Conflict) => items.push(MenuItem::item(
            "Review sync conflict",
            dispatch(Box::new(super::settings::OpenSyncSettings)),
        )),
        Some(now) => {
            let row = MenuItem::item("Sync now", crate::sync_dialogs::sync_now);
            items.push(match now {
                // The account offline: nothing can sync. Sync offline only means the last round did
                // not get through, and Sync now is its retry.
                _ if state.status == AuthStatus::Offline => row.disabled().right("Offline"),
                SyncShown::Offline => row.right("Offline"),
                SyncShown::Synced(Some(at)) => row.right(crate::account::clock_label(at)),
                SyncShown::Error => row.right("Error"),
                _ => row,
            });
        }
        None => {}
    }
    // Sync off: whether there is a vault already only the Sync page can find out, so it is the
    // way there, not a Set up row.
    if cx.try_global::<crate::sync::SettingsSync>().is_some() {
        let row =
            MenuItem::item("Sync settings", dispatch(Box::new(super::settings::OpenSyncSettings)));
        items.push(if shown.is_none() { row.right("Off") } else { row });
    }
    items.extend([
        MenuItem::Separator,
        MenuItem::item(
            "Account settings",
            dispatch(Box::new(super::settings::OpenAccountSettings)),
        ),
        settings,
    ]);
    if state.is_admin {
        items.push(MenuItem::item("Admin", dispatch(Box::new(super::settings::OpenAdminSettings))));
    }
    items.push(MenuItem::Separator);
    items.extend(help);
    items.push(MenuItem::Separator);
    // One click away now, so it asks.
    items.push(MenuItem::item("Log out\u{2026}", crate::account::ask_logout));
    items
}

#[cfg(test)]
mod account_menu_tests {
    use super::*;

    fn labels(cx: &mut gpui::TestAppContext) -> Vec<String> {
        let items = cx.update(|cx| account_menu_items(cx));
        items
            .into_iter()
            .filter_map(|i| match i {
                MenuItem::Item { label, .. } => Some(label.to_string()),
                _ => None,
            })
            .collect()
    }

    /// #579: signed out, the account menu is the ways in, Settings with its shortcut and the help
    /// rows; no tools (they are the title bar's).
    #[gpui::test]
    fn signed_out_the_account_menu_offers_the_ways_in(cx: &mut gpui::TestAppContext) {
        let mut want = vec!["Sign in\u{2026}", "Create account\u{2026}", "Settings"];
        if !manifold_core::onboarding::CHANGELOG.is_empty() {
            want.push("What's new");
        }
        want.push("Report a bug");
        assert_eq!(labels(cx), want);
        let items = cx.update(|cx| account_menu_items(cx));
        let chord = items.iter().find_map(|i| match i {
            MenuItem::Item { label, right, .. } if label.as_ref() == "Settings" => right.clone(),
            _ => None,
        });
        assert!(chord.is_some(), "Settings without its shortcut");
    }

    /// #579: signed in, the account's own rows, and Log out last; no Sync settings row where
    /// there is no sync service.
    #[gpui::test]
    fn signed_in_the_account_menu_ends_with_log_out(cx: &mut gpui::TestAppContext) {
        cx.update(crate::account::testing::signed_in_without_server);
        let mut want = vec!["Account settings", "Settings"];
        if !manifold_core::onboarding::CHANGELOG.is_empty() {
            want.push("What's new");
        }
        want.extend(["Report a bug", "Log out\u{2026}"]);
        assert_eq!(labels(cx), want);
        let items = cx.update(|cx| account_menu_items(cx));
        let head = items.iter().find_map(|i| match i {
            MenuItem::Head(text) => Some(text.to_string()),
            _ => None,
        });
        assert_eq!(head.as_deref(), Some("ann@b.de"), "the head says who is signed in");
    }

    /// #762: in screenshot mode its head says Account, and no email follows.
    #[gpui::test]
    fn in_screenshot_mode_the_account_menu_names_no_one(cx: &mut gpui::TestAppContext) {
        cx.update(crate::account::testing::signed_in_without_server);
        cx.update(|cx| cx.set_global(super::super::screenshot::ScreenshotMode(true)));
        let items = cx.update(|cx| account_menu_items(cx));
        let said: Vec<String> = items
            .iter()
            .filter_map(|i| match i {
                MenuItem::Head(text) | MenuItem::Note(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(said.first().map(String::as_str), Some("Account"));
        assert!(said.iter().all(|t| !t.contains("ann")), "{said:?}");
    }
}

#[cfg(test)]
mod account_button_tests {
    /// Acceptance (#860): with the account menu open, a click on the account button closes it
    /// and it stays closed; the next click opens it again. In the sidebar and on Home.
    #[gpui::test]
    fn a_second_click_on_the_account_button_closes_its_menu(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = true));
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        for id in ["account-btn", "home-account-btn"] {
            draw(cx);
            let button = cx.debug_bounds(id).expect("the account button is drawn");
            let click = |cx: &mut gpui::VisualTestContext| {
                cx.simulate_click(button.center(), gpui::Modifiers::none());
                draw(cx);
                cx.update(|_, cx| overlay.read(cx).menu_open())
            };
            assert!(click(cx), "{id}: the first click opened no menu");
            assert!(!click(cx), "{id}: the second click opened it again");
            assert!(click(cx), "{id}: the third click opened none");
            cx.update(|_, cx| overlay.update(cx, |h, cx| h.close_menu(cx)));
            // Home's foot has the button too.
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        }
    }
}

#[cfg(test)]
mod premium_ring_tests {
    use crate::account::testing::{ann, premium, set_state};
    use manifold_account::state::Premium;

    /// #695: the avatar of the account button has the Premium ring, in the sidebar and on Home,
    /// exactly while the server says the account has Premium: not without it, not once it
    /// ended, and not while the app does not know.
    #[gpui::test]
    fn the_account_button_has_the_ring_while_the_account_has_premium(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = true));
        let ring = |p: Option<Premium>, name: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| set_state(cx, ann(p)));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.debug_bounds(name).is_some()
        };
        let alpha = || Some(premium(true, Some("alpha"), None));
        let ended = || Some(premium(false, Some("code"), Some(86_400_000)));
        for name in ["account-ring", "home-account-ring"] {
            assert!(ring(alpha(), name, cx), "{name}: Premium without its ring");
            assert!(!ring(ended(), name, cx), "{name}: the ring stayed after Premium ended");
            let code = Some(premium(true, Some("code"), Some(86_400_000)));
            assert!(ring(code, name, cx), "{name}: Premium from a code without its ring");
            assert!(!ring(Some(premium(false, None, None)), name, cx), "{name}: no Premium");
            assert!(!ring(None, name, cx), "{name}: not known yet");
            // The same on Home, whose foot has the button too.
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        }
    }
}

#[cfg(test)]
mod row_menu_tests {
    use super::*;
    use serde_json::json;

    /// Each row as it reads: ✓, label, [right], (off) when greyed out, (red).
    fn rows(items: Vec<MenuItem>) -> Vec<String> {
        let row = |i: MenuItem| match i {
            MenuItem::Item { label, current, right, disabled, danger, .. } => {
                let tick = if current { "\u{2713} " } else { "" };
                let right = right.map(|r| format!(" [{r}]")).unwrap_or_default();
                let off = if disabled { " (off)" } else { "" };
                let red = if danger { " (red)" } else { "" };
                format!("{tick}{label}{right}{off}{red}")
            }
            MenuItem::Separator => "--".into(),
            _ => "?".into(),
        };
        items.into_iter().map(row).collect()
    }

    /// #582: Home shows a closed workspace with the sidebar's menu: Pin to Home is a ✓ switch,
    /// greyed out with "Home full" when Home holds no more; a hidden one offers Show instead.
    #[gpui::test]
    fn a_closed_workspace_pins_with_a_tick(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let ws = |id: String, pinned: bool, hidden: bool| json!({"id": id, "name": id, "rootCwd": "/x", "pinned": pinned, "hidden": hidden});
        let menu = |list: Vec<Value>, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                crate::config::update(cx, |c| {
                    let mut c = c.clone();
                    c.insert("workspaces".into(), Value::Array(list));
                    c
                });
                view.update(cx, |ws, cx| rows(ws.workspace_menu_items("a", cx)))
            })
        };
        // #631: with the MCP library, which servers its agents get.
        let library = manifold_core::flags::Flags::this_build().mcp_library;
        let mcp = if library { "|MCP servers\u{2026} [All]" } else { "" };
        // #1091: its About.
        let about = if manifold_core::flags::Flags::this_build().workspace_about {
            "|About\u{2026}"
        } else {
            ""
        };
        let remove = format!("{about}{mcp}|--|Remove workspace\u{2026} (red)");
        let read = |rows: Vec<String>| rows.join("|");
        let pinned = menu(vec![ws("a".into(), true, false)], cx);
        assert_eq!(read(pinned), format!("Open|\u{2713} Pin to Home|Hide|Private{remove}"));
        let others = (0..workspaces::MAX_PINNED).map(|i| ws(format!("p{i}"), true, false));
        let full = menu(others.chain([ws("a".into(), false, false)]).collect(), cx);
        assert_eq!(read(full), format!("Open|Pin to Home [Home full] (off)|Hide|Private{remove}"));
        let hidden = menu(vec![ws("a".into(), false, true)], cx);
        assert_eq!(read(hidden), format!("Open|Show|Private{remove}"));
    }

    /// #631: a saved workspace's menu, open or closed, has "MCP servers…", which says how many
    /// it chose and opens the dialog that chooses them.
    #[gpui::test]
    fn a_workspaces_menu_chooses_its_mcp_servers(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("workspaces".into(), json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]));
                c
            });
        });
        let row = |cx: &mut gpui::VisualTestContext| {
            let items =
                cx.update(|_, cx| view.update(cx, |ws, cx| ws.workspace_menu_items("a", cx)));
            let found = rows(items).into_iter().find(|r| r.starts_with("MCP servers"));
            found.expect("the menu has no MCP servers row")
        };
        assert_eq!(row(cx), "MCP servers\u{2026} [All]");
        cx.update(|_, cx| {
            let chosen = ["git".to_owned(), "time".to_owned()];
            crate::mcp_library::set_workspace_choice(cx, "a", Some(&chosen));
        });
        assert_eq!(row(cx), "MCP servers\u{2026} [2]");
        // Open, its menu has the row too; picked, the dialog is up.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.tabs.set_workspace(0, Some(("a".into(), "/x".into()))))
        });
        assert_eq!(row(cx), "MCP servers\u{2026} [2]");
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.workspace_menu_items("a", cx)));
        let pick = items.into_iter().find_map(|i| match i {
            MenuItem::Item { label, on_select, .. } if label.starts_with("MCP servers") => {
                Some(on_select)
            }
            _ => None,
        });
        cx.update(|window, cx| pick.expect("the row")(window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// #582: Rename from Home shows the workspace's tab and the sidebar its field lives in, a
    /// hidden sidebar too.
    #[gpui::test]
    fn an_open_workspace_from_home_renames_in_the_sidebar(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let on_home = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                // Saved, or the tab would run on as a plain one (`commit_layouts`).
                crate::config::update(cx, |c| {
                    let mut c = c.clone();
                    let saved = json!([{"id": "a", "name": "a", "rootCwd": "/x"}]);
                    c.insert("workspaces".into(), saved);
                    c
                });
                view.update(cx, |ws, cx| {
                    ws.tabs.set_workspace(0, Some(("a".into(), "/x".into())));
                    ws.show_home(window, cx);
                    ws.sidebar.visible = false;
                })
            });
        };
        let pick = |label: &str, cx: &mut gpui::VisualTestContext| {
            let items =
                cx.update(|_, cx| view.update(cx, |ws, cx| ws.workspace_menu_items("a", cx)));
            let row = items.into_iter().find_map(|i| match i {
                MenuItem::Item { label: l, on_select, .. } if l.as_ref() == label => {
                    Some(on_select)
                }
                _ => None,
            });
            let row = row.unwrap_or_else(|| panic!("an open workspace's menu has {label}"));
            cx.update(|window, cx| row(window, cx));
            cx.run_until_parked();
        };
        on_home(cx);
        pick("Rename", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_none(), "Home stayed over the tab");
            assert!(ws.sidebar.visible, "the field's sidebar stayed hidden");
            assert!(ws.renaming.is_some(), "no rename began");
        });
    }

    /// #642: a plain tab with one pane saves as a workspace from its row's menu, and the
    /// workspace's own menu then offers no Save as workspace.
    #[gpui::test]
    fn a_one_pane_tab_saves_as_a_workspace(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.row_menu_items(&RowMenu::Tab(1), false, cx))
        });
        let save = "Save as workspace\u{2026}";
        // Put away (#763) is greyed out: this is the last open tab.
        let want = format!("Rename|{save}|Put away (off)|--|Close tab");
        assert_eq!(rows(items.clone()).join("|"), want);
        let row = items.into_iter().find_map(|i| match i {
            MenuItem::Item { label, on_select, .. } if label.as_ref() == save => Some(on_select),
            _ => None,
        });
        cx.update(|window, cx| row.expect("the row")(window, cx));
        cx.run_until_parked();
        cx.simulate_input("Solo");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let id = cx.update(|_, cx| {
            let ws = view.read(cx);
            let id = ws.saved_workspace_of(0, cx).expect("the tab is no workspace");
            let saved = workspaces::find(&cx.global::<AppConfig>().0.config, &id).unwrap();
            assert_eq!(saved["name"], "Solo");
            let leaves = manifold_core::tree::all_leaf_ids(&saved["tree"]);
            assert_eq!(leaves, ["pane-1"], "the workspace holds the pane");
            assert_eq!(ws.panes_in_tab(0), vec![1], "the pane stayed in its tab");
            id
        });
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.workspace_menu_items(&id, cx)));
        assert!(!rows(items).iter().any(|r| r.starts_with(save)), "a workspace saves again");
    }

    /// #642: a plain tab whose panes are all out in windows of their own has nothing to save: the
    /// row is greyed out, not a click that does nothing.
    #[gpui::test]
    fn a_tab_with_its_panes_torn_off_saves_nothing(cx: &mut gpui::TestAppContext) {
        use crate::workspace::tearoff::tests::{setup, tear_off};
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.set_workspace(0, None)));
        tear_off(&view, 2, cx);
        tear_off(&view, 1, cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let tab = ws.tabs.tab(0).expect("the tab stays");
                assert!(layout::panes(&tab.tree).is_empty(), "a pane is left in the tab");
                let row = ws.panes_in_tab(0)[0];
                ws.row_menu_items(&RowMenu::Tab(row), false, cx)
            })
        });
        let rows = rows(items);
        let save = "Save as workspace\u{2026} (off)";
        assert!(rows.iter().any(|r| r == save), "{rows:?}");
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::super::areas::tests::draw;
    use super::*;
    use gpui::{TestAppContext, size};
    use manifold_config::repair::Platform;
    use manifold_config::store::ConfigFile;
    use manifold_core::layout::Tabs;
    use manifold_core::session::Tab;
    use serde_json::json;

    /// #1187: WHEN the active tab is out of the sidebar's view THEN the sidebar
    /// scrolls to it.
    #[gpui::test]
    fn the_sidebar_scrolls_to_the_active_tab(cx: &mut TestAppContext) {
        let file = ConfigFile::detached(Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = |n: usize| Tab {
            title: format!("Tab {n}"),
            tree: json!({"type": "leaf", "id": format!("pane-{n}"), "browser": {"url": ""}}),
            workspace_id: None,
            open_root: None,
        };
        let tabs = Tabs::from_session((1..=30).map(tab).collect(), 29, 1).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::new(tabs, vec![], launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.simulate_resize(size(px(1200.0), px(500.0)));
        let shown = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..3 {
                draw(cx);
            }
            let row = cx.debug_bounds("tab-row-29").expect("the active row is drawn");
            let list = cx.update(|_, cx| view.read(cx).sidebar.scroll.bounds());
            row.top() >= list.top() && row.bottom() <= list.bottom()
        };
        assert!(shown(cx), "the last tab, active at the start, is out of view");
        // Another tab made active far up the list is brought into view too.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(1, window, cx)));
        for _ in 0..3 {
            draw(cx);
        }
        let row = cx.debug_bounds("tab-row-0").expect("the first row is drawn");
        let list = cx.update(|_, cx| view.read(cx).sidebar.scroll.bounds());
        assert!(row.top() >= list.top(), "{row:?} above {list:?}");
    }
}

#[cfg(test)]
mod mark_tests {
    use gpui::TestAppContext;
    use manifold_pulse::{Agent, PulseInfo, Status};

    /// #990: Ctrl+K's list of open panes shows each pane's mark as the sidebar does: Claude Code's
    /// and Codex's own, a shell's for a shell.
    #[gpui::test]
    fn ctrl_k_shows_each_panes_mark(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        let working = |agent| PulseInfo { agent, status: Status::Working, ..PulseInfo::default() };
        let claude = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
        cx.update(|_, cx| {
            claude.update(cx, |pane, cx| pane.set_status(working(Agent::Claude), cx))
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_picker(&Default::default(), window, cx))
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let picker = ws.open.picker.as_ref().expect("Ctrl+K is open").0.read(cx);
            assert_eq!(picker.mark_of(1), Some(crate::icons::CLAUDE));
            assert_eq!(picker.mark_of(2), Some(crate::icons::SHELL));
            let codex = working(Agent::Codex);
            assert_eq!(ws.pane_mark(2, Some(&codex)), crate::icons::CODEX);
        });
    }
}

#[cfg(test)]
mod tab_fill_tests {
    use super::*;

    /// #1199: a state's filled dot does not vanish on a tab of its own colour; on the window's
    /// own colours it stays the state's.
    #[test]
    fn a_state_mark_stands_out_on_a_tab_of_its_colour() {
        for t in [ChromeTheme::GRAPHITE, ChromeTheme::LIGHT] {
            for state in t.states {
                assert_eq!(on_fill(state, t.bg, &t), state);
                assert_eq!(on_fill(state, t.bg_active, &t), state);
                assert_ne!(on_fill(state, state, &t), state, "{state:?} on itself");
            }
        }
    }
}
