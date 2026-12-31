//! Menus: the context menu and the floating menu (the pane, model and git menus). An open menu has
//! the keyboard: the arrows, Home and End move its mark, Right and Left go into a submenu and back,
//! Enter chooses, a letter jumps to the row that begins with it and Esc closes. No other key does
//! anything, here or behind it. It moves no focus for that (`OverlayHost::intercept_keys`), so what
//! had the keyboard before has it again.
//!
//! Every menu follows one grammar (#575): the icon of what the row is about (the labels stand in one
//! column as soon as any row has one), the label, then a right column for a shortcut, the current
//! value or a short state, and at the very end a check mark for the current choice or a switch that
//! is on. A row with a chevron at its end opens its list beside the menu (a submenu); which one is
//! open follows `trunkr_core::submenu`. A menu about one thing can begin with that thing
//! ([`MenuItem::title`]) and with a row of pictures ([`MenuItem::Tiles`]).

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gpui::{
    AnyElement, App, Bounds, Canvas, Context, DispatchPhase, ElementId, FontWeight, HighlightStyle,
    Hitbox, HitboxBehavior, Hsla, Keystroke, MouseButton, MouseDownEvent, Pixels, Point,
    ScrollHandle, ScrollWheelEvent, SharedString, StyledText, Task, TextRun, Window, canvas, div,
    font, point, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::placement::{Align, DROPDOWN_GAP};
use trunkr_core::submenu::SubmenuHover;
use trunkr_core::typeahead::TypeAhead;

use crate::overlay::OverlayHost;
use crate::popup::{Place, Popup};
use crate::tooltip::Column;
use gpui::AnimationExt;

use crate::icons::{CHECK, CLOSE, RIGHT, icon};
use crate::{MarkShape, ScrollArea, Tip, chrome, cut_text, hsla, shadow, ui_font};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuFamily {
    /// Right-click menus.
    Context,
    /// The menus a button opens: the pane, model and git menus.
    Floating,
    /// Memory's bucket lists: floating, but up to 520 px (90 % of the window at most), and a long
    /// row wraps instead of ending in "…".
    Wide,
    /// A list of news or notes: floating, but up to 420 px, its labels at most [`LABEL_MAX`]. What
    /// does not fit a line goes on in the next, but for a row's [`MenuItem::under`].
    List,
}

/// How narrow and how wide a menu gets: room for a shortcut beside a short label, and for a branch
/// or a host.
const MIN_W: f32 = 184.0;
const MAX_W: f32 = 320.0;
/// The least of a menu with a row of pictures: four of them side by side.
const MIN_W_TILES: f32 = 288.0;
/// A row's icon, and the air after it.
const ICON: f32 = tokens::ICON;
const ICON_GAP: f32 = 10.0;
/// The tile a title's mark stands on, and the picture of a [`Tile`].
const TITLE_TILE: f32 = 36.0;
const TILE_ART: f32 = 26.0;
/// The widest the labels of a [`MenuFamily::List`] get before what stands after them.
const LABEL_MAX: f32 = 150.0;
/// The check mark, the arrow of a submenu and the ×.
const SMALL_ICON: f32 = 14.0;
/// A row's line.
const ROW_LINE: f32 = tokens::UI_FONT_SM * tokens::LINE_HEIGHT;

pub type OnSelect = Rc<dyn Fn(&mut Window, &mut App)>;

type Loader = Rc<dyn Fn(SubmenuHandle, &mut Window, &mut App)>;

#[derive(Clone)]
pub enum MenuItem {
    Item {
        label: SharedString,
        /// Faint text after the label, at normal weight even on the current row.
        meta: Option<SharedString>,
        /// `meta` starts at the same x in every such row of the menu (`about`).
        aligned: bool,
        /// Faint, at the row's right end, never cut: a shortcut, the current value, a state.
        right: Option<SharedString>,
        danger: bool,
        disabled: bool,
        /// Not a choice, but not greyed out either: the current row that cannot be picked again.
        inert: bool,
        /// Whether it is the current choice, or a switch that is on: ✓ at the right end. `None` for
        /// what is neither a choice nor a switch.
        current: Option<bool>,
        /// A state's mark before the label (#752): a coloured dot, or another shape.
        dot: Option<(MarkShape, Rgba)>,
        /// What the row is about, as an icon before the label; the state's mark then stands at the
        /// right end, as in a [`crate::PickerRow`].
        lead: Option<Lead>,
        /// A second line, faint, under the label.
        under: Option<SharedString>,
        /// Said on hover, in place of the cut label.
        tip: Option<SharedString>,
        /// An × at the row's right end that removes what the row stands for (#583).
        remove: Option<OnSelect>,
        /// Another way to do the same, at the row's right end; Right goes to it, Left back.
        other: Option<(SharedString, OnSelect)>,
        on_select: OnSelect,
    },
    /// A label and small marks at the row's right end, each a choice; Left and Right go along them.
    Marks {
        label: SharedString,
        lead: Option<Lead>,
        all: Vec<MarkChoice>,
    },
    /// A row that opens a list beside the menu.
    Submenu {
        label: SharedString,
        lead: Option<Lead>,
        right: Option<SharedString>,
        current: Option<bool>,
        /// What a click on the row itself does, or Enter; without it that opens the list.
        on_select: Option<OnSelect>,
        content: SubmenuContent,
    },
    /// What the menu is about, over its rows: a large mark on a tile, its name and a faint line.
    Title {
        art: Draw,
        name: SharedString,
        under: Option<SharedString>,
    },
    /// A row of pictures, each a choice; Left and Right go along it.
    Tiles(Vec<Tile>),
    /// A bold line that is not a choice.
    Head(SharedString),
    /// A faint small line.
    Note(SharedString),
    /// A section caption over a group of items: a note in capitals, semibold.
    Caption(SharedString),
    Separator,
}

/// Draws in the theme it is given, the one that shows: that may change while the menu is open.
type Draw = Rc<dyn Fn(&ChromeTheme) -> AnyElement>;

/// What stands before a row's label.
#[derive(Clone)]
pub enum Lead {
    /// A line icon, in the row's own colours.
    Icon(&'static [u8]),
    /// What draws itself: an agent's mark in its colour, a project's tile.
    Drawn(Draw),
}

/// A choice shown as a small mark alone; its name is said on hover.
#[derive(Clone)]
pub struct MarkChoice {
    art: Draw,
    pub label: SharedString,
    pub on_select: OnSelect,
}

impl MarkChoice {
    /// `art` draws the mark, about 15 px large.
    pub fn new(
        label: impl Into<SharedString>,
        art: impl Fn(&ChromeTheme) -> AnyElement + 'static,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        MarkChoice { art: Rc::new(art), label: label.into(), on_select: Rc::new(on_select) }
    }
}

/// A choice shown as a picture over its name.
#[derive(Clone)]
pub struct Tile {
    art: &'static [u8],
    pub label: SharedString,
    tip: SharedString,
    pub on_select: OnSelect,
}

impl Tile {
    /// `tip` says on hover what the short `label` cannot, with the shortcut.
    pub fn new(
        art: &'static [u8],
        label: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Tile { art, label: label.into(), tip: tip.into(), on_select: Rc::new(on_select) }
    }
}

/// What a submenu lists: its rows, or that they are still coming or could not be had.
pub(crate) enum SubState {
    Ready(Vec<MenuItem>),
    /// Its loader runs once, the first time the submenu opens.
    Loading(Option<Loader>),
    Failed(SharedString),
}

#[derive(Clone)]
pub struct SubmenuContent(Rc<RefCell<SubState>>);

/// Hands a lazy submenu its rows (or its error) once they are there. It holds the submenu weakly:
/// an answer after the menu closed does nothing.
#[derive(Clone)]
pub struct SubmenuHandle(Weak<RefCell<SubState>>);

impl SubmenuHandle {
    pub fn ready(&self, items: Vec<MenuItem>, window: &Window, cx: &mut App) {
        self.set(SubState::Ready(items), window, cx);
    }

    pub fn failed(&self, text: impl Into<SharedString>, window: &Window, cx: &mut App) {
        self.set(SubState::Failed(text.into()), window, cx);
    }

    fn set(&self, state: SubState, window: &Window, cx: &mut App) {
        let Some(content) = self.0.upgrade() else { return };
        *content.borrow_mut() = state;
        if let Some(host) = OverlayHost::for_window(window, cx) {
            host.update(cx, |h, cx| h.submenu_ready(cx));
        }
    }
}

impl MenuItem {
    /// What the menu is about; `art` draws its mark, about 22 px large. [`Self::under`] adds the
    /// faint line.
    pub fn title(
        name: impl Into<SharedString>,
        art: impl Fn(&ChromeTheme) -> AnyElement + 'static,
    ) -> Self {
        MenuItem::Title { art: Rc::new(art), name: name.into(), under: None }
    }

    /// A row whose list opens beside the menu.
    pub fn submenu(label: impl Into<SharedString>, items: Vec<MenuItem>) -> Self {
        Self::submenu_with(label, SubState::Ready(items))
    }

    /// A row whose list is fetched when it first opens: `load` gets a handle to answer with, and
    /// until it does the list says "Loading…".
    pub fn submenu_lazy(
        label: impl Into<SharedString>,
        load: impl Fn(SubmenuHandle, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::submenu_with(label, SubState::Loading(Some(Rc::new(load))))
    }

    fn submenu_with(label: impl Into<SharedString>, state: SubState) -> Self {
        MenuItem::Submenu {
            label: label.into(),
            lead: None,
            right: None,
            current: None,
            on_select: None,
            content: SubmenuContent(Rc::new(RefCell::new(state))),
        }
    }

    /// An ordinary entry.
    pub fn item(
        label: impl Into<SharedString>,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        MenuItem::Item {
            label: label.into(),
            meta: None,
            aligned: false,
            right: None,
            danger: false,
            disabled: false,
            inert: false,
            current: None,
            dot: None,
            lead: None,
            under: None,
            tip: None,
            remove: None,
            other: None,
            on_select: Rc::new(on_select),
        }
    }

    /// A row of small marks after its label.
    pub fn marks(label: impl Into<SharedString>, all: Vec<MarkChoice>) -> Self {
        MenuItem::Marks { label: label.into(), lead: None, all }
    }

    /// Another way to do the same, behind a line at the row's right end.
    pub fn or(
        mut self,
        label: impl Into<SharedString>,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        if let MenuItem::Item { other, .. } = &mut self {
            *other = Some((label.into(), Rc::new(on_select)));
        }
        self
    }

    /// A submenu's row that is a choice itself, the usual one of its list: a click or Enter takes it.
    /// Its list opens under the pointer, or with Right.
    pub fn chooses(mut self, on_select: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        if let MenuItem::Submenu { on_select: chosen, .. } = &mut self {
            *chosen = Some(Rc::new(on_select));
        }
        self
    }

    /// An × at the row's right end: a click on it closes the menu and runs `on_remove`.
    pub fn removable(mut self, on_remove: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        if let MenuItem::Item { remove, .. } = &mut self {
            *remove = Some(Rc::new(on_remove));
        }
        self
    }

    pub fn danger(mut self) -> Self {
        if let MenuItem::Item { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }

    pub fn disabled(mut self) -> Self {
        if let MenuItem::Item { disabled, .. } = &mut self {
            *disabled = true;
        }
        self
    }

    pub fn inert(mut self) -> Self {
        if let MenuItem::Item { inert, .. } = &mut self {
            *inert = true;
        }
        self
    }

    pub fn meta(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { meta, .. } = &mut self {
            *meta = Some(text.into());
        }
        self
    }

    /// What the row does, in a sentence after its label: as `meta`, but the sentences of a
    /// menu's rows start at the same x, whatever the labels' widths (#674).
    pub fn about(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { meta, aligned, .. } = &mut self {
            *meta = Some(text.into());
            *aligned = true;
        }
        self
    }

    /// Text at the row's right end: a shortcut, the current value, a short state.
    pub fn right(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { right, .. } | MenuItem::Submenu { right, .. } = &mut self {
            *right = Some(text.into());
        }
        self
    }

    /// Marks the row a choice or a switch, `is` whether it is the current one or on (✓).
    pub fn current(mut self, is: bool) -> Self {
        if let MenuItem::Item { current, .. } | MenuItem::Submenu { current, .. } = &mut self {
            *current = Some(is);
        }
        self
    }

    pub fn dot(self, colour: Rgba) -> Self {
        self.mark(MarkShape::Dot, colour)
    }

    /// A state's mark before the label (#752).
    pub fn mark(mut self, shape: MarkShape, colour: Rgba) -> Self {
        if let MenuItem::Item { dot, .. } = &mut self {
            *dot = Some((shape, colour));
        }
        self
    }

    /// The line icon of what the row is about or does, before its label.
    pub fn icon(self, data: &'static [u8]) -> Self {
        self.with_lead(Lead::Icon(data))
    }

    /// As [`Self::icon`], for what has colours of its own: `icon` draws it, 16 px at most.
    pub fn lead(self, icon: impl Fn(&ChromeTheme) -> AnyElement + 'static) -> Self {
        self.with_lead(Lead::Drawn(Rc::new(icon)))
    }

    fn with_lead(mut self, icon: Lead) -> Self {
        if let MenuItem::Item { lead, .. }
        | MenuItem::Submenu { lead, .. }
        | MenuItem::Marks { lead, .. } = &mut self
        {
            *lead = Some(icon);
        }
        self
    }

    /// Whether something stands before its label.
    pub fn has_lead(&self) -> bool {
        matches!(
            self,
            MenuItem::Item { lead: Some(_), .. }
                | MenuItem::Submenu { lead: Some(_), .. }
                | MenuItem::Marks { lead: Some(_), .. }
        )
    }

    /// A second line under the label, or a title's name. Both are cut with "…" where the menu ends.
    pub fn under(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { under, .. } | MenuItem::Title { under, .. } = &mut self {
            *under = Some(text.into());
        }
        self
    }

    pub fn tip(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { tip, .. } = &mut self {
            *tip = Some(text.into());
        }
        self
    }

    pub(crate) fn opens_submenu(&self) -> bool {
        matches!(self, MenuItem::Submenu { .. })
    }

    /// Whether the keys can mark it: what a click can choose. A submenu's own row opens nothing.
    fn markable(&self, nested: bool) -> bool {
        match self {
            MenuItem::Item { disabled, inert, .. } => !disabled && !inert,
            MenuItem::Submenu { .. } => !nested,
            MenuItem::Tiles(tiles) => !tiles.is_empty(),
            MenuItem::Marks { all, .. } => !all.is_empty(),
            _ => false,
        }
    }

    /// What a typed letter finds in it, each with its place in the row.
    fn names(&self, nested: bool) -> Vec<(usize, SharedString)> {
        match self {
            _ if !self.markable(nested) => Vec::new(),
            MenuItem::Item { label, .. }
            | MenuItem::Submenu { label, .. }
            | MenuItem::Marks { label, .. } => vec![(0, label.clone())],
            MenuItem::Tiles(tiles) => {
                tiles.iter().map(|tile| tile.label.clone()).enumerate().collect()
            }
            _ => Vec::new(),
        }
    }
}

/// The row after `at` the keys can mark, `down` or up, on round the ends; from none the first or
/// the last.
fn next_row(items: &[MenuItem], nested: bool, at: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    let last = n.checked_sub(1)?;
    let row = |i: usize| if down { i } else { last - i };
    let from = at.map_or(0, |at| row(at.min(last)) + 1);
    (0..n).map(|i| row((from + i) % n)).find(|&i| items[i].markable(nested))
}

/// What a key did in the open menu.
pub(crate) enum MenuKey {
    Done,
    Close,
    /// The submenu of this row opens, and the keys go into it.
    Open(usize),
    Choose(OnSelect),
}

pub(crate) struct MenuState {
    pub family: MenuFamily,
    pub place: Place,
    pub items: Vec<MenuItem>,
    pub scroll: ScrollHandle,
    pub sub_scroll: ScrollHandle,
    /// Counts menus, so each opens with its own fade-in.
    pub seq: usize,
    /// Which row's submenu is open.
    pub hover: SubmenuHover,
    /// Where each row was drawn last (window coordinates): a submenu opens beside its row.
    pub row_bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    /// Where the menu was drawn last, empty before that: a tooltip of its rows stands beside it.
    pub menu_bounds: Column,
    /// The open submenu's box, empty with none: a press there is not "outside the menu".
    pub sub_bounds: Column,
    /// Applies a pending submenu switch when it is due.
    pub timer: Option<Task<()>>,
    /// The row the pointer is on or the keys are at.
    mark: Option<usize>,
    /// The same in the open submenu, while the pointer or the keys are in that.
    sub_mark: Option<usize>,
    /// The marked picture of a marked row of them.
    tile: usize,
    typed: TypeAhead,
}

impl MenuState {
    pub(crate) fn new(family: MenuFamily, place: Place, items: Vec<MenuItem>, seq: usize) -> Self {
        let rows = items.len();
        MenuState {
            family,
            place,
            items,
            scroll: ScrollHandle::new(),
            sub_scroll: ScrollHandle::new(),
            seq,
            hover: SubmenuHover::default(),
            row_bounds: Rc::new(RefCell::new(vec![None; rows])),
            menu_bounds: Rc::default(),
            sub_bounds: Rc::default(),
            timer: None,
            mark: None,
            sub_mark: None,
            tile: 0,
            typed: TypeAhead::new(),
        }
    }

    pub(crate) fn mark_first(&mut self) {
        self.mark = next_row(&self.items, false, None, true);
    }

    /// The rows of the open submenu; none while they are still to come.
    fn sub_items(&self) -> Vec<MenuItem> {
        let open = self.hover.open().and_then(|row| self.items.get(row));
        let Some(MenuItem::Submenu { content, .. }) = open else { return Vec::new() };
        match &*content.0.borrow() {
            SubState::Ready(items) => items.clone(),
            _ => Vec::new(),
        }
    }

    /// The pointer came over a row or left it, or picture `tile` of a row of them. Whether the mark
    /// moved.
    pub(crate) fn point(&mut self, row: usize, tile: usize, nested: bool, over: bool) -> bool {
        let before = (self.mark, self.sub_mark, self.tile);
        let mark = if nested { &mut self.sub_mark } else { &mut self.mark };
        if over {
            (*mark, self.tile) = (Some(row), tile);
        } else if *mark == Some(row) && self.tile == tile {
            *mark = None;
        }
        if over && !nested {
            self.sub_mark = None;
        }
        before != (self.mark, self.sub_mark, self.tile)
    }

    /// The keys go into the submenu that just opened, to its first row.
    pub(crate) fn enter_submenu(&mut self) {
        // Before its rows are there: the first of what comes ([`Self::submenu_ready`]).
        self.sub_mark = Some(next_row(&self.sub_items(), true, None, true).unwrap_or(0));
    }

    /// Its rows came, or came anew: the mark stays where it is on a row that can have it.
    pub(crate) fn submenu_ready(&mut self) {
        let Some(at) = self.sub_mark else { return };
        if !self.sub_items().get(at).is_some_and(|item| item.markable(true)) {
            self.enter_submenu();
        }
    }

    /// Its rows came anew: the mark stays where it is on a row that can have it.
    pub(crate) fn refill(&mut self, items: Vec<MenuItem>) {
        self.row_bounds.borrow_mut().resize(items.len(), None);
        self.items = items;
        self.hover.close();
        self.sub_mark = None;
        if self.mark.is_some_and(|at| !self.items.get(at).is_some_and(|i| i.markable(false))) {
            self.mark_first();
        }
    }

    /// What `k` does, `now` in ms.
    pub(crate) fn key(&mut self, k: &Keystroke, now: u64) -> MenuKey {
        let nested = self.sub_mark.is_some();
        let items = if nested { self.sub_items() } else { self.items.clone() };
        let at = if nested { self.sub_mark } else { self.mark };
        let on = at.and_then(|at| items.get(at)).filter(|item| item.markable(nested));
        let m = k.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return MenuKey::Done;
        }
        let mut tile = 0;
        let to = match (k.key.as_str(), on) {
            ("escape", _) if !nested => return MenuKey::Close,
            ("escape" | "left", _) if nested => {
                self.sub_mark = None;
                self.hover.close();
                return MenuKey::Done;
            }
            (key @ ("left" | "right"), Some(MenuItem::Tiles(tiles))) => {
                let step = if key == "left" { tiles.len() - 1 } else { 1 };
                self.tile = (self.tile + step) % tiles.len();
                return MenuKey::Done;
            }
            (key @ ("left" | "right"), Some(MenuItem::Marks { all, .. })) => {
                let step = if key == "left" { all.len() - 1 } else { 1 };
                self.tile = (self.tile + step) % all.len();
                return MenuKey::Done;
            }
            (key @ ("left" | "right"), Some(MenuItem::Item { other: Some(_), .. })) => {
                self.tile = usize::from(key == "right");
                return MenuKey::Done;
            }
            ("left", _) => {
                self.hover.close();
                return MenuKey::Done;
            }
            ("enter" | "space", Some(MenuItem::Submenu { on_select: Some(on_select), .. })) => {
                return MenuKey::Choose(on_select.clone());
            }
            ("right" | "enter" | "space", Some(MenuItem::Submenu { .. })) => {
                return at.map_or(MenuKey::Done, MenuKey::Open);
            }
            ("enter" | "space", Some(MenuItem::Item { on_select, other, .. })) => {
                let other = other.as_ref().filter(|_| self.tile == 1);
                return MenuKey::Choose(other.map_or(on_select, |(_, go)| go).clone());
            }
            ("enter" | "space", Some(MenuItem::Marks { all, .. })) => {
                let one = all.get(self.tile);
                return one.map_or(MenuKey::Done, |m| MenuKey::Choose(m.on_select.clone()));
            }
            ("enter" | "space", Some(MenuItem::Tiles(tiles))) => {
                let tile = tiles.get(self.tile);
                return tile.map_or(MenuKey::Done, |t| MenuKey::Choose(t.on_select.clone()));
            }
            ("down", _) => next_row(&items, nested, at, true),
            ("up", _) => next_row(&items, nested, at, false),
            ("home", _) => next_row(&items, nested, None, true),
            ("end", _) => next_row(&items, nested, None, false),
            _ => {
                let names: Vec<(usize, usize, SharedString)> = items
                    .iter()
                    .enumerate()
                    .flat_map(|(i, item)| {
                        item.names(nested).into_iter().map(move |(tile, name)| (i, tile, name))
                    })
                    .collect();
                let labels: Vec<&str> = names.iter().map(|(_, _, name)| name.as_ref()).collect();
                let here =
                    names.iter().position(|&(i, tile, _)| (Some(i), tile) == (at, self.tile));
                let found =
                    crate::typeahead_char(k).and_then(|c| self.typed.key(c, now, &labels, here));
                found.and_then(|n| names.get(n)).map(|&(i, n, _)| {
                    tile = n;
                    i
                })
            }
        };
        if let Some(to) = to {
            self.tile = tile;
            if nested {
                self.sub_mark = Some(to);
                self.sub_scroll.scroll_to_item(to);
            } else {
                // The keys left the row whose submenu the pointer opened.
                if self.hover.open() != Some(to) {
                    self.hover.close();
                }
                self.mark = Some(to);
                self.scroll.scroll_to_item(to);
            }
        }
        MenuKey::Done
    }

    /// The loader of `row`'s submenu if it still has to run; it runs once.
    pub(crate) fn take_loader(&self, row: usize) -> Option<(Loader, SubmenuHandle)> {
        let MenuItem::Submenu { content, .. } = self.items.get(row)? else { return None };
        let mut state = content.0.borrow_mut();
        let SubState::Loading(load) = &mut *state else { return None };
        Some((load.take()?, SubmenuHandle(Rc::downgrade(&content.0))))
    }
}

/// Opens a menu at `at` (window coordinates), closing any other one first.
pub fn open_menu(
    window: &Window,
    cx: &mut App,
    family: MenuFamily,
    at: impl Into<Place>,
    items: Vec<MenuItem>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| h.open_menu(family, at.into(), items, cx));
    }
}

/// Opens the menu of a click at `at` on a button or chip (#674): hanging off that button when it
/// is marked with `menu_anchor` and this is the menu of the press on it (below it, or above when
/// there is no room), else at `at` as `open_menu` does (the same list from a right-click or a
/// key, also on that button). A second click on the button closes its menu (#714): the press
/// closes it, and the menu that press asks for opens not.
pub fn open_dropdown(
    window: &Window,
    cx: &mut App,
    family: MenuFamily,
    at: Point<Pixels>,
    items: Vec<MenuItem>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| {
            let Ok(anchor) = h.dropdown_at(at) else { return };
            let place = match anchor {
                Some((button, align)) => Place::Dropdown(button, align),
                None => Place::At(at),
            };
            h.open_menu(family, place, items, cx);
            if let Some((button, _)) = anchor {
                h.hang_off(button);
            }
        });
    }
}

