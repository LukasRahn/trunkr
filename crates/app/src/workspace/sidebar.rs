//! The sidebar: the projects with their checkouts, the panes in each and the saved tabs that are
//! closed ([`projects`]), then the tabs that belong to none, the hidden projects, and the Library and
//! the account at its foot. Nothing moves when the mouse crosses a row: what stands at its end
//! trades places with its buttons. A row's mark is the most urgent state of what it stands for; a
//! pane that needs the user says how long, too.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, Stateful, Window, div, prelude::*, px,
};
use trunkr_account::AuthStatus;
use trunkr_account::copy::SyncShown;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::doc_tabs::{DocKind, DocRow};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{Dir, PaneId, TabKey, is_new_title};
use trunkr_core::onboarding::COMMUNITY_DISCORD_URL;
use trunkr_core::sidebar::{SidebarDrag, clamp_sidebar_width};
use trunkr_pulse::state::{AgentState, roll_up};
use trunkr_ui::{
    Align, HoverLook, MenuFamily, MenuItem, Tip, chrome, hovering, hsla, menu_anchor,
    open_dropdown_above, turn, ui_font,
};

use super::pulse::state_mark;
use super::{CARD_RADIUS, Drag, GUTTER, PaneDrag, Rename, Renamed, Workspace};
use crate::config::AppConfig;
use crate::icons::{self, PaneMark, icon};

mod menus;
mod projects;

/// Below this window width the sidebar and the right panel step aside on their own: at 220 px
/// the sidebar left two panes side by side too little room for their names (#532).
const NARROW_WINDOW: f32 = 800.0;

/// The sidebar or the right panel shown or not (`visible`) in a window `width` wide: on the way
/// under [`NARROW_WINDOW`] it goes and its setting waits in `kept`; on the way back the setting
/// returns, whatever the toggle did meanwhile.
pub(super) fn step_aside(visible: &mut bool, kept: &mut Option<bool>, width: f32) {
    let narrow = width < NARROW_WINDOW;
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
    /// ([`fit_side_columns`](trunkr_core::sidebar::fit_side_columns)) and gives this back
    /// when it grows.
    pub(super) width: f32,
    /// Where the list is scrolled to.
    scroll: gpui::ScrollHandle,
    /// Where the row of what the user is in was drawn last, what the list last brought into view,
    /// and what is being drawn to be (#1187): a pane made active is scrolled to once.
    active_row: Rc<Cell<Bounds<Pixels>>>,
    in_view: Cell<Option<Spot>>,
    /// The list's size when it last brought a row into view.
    in_view_at: Cell<gpui::Size<Pixels>>,
    to_view: Cell<Option<Spot>>,
    /// Frames its row was looked for and not drawn: one more is waited for, then none.
    unseen: Cell<u8>,
    /// The tabs of no project whose pane list the user folded, by key, so a fold stays with its tab through
    /// a reorder or a close (#891). Session-only.
    pub(super) folded: HashSet<TabKey>,
    /// The hidden projects are unfolded. Session-only, folded at start (#1228).
    hidden_open: bool,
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
        }
    }

    /// For a window `width` wide: on the way under [`NARROW_WINDOW`] the sidebar goes and its
    /// setting is kept aside; on the way back the setting returns, whatever the toggle did
    /// meanwhile.
    pub(super) fn fit_window(&mut self, width: f32) {
        step_aside(&mut self.visible, &mut self.wide, width);
    }

    /// Shown or not as the config keeps it (`ui.sidebarVisible`), which a narrow window leaves be.
    pub(super) fn setting(&self) -> bool {
        self.wide.unwrap_or(self.visible)
    }
}

/// What the user is in: the active pane, or the checkout chosen without one.
type Spot = (PaneId, Option<(usize, usize)>);

/// The group of a row, whose buttons show while the mouse is on it.
const ROW: &str = "nav-row";

/// A tab row being dragged to another place in the list.
#[derive(Clone)]
struct DraggedTab {
    /// By key: a tab closing during the drag moves the indices.
    key: TabKey,
    title: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dragged_row(self.title.clone(), cx)
    }
}

/// A row on its way with the mouse.
fn dragged_row(title: SharedString, cx: &App) -> Div {
    let t = *chrome(cx);
    div()
        .flex()
        .items_center()
        .h(px(tokens::ROW_H))
        .px(px(tokens::SPACE_SM))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .bg(hsla(tab_fill(true, &t, cx).unwrap_or(t.bg_active)))
        .border_1()
        .border_color(hsla(t.border))
        .font_family(ui_font())
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(title)
}

