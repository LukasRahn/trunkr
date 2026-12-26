//! Menus: the context menu and the floating menu (the pane, model and git menus). A menu takes no
//! focus: typing, Ctrl+C and Ctrl+V go on to the terminal or field that has it; only Esc is taken
//! (it closes the menu).
//!
//! Every menu follows one grammar (#575): a check mark in a left gutter for the current choice or a
//! switch that is on (the gutter is there as soon as any row can carry one), the label, then a right
//! column for a shortcut, the current value or a short state. A row with a chevron at its end opens
//! its list beside the menu (a submenu); which one is open follows `trunkr_core::submenu`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gpui::{
    AnyElement, App, Bounds, Canvas, Context, DispatchPhase, ElementId, FontWeight, HighlightStyle,
    Hitbox, HitboxBehavior, Hsla, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle,
    ScrollWheelEvent, SharedString, StyledText, Task, TextRun, Window, canvas, div, font, point,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::placement::{Align, DROPDOWN_GAP};
use trunkr_core::submenu::SubmenuHover;

use crate::overlay::OverlayHost;
use crate::popup::{Place, Popup};
use gpui::AnimationExt;

use crate::icons::{CHECK, CLOSE, RIGHT, icon};
use crate::{MarkShape, ScrollArea, Tip, chrome, grow, hsla, shadow, ui_font};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuFamily {
    /// Right-click menus.
    Context,
    /// The menus a button opens: the pane, model and git menus.
    Floating,
    /// Memory's bucket lists: floating, but up to 520 px (90 % of the window at most), and a long
    /// row wraps instead of ending in "…".
    Wide,
    /// The bell's list: floating, but up to 420 px, its labels at most [`LABEL_MAX`]. What does not
    /// fit a line goes on in the next: nothing in it is cut.
    List,
}

/// How narrow and how wide a menu gets: room for a shortcut beside a short label, and for a branch
/// or a host.
const MIN_W: f32 = 184.0;
const MAX_W: f32 = 320.0;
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
        /// The current choice, or a switch that is on: ✓ in the gutter.
        current: bool,
        /// A choice or a switch (`current` was set, true or false): the menu keeps a gutter.
        checkable: bool,
        /// A state's mark before the label (#752): a coloured dot, or another shape.
        dot: Option<(MarkShape, Rgba)>,
        /// Said on hover, in place of the cut label.
        tip: Option<SharedString>,
        /// An × at the row's right end that removes what the row stands for (#583).
        remove: Option<OnSelect>,
        on_select: OnSelect,
    },
    /// A row that opens a list beside the menu.
    Submenu {
        label: SharedString,
        right: Option<SharedString>,
        current: bool,
        checkable: bool,
        content: SubmenuContent,
    },
    /// A bold line that is not a choice.
    Head(SharedString),
    /// A faint small line.
    Note(SharedString),
    /// A section caption over a group of items: a note in capitals, semibold.
    Caption(SharedString),
    Separator,
    /// A row of colour dots and a last "no colour" one (the pane header menu's): a click picks that
    /// colour (`None` for the last), then closes the menu.
    Swatches {
        colours: Vec<Rgba>,
        on_pick: OnPick,
    },
}

pub type OnPick = Rc<dyn Fn(Option<usize>, &mut Window, &mut App)>;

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
            host.update(cx, |_, cx| cx.notify());
        }
    }
}