/// As `open_dropdown`, off `button` whoever asked for it: for a key that opens a button's list.
pub fn open_dropdown_off(
    window: &Window,
    cx: &mut App,
    family: MenuFamily,
    (button, align): (Bounds<Pixels>, Align),
    items: Vec<MenuItem>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| {
            let button = h.hung_from(button);
            h.open_menu(family, Place::Dropdown(button, align), items, cx);
            h.hang_off(button);
        });
    }
}

/// Fills the menu that is open in `window` anew, for as long as it is: what its rows say was still to
/// be found out. For a list without submenus, which would close.
pub fn refill_menu(
    window: &Window,
    cx: &App,
) -> impl Fn(Vec<MenuItem>, &mut Window, &mut App) + 'static {
    let host = OverlayHost::for_window(window, cx);
    let open = host.and_then(|host| Some((host.read(cx).open_menu_id()?, host)));
    move |items, _, cx| {
        if let Some((id, host)) = &open {
            host.update(cx, |host, cx| host.refill_menu(*id, items, cx));
        }
    }
}

/// As `open_dropdown`, but over the button, left edges in line: for a chip at the foot of a
/// pane, whose list would else hang over what lies below the pane.
pub fn open_dropdown_above(
    window: &Window,
    cx: &mut App,
    family: MenuFamily,
    at: Point<Pixels>,
    items: Vec<MenuItem>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| {
            let Ok(anchor) = h.dropdown_at(at) else { return };
            let place = match anchor {
                Some((button, _)) => point(button.left(), button.top() - px(DROPDOWN_GAP)),
                None => at,
            };
            h.open_menu(family, Place::Above(place), items, cx);
            if let Some((button, _)) = anchor {
                h.hang_off(button);
            }
        });
    }
}