impl Workspace {
    /// A pane made active, or a checkout chosen, out of the list's view is scrolled to (#1187): the
    /// frame after, once its row was drawn, the list moves just enough to show it whole.
    fn keep_active_in_view(&self, cx: &mut Context<Self>) {
        let empty = self.chosen_spot().filter(|_| self.on_empty_place());
        let (active, side) = ((self.active, empty), &self.sidebar);
        let handle = &side.scroll;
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
            // One frame more, then given up (the sidebar hidden, the row in a folded group).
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

    /// The sidebar: the projects and the other tabs in one list that scrolls, the Library and the
    /// account at its foot.
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let t = *chrome(cx);
        let tabs = self.panes_by_tab();
        let rows = rail_list()
            .children(self.project_rows(&tabs, &t, cx))
            .children(self.other_tabs(&tabs, &t, cx))
            .children(self.hidden_rows(&tabs, &t, cx));
        self.keep_active_in_view(cx);
        let list = trunkr_ui::ScrollArea::new("sidebar-list", &self.sidebar.scroll).child(rows);
        let library = Flags::this_build().mcp_library.then(|| library_row(&t, cx));
        let foot = div().flex_none().p(px(LIST_PAD)).children(library).child(
            div()
                .relative()
                .child(super::onboarding::probe(&self.onboarding.spots.account))
                .child(account_button(false, &t, cx)),
        );
        rail_card(&t, cx)
            .child(super::onboarding::probe(&self.onboarding.spots.sidebar))
            .child(div().flex_1().min_h(px(0.0)).child(list))
            .child(foot)
    }

    /// The projects as a pane shows them (#940), in a list of their own that scrolls.
    pub(super) fn render_workspaces_pane(&self, cx: &mut Context<Self>) -> Div {
        let t = *chrome(cx);
        let tabs = self.panes_by_tab();
        let rows = rail_list()
            .children(self.project_rows(&tabs, &t, cx))
            .children(self.hidden_rows(&tabs, &t, cx));
        let scroll = &self.block_panes.scroll;
        let list = trunkr_ui::ScrollArea::new("block-workspaces", scroll).child(rows);
        rail_card(&t, cx).child(div().flex_1().min_h(px(0.0)).child(list))
    }

    fn panes_by_tab(&self) -> Vec<Vec<PaneId>> {
        (0..self.tabs.count()).map(|index| self.panes_in_tab(index)).collect()
    }

