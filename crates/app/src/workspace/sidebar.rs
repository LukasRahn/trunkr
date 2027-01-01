//! The sidebar: a box for each project with its checkouts ([`projects`]), one for the tabs that belong
//! to none, the hidden projects, and the Library and the account at its foot. Only the checkout the
//! user is in lists its panes by their names, and what they unfolded besides; every other one is one
//! row with a chip for each of its panes ([`chips`]). Resting on a pane shows a look into it
//! ([`look`]). Nothing moves when the mouse crosses a row: its buttons come where what else it says
//! was, and its name ends before them ([`body`]). A pane's mark is always in the same place, which no
//! button ever takes; one that needs the user says how long, too. One row at most is filled: that of
//! the active pane, or of what holds it while it is not listed. What a row cannot say stands beside
//! the list ([`Rail::tip`]), never over it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, ExternalPaths, FontWeight,
    MouseButton, MouseDownEvent, Pixels, Point, SharedString, Stateful, WeakEntity, Window, div,
    prelude::*, px,
};
use trunkr_account::AuthStatus;
use trunkr_account::copy::SyncShown;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{Dir, PaneId, TabKey};
use trunkr_core::onboarding::COMMUNITY_DISCORD_URL;
use trunkr_core::projects::OTHER_TABS;
use trunkr_core::sidebar::{Folds, NAME_MIN, SidebarDrag, chosen_sidebar_width, sidebar_width_in};
use trunkr_pulse::Key;
use trunkr_pulse::state::{AgentState, roll_up};
use trunkr_ui::{
    Align, HoverLook, MenuFamily, MenuItem, Tip, chrome, hovering, hsla, menu_anchor,
    open_dropdown_above, turn, ui_font,
};

use super::names::split_number;
use super::projects::tile;
use super::pulse::state_mark;
use super::{CARD_RADIUS, Drag, GUTTER, PaneDrag, Rename, RenameAt, Renamed, Workspace};
use crate::config::AppConfig;
use crate::icons::{self, PaneMark, icon};

mod arrival;
mod chips;
mod drafts;
mod keys;
mod look;
pub(super) mod menus;
mod projects;
mod work;

use arrival::Slot;
use keys::{Keys, RowIs};
pub(super) use look::held;
pub(super) use menus::{Act, item};
pub(super) use projects::locked;

/// Below this window width the sidebar and the right panel step aside on their own: the sidebar
/// left two panes side by side too little room for their names (#532).
pub(super) const NARROW_WINDOW: f32 = 800.0;

/// The sidebar: shown or not, how wide, where its list is, and what is folded in it.
pub(super) struct SidebarState {
    /// Drawn now. A narrow window hides it; the toggle still shows it there.
    pub(super) visible: bool,
    /// While the window is narrower than [`NARROW_WINDOW`]: the setting from before, which the
    /// config keeps and a wide window gets back.
    wide: Option<bool>,
    /// The width the user dragged it to; `None`: its own, which goes by the window. A narrow window
    /// draws it narrower ([`fit_side_columns`](trunkr_core::sidebar::fit_side_columns)) and gives
    /// this back when it grows.
    pub(super) dragged: Option<f32>,
    /// Its own width in the window as it is.
    own_width: f32,
    /// Where it was drawn last.
    at: Rc<Cell<Bounds<Pixels>>>,
    /// Where the list is scrolled to.
    scroll: gpui::ScrollHandle,
    /// Where the last frame drew the row of what the user is in, and what they were in then.
    active_row: Rc<Cell<Bounds<Pixels>>>,
    drawn: Cell<Option<Spot>>,
    /// As the list was when it last brought that row into view, and where it was scrolled to then.
    looked: Cell<Option<Looked>>,
    left_at: Cell<Pixels>,
    /// The user has had their hand on the list since: scrolled it, or folded something in it.
    by_hand: Cell<bool>,
    /// The row that was pressed last, and the one that the click there keeps where it is.
    pressed: Option<Pressed>,
    holds: Cell<Option<(RowIs, Pixels)>>,
    /// Which tabs of no project list their panes against the rule, by key, so a fold stays with its tab
    /// through a reorder or a close (#891). Session-only.
    pub(super) tabs: Folds<TabKey>,
    /// The hidden projects are unfolded. Session-only, folded at start (#1228).
    pub(super) hidden_open: bool,
    keys: Keys,
    /// The row a menu was opened on, by its key, and which menu that is.
    menu_of: Option<(SharedString, usize)>,
    /// The look into a pane that came up last.
    look: RefCell<WeakEntity<look::PaneLook>>,
    arrivals: arrival::Arrivals,
}

impl SidebarState {
    /// Where the whole column was drawn last.
    pub(super) fn drawn_at(&self) -> Bounds<Pixels> {
        self.at.get()
    }

    /// As the config left it: shown or not, and its width (`ui.sidebarVisible`,
    /// `ui.sidebarWidth`). Saving them comes with the session (#13).
    pub(super) fn load(cx: &App) -> Self {
        let ui = cx.try_global::<AppConfig>().and_then(|c| c.0.config.get("ui"));
        let visible = ui.and_then(|u| u.get("sidebarVisible")).and_then(|v| v.as_bool());
        let width = ui.and_then(|u| u.get("sidebarWidth")).and_then(|v| v.as_f64());
        Self {
            visible: visible.unwrap_or(true),
            wide: None,
            dragged: chosen_sidebar_width(width),
            own_width: trunkr_core::sidebar::SIDEBAR_WIDTH,
            at: Rc::default(),
            scroll: gpui::ScrollHandle::new(),
            active_row: Rc::default(),
            drawn: Cell::default(),
            looked: Cell::default(),
            left_at: Cell::default(),
            by_hand: Cell::default(),
            pressed: None,
            holds: Cell::default(),
            tabs: Folds::default(),
            hidden_open: false,
            keys: Keys::new(cx),
            menu_of: None,
            look: RefCell::new(WeakEntity::new_invalid()),
            arrivals: Default::default(),
        }
    }

    /// As wide as it is to be, before the window's other columns take their share.
    pub(super) fn width(&self) -> f32 {
        self.dragged.unwrap_or(self.own_width)
    }

    /// Clear of where the list fades out, unless its first or its last rows are the ones.
    fn bring_into_view(&self, row: Bounds<Pixels>) {
        trunkr_ui::show_row(&self.scroll, row, FADE_OUT, FADE_OUT);
    }

    /// The row of what the user is in is brought into view whatever they did to the list.
    pub(super) fn look_again(&self) {
        self.looked.take();
    }

    /// How far down from where it was clicked the last frame drew the row that is to stay there.
    fn shift_of_held(&self) -> Pixels {
        let held = self.holds.take();
        let shift = held.as_ref().and_then(|(row, top)| Some(self.keys.top_of(row)? - *top));
        self.holds.set(held);
        shift.unwrap_or_default()
    }

    /// Below the list, which knows its size and its end only once it is laid out: the sidebar is
    /// drawn once more when either is another than its rows were built with.
    fn drawn_again_if_moved(&self) -> impl IntoElement + use<> {
        let laid_out =
            |list: &gpui::ScrollHandle| (goes_on(list), list.bounds().size, list.max_offset());
        let (scroll, before) = (self.scroll.clone(), laid_out(&self.scroll));
        let look = move |_: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            if laid_out(&scroll) != before {
                let sidebar = window.current_view();
                window.on_next_frame(move |_, cx| cx.notify(sidebar));
            }
        };
        gpui::canvas(look, |_, _, _, _| {}).absolute().size_0()
    }

    /// For a window `width` wide: on the way under [`NARROW_WINDOW`] the sidebar goes and its
    /// setting is kept aside; on the way back the setting returns, whatever the toggle did
    /// meanwhile.
    pub(super) fn fit_window(&mut self, width: f32) {
        self.own_width = sidebar_width_in(width);
        let narrow = width < NARROW_WINDOW;
        if narrow && self.wide.is_none() {
            self.wide = Some(std::mem::replace(&mut self.visible, false));
        } else if !narrow && let Some(setting) = self.wide.take() {
            self.visible = setting;
        }
    }

    /// Shown or not as the config keeps it (`ui.sidebarVisible`), which a narrow window leaves be.
    pub(super) fn setting(&self) -> bool {
        self.wide.unwrap_or(self.visible)
    }
}