impl MenuItem {
    /// The colour row: `on_pick` gets the index into `colours`, or `None` for "no colour".
    pub fn swatches(
        colours: Vec<Rgba>,
        on_pick: impl Fn(Option<usize>, &mut Window, &mut App) + 'static,
    ) -> Self {
        MenuItem::Swatches { colours, on_pick: Rc::new(on_pick) }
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
            right: None,
            current: false,
            checkable: false,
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
            current: false,
            checkable: false,
            dot: None,
            tip: None,
            remove: None,
            on_select: Rc::new(on_select),
        }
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
        if let MenuItem::Item { current, checkable, .. }
        | MenuItem::Submenu { current, checkable, .. } = &mut self
        {
            *current = is;
            *checkable = true;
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

    pub fn tip(mut self, text: impl Into<SharedString>) -> Self {
        if let MenuItem::Item { tip, .. } = &mut self {
            *tip = Some(text.into());
        }
        self
    }

    fn checkable(&self) -> bool {
        matches!(
            self,
            MenuItem::Item { checkable: true, .. } | MenuItem::Submenu { checkable: true, .. }
        )
    }

    pub(crate) fn opens_submenu(&self) -> bool {
        matches!(self, MenuItem::Submenu { .. })
    }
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
    pub menu_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The open submenu's box: a press there is not "outside the menu".
    pub sub_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Applies a pending submenu switch when it is due.
    pub timer: Option<Task<()>>,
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
        }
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
    at: Point<Pixels>,
    items: Vec<MenuItem>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| h.open_menu(family, Place::At(at), items, cx));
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
struct Look {
    t: ChromeTheme,
    wide: bool,
    list: bool,
    hover_bg: Rgba,
    gutter: bool,
    /// The width of the label column, while rows have their sentence in a column (`about`).
    label_col: Option<Pixels>,
    /// "menu" or "submenu": the rows' ids and debug selectors.
    prefix: &'static str,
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

impl Look {
    /// Whether a long row goes on in the next line instead of ending in "…".
    fn wraps(&self) -> bool {
        self.wide || self.list
    }

    /// Left padding of a row's content: room for the gutter when the box has one.
    fn inset(&self) -> f32 {
        if self.gutter { self.edge() + tokens::MENU_GUTTER } else { self.edge() }
    }

    /// What is left of a row before its first column. The gutter is air itself, so it begins nearer
    /// to the edge than a label.
    fn edge(&self) -> f32 {
        if self.gutter { tokens::SPACE_SM } else { tokens::MENU_ITEM_PAD_X }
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
    let prefix = look.prefix;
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
            Some(tip) => Tip::new(id, tip, row).flex_1().min_w(px(0.0)).into_any_element(),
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
            Some(tip) => Tip::new(id, tip, text).flex_1().into_any_element(),
            None => text.into_any_element(),
        };
    }
    let label = match tip {
        Some(tip) => Tip::new(id, tip, text),
        None => Tip::new(id, full, text).when_cut(),
    };
    div()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .debug_selector(sel)
        .child(label.flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().text_ellipsis())
        .into_any_element()
}

/// A row's shell: gutter (✓ when `current`), then `body`, then the right column.
fn row_shell(
    look: Look,
    i: usize,
    current: bool,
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
        .pl(px(look.edge()))
        .pr(px(tokens::MENU_ITEM_PAD_X))
        .rounded(crate::rpx(tokens::MENU_ITEM_RADIUS))
        .when(look.gutter, |d| {
            d.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(ROW_LINE))
                    .w(px(tokens::MENU_GUTTER))
                    .when(current, |d| {
                        d.debug_selector(move || format!("{prefix}-check-{i}"))
                            .child(icon(CHECK, SMALL_ICON).text_color(hsla(t.text)))
                    }),
            )
        })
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