    /// The tabs that belong to no project, and the open documents.
    fn other_tabs(
        &self,
        tabs: &[Vec<PaneId>],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let loose = (0..tabs.len())
            .filter(|&index| !tabs[index].is_empty() && self.spot_of_tab(index).is_none());
        let mut rows = Vec::new();
        for index in loose {
            rows.extend(self.tab_rows(index, &tabs[index], t, cx));
        }
        for doc in self.side.doc_rows() {
            rows.push(self.doc_row(doc, t, cx));
        }
        if !rows.is_empty() {
            rows.insert(0, section("Other tabs", t).into_any_element());
        }
        rows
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

    /// The row of a tab that belongs to no project, and its pane rows while it lists them: a tab
    /// of one pane IS its row.
    fn tab_rows(
        &self,
        index: usize,
        panes: &[PaneId],
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // Under a document no tab row is the active one: the document's row is.
        let active_tab = index == self.tabs.active_index()
            && self.side.front().is_none()
            && !self.on_empty_place();
        let lists = panes.len() > 1;
        let key = self.tabs.tab_key(index);
        let folded = key.is_some_and(|key| self.sidebar.folded.contains(&key));
        let listing = lists && !folded;
        // The active row is filled only while it does not list its panes; while it does, its
        // active pane's row carries the fill.
        let filled = active_tab && !listing;
        let fill = tab_fill(filled, t, cx);
        // A card points at a pane of this tab, which lists no rows of its own (#688).
        let pointed = self.pointed_pane();
        let lit = !listing && pointed.is_some_and(|p| panes.contains(&p));
        let title = self.row_title(index, panes, cx);
        let hover = t.hover;
        let own = panes.to_vec();
        // Clicks name the tab by a pane in it (see `select_tab_of`).
        let first = panes[0];
        let slot = if lists {
            twisty(format!("twisty-{index}"), folded, t)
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
            self.pane_mark(first, cx).draw(tokens::ICON, t.text_faint).into_any_element()
        };
        let close_tab = cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.close_tab_of(first, window, cx);
        });
        let close = nav_button(("close-tab", index), icons::CLOSE, t).on_click(close_tab);
        // Its panes' most urgent state, while they are not listed with their own.
        let mark = self.rolled_up(panes, fill.unwrap_or(t.bg), t, cx).filter(|_| !listing);
        let rest = div().flex().items_center().children(mark);
        let row = row(("tab-row", index), 0, fill, filled, t)
            .debug_selector(move || format!("tab-row-{index}"))
            .when(filled, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_tab_of(first, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_tab_menu(first, e.position, window, cx);
                }),
            )
            // Not while a name is being typed (`draggable = false`).
            .when_some(key.filter(|_| self.renaming.is_none()), |d, key| {
                d.on_drag(DraggedTab { key, title: title.clone() }, |tab, grab, _, cx| {
                    trunkr_ui::drag_chip(tab.clone(), grab, cx)
                })
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                if let Some(from) = this.tabs.index_of_key(dragged.key) {
                    this.move_tab(from, index, cx)
                }
            }))
            // A pane header let go here moves that pane into this tab (`moveSession`). Lit while a
            // header from another tab is over it: only those move.
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.move_pane_to_tab_of(dragged.pane, first, window, cx)
            }))
            .drag_over::<PaneDrag>(
                move |s, drag, _, _| {
                    if own.contains(&drag.pane) { s } else { s.bg(hsla(hover)) }
                },
            )
            .when(lit, |d| d.child(pointed_ring(("tab-row-lit", index), t)))
            .child(slot)
            .child(self.tab_title(index, first, title, cx))
            .child(swap(BUTTON, rest, close));
        let mut rows = vec![row.into_any_element()];
        if listing {
            for &id in panes {
                rows.push(self.pane_row(id, 1, t, cx).into_any_element());
            }
        }
        rows
    }

    /// The name of tab `index`: that of the block it is, unless somebody gave it one.
    fn row_title(&self, index: usize, panes: &[PaneId], cx: &App) -> SharedString {
        let title = self.tabs.shown_title(index);
        match panes {
            &[only] if self.block_of(only).is_some() && is_new_title(title) => {
                self.row_label(only, cx)
            }
            _ => title.to_owned().into(),
        }
    }

    /// Whether pane `id` is what the user is in: active, in the tab on screen, with nothing over
    /// the panes.
    fn is_active_row(&self, id: PaneId) -> bool {
        let shown = self.tab_index_of_pane(id) == Some(self.tabs.active_index());
        id == self.active && shown && self.side.front().is_none() && !self.on_empty_place()
    }

    /// The mark of the most urgent state of `panes`, on the ground `on`.
    fn rolled_up(
        &self,
        panes: &[PaneId],
        on: Rgba,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        let state = roll_up(panes.iter().map(|&id| self.pane_state(id, cx)))?;
        let mark = div().flex_none().debug_selector(|| "rolled-up".into());
        Some(mark.child(state_mark(state, on, MARK, t)).into_any_element())
    }

    /// What pane `id`'s row calls it: a block by what it shows and a page by its title, as their
    /// headers do.
    fn row_label(&self, id: PaneId, cx: &App) -> SharedString {
        match self.block_of(id) {
            Some(block) => block.name().into(),
            None if self.is_browser(id) => self.browser_title(id, cx),
            None => self.pane_label(id),
        }
    }

    /// A pane's row: a click shows its tab with it active, a double click also lets it fill the
    /// frame (or brings the layout back, on the one that does). × closes it the way Alt+W does, in
    /// two presses. A pane in its own window has the window icon instead of ×: closing that window
    /// brings it home.
    fn pane_row(
        &self,
        id: PaneId,
        depth: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.is_active_row(id);
        let close_pane = cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // The second click of a double-click is no confirmation.
            if event.click_count() < 2 {
                this.select_tab_of(id, window, cx);
                this.activate(id, window, cx);
                this.close_press(id, window, cx);
            }
        });
        let close = nav_button(("close-pane", id), icons::CLOSE, t).on_click(close_pane);
        let state = self.pane_state(id, cx);
        let ended = !self.no_shell(id) && !self.is_live(id);
        let detached = self.detached.panes.contains_key(&id);
        // Only the active pane's row carries the tab's fill; the others are no tabs.
        let fill = active.then(|| tab_fill(true, t, cx)).flatten();
        let label = self.row_label(id, cx);
        // The mark hides while the mouse is on the row, so its name says the state then.
        let says = match state {
            Some(state) => Some(self.state_tip(id, state, cx)),
            None => ended.then(|| "Ended".to_owned()),
        };
        let name = match says {
            Some(says) => Tip::new(("pane-row-name", id), format!("{label} \u{b7} {says}"), label)
                .flex_1()
                .min_w(px(0.0))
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
        // How long it has waited, only for one that needs the user (#753).
        let waits = state == Some(AgentState::NeedsYou);
        let age = waits.then(|| self.state_age(id, trunkr_ui::mono_ms())).flatten().map(|age| {
            div()
                .debug_selector(move || format!("pane-row-age-{id}"))
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(age)
        });
        let mark = state.map(|state| {
            let mark = state_mark(state, fill.unwrap_or(t.bg), MARK, t);
            div().flex_none().debug_selector(move || format!("pane-row-mark-{id}")).child(mark)
        });
        let rest =
            div().flex().items_center().gap(px(tokens::SPACE_XS)).children(age).children(mark);
        let tail = if detached { rest.flex_none() } else { swap(BUTTON, rest, close) };
        let colour = match (active, ended) {
            (true, false) => t.text,
            (false, false) => t.text_dim,
            (_, true) => t.text_faint,
        };
        let hover = t.hover;
        let own = self.tab_index_of_pane(id).map(|tab| self.panes_in_tab(tab)).unwrap_or_default();
        row(("pane-row", id), depth, fill, active, t)
            .debug_selector(move || format!("pane-row-{id}"))
            .when(active, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            // The pane's own menu (#578), on the pane: its tab comes up and it is the active one.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_pane_row_menu(id, e.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.pick_pane_row(id, event.click_count() == 2, window, cx)
            }))
            // A header let go here moves its pane into this one's tab, as on a tab's row.
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.move_pane_to_tab_of(dragged.pane, id, window, cx)
            }))
            .drag_over::<PaneDrag>(
                move |s, drag, _, _| {
                    if own.contains(&drag.pane) { s } else { s.bg(hsla(hover)) }
                },
            )
            .text_color(hsla(colour))
            .when(self.pointed_pane() == Some(id), |d| {
                d.child(pointed_ring(("pane-row-lit", id as usize), t))
            })
            .child(self.pane_mark(id, cx).draw(tokens::ICON, t.text_faint))
            .child(name)
            .children(own_window)
            .child(tail)
    }

    fn pick_pane_row(
        &mut self,
        id: PaneId,
        fill: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if fill {
            return self.maximize_pane(id, window, cx);
        }
        if self.focus_detached(id, cx) {
            return;
        }
        self.select_tab_of(id, window, cx);
        // Behind another one's maximize it would stay unseen.
        if self.maximized_in_tab().is_some_and(|max| max != id) {
            self.restore();
        }
        self.activate(id, window, cx);
    }
}