/// Whether a list goes on above and below what is on screen.
fn goes_on(list: &gpui::ScrollHandle) -> (bool, bool) {
    (list.offset().y < px(-1.0), list.max_offset().y + list.offset().y > px(1.0))
}

/// What the user is in: the active pane, or the checkout chosen without one.
type Spot = (PaneId, Option<(usize, usize)>);

/// A row at the press on it: where its top was, and what the user was in.
struct Pressed {
    row: RowIs,
    top: Pixels,
    active: Spot,
}

/// The list when it brought the row of what the user is in into view.
#[derive(Clone, Copy, PartialEq)]
struct Looked {
    active: Spot,
    size: gpui::Size<Pixels>,
    /// How far it scrolls.
    end: Pixels,
}

/// The group of a row or a tab's chip, whose buttons show while the mouse is on it.
pub(crate) const ROW: &str = "nav-row";

/// A tab being dragged to another place among the tabs, or into the panes on screen, by its row or
/// its chip in the strip.
#[derive(Clone)]
pub(super) struct DraggedTab {
    /// By key: a tab closing during the drag moves the indices.
    pub(super) key: TabKey,
    pub(super) title: SharedString,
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
        .h(px(tokens::SIDE_ROW_H))
        .px(px(PAD))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .bg(hsla(tab_fill(true, &t, cx).unwrap_or(t.bg_active)))
        .border_1()
        .border_color(hsla(t.border))
        .font_family(ui_font())
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .child(title)
}

impl Workspace {
    fn spot_now(&self) -> Spot {
        (self.active, self.chosen_spot().filter(|_| self.on_empty_place()))
    }

    /// The row of what the user is in is scrolled to, just enough to show it whole: when they come to
    /// something else (#1187), when the list has another height, and when it has other rows (at the
    /// start they come one after the other), until the user has a hand on the list themselves. What
    /// unfolds and folds there with a click moves the rows: the clicked one goes back by `shift`
    /// first, to where the pointer is, as far as the list scrolls.
    fn keep_active_in_view(&self, shift: Pixels, cx: &mut Context<Self>) {
        let (active, side) = (self.spot_now(), &self.sidebar);
        let list = &side.scroll;
        let mut row = side.active_row.take();
        let drawn = side.drawn.replace(Some(active)) == Some(active);
        let now = Looked { active, size: list.bounds().size, end: list.max_offset().y };
        let before = side.looked.get();
        // A list that got shorter moves by itself.
        let moved = (list.offset().y - side.left_at.get().max(-now.end)).abs() > px(1.0);
        let same = before.is_some_and(|b| (b.active, b.size) == (active, now.size));
        side.by_hand.set(same && (side.by_hand.get() || moved));
        if before == Some(now) || side.by_hand.get() {
            return;
        }
        if !drawn {
            // This frame draws its row; the next one knows where.
            let this = cx.entity();
            return cx.defer(move |cx| this.update(cx, |_, cx| cx.notify()));
        }
        side.looked.set(Some(now));
        if side.holds.take().is_some() {
            let from = list.offset();
            let to = (from.y - shift).clamp(-list.max_offset().y, px(0.0));
            list.set_offset(gpui::point(from.x, to));
            row.origin.y += to - from.y;
        }
        if !row.is_empty() {
            side.bring_into_view(row);
        }
        side.left_at.set(list.offset().y);
    }