/// Records where an element was drawn, for what opens beside it.
fn record(at: impl Fn(Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(move |bounds, _, _| at(bounds), |_, _, _, _| ()).absolute().top_0().left_0().size_full()
}

/// One row of `items`. `menu` is the open menu's state when these are the menu's own rows (they
/// steer its submenu); `None` for a submenu's rows.
fn row(look: Look, i: usize, item: &MenuItem, menu: Option<&MenuState>) -> AnyElement {
    let t = look.t;
    let over_row = move |hovered: &bool, window: &mut Window, cx: &mut App| {
        if *hovered {
            with_host(window, cx, |h, window, cx| h.menu_over_row(i, window, cx));
        }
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
            checkable: _,
            dot,
            tip,
            remove,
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
            let body = div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .map(|d| if look.list { d.items_start() } else { d.items_center() })
                .when_some(*dot, |d, (shape, c)| {
                    d.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(ROW_LINE))
                            .mr(px(8.0))
                            .child(crate::mark(shape, c, t.bg_elev, mark)),
                    )
                })
                .child(label_text(
                    look,
                    i,
                    label,
                    meta.as_ref(),
                    look.label_col.filter(|_| *aligned),
                    tip.clone(),
                ));
            let hover_bg = look.hover_bg;
            let prefix = look.prefix;
            let remove = remove.clone().map(|remove| {
                div()
                    .id(ElementId::NamedInteger(format!("{prefix}-remove").into(), i as u64))
                    .debug_selector(move || format!("{prefix}-remove-{i}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(20.0))
                    // No taller than the row's own line, and at the right column's end.
                    .my(px(-2.0))
                    .ml(px(tokens::MENU_RIGHT_GAP))
                    .mr(px(-4.0))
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
                .text_color(hsla(colour))
                .when(menu.is_some(), |d| d.on_hover(over_row))
                .when(enabled, |d| {
                    d.cursor_pointer().hover(|s| s.bg(hsla(hover_bg))).on_click(
                        move |_, window, cx| {
                            close(window, cx);
                            on_select(window, cx);
                        },
                    )
                })
                .into_any_element()
        }
        MenuItem::Submenu { label, right, current, .. } => {
            let open = menu.is_some_and(|m| m.hover.open() == Some(i));
            let body = div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .child(label_text(look, i, label, None, None, None));
            let hover_bg = look.hover_bg;
            let shell = row_shell(look, i, *current, body, right.as_ref(), true)
                .text_color(hsla(t.text))
                .when(open, |d| d.bg(hsla(hover_bg)));
            match menu {
                Some(m) => {
                    let bounds = m.row_bounds.clone();
                    shell
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(hover_bg)))
                        .on_hover(over_row)
                        .on_click(move |_, window, cx| {
                            with_host(window, cx, |h, window, cx| h.open_submenu(i, window, cx));
                        })
                        .child(record(move |b| {
                            if let Some(slot) = bounds.borrow_mut().get_mut(i) {
                                *slot = Some(b);
                            }
                        }))
                        .into_any_element()
                }
                // One level only: a submenu inside a submenu is a row that opens nothing.
                None => shell.into_any_element(),
            }
        }
        MenuItem::Head(text) => div()
            .py(px(tokens::MENU_ITEM_PAD_Y))
            .pl(px(look.inset()))
            .pr(px(tokens::MENU_ITEM_PAD_X))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Note(text) => div()
            .pt(px(tokens::SPACE_SM))
            .pl(px(look.inset()))
            .pr(px(tokens::MENU_ITEM_PAD_X))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Caption(text) => div()
            .pt(px(tokens::SPACE_SM))
            .pl(px(look.inset()))
            .pr(px(tokens::MENU_ITEM_PAD_X))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .child(text.clone())
            .into_any_element(),
        MenuItem::Swatches { colours, on_pick } => {
            // 18 px dots, a border round each; the × on a plain one is "no colour".
            let swatch = |key: usize, pick: Option<usize>, on_pick: &OnPick| {
                let on_pick = on_pick.clone();
                div()
                    .id(("swatch", key))
                    .debug_selector(move || match pick {
                        Some(n) => format!("menu-swatch-{n}"),
                        None => "menu-swatch-none".into(),
                    })
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(18.0))
                    .rounded_full()
                    .border_1()
                    .border_color(hsla(t.border))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        close(window, cx);
                        on_pick(pick, window, cx);
                    })
            };
            div()
                .flex()
                .flex_none()
                .gap(px(tokens::SPACE_SM))
                .py(px(tokens::MENU_ITEM_PAD_Y))
                .pl(px(look.inset()))
                .pr(px(tokens::MENU_ITEM_PAD_X))
                // `transform: scale(1.15)` under the pointer, eased.
                .children(colours.iter().enumerate().map(|(n, c)| {
                    let key = i * 64 + n;
                    let dot = swatch(key, Some(n), on_pick).bg(hsla(*c));
                    grow(("swatch", key), dot, 18.0, 1.15).into_any_element()
                }))
                .child(grow(
                    ("swatch", i * 64 + 63),
                    swatch(i * 64 + 63, None, on_pick)
                        .bg(hsla(t.bg_active))
                        .child(icon(CLOSE, 12.0).text_color(hsla(t.text_dim))),
                    18.0,
                    1.15,
                ))
                .into_any_element()
        }
        MenuItem::Separator => div()
            .flex_none()
            .h(px(1.0))
            .my(px(tokens::SPACE_XS))
            .mx(px(tokens::SPACE_SM))
            .bg(hsla(t.border))
            .into_any_element(),
    }
}