/// Marks the button or chip it is a child of as one a menu hangs off (#674); the button must be
/// `relative`. The layer notes the button a left press lands on, and `open_dropdown` (or
/// `open_dropdown_above`) with that press's position opens the menu at the button's edge instead
/// of at the pointer: a menu's opener is handed a point only, often through an action or a
/// shared callback. The note is that press's alone: its menu uses it up and the window's next
/// press forgets it. Only on a button whose left press opens a menu. On a button with a border,
/// `.inset(px(-border))`: an absolute child lies inside its parent's border (#675), so the menu
/// would line up 1 px inside the button and a press on the border would open it at the pointer.
pub fn menu_anchor(align: Align) -> Canvas<Hitbox> {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                // Not a press on what covers the button (a menu, a dialog).
                let pressed = phase == DispatchPhase::Capture
                    && e.button == MouseButton::Left
                    && hitbox.is_hovered(window);
                if pressed && let Some(host) = OverlayHost::for_window(window, cx) {
                    let at = e.position;
                    host.update(cx, |h, _| h.press_anchor(bounds, align, at));
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

fn close(window: &Window, cx: &mut App) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| h.close_menu(cx));
    }
}

fn with_host(
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(&mut OverlayHost, &mut Window, &mut Context<OverlayHost>),
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| f(h, window, cx));
    }
}