    /// The sidebar: the projects and the other tabs in one list that scrolls, the Library and the
    /// account at its foot.
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let tabs = self.panes_by_tab();
        let rail = Rail { keys: true, ..Rail::new(&self.sidebar.at, cx) };
        let t = rail.t;
        let shift = self.sidebar.shift_of_held();
        self.sidebar.keys.begin();
        self.lists_arrival();
        let rows = rail_list()
            .relative()
            .child(super::onboarding::probe(&self.sidebar.arrivals.list))
            .children(self.project_rows(&tabs, &rail, cx))
            .children(self.other_tabs(&tabs, &rail, cx))
            .children(self.hidden_rows(&tabs, &rail, cx))
            .children(self.arriving_box(&tabs, &rail, cx));
        self.keep_active_in_view(shift, cx);
        let library =
            Flags::this_build().mcp_library.then(|| library_row(self.on_library(), &t, cx));
        let account = div()
            .relative()
            .flex()
            .items_center()
            .child(super::titlebar::pill_probe(&self.tour.account))
            .child(account_button(&rail, cx).flex_1().min_w(px(0.0)))
            .children(self.plans_ring(&t, cx))
            .child(settings_button(&t, cx));
        let foot = div().flex_none().p(px(LIST_PAD)).children(library).child(account);
        takes_folders(rail_card(&t, cx), &t, cx)
            .child(super::onboarding::probe(&rail.column))
            .child(self.projects_heading(&rail, cx))
            .child(
                self.with_list_keys(div(), cx)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(fading_list("sidebar-list", &self.sidebar.scroll, rows, &t, cx)),
            )
            .child(self.sidebar.drawn_again_if_moved())
            .child(foot)
    }

    /// The projects as a pane shows them (#940), in a list of their own that scrolls.
    pub(super) fn render_workspaces_pane(&self, cx: &mut Context<Self>) -> Div {
        let tabs = self.panes_by_tab();
        let rail = Rail::new(&self.block_panes.projects_at, cx);
        let t = rail.t;
        let rows = rail_list()
            .children(self.project_rows(&tabs, &rail, cx))
            .children(self.hidden_rows(&tabs, &rail, cx));
        takes_folders(rail_card(&t, cx), &t, cx)
            .child(super::onboarding::probe(&rail.column))
            .child(self.projects_heading(&rail, cx))
            .child(fading_list("block-workspaces", &self.block_panes.scroll, rows, &t, cx))
    }

    /// Opens the menu of the row `key`, which looks as under the pointer while that is up: the
    /// pointer is on the menu then.
    fn open_row_menu(
        &mut self,
        key: impl Into<SharedString>,
        at: Point<Pixels>,
        items: Vec<MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        trunkr_ui::open_menu(window, cx, MenuFamily::Context, at, items);
        self.sidebar.menu_of = self.overlay.read(cx).open_menu_id().map(|menu| (key.into(), menu));
        cx.notify();
    }

    fn has_row_menu(&self, key: &str, cx: &App) -> bool {
        let open = self.overlay.read(cx).open_menu_id();
        self.sidebar.menu_of.as_ref().is_some_and(|(of, menu)| of == key && open == Some(*menu))
    }

    /// The window's overlay changed: a row whose menu is no longer up looks as before.
    pub(super) fn row_menu_closed(&mut self, cx: &mut Context<Self>) {
        let open = self.overlay.read(cx).open_menu_id();
        if self.sidebar.menu_of.take_if(|(_, menu)| open != Some(*menu)).is_some() {
            cx.notify();
        }
    }

    fn panes_by_tab(&self) -> Vec<Vec<PaneId>> {
        (0..self.tabs.count()).map(|index| self.panes_in_tab(index)).collect()
    }

    /// The tabs that belong to no project, in a box of their own.
    fn other_tabs(
        &self,
        tabs: &[Vec<PaneId>],
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let loose: Vec<usize> = (0..tabs.len())
            .filter(|&index| !tabs[index].is_empty() && self.spot_of_tab(index).is_none())
            .collect();
        let all: Vec<PaneId> = loose.iter().flat_map(|&index| tabs[index].clone()).collect();
        let drafts = !self.resting_drafts().is_empty();
        if all.is_empty() && !drafts {
            // Without a project there is a larger way in over it.
            return (!self.projects.built.is_empty()).then(|| self.begin_row(rail, cx));
        }
        let rail = &rail.in_a_box();
        let t = &rail.t;
        let here = self.in_other_tabs();
        let lists =
            self.projects.kept.lists.lists(&OTHER_TABS.to_owned(), self.unfolds_other_tabs());
        let lists = lists || self.names_one_of(&all);
        let folding = if lists { None } else { self.others_fold(rail) };
        let filled = here && !lists && self.page.is_none();
        let fill = filled.then(|| tab_fill(true, t, cx)).flatten();
        let ground = fill.map_or(t.bg, |fill| fill.over(t.bg));
        let tile = others_tile(t);
        let title = SharedString::from("Other tabs");
        let label = |_| heads(name(title.clone(), &Cut::default(), false, t));
        let left = div()
            .flex()
            .flex_1()
            .items_center()
            .gap(px(GAP))
            .min_w(px(0.0))
            .h_full()
            .child(twisty("other-tabs-fold".into(), TILE, !lists, tile, t))
            .child(body(label, false, None, Some(self.others_plus(rail, cx)), None));
        let room = rail.room(Inset::PROJECT) - TILE - GAP - NAME_MIN;
        let folded: &[PaneId] = if lists { &[] } else { &all };
        let chips = self.row_chips(&RowIs::Others, folded, room, ground, rail, cx);
        let head = row_in("other-tabs", Inset::PROJECT, fill, rail)
            .debug_selector(|| "other-tabs".into())
            .h(px(HEAD_H))
            .gap(px(0.0))
            .cursor_pointer()
            .when(filled, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            .children(self.keyed(RowIs::Others, Some(!lists), Inset::PROJECT, rail))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.fold_other_tabs(cx)))
            .child(left)
            .children(chips.map(|chips| chips.row));
        let mut rows = vec![head.into_any_element()];
        let mut inside = Vec::new();
        if lists || folding.is_some() {
            for slot in self.slots(&loose, rail) {
                match slot {
                    Slot::Tab(index) => {
                        inside.extend(self.tab_rows(index, &tabs[index], rail, cx));
                        inside.extend(self.offer_row(index, tabs[index][0], rail, cx));
                    }
                    Slot::Room(tall) => {
                        inside.push(div().flex_none().h(px(tall)).into_any_element())
                    }
                }
            }
            inside.extend(self.draft_rows(rail, cx));
        }
        match folding {
            Some((tall, left)) => {
                let going = div().flex().flex_col().flex_none().h(px(tall)).overflow_hidden();
                rows.push(going.opacity(left).children(inside).into_any_element());
            }
            None => rows.extend(inside),
        }
        let drawn = rail.keys.then(|| super::onboarding::probe(&self.sidebar.arrivals.others));
        let row = boxed(rail, here, rows).relative().children(drawn).into_any_element();
        Some(self.gives_way(OTHER_TABS, row, rail))
    }

    /// Whether the tabs of no project are listed unless the user folded them: while they are in one,
    /// and while no tab is loose, so there are but drafts to go on with.
    pub(super) fn unfolds_other_tabs(&self) -> bool {
        let loose = |index| self.spot_of_tab(index).is_none();
        self.in_other_tabs() || !(0..self.tabs.count()).any(loose)
    }

    /// Whether a name is being typed over the row of one of `panes`: that is listed meanwhile.
    fn names_one_of(&self, panes: &[PaneId]) -> bool {
        let named = self.renaming.as_ref().filter(|r| r.at == RenameAt::Row).map(|r| r.what);
        let names = |(Renamed::Pane(id) | Renamed::Tab(id) | Renamed::Project(id))| id;
        named.is_some_and(|what| panes.contains(&names(what)))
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
                    let (row, panel) = (Self::row_width(window), this.side.beside());
                    let x = event.position.x.into();
                    let drag = SidebarDrag::begin(x, row, this.sidebar.width(), panel, GUTTER);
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
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = &rail.t;
        // Clicks name the tab by a pane in it (see `select_tab_of`).
        let first = panes[0];
        // Under a page, a document or an empty view no tab row is the active one.
        let active_tab = self.is_front_tab(index);
        let several = panes.len() > 1;
        let key = self.tabs.tab_key(index);
        let here = index == self.tabs.active_index() && self.in_other_tabs();
        let unfolded = key.is_some_and(|key| self.sidebar.tabs.lists(&key, here));
        let listing = several && (unfolded || self.names_one_of(panes));
        // The active row is filled only while it does not list its panes; while it does, its
        // active pane's row carries the fill.
        let filled = active_tab && !listing;
        let fill = tab_fill(filled, t, cx);
        let ground = fill.map_or(t.bg, |fill| fill.over(t.bg));
        let title = self.tab_label(index, cx);
        let hover = hover_on(fill, t);
        let own = panes.to_vec();
        // Of one pane, it is told apart as that pane's row would be.
        let waits = self.state_shown(first, cx) == Some(AgentState::NeedsYou);
        let colour = if several || active_tab || waits { t.text } else { t.text_dim };
        let slot = if several {
            let tabs = icon(icons::LAYOUT, tokens::ICON).text_color(hsla(t.text_faint));
            twisty(format!("twisty-{index}"), tokens::ICON, !listing, tabs, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    // Folding must not also select the row.
                    cx.stop_propagation();
                    this.fold_tab(first, cx);
                }))
                .into_any_element()
        } else {
            self.pane_mark(first, cx).draw_own(tokens::ICON, t.text_dim, t)
        };
        let close_tab = cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if event.click_count() < 2 {
                this.close_tab_of(first, window, cx);
            }
        });
        let close = row_button(("close-tab", index), icons::CLOSE, t).on_click(close_tab);
        let quiet = (!several).then(|| self.quiet_button(first, cx)).flatten();
        let acts = div().flex().gap(px(2.0)).children(quiet).child(close);
        // One of several panes has a chip for each while it does not list them.
        let mark = (!several).then(|| self.rolled_up(panes, ground, t, cx)).flatten();
        let age = (!several).then(|| self.waiting_for(first, false, ground, t, cx)).flatten();
        let room = rail.room(Inset::PANE) - tokens::ICON - GAP - NAME_MIN;
        let folded: &[PaneId] = if several && !listing { panes } else { &[] };
        let chips = self.row_chips(&RowIs::Tab(first), folded, room, ground, rail, cx);
        let cut = Cut::default();
        let project = self.named_as_project(first, rail);
        let slot = match &project {
            Some(_) => {
                icon(icons::FOLDER_NEW, tokens::ICON).text_color(hsla(t.accent)).into_any_element()
            }
            None => slot,
        };
        let body = match project.or_else(|| self.renamed_in_row(Renamed::Tab(first))) {
            Some(field) => field,
            None => {
                let label = |_| name(title.clone(), &cut, false, t);
                let kept = self.quiet_of(first, cx).is_some();
                let age = age.map(|(age, _)| age.into_any_element());
                body_that((false, kept), label, false, age, Some(acts), mark)
                    .id(("tab-title", index))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() == 2 {
                            cx.stop_propagation();
                            this.begin_rename_tab(first, window, cx);
                        }
                    }))
                    .into_any_element()
            }
        };
        let left = div().flex().items_center().gap(px(GAP)).size_full().child(slot).child(body);
        let tip = ("tab-row-tip", index);
        let left = match several {
            true => rail.tip(tip, vec![Said::cut(title.clone(), &cut)], left),
            false => rail.look(tip, vec![first], left, cx),
        };
        let key_of = SharedString::from(format!("tab-row-{index}"));
        let row = row_in(("tab-row", index), Inset::PANE, fill, rail)
            .when(self.has_row_menu(&key_of, cx), |d| d.bg(hsla(hover)))
            .debug_selector(move || format!("tab-row-{index}"))
            .h(px(PANE_H))
            .gap(px(0.0))
            .when(filled, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            .children(self.keyed(RowIs::Tab(first), several.then_some(!listing), Inset::PANE, rail))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.show_tab_of(first, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.tab_menu(first, cx);
                    this.open_row_menu(key_of.clone(), e.position, items, window, cx);
                }),
            )
            // Not while a name is being typed (`draggable = false`).
            .when_some(key.filter(|_| self.renaming.is_none()), |d, key| {
                d.on_drag(DraggedTab { key, title: title.clone() }, Self::tab_chip_in_hand(cx))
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
            // A card points at its pane (#688).
            .when(!several && self.pointed_pane() == Some(first), |d| {
                d.child(pointed_ring(("tab-row-lit", index), t))
            })
            .text_color(hsla(colour))
            .child(left.flex_1().min_w(px(0.0)).h_full())
            .children(chips.map(|chips| chips.row));
        let mut rows = vec![row.into_any_element()];
        if listing {
            for &id in panes {
                rows.push(self.pane_row(id, Inset::IN_TAB, rail, cx));
            }
        }
        rows
    }

    /// Whether pane `id` is what the user is in: active, in the tab on screen, with nothing over
    /// the panes.
    fn is_active_row(&self, id: PaneId) -> bool {
        id == self.active && self.tab_index_of_pane(id).is_some_and(|tab| self.is_front_tab(tab))
    }

    /// The mark of the most urgent state of `panes`, on the ground `on`.
    pub(super) fn rolled_up(
        &self,
        panes: &[PaneId],
        on: Rgba,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        let state = roll_up(panes.iter().map(|&id| self.state_shown(id, cx)))?;
        Some(div().flex_none().child(state_mark(state, on, MARK, t)).into_any_element())
    }

    /// A pane's row: a click shows its tab with it active, a double click also lets it fill the
    /// frame (or brings the layout back, on the one that does). × closes it as its
    /// header's does. A pane in its own window has the window icon instead of ×: closing that window
    /// brings it home.
    fn pane_row(
        &self,
        id: PaneId,
        inset: Inset,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &rail.t;
        let active = self.is_active_row(id);
        let close_pane = cx.listener(move |this, event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // The second click of a double-click falls on the row that moved up under it.
            if event.click_count() < 2 {
                this.close_pane_of(id, window, cx);
            }
        });
        let close = row_button(("close-pane", id), icons::CLOSE, t)
            .debug_selector(move || format!("pane-row-close-{id}"))
            .on_click(close_pane);
        let acts = div().flex().gap(px(2.0)).children(self.quiet_button(id, cx)).child(close);
        let state = self.state_shown(id, cx);
        let ended = !self.no_shell(id) && !self.is_live(id);
        let detached = self.detached.panes.contains_key(&id);
        // Only the active pane's row carries the tab's fill; the others are no tabs.
        let fill = active.then(|| tab_fill(true, t, cx)).flatten();
        let ground = fill.map_or(t.bg, |fill| fill.over(t.bg));
        let label = self.pane_label(id, cx);
        let own_window = detached.then(|| {
            icon(icons::WINDOW, 14.0)
                .flex_none()
                .debug_selector(move || format!("pane-row-window-{id}"))
                .text_color(hsla(t.text_faint))
        });
        let waits = state == Some(AgentState::NeedsYou);
        let age = self.waiting_for(id, false, ground, t, cx);
        let mark = self.mark_shown(id, ground, MARK, t, cx).map(|mark| {
            let mark = div().debug_selector(move || format!("pane-row-mark-{id}")).child(mark);
            mark.into_any_element()
        });
        let hover = hover_on(fill, t);
        // One that needs the user stands out among its neighbours, as the active one does.
        let colour = match (active || waits, ended) {
            (true, false) => t.text,
            (false, false) => t.text_dim,
            (_, true) => t.text_faint,
        };
        let glyph = if ended { t.text_faint } else { t.text_dim };
        let own = self.panes_beside(id);
        let whole = label.clone();
        let cut = Cut::default();
        let body = self.renamed_in_row(Renamed::Pane(id)).unwrap_or_else(|| {
            let label = |_| name(label.clone(), &cut, false, t);
            let acts = (!detached).then_some(acts);
            let age = age.map(|(age, _)| age.into_any_element());
            // No mark says that a command is quiet, so that is said beside any name.
            let kept = self.quiet_of(id, cx).is_some();
            body_that((false, kept), label, false, age, acts, mark).into_any_element()
        });
        let key = SharedString::from(format!("pane-row-{id}"));
        let row = row_in(("pane-row", id), inset, fill, rail)
            .when(self.has_row_menu(&key, cx), |d| d.bg(hsla(hover)))
            .debug_selector(move || format!("pane-row-{id}"))
            .h(px(PANE_H))
            .when(active, |d| d.child(super::onboarding::probe(&self.sidebar.active_row)))
            .children(self.keyed(RowIs::Pane(id), None, inset, rail))
            // The pane's own menu (#578). What the user is in stays in front: a right-click looks.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.row_menu_items(id, e.position, cx);
                    this.open_row_menu(key.clone(), e.position, items, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.pick_pane_row(id, event.click_count() == 2, window, cx)
            }))
            // By it a pane goes onto a place, a tab, beside another pane or out of the window, as by
            // its header. One that is out already has a window to go by.
            .when(!detached && self.renaming.is_none(), |d| {
                d.on_drag(PaneDrag { pane: id, label: whole.clone() }, Self::pane_in_hand(cx))
            })
            // A pane let go here moves into this one's tab, as on a tab's row.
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
            .child(self.mark_in_list(id, cx).draw_own(tokens::ICON, glyph, t))
            .child(body)
            .children(own_window);
        rail.look(("pane-row-tip", id), vec![id], row, cx).into_any_element()
    }

    pub(super) fn pick_pane_row(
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
    /// own, else a server's or a shell's.
    pub(crate) fn pane_mark(&self, id: PaneId, cx: &App) -> PaneMark {
        let glyph = if self.is_browser(id) {
            self.browser_glyph(id)
        } else if let Some(block) = self.block_of(id) {
            super::block_pane::block_glyph(block)
        } else if let Some(agent) = self.agent_mark_of(id, cx) {
            return agent;
        } else if self.panes.get(&id).is_some_and(|p| p.launch.ssh.is_some()) {
            icons::SERVER
        } else {
            icons::SHELL
        };
        PaneMark::Icon(glyph)
    }

    /// The same in the list of projects: what is on a server there says its project's row, so a shell
    /// is a shell.
    fn mark_in_list(&self, id: PaneId, cx: &App) -> PaneMark {
        let spot = self.tab_index_of_pane(id).and_then(|tab| self.spot_of_tab(tab));
        let there = spot.is_some_and(|at| self.projects.built[at.0].server().is_some());
        match self.pane_mark(id, cx) {
            PaneMark::Icon(icons::SERVER) if there => PaneMark::Icon(icons::SHELL),
            mark => mark,
        }
    }

    /// Pane `id`'s agent by its mark ([`Workspace::agent_of`]); the spark for a program that
    /// reports its status and is none of the catalog's (#759), while it runs. `None`: no agent.
    fn agent_mark_of(&self, id: PaneId, cx: &App) -> Option<PaneMark> {
        if let Some(def) = self.agent_of(id, cx).or_else(|| self.moving_agent(id)) {
            return Some(PaneMark::Agent(def.id));
        }
        let info = self.pulse_of(id, cx)?;
        let ran = info.agent == trunkr_pulse::Agent::Program && info.key != Some(Key::Idle);
        let view = self.panes.get(&id).filter(|_| ran)?.view.read(cx);
        (view.ran_program() != Some(false)).then_some(PaneMark::Icon(icons::AGENT))
    }

    /// The field over the name of a row, while it is up there.
    fn renamed_in_row(&self, what: Renamed) -> Option<AnyElement> {
        let Rename { field, .. } =
            self.renaming.as_ref().filter(|r| r.what == what && r.at == RenameAt::Row)?;
        // As wide as the name was.
        Some(div().flex_1().min_w(px(0.0)).child(field.clone()).into_any_element())
    }
}