impl Workspace {
    /// The mark pane `id` shows in its sidebar row, its header and Ctrl+K: what it is, an agent's
    /// own, else a shell's.
    pub(super) fn pane_mark(&self, id: PaneId, cx: &App) -> PaneMark {
        let glyph = if self.is_browser(id) {
            icons::GLOBE
        } else if let Some(block) = self.block_of(id) {
            super::block_pane::block_glyph(block)
        } else if self.panes.get(&id).is_some_and(|p| p.launch.ssh.is_some()) {
            icons::SERVER
        } else {
            return self.agent_mark_of(id, cx).unwrap_or(PaneMark::Icon(icons::SHELL));
        };
        PaneMark::Icon(glyph)
    }

    /// Pane `id`'s agent by its mark ([`Workspace::agent_of`]); the spark for a program that
    /// reports its status and is none of the catalog's (#759). `None`: no agent.
    pub(super) fn agent_mark_of(&self, id: PaneId, cx: &App) -> Option<PaneMark> {
        if let Some(def) = self.agent_of(id, cx) {
            return Some(PaneMark::Agent(def.id));
        }
        let info = self.pulse_of(id, cx)?;
        (info.agent == trunkr_pulse::Agent::Program).then_some(PaneMark::Icon(icons::AGENT))
    }