/// How the rows of one box look: the menu's, or its submenu's.
#[derive(Clone, Copy)]
struct Look<'a> {
    t: ChromeTheme,
    wide: bool,
    list: bool,
    hover_bg: Rgba,
    /// A row has an icon: every label keeps the room of one before it.
    icons: bool,
    /// The width of the label column, while rows have their sentence in a column (`about`).
    label_col: Option<Pixels>,
    /// "menu" or "submenu": the rows' ids and debug selectors.
    prefix: &'static str,
    /// The box the rows are in: what a row says on hover stands beside it, over no other row.
    column: &'a Column,
}

/// The widest label among the rows whose sentence starts in one column (`about`), in the menu's
/// font.
fn label_col(items: &[MenuItem], window: &Window) -> Option<Pixels> {
    let width = |label: &SharedString| {
        let run = TextRun {
            len: label.len(),
            font: font(ui_font()),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system().shape_line(label.clone(), px(tokens::UI_FONT_SM), &[run], None).width
    };
    items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Item { label, aligned: true, .. } => Some(width(label)),
            _ => None,
        })
        .max()
}

impl Look<'_> {
    /// Whether a long row goes on in the next line instead of ending in "…".
    fn wraps(&self) -> bool {
        self.wide || self.list
    }
}

/// The label, cut with "…" (whole on hover) or wrapped in a wide menu and a list; `meta` faint after
/// it, or in a column of its own (`col`, the label's width there).
fn label_text(
    look: Look,
    i: usize,
    label: &SharedString,
    meta: Option<&SharedString>,
    col: Option<Pixels>,
    tip: Option<SharedString>,
) -> AnyElement {
    let t = look.t;
    let (prefix, column) = (look.prefix, look.column);
    let id = ElementId::NamedInteger(format!("{prefix}-label").into(), i as u64);
    let sel = move || format!("{prefix}-label-{i}");
    if let (Some(col), Some(meta)) = (col, meta) {
        let about = div()
            .debug_selector(move || format!("{prefix}-about-{i}"))
            .flex_1()
            .min_w(px(0.0))
            .ml(px(12.0))
            .text_color(hsla(t.text_faint))
            .font_weight(FontWeight::NORMAL)
            .when(look.wraps(), |d| d.whitespace_normal())
            .when(!look.wraps(), |d| d.overflow_hidden().whitespace_nowrap().text_ellipsis())
            .child(meta.clone());
        // A pixel over the measured width: a label is never cut by its own column.
        let name = div().flex_none().w(col + px(1.0)).child(label.clone());
        let name = if look.list { name.whitespace_normal() } else { name.whitespace_nowrap() };
        let row = div().flex().flex_1().min_w(px(0.0)).debug_selector(sel).child(name).child(about);
        return match tip {
            Some(tip) => {
                Tip::new(id, tip, row).beside(column).flex_1().min_w(px(0.0)).into_any_element()
            }
            None => row.into_any_element(),
        };
    }
    let full: SharedString = match meta {
        None => label.clone(),
        Some(meta) => format!("{label}  {meta}").into(),
    };
    let faint = HighlightStyle {
        color: Some(hsla(t.text_faint)),
        font_weight: Some(FontWeight::NORMAL),
        ..HighlightStyle::default()
    };
    let text = StyledText::new(full.clone())
        .with_highlights(meta.is_some().then(|| (label.len()..full.len(), faint)));
    if look.wide {
        let text =
            div().flex_1().min_w(px(0.0)).whitespace_normal().debug_selector(sel).child(text);
        return match tip {
            Some(tip) => Tip::new(id, tip, text).beside(column).flex_1().into_any_element(),
            None => text.into_any_element(),
        };
    }
    let label = match tip {
        Some(tip) => Tip::new(id, tip, text),
        None => Tip::new(id, full, text).when_cut(),
    };
    let label = label.beside(column);
    div()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .debug_selector(sel)
        .child(label.flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().text_ellipsis())
        .into_any_element()
}