/// The ring around the row of the pane a card points at (#688): over the row, so it moves
/// nothing in it, and thinner than that of the row the keys are at.
fn pointed_ring(id: (&'static str, usize), t: &ChromeTheme) -> Div {
    div()
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(t.ring()))
}

/// The heading of a section: "Projects", "Other tabs".
fn section(label: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(tokens::SIDE_HEAD_H))
        .pl(px(PAD))
        .pr(px(END))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(label)
}

/// What the rows of one list are drawn with: the colours, and where the list is.
struct Rail {
    /// Of what the rows stand on: the sidebar, or a box in it.
    t: ChromeTheme,
    column: Rc<Cell<Bounds<Pixels>>>,
    /// The keys can go to its rows ([`keys`]): the sidebar's.
    keys: bool,
    /// How wide the rows in a box are, and whether that is so little that the names need all of it.
    width: f32,
    narrow: bool,
    /// A theme fills the sidebar with something of its own, on which nothing has a ground to go by.
    filled: bool,
}

/// Below this width of the list its rows move in less.
const NARROW_LIST: f32 = 230.0;

/// What a folded row has behind its name, and how far from that.
const CHEVRON: f32 = 12.0;
const BEHIND_NAME: f32 = 6.0;

impl Rail {
    /// For the list drawn at `column` last.
    fn new(column: &Rc<Cell<Bounds<Pixels>>>, cx: &App) -> Rail {
        let filled = crate::theme::style(cx).sidebar.is_some();
        let t = crate::theme::over_fill(chrome(cx), filled);
        let drawn = f32::from(column.get().size.width);
        let width = if drawn > 0.0 { drawn } else { trunkr_core::sidebar::SIDEBAR_WIDTH };
        let narrow = width < NARROW_LIST;
        let width = width - 2.0 * (LIST_PAD + BOX_PAD + 1.0);
        Rail { t, column: column.clone(), keys: false, width, narrow, filled }
    }