    /// An open document (#1215): a click brings it in front of the panes, × closes it (its panel
    /// asks first about unsaved changes). No mark, no rename and no drag: it is a file or a note,
    /// not a set of sessions.
    fn doc_row(&self, doc: DocRow, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let kind = doc.kind;
        let (key, glyph) = match kind {
            DocKind::File => (0usize, icons::FILE),
            DocKind::Note => (1, icons::NOTE),
        };
        let close = nav_button(("close-doc", key), icons::CLOSE, t).on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.close_doc(kind, window, cx);
            },
        ));
        let row =
            row(("doc-row", key), 0, tab_fill(doc.active, t, cx), doc.active, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.show_doc(kind, window, cx)
                }))
                .child(icon(glyph, tokens::ICON).text_color(hsla(t.text_faint)))
                .child(name(doc.info.title.clone().into()))
                .child(swap(BUTTON, div(), close));
        // Its path.
        Tip::new(("doc-tip", key), doc.info.tip, row).into_any_element()
    }

    /// A tab row's title: the inline field while it is being renamed, else the name, which a
    /// double-click renames.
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
            // As wide as the name was.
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

/// The ring around the row of the pane a card points at (#688): over the row, so it moves
/// nothing in it.
fn pointed_ring(id: (&'static str, usize), t: &ChromeTheme) -> Div {
    div()
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .border_1()
        .border_color(hsla(t.ring()))
}

/// The heading of a section: "Projects", "Other tabs".
fn section(label: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(tokens::ROW_H))
        .mt(px(tokens::SPACE_XS))
        .pl(px(tokens::SPACE_SM))
        .pr(px(tokens::SPACE_XS))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(label)
}

/// A row of the list, `depth` steps in, before what stands in it. `fill` is its ground; one that is
/// `filled`, as the current one is, takes no tint from the mouse.
fn row(
    id: impl Into<gpui::ElementId>,
    depth: usize,
    fill: Option<Rgba>,
    filled: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let tint = hover_on(fill, t);
    div()
        .id(id)
        .group(ROW)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(tokens::ROW_H))
        .pl(px(tokens::SPACE_SM + depth as f32 * STEP))
        .pr(px(tokens::SPACE_XS))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .when_some(fill, |d, fill| d.bg(hsla(fill)))
        .when(!filled, |d| d.hover(|s| s.bg(hsla(tint))))
}

/// The way to the Library, at the foot.
fn library_row(t: &ChromeTheme, cx: &mut Context<Workspace>) -> Stateful<Div> {
    row("library-row", 0, None, false, t)
        .debug_selector(|| "library-row".into())
        .cursor_pointer()
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.open_mcp_library(&super::settings::OpenMcpLibrary, window, cx)
        }))
        .child(icon(icons::NAV_LIBRARY, tokens::ICON).text_color(hsla(t.text_faint)))
        .child(name("Library".into()))
}

/// [`name`] for a row without a tooltip of its own: the whole name on hover while it is cut.
fn cut_name(id: impl Into<gpui::ElementId>, text: SharedString) -> Tip {
    trunkr_ui::cut_text(id, text).flex_1()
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

/// A row's mark: big enough that its shape reads.
const MARK: f32 = 7.0;

/// How far a row's name moves in for each step down.
const STEP: f32 = tokens::ICON;

/// The side of a row's button.
const BUTTON: f32 = 22.0;

/// What the list keeps free at its sides.
const LIST_PAD: f32 = 6.0;

/// A row's tail: what it shows at rest, and its buttons in the same place while the mouse is on
/// the row, so the name keeps its box. `min` is the room the buttons take.
fn swap(min: f32, rest: Div, acts: impl IntoElement) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_end()
        .min_w(px(min))
        .h_full()
        .child(rest.group_hover(ROW, |s| s.invisible()))
        .child(
            div()
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .h_full()
                .flex()
                .items_center()
                .invisible()
                .group_hover(ROW, |s| s.visible())
                .child(acts),
        )
}

/// A row's button: ×, ＋ or "…".
fn nav_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static [u8],
    t: &ChromeTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .group("nav-btn")
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(BUTTON))
        .rounded(trunkr_ui::rpx(4.0))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(t.bg_active)))
        .child(
            icon(glyph, 14.0)
                .text_color(hsla(t.text_faint))
                .group_hover("nav-btn", |s| s.text_color(hsla(t.text))),
        )
}