/// A label with a second line `under` it, each cut with "…"; both whole on hover.
fn two_lines(
    look: Look,
    i: usize,
    label: &SharedString,
    under: &SharedString,
    tip: Option<SharedString>,
) -> AnyElement {
    let prefix = look.prefix;
    let line = || div().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().text_ellipsis();
    let text = div()
        .debug_selector(move || format!("{prefix}-label-{i}"))
        .flex()
        .flex_col()
        .min_w(px(0.0))
        .child(line().child(label.clone()))
        .child(
            line()
                .debug_selector(move || format!("{prefix}-under-{i}"))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(look.t.text_faint))
                .child(under.clone()),
        );
    let id = ElementId::NamedInteger(format!("{prefix}-label").into(), i as u64);
    let tip = tip.unwrap_or_else(|| format!("{label}\n{under}").into());
    Tip::new(id, tip, text).beside(look.column).flex_1().min_w(px(0.0)).into_any_element()
}

/// An icon or a picture at rest: quieter than the label, clearer than what is faint.
fn at_rest(t: ChromeTheme) -> Rgba {
    t.text.mix(t.text_dim, 0.55)
}

/// What stands before a row's label: its icon, or in a menu of icons the room of one, with the
/// state's mark in it of a row that has no icon.
fn before_label(
    look: Look,
    lead: Option<&Lead>,
    mark: Option<gpui::Div>,
    colour: Hsla,
    faded: bool,
) -> Option<gpui::Div> {
    if !look.icons {
        return mark.map(|mark| mark.mr(px(8.0)));
    }
    let art = lead.map(|lead| match lead {
        Lead::Icon(data) => icon(data, ICON).text_color(colour).into_any_element(),
        Lead::Drawn(draw) => {
            div().when(faded, |d| d.opacity(0.5)).child(draw(&look.t)).into_any_element()
        }
    });
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(ICON))
            // In a list of several lines it stands beside the first.
            .when(look.list, |d| d.h(px(ROW_LINE)))
            .mr(px(ICON_GAP))
            .children(art)
            .children(mark),
    )
}

/// A row's shell: `body`, then the right column, ✓ for the current one of its choices (`None` for a
/// row that is none), and the arrow of a submenu.
fn row_shell(
    look: Look,
    i: usize,
    current: Option<bool>,
    body: impl IntoElement,
    right: Option<&SharedString>,
    chevron: bool,
) -> gpui::Stateful<gpui::Div> {
    let t = look.t;
    let prefix = look.prefix;
    div()
        .id(ElementId::NamedInteger(format!("{prefix}-item").into(), i as u64))
        .debug_selector(move || format!("{prefix}-row-{i}"))
        .relative()
        .flex()
        // Beside a row of several lines the mark and the age stand at its first.
        .map(|d| if look.list { d.items_start() } else { d.items_center() })
        .min_h(px(tokens::MENU_ROW_H))
        .py(px(tokens::MENU_ITEM_PAD_Y))
        .px(px(tokens::MENU_ITEM_PAD_X))
        .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
        .child(body)
        .when_some(right.cloned(), |d, right| {
            d.child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .flex_none()
                    .ml(px(tokens::MENU_RIGHT_GAP))
                    .whitespace_nowrap()
                    .when(look.list, |d| d.line_height(px(ROW_LINE)))
                    .debug_selector(move || format!("{prefix}-right-{i}"))
                    .child(right),
            )
        })
        // Its room is every choice's, so what stands before it lines up.
        .when_some(current, |d, current| {
            d.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(ROW_LINE))
                    .w(px(SMALL_ICON))
                    .ml(px(tokens::SPACE_SM))
                    .when(current, |d| {
                        d.debug_selector(move || format!("{prefix}-check-{i}"))
                            .child(icon(CHECK, SMALL_ICON).text_color(hsla(t.text)))
                    }),
            )
        })
        .when(chevron, |d| {
            d.child(
                icon(RIGHT, SMALL_ICON)
                    .ml(px(tokens::SPACE_SM))
                    // The arrow's own air: its tip ends where the shortcuts do.
                    .mr(px(-4.0))
                    .text_color(hsla(t.text_faint)),
            )
        })
}