    /// For the rows in a box of the list.
    fn in_a_box(&self) -> Rail {
        let t = if self.filled { self.t } else { self.t.on(self.t.box_ground()) };
        Rail { t, column: self.column.clone(), ..*self }
    }

    fn step(&self, (usual, narrow): Step) -> f32 {
        if self.narrow { narrow } else { usual }
    }

    /// How much of a row is left behind its `inset`.
    fn room(&self, inset: Inset) -> f32 {
        self.width - inset.out(self) - self.step(inset.left) - BEHIND
    }

    /// `row` with a tooltip right of the list, level with it, of what the row itself does not say; none
    /// while that is nothing.
    fn tip(&self, id: impl Into<gpui::ElementId>, says: Vec<Said>, row: impl IntoElement) -> Tip {
        Tip::made(id, row, self::says(says)).beside(&self.column)
    }

    /// The tooltip of a button in a row.
    fn hint(
        &self,
        id: impl Into<gpui::ElementId>,
        text: &'static str,
        button: impl IntoElement,
    ) -> Tip {
        Tip::new(id, text, button).beside(&self.column)
    }
}

/// A line of a row's tooltip.
pub(super) struct Said {
    text: SharedString,
    /// What of the row says it already, unless it is cut there.
    cut: Option<Cut>,
}

impl Said {
    pub(super) fn always(text: impl Into<SharedString>) -> Said {
        Said { text: text.into(), cut: None }
    }

    pub(super) fn cut(text: impl Into<SharedString>, cut: &Cut) -> Said {
        Said { text: text.into(), cut: Some(cut.clone()) }
    }
}

/// The text of a tooltip that says `lines`, but for what the row shows whole already.
pub(super) fn says(
    lines: Vec<Said>,
) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) -> SharedString + 'static {
    move |_, _, _| {
        let unsaid = lines.iter().filter(|line| line.cut.as_ref().is_none_or(|cut| cut.cut.get()));
        unsaid.map(|line| line.text.as_ref()).collect::<Vec<_>>().join("\n").into()
    }
}

/// Whether a text of a row was cut with "…" as it was drawn last.
#[derive(Clone, Default)]
pub(super) struct Cut {
    cut: Rc<Cell<bool>>,
}

impl Cut {
    /// It is cut, or not, without being drawn.
    fn note(&self, cut: bool) {
        self.cut.set(cut);
    }

    /// `text` on one line that ends in "…" when its box is too narrow, noted here.
    fn text(&self, text: SharedString) -> Div {
        let (cut, whole) = (self.cut.clone(), text.clone());
        let watch = gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| cut.set(trunkr_ui::overflows(&whole, bounds, window)),
        );
        div()
            .relative()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text)
            .child(watch.absolute().top_0().left_0().size_full())
    }
}

/// Where a row stands: how far in its box it begins, and where in it its icon does; in a narrow list
/// it is less.
#[derive(Clone, Copy)]
struct Inset {
    out: Step,
    left: Step,
}

/// In a list of the usual width, and in a narrow one.
type Step = (f32, f32);

impl Inset {
    /// On the sidebar itself.
    const TOP: Inset = Inset { out: (0.0, 0.0), left: (PAD, PAD) };
    const PROJECT: Inset = Inset { out: (0.0, 0.0), left: (6.0, 6.0) };
    /// A worktree, whose name begins further in than its project's: it is part of that.
    const WORKTREE: Inset = Inset { out: (0.0, 0.0), left: (24.0, 18.0) };
    /// A pane, or a tab.
    const PANE: Inset = Inset { out: (36.0, 20.0), left: (8.0, 8.0) };
    /// A pane of a tab that has a row itself.
    const IN_TAB: Inset = Inset { out: (60.0, 32.0), left: (8.0, 8.0) };

    /// How far from the left of its box the row is.
    fn out(self, rail: &Rail) -> f32 {
        rail.step(self.out)
    }

    /// The same with nothing in the place of the icon.
    fn past_icon(self) -> Inset {
        let past = |left: f32| left + tokens::ICON + GAP;
        Inset { left: (past(self.left.0), past(self.left.1)), ..self }
    }
}

/// A row of the list before what stands in it. `fill` is its ground; the pointer takes it one step
/// further, a filled one too.
fn row(id: impl Into<gpui::ElementId>, fill: Option<Rgba>, t: &ChromeTheme) -> Stateful<Div> {
    let tint = hover_on(fill, t);
    div()
        .id(id)
        .group(ROW)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(GAP))
        .h(px(tokens::SIDE_ROW_H))
        .pl(px(PAD))
        .pr(px(END))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        .when_some(fill, |d, fill| d.bg(hsla(fill)))
        .hover(|s| s.bg(hsla(tint)))
}