/// The box a menu or a submenu is drawn in.
fn menu_box(look: Look, window: &Window) -> gpui::Div {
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
        .min_w(px(MIN_W))
        .max_w(max_w)
        .max_h(max_h)
        .p(px(tokens::MENU_PAD))
        .bg(hsla(t.bg_elev))
        .border(crate::line())
        .border_color(hsla(t.border))
        .rounded(crate::rpx(tokens::RADIUS_SM))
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
    let at_menu = menu.menu_bounds.get()?;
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
                gutter: items.iter().any(MenuItem::checkable),
                label_col: None,
                prefix: "submenu",
                ..look
            };
            items.iter().enumerate().map(|(i, item)| row(look, i, item, None)).collect()
        }
        SubState::Loading(_) => vec![note("Loading…".into(), t.text_faint, "submenu-loading")],
        SubState::Failed(text) => vec![note(text.clone(), t.danger, "submenu-failed")],
    };
    let sub_bounds = menu.sub_bounds.clone();
    let place = Place::Submenu { menu: at_menu, row: at_row };
    Some(
        Popup::new(place)
            .child(
                menu_box(look, window)
                    .id("submenu")
                    .debug_selector(|| "submenu".into())
                    .on_hover(|hovered, window, cx| {
                        if *hovered {
                            with_host(window, cx, |h, _, _| h.menu_over_submenu());
                        }
                    })
                    .child(ScrollArea::new("submenu-scroll", &menu.sub_scroll).fit().children(rows))
                    .child(record(move |b| sub_bounds.set(Some(b)))),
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
        gutter: menu.items.iter().any(MenuItem::checkable),
        label_col: label_col(&menu.items, window)
            .map(|w| if list { w.min(px(LABEL_MAX)) } else { w }),
        prefix: "menu",
    };
    let rows: Vec<AnyElement> =
        menu.items.iter().enumerate().map(|(i, item)| row(look, i, item, Some(menu))).collect();
    let submenu = render_submenu(menu, look, window);
    // Its box is gone with it: a press there is outside the menu again.
    if submenu.is_none() {
        menu.sub_bounds.set(None);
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
            menu_bounds.set(Some(bounds));
            if waiting && let Some(host) = OverlayHost::for_window(window, cx) {
                let host = host.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(host));
            }
            // A menu closes when something else scrolls.
            let sub = sub.clone();
            window.on_mouse_event(move |e: &ScrollWheelEvent, phase, window, cx| {
                let inside = bounds.contains(&e.position)
                    || sub.get().is_some_and(|b| b.contains(&e.position));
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
        menu_box(look, window)
            .id(ElementId::Name(id.clone()))
            .debug_selector(|| "menu".into())
            .on_mouse_down_out(move |e, window, cx| {
                if !sub_out.get().is_some_and(|b| b.contains(&e.position)) {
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