/// The chevron that folds what is under a row: down while it shows, turned while folded.
fn twisty(id: String, folded: bool, t: &ChromeTheme) -> Stateful<Div> {
    let chevron = icon(icons::CHEVRON, 12.0)
        .text_color(hsla(t.text_faint))
        .group_hover("twisty", |s| s.text_color(hsla(t.text)));
    let id = SharedString::from(id);
    let turned = SharedString::from(format!("{id}-turn"));
    // It turns as the row folds and unfolds (`.nav-closed svg`'s transition).
    let chevron = turn(turned, chevron, folded, -std::f32::consts::FRAC_PI_2);
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .group("twisty")
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(tokens::ICON))
        .rounded(trunkr_ui::rpx(4.0))
        .cursor_pointer()
        .child(chevron)
}

/// The room the sidebar's rows lie in.
fn rail_list() -> Div {
    div().flex().flex_col().px(px(LIST_PAD)).pb(px(tokens::SPACE_SM))
}

/// The sidebar's card, a theme's fill (#997) under what goes in it: no line, its ground sets it
/// apart.
fn rail_card(t: &ChromeTheme, cx: &App) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(hsla(t.bg))
        .rounded(trunkr_ui::rpx(CARD_RADIUS))
        .children(crate::theme::style(cx).sidebar.as_ref().map(|fill| {
            let corners = gpui::Corners::all(trunkr_ui::rpx(CARD_RADIUS));
            trunkr_ui::fill_layer(fill, corners).debug_selector(|| "sidebar-fill".into())
        }))
}

/// The account button: avatar · name · one status line · ▾, at the foot of the sidebar and of
/// Home's actions. A click opens its menu (`openAccountMenu`, #579): the account, its sync,
/// Settings and help, the same at both feet.
pub(super) fn account_button(home: bool, t: &ChromeTheme, cx: &App) -> Tip {
    let m = crate::account::button_model(cx);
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
        .rounded(trunkr_ui::rpx(6.0))
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_MD))
        .on_click(|e: &ClickEvent, window, cx| account_menu(e.position(), window, cx))
        // The menu opens off the button itself, not off the click, and a press on it closes the
        // menu (#860).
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
    // Its fill and text ease in.
    let look = HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text);
    let button = hovering(id, button, look);
    Tip::new(if home { "home-account-tip" } else { "account-tip" }, tip, button)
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
    if !trunkr_core::onboarding::CHANGELOG.is_empty() {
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
    let mut items = vec![MenuItem::Head(name.clone().into())];
    let email = state.email.clone().filter(|e| !e.is_empty() && *e != name);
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
        if !trunkr_core::onboarding::CHANGELOG.is_empty() {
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
        if !trunkr_core::onboarding::CHANGELOG.is_empty() {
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
    use trunkr_account::state::Premium;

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
mod scroll_tests {
    use super::super::areas::tests::draw;
    use super::*;
    use gpui::{TestAppContext, size};
    use serde_json::json;
    use trunkr_config::repair::Platform;
    use trunkr_config::store::ConfigFile;
    use trunkr_core::layout::Tabs;
    use trunkr_core::session::Tab;

    /// #1187: WHEN the active tab is out of the sidebar's view THEN the sidebar
    /// scrolls to it.
    #[gpui::test]
    fn the_sidebar_scrolls_to_the_active_tab(cx: &mut TestAppContext) {
        let file = ConfigFile::detached(Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = |n: usize| Tab {
            title: format!("Tab {n}"),
            tree: json!({"type": "leaf", "id": format!("pane-{n}"), "browser": {"url": ""}}),
            workspace_id: None,
            open_root: None,
            place: None,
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
    use super::PaneMark;
    use gpui::TestAppContext;
    use trunkr_pulse::state::AgentState;
    use trunkr_pulse::{Agent, PulseInfo, Status};

    /// #990: Ctrl+K's list of open panes shows what each pane is as the sidebar does (Claude Code's
    /// own mark, a shell's for a shell) and its agent's state.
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
            let working = Some(AgentState::Working);
            assert_eq!(picker.mark_of(1), Some((PaneMark::Agent("claude"), working)));
            assert_eq!(picker.mark_of(2), Some((PaneMark::Icon(crate::icons::SHELL), None)));
        });
    }
}