/// One that stands at `inset` in a box.
fn row_in(
    id: impl Into<gpui::ElementId>,
    inset: Inset,
    fill: Option<Rgba>,
    rail: &Rail,
) -> Stateful<Div> {
    let left = px(inset.out(rail));
    row(id, fill, &rail.t).ml(left).pl(px(rail.step(inset.left))).pr(px(BEHIND))
}

/// A surface of its own in the list, for what belongs together; `here`: the user is in it.
fn boxed(rail: &Rail, here: bool, rows: Vec<AnyElement>) -> Div {
    let t = &rail.t;
    let ground = if rail.filled { t.box_on_fill() } else { t.bg };
    div()
        .flex()
        .flex_none()
        .flex_col()
        .p(px(BOX_PAD))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .border_1()
        .border_color(hsla(t.box_line(here)))
        .bg(hsla(ground))
        .children(rows)
}

/// What "Other tabs" has where a project has its picture.
fn others_tile(t: &ChromeTheme) -> Div {
    tile(icon(icons::LAYOUT, 14.0).text_color(hsla(t.text_dim))).bg(hsla(t.text.with_alpha(0.08)))
}

/// The name of a box, which heads what is under it.
fn heads(name: Div) -> Div {
    name.text_size(px(HEAD_FONT)).font_weight(FontWeight::SEMIBOLD)
}

/// The way to the Library, at the foot.
fn library_row(shows: bool, t: &ChromeTheme, cx: &mut Context<Workspace>) -> Stateful<Div> {
    let fill = shows.then(|| tab_fill(true, t, cx)).flatten();
    row("library-row", fill, t)
        .debug_selector(|| "library-row".into())
        .cursor_pointer()
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.show_library(None, window, cx);
        }))
        .child(icon(icons::NAV_LIBRARY, tokens::ICON).text_color(hsla(t.text_faint)))
        .child(name("Library".into(), &Cut::default(), false, t))
}

/// A row's name, cut with "…" as `cut` notes, over the room between the row's icon and its end; the
/// number that tells it from others of that name is never cut. A `folded` row has a small chevron
/// behind it.
pub(super) fn name(text: SharedString, cut: &Cut, folded: bool, t: &ChromeTheme) -> Div {
    let more = folded.then(|| {
        icon(icons::RIGHT, CHEVRON)
            .debug_selector(|| "folded".into())
            .flex_none()
            .text_color(hsla(t.text_faint))
    });
    let (own, number) = split_number(&text);
    let number = (!number.is_empty()).then(|| {
        div().debug_selector(|| "name-number".into()).flex_none().child(number.to_owned())
    });
    let text = div().flex().min_w(px(0.0)).child(cut.text(own.to_owned().into()));
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(BEHIND_NAME))
        .child(text.children(number))
        .children(more)
}

/// What stands behind a row's icon, or fills a tab's chip. At rest the name with what else there is to say
/// (`says`): that goes where there is no room for both, and only then the name is cut. Under the
/// pointer the name and the buttons `acts`, before which it is cut. The `mark` of a state has a
/// place of its own behind all of it: whoever clicks the mark never hits a button.
///
/// `name` draws the name, the chevron of a `folded` row behind it until the pointer brings the one
/// that unfolds it. It is drawn for both, as what is hidden in gpui still has its room.
pub(super) fn body<E: IntoElement>(
    name: impl Fn(bool) -> Div,
    folded: bool,
    says: Option<AnyElement>,
    acts: Option<E>,
    mark: Option<AnyElement>,
) -> Div {
    body_that((false, false), name, folded, says, acts, mark)
}

/// [`body`]; one that `stays` looks at rest as under the pointer, and where what it says is `kept`
/// the name is cut for it.
pub(super) fn body_that<E: IntoElement>(
    (stays, kept): (bool, bool),
    name: impl Fn(bool) -> Div,
    folded: bool,
    says: Option<AnyElement>,
    acts: Option<E>,
    mark: Option<AnyElement>,
) -> Div {
    let marked = mark.is_some();
    let says = says.map(|says| {
        let says = div().flex().flex_none().items_center().h_full().child(says);
        says.max_w(gpui::relative(MOST_SAID))
    });
    let rest = div()
        .size_full()
        .flex()
        .when(!kept, |d| d.flex_wrap())
        .overflow_hidden()
        .gap_x(px(tokens::SPACE_SM))
        .child(name(folded).flex_auto().h_full())
        .children(says)
        .when(!marked, |d| d.pr(px(PAD - END)));
    let under = acts.is_some();
    let pointed = acts.map(|acts| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .when(!stays, |d| d.invisible().group_hover(ROW, |s| s.visible()))
            .child(name(false).h_full())
            .child(div().flex_none().child(acts))
    });
    let mark =
        mark.map(|mark| div().flex_none().w(px(MARK_ROOM)).pl(px(tokens::SPACE_SM)).child(mark));
    let rest = match stays {
        true => rest.when(under, |d| d.invisible()),
        false => rest.when(under, |d| d.group_hover(ROW, |s| s.invisible())),
    };
    div()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .items_center()
        .child(div().relative().flex_1().min_w(px(0.0)).h_full().child(rest).children(pointed))
        .children(mark)
}

/// What a tab's row or chip is filled with (#1199): the theme's `activeTab`, else `bgActive`, for
/// the current one, the theme's `tab`, else nothing, for the others.
pub(super) fn tab_fill(active: bool, t: &ChromeTheme, cx: &App) -> Option<Rgba> {
    let style = crate::theme::style(cx);
    if active { Some(style.active_tab.unwrap_or(t.bg_active)) } else { style.tab }
}

/// The colour under the mouse of a row or a tab filled with `fill`, which it replaces.
pub(super) fn hover_on(fill: Option<Rgba>, t: &ChromeTheme) -> Rgba {
    fill.map_or(t.hover, |fill| t.hover_on(fill.over(t.bg)))
}

/// A row's mark: big enough that its shape reads.
pub(super) const MARK: f32 = 9.0;

/// What a mark takes at the end of a row, with the gap before it.
pub(super) const MARK_ROOM: f32 = tokens::SPACE_SM + MARK + PAD - END;

/// How much of the room of its name what a row says at its end takes at most.
const MOST_SAID: f32 = 0.72;

/// Before a row's icon, and behind what stands at its end.
const PAD: f32 = 12.0;

/// Behind a row's buttons, whose own box has some room already.
pub(super) const END: f32 = 8.0;

/// Between a row's icon, its name and what stands at its end.
const GAP: f32 = 10.0;

/// Between what a project's box is and its line, and between two boxes.
const BOX_PAD: f32 = 5.0;
const BETWEEN: f32 = 8.0;

/// How tall the row that heads a box is, with its picture and the letters of its name, and how tall
/// that of a pane.
const HEAD_H: f32 = 34.0;
const TILE: f32 = trunkr_core::project_picture::SIDE;
const HEAD_FONT: f32 = 15.0;
const PANE_H: f32 = 30.0;

/// Behind what stands at the end of a row in a box.
const BEHIND: f32 = 6.0;

/// The side of a row's button.
pub(crate) const BUTTON: f32 = 24.0;

/// What the list keeps free at its sides.
const LIST_PAD: f32 = 8.0;