/// What the menu is about: its mark on a tile, its name, and a faint line.
fn title(look: Look, art: &Draw, name: &SharedString, under: Option<&SharedString>) -> AnyElement {
    let t = look.t;
    let prefix = look.prefix;
    let tile = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(TITLE_TILE))
        .rounded(crate::rpx(tokens::RADIUS_SM))
        .bg(hsla(t.hover_on(t.bg_elev)))
        .child(art(&t));
    let name = cut_text("menu-title-name", name.clone())
        .beside(look.column)
        .text_size(px(tokens::UI_FONT_MD))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text));
    let under = under.map(|under| {
        cut_text("menu-title-under", under.clone())
            .beside(look.column)
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
    });
    div()
        .debug_selector(move || format!("{prefix}-title"))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(ICON_GAP))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .child(tile)
        .child(div().flex().flex_col().flex_1().min_w(px(0.0)).child(name).children(under))
        .into_any_element()
}

/// The pictures of row `i` side by side; `marked` is the one the pointer or the keys are at.
fn tiles(look: Look, i: usize, tiles: &[Tile], marked: Option<usize>, nested: bool) -> AnyElement {
    let t = look.t;
    let prefix = look.prefix;
    let tile = |(n, tile): (usize, &Tile)| {
        let lit = marked == Some(n);
        let colour = if lit { t.text } else { at_rest(t) };
        let on_select = tile.on_select.clone();
        let face = div()
            .id(ElementId::NamedInteger(format!("{prefix}-tile-{i}").into(), n as u64))
            .debug_selector(move || format!("{prefix}-tile-{n}"))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.0))
            .pt(px(tokens::SPACE_SM))
            .pb(px(tokens::MENU_ITEM_PAD_Y))
            .rounded(crate::rpx(tokens::RADIUS_SM))
            .bg(hsla(if lit { t.button_hover() } else { t.hover_on(t.bg_elev) }))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(colour))
            .cursor_pointer()
            .on_hover(move |over, window, cx| {
                with_host(window, cx, |h, window, cx| {
                    h.menu_pointed(i, n, nested, *over, window, cx);
                    if *over && !nested {
                        h.menu_over_row(i, window, cx);
                    }
                });
            })
            .on_click(move |_, window, cx| {
                close(window, cx);
                on_select(window, cx);
            })
            .child(icon(tile.art, TILE_ART).text_color(hsla(colour)))
            .child(tile.label.clone());
        let tip = ElementId::NamedInteger(format!("{prefix}-tile-tip-{i}").into(), n as u64);
        Tip::new(tip, tile.tip.clone(), face).beside(look.column).flex_1().min_w(px(0.0))
    };
    div()
        .flex()
        .flex_none()
        .gap(px(tokens::SPACE_XS))
        .px(px(2.0))
        .pb(px(2.0))
        .children(tiles.iter().enumerate().map(tile))
        .into_any_element()
}