/// A row's tail: what it shows at rest, and its buttons in the same place while the mouse is on
/// the row, so the name keeps its box. `min` is the room the buttons take.
pub(crate) fn swap(min: f32, rest: Div, acts: impl IntoElement) -> Div {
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

/// From nothing to `colour`.
fn fades(angle: f32, colour: Rgba) -> gpui::Background {
    let stop = |colour, at| gpui::linear_color_stop(hsla(colour), at);
    gpui::linear_gradient(angle, stop(colour.with_alpha(0.0), 0.0), stop(colour, 1.0))
}

/// How tall the place is where a list fades out.
const FADE_OUT: f32 = tokens::SPACE_XL;

/// The list `rows`, which scrolls. Where it goes on beyond what is on screen its last rows there fade
/// out, so what stands above and under the list is none of them.
fn fading_list(
    id: &'static str,
    scroll: &gpui::ScrollHandle,
    rows: Div,
    t: &ChromeTheme,
    cx: &App,
) -> Div {
    let (up, down) = goes_on(scroll);
    // What a theme fills the sidebar with has no one colour to fade to.
    let plain = crate::theme::style(cx).sidebar.is_none();
    let fade = |angle| {
        let fade = div().absolute().left_0().right(px(LIST_PAD)).h(px(FADE_OUT));
        fade.bg(fades(angle, t.bg))
    };
    div()
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .child(trunkr_ui::ScrollArea::new(id, scroll).bar_in_margin().child(rows))
        .children((plain && up).then(|| fade(0.0).top_0()))
        .children(
            (plain && down)
                .then(|| fade(180.0).bottom_0().debug_selector(|| "sidebar-goes-on".into())),
        )
}

/// A button by itself on the window's ground: ＋ over the panes, "…" beside a panel's title.
pub(crate) fn nav_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static [u8],
    t: &ChromeTheme,
) -> Stateful<Div> {
    glyph_button(id, glyph, t.hover, t)
}

/// A row's or a chip's button: ×, ＋ or "…". The row under it has the hover colour already, so this
/// one's is a step further on whatever the row is filled with.
pub(crate) fn row_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static [u8],
    t: &ChromeTheme,
) -> Stateful<Div> {
    glyph_button(id, glyph, t.button(), t)
}

fn glyph_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static [u8],
    under: Rgba,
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
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(under)))
        .child(
            icon(glyph, tokens::ICON)
                .text_color(hsla(t.text_dim))
                .group_hover("nav-btn", |s| s.text_color(hsla(t.text))),
        )
}

/// How far the place that folds a row reaches over its icon on both sides.
const REACH: f32 = 6.0;

/// The place of a row's icon, `rest`, `wide` px of it, which turns into the chevron that folds what is under the row
/// while the pointer is on it: down while that shows, turned while `folded`. It takes the click
/// whatever it shows.
fn twisty(
    id: String,
    wide: f32,
    folded: bool,
    rest: impl IntoElement,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let id = SharedString::from(id);
    let chevron = fold_chevron(&id, folded, t);
    let over =
        || div().absolute().top_0().left_0().size_full().flex().items_center().justify_center();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .group("twisty")
        .relative()
        .flex_none()
        .w(px(wide + 2.0 * REACH))
        .h_full()
        .mx(px(-REACH))
        .cursor_pointer()
        .child(over().group_hover(ROW, |s| s.invisible()).child(rest))
        .child(over().invisible().group_hover(ROW, |s| s.visible()).child(chevron))
}

/// It turns as its row folds and unfolds.
fn fold_chevron(id: &SharedString, folded: bool, t: &ChromeTheme) -> impl IntoElement + use<> {
    let chevron = icon(icons::CHEVRON, 14.0)
        .text_color(hsla(t.text_dim))
        .group_hover("twisty", |s| s.text_color(hsla(t.text)));
    let turned = SharedString::from(format!("{id}-turn"));
    turn(turned, chevron, folded, -std::f32::consts::FRAC_PI_2)
}

/// The room the sidebar's boxes lie in.
fn rail_list() -> Div {
    div().flex().flex_col().gap(px(BETWEEN)).px(px(LIST_PAD)).pb(px(tokens::SPACE_SM))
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

/// `card` lights up under folders from the system's file manager and takes them as projects.
fn takes_folders(card: Div, t: &ChromeTheme, cx: &mut Context<Workspace>) -> Div {
    let over = hsla(t.hover);
    card.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(over)).on_drop(
        cx.listener(|ws, paths: &ExternalPaths, window, cx| ws.drop_folders(paths, window, cx)),
    )
}

/// The gear beside the account: Settings are not the account's.
fn settings_button(t: &ChromeTheme, cx: &App) -> Tip {
    let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
    let gear = nav_button("open-settings", icons::GEAR, t)
        .debug_selector(|| "open-settings".into())
        .size(px(tokens::SIDE_ROW_H))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(super::settings::OpenSettings), cx)
        });
    let tip = bindings.labeled("Settings", KeyAction::Settings);
    Tip::new("open-settings-tip", tip, gear).flex_none()
}

/// The account button: avatar · name · one status line · ▾, at the foot of the sidebar. A click
/// opens its menu (`openAccountMenu`, #579): the account, its sync, Settings and help.
fn account_button(rail: &Rail, cx: &App) -> Tip {
    let t = &rail.t;
    let m = crate::account::button_model(cx);
    // With Premium, the ring around it (#695).
    let ring = m.premium.as_ref().map(|_| "account-ring");
    let avatar = crate::account::avatar(m.initial.clone(), ring, AVATAR, tokens::UI_FONT_SM, t);
    let id = "account-btn";
    // The avatar in the middle of the icons above it, the lines where the names begin.
    let left = PAD + (tokens::ICON - AVATAR) / 2.0;
    let gap = PAD + tokens::ICON + GAP - left - AVATAR;
    let (whole, status) = (Cut::default(), Cut::default());
    let lines = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(whole.text(m.name.clone().into()).text_color(hsla(t.text)))
        .child(
            status
                .text(m.sub.clone().into())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint)),
        );
    let button = div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .relative()
        .flex()
        .items_center()
        .w_full()
        .min_w(px(0.0))
        .h(px(ACCOUNT_H))
        .pl(px(left))
        .pr(px(PAD))
        .gap(px(gap))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .cursor_pointer()
        .text_size(px(tokens::UI_FONT_MD))
        .on_click(|e: &ClickEvent, window, cx| account_menu(e.position(), window, cx))
        // The menu opens off the button itself, not off the click, and a press on it closes the
        // menu (#860).
        .child(menu_anchor(Align::Left))
        .child(avatar)
        .child(lines)
        .child(icon(icons::CHEVRON, 14.0).flex_none().text_color(hsla(t.text_faint)));
    // Its fill and text ease in.
    let look = HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text);
    let button = hovering(id, button, look);
    let mut says = vec![Said::cut(m.name.clone(), &whole), Said::cut(m.sub.clone(), &status)];
    says.extend(m.unsaid().map(Said::always));
    rail.tip("account-tip", says, button)
}

/// The account's picture, and how tall its button is: two lines.
const AVATAR: f32 = 24.0;
const ACCOUNT_H: f32 = 48.0;

/// The account menu (#579): a context menu opened UPWARD off the button pressed at `at`, its
/// bottom edge 4 px above the button's top and its left edge on the button's, as the button sits
/// at the bottom of the window.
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
/// Sign out last, which asks. Signed out: the ways in. The tools are the title bar's (#579).
fn account_menu_items(cx: &App) -> Vec<MenuItem> {
    // Read on every open, so a rebinding shows here too (`withChord`).
    let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
    let state = crate::account::state(cx);
    let settings = MenuItem::item("Settings", dispatch(Box::new(super::settings::OpenSettings)))
        .icon(icons::GEAR);
    let settings = match bindings.chord(KeyAction::Settings) {
        Some(chord) => settings.right(chord.to_owned()),
        None => settings,
    };
    let mut help = Vec::new();
    // No notes bundled: no row that shows nothing.
    if !trunkr_core::onboarding::CHANGELOG.is_empty() {
        help.push(
            MenuItem::item("What's new", dispatch(Box::new(super::onboarding::ShowWhatsNew)))
                .icon(icons::BOLT),
        );
    }
    let steps = Box::new(super::first_steps::ShowFirstSteps);
    help.push(MenuItem::item("First steps", dispatch(steps)).icon(icons::NAV_HELP));
    let bug = MenuItem::item("Report a bug", |_, cx| cx.open_url(COMMUNITY_DISCORD_URL));
    help.push(bug.icon(icons::BUG));
    if state.status == AuthStatus::LoggedOut {
        let mut items = vec![
            MenuItem::item("Sign in\u{2026}", dispatch(Box::new(crate::account_card::SignIn)))
                .icon(icons::SIGN_IN),
            MenuItem::item(
                "Create account\u{2026}",
                dispatch(Box::new(crate::account_card::Register)),
            )
            .icon(icons::PERSON_NEW),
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
        Some(SyncShown::Locked) => items.push(
            MenuItem::item("Unlock sync\u{2026}", crate::sync_dialogs::unlock).icon(icons::LOCK),
        ),
        Some(SyncShown::Conflict) => items.push(
            MenuItem::item(
                "Review sync conflict",
                dispatch(Box::new(super::settings::OpenSyncSettings)),
            )
            .icon(icons::RELOAD),
        ),
        Some(now) => {
            let row = MenuItem::item("Sync now", crate::sync_dialogs::sync_now).icon(icons::RELOAD);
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
            MenuItem::item("Sync settings", dispatch(Box::new(super::settings::OpenSyncSettings)))
                .icon(icons::DEVICES);
        items.push(if shown.is_none() { row.right("Off") } else { row });
    }
    items.extend([
        MenuItem::Separator,
        MenuItem::item(
            "Account settings",
            dispatch(Box::new(super::settings::OpenAccountSettings)),
        )
        .icon(icons::PERSON),
        settings,
    ]);
    if state.is_admin {
        let admin = dispatch(Box::new(super::settings::OpenAdminSettings));
        items.push(MenuItem::item("Admin", admin).icon(icons::NAV_ADMIN));
    }
    items.push(MenuItem::Separator);
    items.extend(help);
    items.push(MenuItem::Separator);
    // One click away now, so it asks.
    items
        .push(MenuItem::item("Sign out\u{2026}", crate::account::ask_logout).icon(icons::SIGN_OUT));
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
        want.extend(["First steps", "Report a bug"]);
        assert_eq!(labels(cx), want);
        let items = cx.update(|cx| account_menu_items(cx));
        let chord = items.iter().find_map(|i| match i {
            MenuItem::Item { label, right, .. } if label.as_ref() == "Settings" => right.clone(),
            _ => None,
        });
        assert!(chord.is_some(), "Settings without its shortcut");
    }

    /// #579: signed in, the account's own rows, and Sign out last; no Sync settings row where
    /// there is no sync service.
    #[gpui::test]
    fn signed_in_the_account_menu_ends_with_sign_out(cx: &mut gpui::TestAppContext) {
        cx.update(crate::account::testing::signed_in_without_server);
        let mut want = vec!["Account settings", "Settings"];
        if !trunkr_core::onboarding::CHANGELOG.is_empty() {
            want.push("What's new");
        }
        want.extend(["First steps", "Report a bug", "Sign out\u{2026}"]);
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
    /// and it stays closed; the next click opens it again.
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
        draw(cx);
        let button = cx.debug_bounds("account-btn").expect("the account button is drawn");
        let click = |cx: &mut gpui::VisualTestContext| {
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            draw(cx);
            cx.update(|_, cx| overlay.read(cx).menu_open())
        };
        assert!(click(cx), "the first click opened no menu");
        assert!(!click(cx), "the second click opened it again");
        assert!(click(cx), "the third click opened none");
    }

    /// What had the keyboard went the moment before the press on an entry of the menu, and nothing
    /// has it yet: the entry does what it says all the same. So does a shortcut.
    #[gpui::test]
    fn an_entry_pressed_right_after_the_keyboard_went_is_not_lost(cx: &mut gpui::TestAppContext) {
        use gpui::{
            Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
        };
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = true));
        // Drawn nowhere, as what a closed card gave the keyboard back to can be.
        let gone = cx.update(|_, cx| cx.focus_handle());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        let settings = |cx: &mut gpui::VisualTestContext| {
            draw(cx);
            cx.update(|_, cx| view.read(cx).open.settings.is_some())
        };
        draw(cx);
        let button = cx.debug_bounds("account-btn").expect("the account button is drawn");
        cx.simulate_click(button.center(), Modifiers::none());
        draw(cx);
        let rows = cx.update(|_, cx| super::account_menu_items(cx));
        let row = rows.iter().position(
            |row| matches!(row, trunkr_ui::MenuItem::Item { label, .. } if label.as_ref() == "Settings"),
        );
        let row: &str = format!("menu-row-{}", row.unwrap()).leak();
        let position = cx.debug_bounds(row).expect("no such row").center();
        cx.simulate_mouse_move(position, None, Modifiers::none());
        cx.update(|window, cx| {
            window.focus(&gone, cx);
            let (button, modifiers) = (MouseButton::Left, Modifiers::none());
            let down =
                MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
            let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        });
        assert!(settings(cx), "the entry did nothing");

        cx.simulate_keystrokes("escape");
        assert!(!settings(cx));
        cx.update(|window, cx| {
            window.focus(&gone, cx);
            window.dispatch_keystroke(Keystroke::parse("secondary-,").unwrap(), cx);
        });
        assert!(settings(cx), "the shortcut did nothing");
    }
}

#[cfg(test)]
mod premium_ring_tests {
    use crate::account::testing::{ann, premium, set_state};
    use trunkr_account::state::Premium;

    /// #695: the avatar of the account button has the Premium ring exactly while the server says
    /// the account has Premium: not without it, not once it ended, and not while the app does not
    /// know.
    #[gpui::test]
    fn the_account_button_has_the_ring_while_the_account_has_premium(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.sidebar.visible = true));
        let ring = |p: Option<Premium>, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| set_state(cx, ann(p)));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.debug_bounds("account-ring").is_some()
        };
        let alpha = || Some(premium(true, Some("alpha"), None));
        let ended = || Some(premium(false, Some("code"), Some(86_400_000)));
        assert!(ring(alpha(), cx), "Premium without its ring");
        assert!(!ring(ended(), cx), "the ring stayed after Premium ended");
        let code = Some(premium(true, Some("code"), Some(86_400_000)));
        assert!(ring(code, cx), "Premium from a code without its ring");
        assert!(!ring(Some(premium(false, None, None)), cx), "no Premium");
        assert!(!ring(None, cx), "not known yet");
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
    use trunkr_core::layout::{Dir, Tabs};
    use trunkr_core::session::Tab;
    use trunkr_core::shell::PaneLaunch;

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
        let tabs = Tabs::from_session((1..=30).map(tab).collect(), 29).unwrap();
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
        // Rows that come above the active one do not take it away, until the user scrolls.
        let grow = |panes: std::ops::Range<u64>, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    for pane in panes {
                        assert!(ws.tabs.split_beside(1, Dir::Row, pane, &PaneLaunch::default()));
                    }
                    cx.notify();
                });
            });
            for _ in 0..4 {
                draw(cx);
            }
            let list = cx.update(|_, cx| view.read(cx).sidebar.scroll.clone());
            (cx.debug_bounds("tab-row-19").expect("the active row is drawn"), list)
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(20, window, cx)));
        let (row, list) = grow(31..34, cx);
        assert!(goes_on(&list).1);
        assert!(row.bottom() <= list.bounds().bottom() - px(FADE_OUT), "{row:?} fades out");
        list.set_offset(gpui::point(px(0.0), px(0.0)));
        let (_, list) = grow(34..36, cx);
        assert_eq!(list.offset().y, px(0.0), "it left where the user put it");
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