/// Records where an element was drawn, for what opens beside it.
fn record(at: impl Fn(Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(move |bounds, _, _| at(bounds), |_, _, _, _| ()).absolute().top_0().left_0().size_full()
}

/// One row of `items`: of the open `menu`'s own, which steer its submenu, or of the submenu's
/// (`nested`).
fn row(look: Look, i: usize, item: &MenuItem, menu: &MenuState, nested: bool) -> AnyElement {
    let t = look.t;
    let marked = Some(i) == if nested { menu.sub_mark } else { menu.mark };
    // The submenu has the mark: its own row stays lit as the open one.
    let in_submenu = !nested && menu.sub_mark.is_some();
    let over_row = move |hovered: &bool, window: &mut Window, cx: &mut App| {
        with_host(window, cx, |h, window, cx| {
            h.menu_pointed(i, 0, nested, *hovered, window, cx);
            if *hovered && !nested {
                h.menu_over_row(i, window, cx);
            }
        });
    };
    match item {
        MenuItem::Item {
            label,
            meta,
            aligned,
            right,
            danger,
            disabled,
            inert,
            current,
            dot,
            lead,
            under,
            tip,
            remove,
            other,
            on_select,
        } => {
            let colour = if *disabled {
                t.text_faint
            } else if *danger {
                t.danger
            } else {
                t.text
            };
            let on_select = on_select.clone();
            let enabled = !*disabled && !*inert;
            // In a list as large as in the sidebar.
            let mark = if look.list { 9.0 } else { 6.0 };
            let mark = dot.map(|(shape, c)| {
                let mark = crate::mark(shape, c, t.bg_elev, mark);
                div().flex().flex_none().items_center().h(px(ROW_LINE)).child(mark)
            });
            let (before, after) = if lead.is_some() { (None, mark) } else { (mark, None) };
            let lit = marked && !in_submenu && enabled;
            let art = if lit || *disabled || *danger { colour } else { at_rest(t) };
            let text = match under {
                Some(under) => two_lines(look, i, label, under, tip.clone()),
                None => {
                    let col = look.label_col.filter(|_| *aligned);
                    label_text(look, i, label, meta.as_ref(), col, tip.clone())
                }
            };
            let body = div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .map(|d| if look.list { d.items_start() } else { d.items_center() })
                .children(before_label(look, lead.as_ref(), before, hsla(art), *disabled))
                .child(text)
                .children(after.map(|mark| mark.ml(px(tokens::MENU_RIGHT_GAP))));
            let hover_bg = look.hover_bg;
            let prefix = look.prefix;
            // One end is lit at a time.
            let at_other = other.is_some() && menu.tile == 1;
            let other = other.clone().map(|(label, go)| {
                let lit = lit && at_other;
                div()
                    .id(ElementId::NamedInteger(format!("{prefix}-other").into(), i as u64))
                    .debug_selector(move || format!("{prefix}-other-{i}"))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h_full()
                    .my(px(-tokens::MENU_ITEM_PAD_Y))
                    .py(px(tokens::MENU_ITEM_PAD_Y))
                    // No less than the margin at its right takes away: the layout sizes a menu too
                    // narrow for an item whose margins are less than nothing.
                    .ml(px(tokens::MENU_ITEM_PAD_X))
                    .mr(px(-tokens::MENU_ITEM_PAD_X))
                    .px(px(tokens::MENU_ITEM_PAD_X))
                    .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
                    .text_color(hsla(if lit { t.text } else { t.text_dim }))
                    .when(lit, |d| d.bg(hsla(hover_bg)))
                    .cursor_pointer()
                    .on_hover(move |over, window, cx| {
                        let end = usize::from(*over);
                        with_host(window, cx, |h, window, cx| {
                            h.menu_pointed(i, end, nested, true, window, cx)
                        });
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        close(window, cx);
                        go(window, cx);
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(8.0))
                            .bottom(px(8.0))
                            .w(px(1.0))
                            .bg(hsla(t.border_active)),
                    )
                    .child(label)
            });
            let remove = remove.clone().map(|remove| {
                div()
                    .id(ElementId::NamedInteger(format!("{prefix}-remove").into(), i as u64))
                    .debug_selector(move || format!("{prefix}-remove-{i}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    // No taller than the row's own line, and at the right column's end.
                    .my(px(-4.0))
                    .ml(px(tokens::MENU_RIGHT_GAP))
                    .mr(px(-6.0))
                    .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hsla(t.button())))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        close(window, cx);
                        remove(window, cx);
                    })
                    .child(icon(CLOSE, SMALL_ICON).text_color(hsla(t.text_dim)))
            });
            row_shell(look, i, *current, body, right.as_ref(), false)
                .children(remove)
                .children(other)
                .text_color(hsla(colour))
                .on_hover(over_row)
                .when(enabled, |d| {
                    d.cursor_pointer().when(lit && !at_other, |d| d.bg(hsla(hover_bg))).on_click(
                        move |_, window, cx| {
                            close(window, cx);
                            on_select(window, cx);
                        },
                    )
                })
                .into_any_element()
        }
        MenuItem::Submenu { label, lead, right, current, on_select, .. } => {
            let open = !nested && menu.hover.open() == Some(i);
            let lit = open || marked && !in_submenu && !nested;
            let art = hsla(if lit { t.text } else { at_rest(t) });
            let body = div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .children(before_label(look, lead.as_ref(), None, art, false))
                .child(label_text(look, i, label, None, None, None));
            let hover_bg = look.hover_bg;
            let shell = row_shell(look, i, *current, body, right.as_ref(), true)
                .text_color(hsla(t.text))
                .when(lit, |d| d.bg(hsla(hover_bg)));
            // One level only: a submenu inside a submenu is a row that opens nothing.
            if nested {
                return shell.into_any_element();
            }
            let (bounds, chosen) = (menu.row_bounds.clone(), on_select.clone());
            shell
                .cursor_pointer()
                .on_hover(over_row)
                .on_click(move |_, window, cx| match &chosen {
                    Some(on_select) => {
                        close(window, cx);
                        on_select(window, cx);
                    }
                    None => with_host(window, cx, |h, window, cx| h.open_submenu(i, window, cx)),
                })
                .child(record(move |b| {
                    if let Some(slot) = bounds.borrow_mut().get_mut(i) {
                        *slot = Some(b);
                    }
                }))
                .into_any_element()
        }
        MenuItem::Marks { label, lead, all } => {
            let lit = marked && !in_submenu;
            let prefix = look.prefix;
            let mark = |(n, one): (usize, &MarkChoice)| {
                let go = one.on_select.clone();
                let face = div()
                    .id(ElementId::NamedInteger(format!("{prefix}-mark-{i}").into(), n as u64))
                    .debug_selector(move || format!("{prefix}-mark-{n}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.0))
                    .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
                    .when(lit && menu.tile == n, |d| d.bg(hsla(look.hover_bg)))
                    .cursor_pointer()
                    .on_hover(move |over, window, cx| {
                        with_host(window, cx, |h, window, cx| {
                            h.menu_pointed(i, n, nested, *over, window, cx);
                            if *over && !nested {
                                h.menu_over_row(i, window, cx);
                            }
                        });
                    })
                    .on_click(move |_, window, cx| {
                        close(window, cx);
                        go(window, cx);
                    })
                    .child((one.art)(&look.t));
                let tip =
                    ElementId::NamedInteger(format!("{prefix}-mark-tip-{i}").into(), n as u64);
                Tip::new(tip, one.label.clone(), face).beside(look.column)
            };
            div()
                .flex()
                .items_center()
                .min_h(px(tokens::MENU_ROW_H))
                .px(px(tokens::MENU_ITEM_PAD_X))
                .text_color(hsla(t.text))
                .children(before_label(look, lead.as_ref(), None, hsla(at_rest(t)), false))
                .child(div().flex_1().child(label.clone()))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .ml(px(tokens::SPACE_SM))
                        .mr(px(-6.0))
                        .children(all.iter().enumerate().map(mark)),
                )
                .into_any_element()
        }
        MenuItem::Title { art, name, under } => title(look, art, name, under.as_ref()),
        MenuItem::Tiles(all) => tiles(look, i, all, marked.then_some(menu.tile), nested),
        MenuItem::Head(text) => div()
            .py(px(tokens::MENU_ITEM_PAD_Y))
            .px(px(tokens::MENU_ITEM_PAD_X))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Note(text) => div()
            .pt(px(tokens::SPACE_SM))
            .px(px(tokens::MENU_ITEM_PAD_X))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Caption(text) => div()
            .pt(px(tokens::SPACE_SM))
            .px(px(tokens::MENU_ITEM_PAD_X))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Separator => div()
            .flex_none()
            .h(px(1.0))
            .my(px(tokens::SPACE_XS))
            .mx(px(tokens::SPACE_SM))
            .bg(hsla(t.border))
            .into_any_element(),
    }
}

/// The box a menu or a submenu is drawn in, `min_w` wide at least.
fn menu_box(look: Look, min_w: f32, window: &Window) -> gpui::Div {
    let t = look.t;
    let view = window.viewport_size();
    // The window's height less 8 px of room, 4 px of padding and the border at each end.
    let max_h = view.height - px(2.0 * tokens::MENU_EDGE + 2.0 * tokens::MENU_PAD + 2.0);
    let max_w = match (look.wide, look.list) {
        (true, _) => px(520.0).min(view.width * 0.9),
        (_, true) => px(420.0).min(view.width * 0.9),
        _ => px(MAX_W),
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .min_w(px(min_w).min(max_w))
        .max_w(max_w)
        .max_h(max_h)
        .p(px(tokens::MENU_PAD))
        .bg(hsla(t.bg_elev))
        .border(crate::line())
        .border_color(hsla(t.border))
        .rounded(crate::rpx(tokens::RADIUS_MD))
        .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
        .font_family(ui_font())
        .text_size(px(tokens::UI_FONT_SM))
        .line_height(gpui::relative(tokens::LINE_HEIGHT))
        // Nothing under the box gets the mouse (a right-click would paste into the terminal
        // under it).
        .occlude()
}

/// The open submenu beside its row, once the menu and the row have been drawn.
fn render_submenu(menu: &MenuState, look: Look, window: &Window) -> Option<AnyElement> {
    let open = menu.hover.open()?;
    let MenuItem::Submenu { content, .. } = menu.items.get(open)? else { return None };
    let at_menu = Some(menu.menu_bounds.get()).filter(|b| !b.is_empty())?;
    let at_row = menu.row_bounds.borrow().get(open).copied().flatten()?;
    let state = content.0.borrow();
    let t = look.t;
    let note = |text: SharedString, colour: Rgba, sel: &'static str| {
        div()
            .py(px(tokens::MENU_ITEM_PAD_Y))
            .px(px(tokens::MENU_ITEM_PAD_X))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(colour))
            .debug_selector(move || sel.into())
            .child(text)
            .into_any_element()
    };
    let rows: Vec<AnyElement> = match &*state {
        SubState::Ready(items) => {
            // No column for sentences here: no submenu lists any (`about` reads as `meta`).
            let look = Look {
                icons: items.iter().any(MenuItem::has_lead),
                label_col: None,
                prefix: "submenu",
                column: &menu.sub_bounds,
                ..look
            };
            items.iter().enumerate().map(|(i, item)| row(look, i, item, menu, true)).collect()
        }
        SubState::Loading(_) => vec![note("Loading…".into(), t.text_faint, "submenu-loading")],
        SubState::Failed(text) => vec![note(text.clone(), t.danger, "submenu-failed")],
    };
    let sub_bounds = menu.sub_bounds.clone();
    let place = Place::Submenu { menu: at_menu, row: at_row };
    Some(
        Popup::new(place)
            .child(
                menu_box(look, MIN_W, window)
                    .id("submenu")
                    .debug_selector(|| "submenu".into())
                    .on_hover(|hovered, window, cx| {
                        if *hovered {
                            with_host(window, cx, |h, _, _| h.menu_over_submenu());
                        }
                    })
                    .child(ScrollArea::new("submenu-scroll", &menu.sub_scroll).fit().children(rows))
                    .child(record(move |b| sub_bounds.set(b))),
            )
            .into_any_element(),
    )
}

/// The menu's box with its entries, placed at the menu's point, and its open submenu.
pub(crate) fn render(menu: &MenuState, window: &Window, cx: &App) -> AnyElement {
    let t = *chrome(cx);
    let list = menu.family == MenuFamily::List;
    let look = Look {
        t,
        wide: menu.family == MenuFamily::Wide,
        list,
        hover_bg: t.hover_on(t.bg_elev),
        icons: menu.items.iter().any(MenuItem::has_lead),
        label_col: label_col(&menu.items, window)
            .map(|w| if list { w.min(px(LABEL_MAX)) } else { w }),
        prefix: "menu",
        column: &menu.menu_bounds,
    };
    let rows: Vec<AnyElement> =
        menu.items.iter().enumerate().map(|(i, item)| row(look, i, item, menu, false)).collect();
    let pictures = menu.items.iter().any(|item| matches!(item, MenuItem::Tiles(_)));
    let min_w = if pictures { MIN_W_TILES } else { MIN_W };
    let submenu = render_submenu(menu, look, window);
    // Its box is gone with it: a press there is outside the menu again.
    if submenu.is_none() {
        menu.sub_bounds.take();
    }
    // A submenu asked for before the menu was ever drawn has nothing to stand beside yet: draw
    // again once the menu has been.
    let waiting = submenu.is_none() && menu.hover.open().is_some();
    let id = SharedString::from(format!("menu-{}", menu.seq));
    let scroll = menu.scroll.clone();
    let menu_bounds = menu.menu_bounds.clone();
    let sub = menu.sub_bounds.clone();
    let sub_out = menu.sub_bounds.clone();
    let watch = canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window, cx| {
            menu_bounds.set(bounds);
            if waiting && let Some(host) = OverlayHost::for_window(window, cx) {
                let host = host.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(host));
            }
            // A menu closes when something else scrolls.
            let sub = sub.clone();
            window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
                let inside = bounds.contains(&e.position) || sub.get().contains(&e.position);
                if phase == gpui::DispatchPhase::Capture && !inside {
                    close(window, cx);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let main = Popup::new(menu.place).child(
        menu_box(look, min_w, window)
            .id(ElementId::Name(id.clone()))
            .debug_selector(|| "menu".into())
            .on_mouse_down_out(move |e, window, cx| {
                if !sub_out.get().contains(&e.position) {
                    close(window, cx);
                }
            })
            .child(ScrollArea::new("menu-scroll", &scroll).fit().children(rows))
            .child(watch)
            // Opacity only: the menu is measured and placed by its own box.
            .with_animation(
                id,
                crate::motion::animation(cx, tokens::FADE_MS, crate::motion::Curve::EASE_OUT),
                |el, delta| el.opacity(delta),
            ),
    );
    div().child(main).children(submenu).into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// WHEN a row has another end, or marks, THEN Left and Right choose among them and Enter takes
    /// that one; the next row begins with its first.
    #[test]
    fn the_ends_of_a_row_are_chosen_with_left_and_right() {
        let item = MenuItem::item("Open here", |_, _| {}).or("Default app", |_, _| {});
        let mark = |name: &'static str| {
            MarkChoice::new(name, |_| gpui::div().into_any_element(), |_, _| {})
        };
        let marks = MenuItem::marks("Hand to", vec![mark("a"), mark("b")]);
        let MenuItem::Item { on_select, other: Some((_, other)), .. } = &item else { panic!() };
        let MenuItem::Marks { all, .. } = &marks else { panic!() };
        let ways = [on_select.clone(), other.clone(), all[0].on_select.clone()];
        let place = Place::from(gpui::point(px(0.0), px(0.0)));
        let mut menu = MenuState::new(MenuFamily::Context, place, vec![item, marks], 0);
        let took = Cell::new(None);
        let mut key = |name: &str| {
            let stroke = Keystroke { key: name.into(), ..Default::default() };
            if let MenuKey::Choose(go) = menu.key(&stroke, 0) {
                took.set(ways.iter().position(|way| Rc::ptr_eq(way, &go)));
            }
            took.take()
        };
        key("down");
        assert_eq!(key("enter"), Some(0));
        key("right");
        assert_eq!(key("enter"), Some(1));
        key("left");
        assert_eq!(key("enter"), Some(0));
        key("right");
        key("down");
        assert_eq!(key("enter"), Some(2));
        key("up");
        assert_eq!(key("enter"), Some(0));
    }

    /// WHEN the rows of an open list come anew THEN the mark stays on its row, and goes to the first
    /// where that one is no longer to be had.
    #[test]
    fn rows_that_come_anew_keep_the_mark() {
        let rows = |names: &[&'static str]| -> Vec<MenuItem> {
            names.iter().map(|name| MenuItem::item(*name, |_, _| {})).collect()
        };
        let place = Place::from(gpui::point(px(0.0), px(0.0)));
        let mut menu = MenuState::new(MenuFamily::Context, place, rows(&["a", "b", "c"]), 0);
        menu.refill(rows(&["a", "b", "c", "d"]));
        assert_eq!((menu.mark, menu.row_bounds.borrow().len()), (None, 4), "nothing was marked");
        menu.mark = Some(2);
        menu.refill(rows(&["a", "b", "c"]));
        assert_eq!(menu.mark, Some(2));
        menu.refill(rows(&["a", "b"]));
        assert_eq!((menu.mark, menu.row_bounds.borrow().len()), (Some(0), 2));
    }
}
