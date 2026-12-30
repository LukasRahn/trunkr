//! The layer over a window's content that holds what floats: a flash, a tooltip, a menu, the
//! open list of a select, dialogs. One per window; the window's root view creates it and
//! draws it as its last child, so anything in the window can show something through it.
//!
//! The layer must be a sibling of the element that carries the window's key context, not inside
//! it: a dialog's keys then never reach the window's bindings (Ctrl+W behind a dialog), see
//! [`window_root`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyView, App, Bounds, Context, DispatchPhase, ElementId, Entity, EntityId,
    FocusHandle, Global, KeyContext, Keystroke, KeystrokeEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, SharedString, Subscription, WeakEntity, WeakFocusHandle, Window,
    WindowId, canvas, deferred, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::held::HeldKeys;
use trunkr_core::placement::Align;
use trunkr_core::timers::{HoldClock, LookClock};

use crate::dialog::DialogView;
use crate::flash::Flash;
use crate::menu::{self, MenuFamily, MenuItem, MenuKey, MenuState, OnSelect};
use crate::motion::{self, Curve};
use crate::popup::{Place, Popup};
use crate::{chrome, hsla, shadow, text_input, ui_font};

/// Drawing order of what floats; a higher one is drawn over a lower one. gpui puts the mouse
/// targets of a popup nested in a dialog (a select's list) over everything of the dialog's round,
/// whatever its priority, so a popup that can open inside a dialog must also be drawn over the
/// dialogs, or it takes the clicks where the dialog is seen.
///
/// The first dialog; the n-th one opened is drawn at `DIALOGS + n`.
const DIALOGS: usize = 10;
/// Menus, a select's open list and (one higher) flashes and tooltips: over every dialog.
pub(crate) const ABOVE_DIALOGS: usize = usize::MAX / 2;
/// The `deferred` layer over every dialog and its dim, under the menus.
pub const OVER_DIALOGS: usize = ABOVE_DIALOGS - 1;

/// How tall the head of a look inside something is ([`crate::Tip::look`]): its middle is level with
/// the element.
pub const LOOK_HEAD: f32 = 36.0;

/// What the pointer covers under the point it presses: a flash hangs under that.
const POINTER: f32 = 16.0;

/// The window's root element: `content` carries the window's key context and its actions, the
/// overlay layer goes next to it. While a dialog has the focus, the content is not on the focus
/// path, so none of its bindings fire behind the dialog. An open menu has the keyboard before
/// either ([`OverlayHost::intercept_keys`]).
/// Everything in the window inherits the chrome's font: gpui's own default is a family Linux
/// does not have, which fails its lookup on every layout.
pub fn window_root(content: impl IntoElement, overlay: &Entity<OverlayHost>) -> gpui::Div {
    let root = div()
        .capture_key_up(|_, _, cx| {
            cx.default_global::<Held>().keys.release(mono_ms());
            let_go(cx);
        })
        // macOS says nothing of a key let go under Cmd.
        .on_modifiers_changed(|_, _, cx| let_go(cx));
    root.relative().size_full().font_family(ui_font()).child(content).child(overlay.clone())
}

/// Milliseconds on one monotonic clock for the whole app, for the timers in
/// `trunkr_core::timers`. It starts near 0 with the app: never save it. A saved time is
/// `trunkr_core::clock::epoch_now_ms`.
pub fn mono_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Which window has which overlay layer.
#[derive(Default)]
struct Hosts(HashMap<WindowId, WeakEntity<OverlayHost>>);

impl Global for Hosts {}

/// The keys are looked at before anything else has them ([`OverlayHost::intercept_keys`]).
struct Intercepts;

impl Global for Intercepts {}

/// What a tooltip says, the widest it gets in px, and, for one of a column, where that is.
#[derive(PartialEq)]
pub(crate) struct TipText {
    pub text: SharedString,
    /// Shown instead of a text ([`crate::Tip::look`]).
    pub look: Option<AnyView>,
    pub width: f32,
    pub column: Option<Bounds<Pixels>>,
    /// Over its element instead of below it.
    pub above: bool,
}

/// A tooltip being shown: whose it is, what it says, where its element is.
pub(crate) struct TipShown {
    pub owner: ElementId,
    pub says: TipText,
    pub anchor: Bounds<Pixels>,
    /// The frame its element last reported it visible in. An element that is no longer drawn
    /// reports nothing, so its tooltip goes with it.
    pub frame: u64,
    /// The view its element is drawn in.
    pub view: EntityId,
    /// What it draws in instead of the window's chrome (#815).
    pub chrome: Option<ChromeTheme>,
}

/// Where a window's home is, asked when a flash needs it.
type Home = Rc<dyn Fn() -> Option<Bounds<Pixels>>>;

#[derive(Default)]
pub struct OverlayHost {
    flash: Option<Flash>,
    /// Where the window's last press was; a key since then forgets it.
    last_press: Option<Point<Pixels>>,
    /// The button the window's last key pressed: the menu it opens hangs off it, as after a click.
    key_press: Option<Bounds<Pixels>>,
    /// What a flash after a key hangs under with no dialog open ([`Self::set_home`]).
    home: Option<Home>,
    /// The top dialog's card, by the dialog's id, as last drawn.
    card: Option<(u64, Bounds<Pixels>)>,
    tip: Option<TipShown>,
    looks: LookClock,
    /// Whose tooltip a key took away: it stays away until its element has none to show.
    hushed: Option<ElementId>,
    menu: Option<MenuState>,
    menu_seq: usize,
    /// The menu button the window's last press landed on (`menu::menu_anchor`), the edge its
    /// menu lines up with, and where the press was. It counts for that press only: the menu it
    /// opens uses it up (`anchor_at`), and any other press forgets it (`pressed`).
    anchor: Option<(Bounds<Pixels>, Align, Point<Pixels>)>,
    /// The button the open menu hangs off (`open_dropdown`), if it does.
    menu_button: Option<Bounds<Pixels>>,
    /// A left press on the button whose menu was open, and where (#714): the menu it asks for
    /// opens not, so a second click closes the menu. That press's alone, as `anchor` is.
    shut: Option<Point<Pixels>>,
    /// How tall the window's own title bar is (`set_title_bar`), 0 without one.
    title_bar: f32,
    /// Open dialogs, oldest first; the last one is on top and has the keys.
    /// Each with its id, so closing one never reads a dialog that is busy closing itself.
    dialogs: Vec<(u64, Entity<DialogView>)>,
    dialog_seq: u64,
    /// Where the focus goes when a dialog closes and its opener is gone.
    root_focus: Option<FocusHandle>,
    /// The text that was drawn last with the keys, and the row its caret stands in.
    caret: RefCell<Option<(FocusHandle, Bounds<Pixels>)>>,
    /// Where the pointer rested as something under it went ([`rest_pointer`]), and since when.
    rests: Option<(Point<Pixels>, Instant)>,
    /// Counts the frames this layer was drawn in.
    frame: u64,
    _subscriptions: Vec<Subscription>,
}

/// When the user last typed in any window of the app.
struct LastTyped(Instant);

impl Global for LastTyped {}

/// The key context of a terminal of the app.
pub const TERMINAL_CONTEXT: &str = "Terminal";

/// The key pressed last in any window of the app: the one place that says whether it is held.
#[derive(Default)]
struct Held {
    keys: HeldKeys,
    now: bool,
    /// What had the keyboard as it was pressed.
    began: Option<WeakFocusHandle>,
}

impl Global for Held {}

/// Whether the key being acted on is held down and only repeats itself.
pub fn key_held(cx: &App) -> bool {
    cx.try_global::<Held>().is_some_and(|held| held.now)
}

/// What comes next is no repeat of the key pressed last. `keys` stays: on X11 it alone tells whether
/// the next press is one.
fn let_go(cx: &mut App) {
    cx.default_global::<Held>().now = false;
}

/// The keys as the app knows them, for what gets them now and hears a held one only as pressed anew.
pub fn known_keys(cx: &App) -> HeldKeys {
    cx.try_global::<Held>().map(|held| held.keys.clone()).unwrap_or_default()
}

/// The keys go elsewhere, or came from there: the next one pressed is not held.
pub fn forget_keys(cx: &mut App) {
    cx.set_global(Held::default());
}

/// Notes the key pressed. Whether it goes on: an Enter or a Space held down does only in the text or
/// the terminal it began in, and never in a `menu`.
fn note_key(e: &KeystrokeEvent, menu: bool, window: &Window, cx: &mut App) -> bool {
    // X11 alone does not say whether it is held.
    let told = (e.is_held || cx.compositor_name() != "X11").then_some(e.is_held);
    let focus = window.focused(cx).map(|focus| focus.downgrade());
    let key = e.keystroke.key.as_str();
    let held = cx.default_global::<Held>();
    held.now = held.keys.press(key, told, mono_ms());
    if !held.now {
        held.began = focus;
        return true;
    }
    let types = |context: &KeyContext| {
        context.contains(text_input::CONTEXT) || context.contains(TERMINAL_CONTEXT)
    };
    let here = || held.began == focus && window.context_stack().last().is_some_and(types);
    !matches!(key, "enter" | "space") || (!menu && here())
}

/// How long after a key a question that comes unbidden leaves the keyboard alone.
pub const QUIET: Duration = Duration::from_secs(1);

/// The user types where no key comes by here (an IME's text, a web page).
pub fn typed_now(cx: &mut App) {
    let now = cx.background_executor().now();
    cx.set_global(LastTyped(now));
}

/// How much of [`QUIET`] is left, while the user types.
pub(crate) fn types_for(cx: &App) -> Option<Duration> {
    let since = cx.background_executor().now().duration_since(cx.try_global::<LastTyped>()?.0);
    QUIET.checked_sub(since).filter(|left| !left.is_zero())
}

/// What was under the pointer is gone (a pane closed by its ×, a message by its button), and what
/// moved there is not what the user pointed at: until the pointer moves no tooltip shows, and such a
/// button asks [`press_rests`] or [`pointer_rests`] before it does anything.
pub fn rest_pointer(window: &Window, cx: &mut App) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        let now = cx.background_executor().now();
        host.update(cx, |h, cx| {
            h.rests = Some((window.mouse_position(), now));
            h.tip = None;
            cx.notify();
        });
    }
}

/// Whether the pointer has not moved since [`rest_pointer`].
pub fn pointer_rests(window: &Window, cx: &App) -> bool {
    rests_since(window, cx).is_some()
}

/// How long after a press the next one at the same place may still be its second click.
pub const PRESS_REST: Duration = Duration::from_secs(1);

/// Whether a press now may be meant for what was here before: the pointer has not moved since
/// [`rest_pointer`], and that was just now.
pub fn press_rests(window: &Window, cx: &App) -> bool {
    let now = cx.background_executor().now();
    rests_since(window, cx).is_some_and(|since| now.duration_since(since) < PRESS_REST)
}

fn rests_since(window: &Window, cx: &App) -> Option<Instant> {
    let (at, since) = OverlayHost::for_window(window, cx)?.read(cx).rests?;
    (!moved(at, window.mouse_position())).then_some(since)
}

/// Whether the pointer went from `a` to `b`, by more than a hand's tremble.
fn moved(a: Point<Pixels>, b: Point<Pixels>) -> bool {
    (a - b).magnitude() > 3.0
}

impl OverlayHost {
    /// The row somebody types in, while a text field or an open text has the keys.
    pub fn caret_row(&self, window: &Window) -> Option<Bounds<Pixels>> {
        let caret = self.caret.borrow();
        caret.as_ref().filter(|(focus, _)| focus.is_focused(window)).map(|(_, row)| *row)
    }

    pub(crate) fn caret_drawn(&self, focus: &FocusHandle, row: Bounds<Pixels>) {
        self.caret.replace(Some((focus.clone(), row)));
    }

    /// Creates the window's layer. Call once from the root view's constructor and render the
    /// returned entity as the root's last child.
    pub fn install(window: &mut Window, cx: &mut App) -> Entity<OverlayHost> {
        let host = cx.new(|cx| {
            // A menu closes when the window loses the focus or changes size.
            let subscriptions = vec![
                cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                    if !window.is_window_active() {
                        this.close_menu(cx);
                        forget_keys(cx);
                    }
                }),
                cx.observe_window_bounds(window, |this: &mut Self, _, cx| this.close_menu(cx)),
            ];
            OverlayHost { _subscriptions: subscriptions, ..OverlayHost::default() }
        });
        let id = window.window_handle().window_id();
        let hosts = &mut cx.default_global::<Hosts>().0;
        // A closed window's layer is gone: its entry goes with the next window.
        hosts.retain(|_, h| h.upgrade().is_some());
        hosts.insert(id, host.downgrade());
        host
    }

    pub fn for_window(window: &Window, cx: &App) -> Option<Entity<OverlayHost>> {
        let id = window.window_handle().window_id();
        cx.try_global::<Hosts>()?.0.get(&id)?.upgrade()
    }

    /// The window draws its own title bar, `height` px high: a menu button in it hangs its menu
    /// below the bar, not over its lower edge (#674, #675).
    pub fn set_title_bar(&mut self, height: f32) {
        self.title_bar = height;
    }

    /// A left press at `at` landed on this menu button.
    pub(crate) fn press_anchor(&mut self, button: Bounds<Pixels>, align: Align, at: Point<Pixels>) {
        let button = self.hung_from(button);
        self.anchor = Some((button, align, at));
        // Before the press closes the menu: a press's capture listeners run back to front, and
        // the menu lies over the button.
        let open = self.menu.is_some() && self.menu_button.is_some_and(|b| b.contains(&at));
        self.shut = open.then_some(at);
    }

    /// What a menu off `button` hangs below: the button, in the title bar the bar.
    pub(crate) fn hung_from(&self, button: Bounds<Pixels>) -> Bounds<Pixels> {
        let bar = px(self.title_bar);
        if button.bottom() <= bar {
            Bounds::new(gpui::point(button.left(), px(0.0)), gpui::size(button.size.width, bar))
        } else {
            button
        }
    }

    /// Enter or Space pressed `button`.
    pub(crate) fn pressed_by_key(&mut self, button: Bounds<Pixels>) {
        self.key_press = Some(self.hung_from(button));
    }

    /// A press in the window: a noted button is forgotten, unless this is the press that noted
    /// it (a left one at the same point; the button's own listener may run before this one or
    /// after it). So a right-click on a button whose menu was open before, or a list asked for
    /// by a key later, finds none.
    fn pressed(&mut self, e: &MouseDownEvent) {
        self.last_press = Some(e.position);
        self.key_press = None;
        let noted_here = self.anchor.is_some_and(|(.., at)| at == e.position);
        if e.button != MouseButton::Left || !noted_here {
            self.anchor = None;
        }
        if e.button != MouseButton::Left || self.shut != Some(e.position) {
            self.shut = None;
        }
    }

    /// What a flash after a key hangs under while no dialog is open: the app's active pane's
    /// header. Without one it hangs under the window's title bar.
    pub fn set_home(&mut self, home: impl Fn() -> Option<Bounds<Pixels>> + 'static) {
        self.home = Some(Rc::new(home));
    }

    /// The card of dialog `id` was drawn there.
    pub(crate) fn dialog_drawn(&mut self, id: u64, card: Bounds<Pixels>) {
        if self.is_top_dialog(id) {
            self.card = Some((id, card));
        }
    }

    fn is_top_dialog(&self, id: u64) -> bool {
        self.dialogs.last().is_some_and(|(top, _)| *top == id)
    }

    /// The menu button just pressed, if `at` lies in it, as `anchor_at`, or the button a key just
    /// pressed, wherever the pointer is; `Err` when that press was on the button whose menu it
    /// closed (#714): then no menu opens.
    pub(crate) fn dropdown_at(
        &mut self,
        at: Point<Pixels>,
    ) -> Result<Option<(Bounds<Pixels>, Align)>, ()> {
        if let Some(button) = self.key_press.take() {
            return Ok(Some((button, Align::Left)));
        }
        let anchor = self.anchor_at(at);
        if anchor.is_some() && self.shut.take().is_some() { Err(()) } else { Ok(anchor) }
    }

    /// The open menu hangs off `button` (`open_dropdown`): a press on it closes the menu.
    pub(crate) fn hang_off(&mut self, button: Bounds<Pixels>) {
        if self.menu.is_some() {
            self.menu_button = Some(button);
        }
    }

    /// The menu button just pressed, if `at` lies in it: a menu opened at that point hangs off
    /// it. Used up by the asking: the same list asked for again opens where it is asked for.
    pub(crate) fn anchor_at(&mut self, at: Point<Pixels>) -> Option<(Bounds<Pixels>, Align)> {
        let (button, align, _) = self.anchor.take()?;
        button.contains(&at).then_some((button, align))
    }

    pub(crate) fn open_menu(
        &mut self,
        family: MenuFamily,
        place: Place,
        items: Vec<MenuItem>,
        cx: &mut Context<Self>,
    ) {
        self.menu_seq += 1;
        let mut menu = MenuState::new(family, place, items, self.menu_seq);
        // One a key asked for begins at its first row; the pointer finds its own.
        if self.last_press.is_none() {
            menu.mark_first();
        }
        self.menu = Some(menu);
        self.menu_button = None;
        cx.notify();
    }

    /// The pointer came over a row of the open menu, or of its submenu (`nested`), or left it (a
    /// picture of a row of them: `tile`): the mark goes with it. A row under a pointer that rests while keys are pressed is not left.
    pub(crate) fn menu_pointed(
        &mut self,
        row: usize,
        tile: usize,
        nested: bool,
        over: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &mut self.menu
            && (over || !window.last_input_was_keyboard())
            && menu.point(row, tile, nested, over)
        {
            cx.notify();
        }
    }

    /// The rows of the open menu's submenu came: the keys, waiting in it, begin at its first.
    pub(crate) fn submenu_ready(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu {
            menu.submenu_ready();
        }
        cx.notify();
    }

    /// The pointer is over `row` of the open menu: its submenu opens, or the open one follows
    /// after a pause (`trunkr_core::submenu`).
    pub(crate) fn menu_over_row(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &mut self.menu else { return };
        let opens = menu.items.get(row).is_some_and(MenuItem::opens_submenu);
        let before = (menu.hover.open(), menu.hover.due());
        menu.hover.over_row(row, opens, mono_ms());
        if menu.hover.due() != before.1 {
            menu.timer = menu.hover.due().map(|due| {
                let wait = Duration::from_millis(due.saturating_sub(mono_ms()));
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    this.update_in(cx, |h, window, cx| h.menu_tick(window, cx)).ok();
                })
            });
        }
        if menu.hover.open() != before.0 {
            self.submenu_opened(window, cx);
        }
    }

    /// The pointer reached the open submenu.
    pub(crate) fn menu_over_submenu(&mut self) {
        if let Some(menu) = &mut self.menu {
            menu.hover.over_submenu();
            menu.timer = None;
        }
    }

    /// Opens the submenu of `row` now (a click on the row; the gallery and tests too).
    pub fn open_submenu(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.menu else { return };
        if !menu.items.get(row).is_some_and(MenuItem::opens_submenu) {
            return;
        }
        menu.hover.click(row);
        menu.timer = None;
        self.submenu_opened(window, cx);
    }

    fn menu_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu
            && menu.hover.fire()
        {
            self.submenu_opened(window, cx);
        }
    }

    /// Draws the change, and runs a lazy submenu's loader the first time it opens. The loader
    /// runs after this update: it may answer at once, which updates this layer again.
    fn submenu_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.menu else { return };
        if let Some((load, handle)) = menu.hover.open().and_then(|row| menu.take_loader(row)) {
            cx.spawn_in(window, async move |_, cx| {
                cx.update(|window, cx| load(handle, window, cx)).ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// The root view's focus: where the focus falls back to when a dialog closes and the element
    /// that had the focus before it is gone.
    pub fn set_root_focus(&mut self, handle: FocusHandle) {
        self.root_focus = Some(handle);
    }

    pub fn root_focus(&self) -> Option<FocusHandle> {
        self.root_focus.clone()
    }

    /// A key or a menu entry that comes while what had the focus is gone and nothing has it yet
    /// goes to the window's root, not nowhere. Under a dialog the root takes none, from the moment it
    /// opens: it has the focus then, and is drawn only in the next frame.
    fn catch_lost_keys(&self, window: &mut Window) {
        window.set_focus_fallback(self.root_focus.as_ref().filter(|_| self.dialogs.is_empty()));
    }

    /// Where the keys go once every open dialog is gone: something brought forward under them
    /// (a notification's pane) gets them then, not now. False with no dialog open.
    pub fn focus_after_dialogs(&mut self, handle: &FocusHandle, cx: &mut Context<Self>) -> bool {
        let Some((_, bottom)) = self.dialogs.first() else { return false };
        bottom.update(cx, |dialog, _| dialog.restore = Some(handle.downgrade()));
        true
    }

    pub(crate) fn next_dialog_id(&mut self) -> u64 {
        self.dialog_seq += 1;
        self.dialog_seq
    }

    pub(crate) fn push_dialog(
        &mut self,
        id: u64,
        dialog: Entity<DialogView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A new dialog closes an open menu, as it covers it.
        self.menu = None;
        self.dialogs.push((id, dialog));
        self.catch_lost_keys(window);
        cx.notify();
    }

    /// Whether it was the top one.
    pub(crate) fn remove_dialog(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let top = self.is_top_dialog(id);
        self.dialogs.retain(|(i, _)| *i != id);
        self.catch_lost_keys(window);
        cx.notify();
        top
    }

    pub fn dialog_count(&self) -> usize {
        self.dialogs.len()
    }

    /// Where the top dialog's card was drawn last.
    pub fn top_dialog_card(&self) -> Option<Bounds<Pixels>> {
        self.card.filter(|(id, _)| self.is_top_dialog(*id)).map(|(_, card)| card)
    }

    /// The top dialog's title: what a question asks, for a check of its words.
    pub fn top_dialog_title(&self, cx: &App) -> Option<SharedString> {
        self.dialogs.last().map(|(_, dialog)| dialog.read(cx).title.clone())
    }

    /// What the top dialog says went wrong at the last try ([`crate::open_work`]), for a check.
    pub fn top_dialog_problem<'a>(&self, cx: &'a App) -> Option<&'a str> {
        let dialog = self.dialogs.last()?.1.read(cx);
        let field = || dialog.field.as_ref()?.read(cx).refused();
        dialog.problem.text().or_else(field)
    }

    /// The top dialog's text under its title, for a check of its words.
    pub fn top_dialog_body(&self, cx: &App) -> Option<SharedString> {
        self.dialogs.last().and_then(|(_, dialog)| dialog.read(cx).body.clone())
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_button = None;
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// Which menu is open, if one is: each has a number of its own.
    pub fn open_menu_id(&self) -> Option<usize> {
        self.menu.as_ref().map(|_| self.menu_seq)
    }

    /// New rows for the menu that [`Self::open_menu_id`] called `id`, if that is still open.
    pub(crate) fn refill_menu(&mut self, id: usize, items: Vec<MenuItem>, cx: &mut Context<Self>) {
        if self.open_menu_id() == Some(id)
            && let Some(menu) = &mut self.menu
        {
            menu.refill(items);
            cx.notify();
        }
    }

    /// Whether a flash is up.
    pub fn flash_showing(&self) -> bool {
        self.flash.as_ref().is_some_and(Flash::showing)
    }

    /// What the last flash said, up or gone.
    pub fn last_flash(&self) -> Option<SharedString> {
        self.flash.as_ref().map(|f| f.text.clone())
    }

    /// Whose tooltip shows, if one does.
    pub fn tip_owner(&self) -> Option<&ElementId> {
        self.tip.as_ref().map(|t| &t.owner)
    }

    /// What the shown tooltip says, if one shows.
    pub fn tip_text(&self) -> Option<&SharedString> {
        self.tip.as_ref().map(|t| &t.says.text)
    }

    /// The chrome the shown tooltip draws in, when its element gave one (#815).
    pub fn tip_chrome(&self) -> Option<ChromeTheme> {
        self.tip.as_ref().and_then(|t| t.chrome)
    }

    /// The chrome the top dialog draws in, when its options gave one (#815).
    pub fn dialog_chrome(&self, cx: &App) -> Option<ChromeTheme> {
        self.dialogs.last().and_then(|(_, d)| d.read(cx).chrome)
    }

    /// Before any key binding or listener sees a key. An open menu has the keyboard (#1177): every
    /// key is its own, and what lies behind it, a terminal or a view with an Esc of its own, gets
    /// none. An Enter or a Space held down goes on only in the text or the terminal it began in: what
    /// it opened, a menu, a file, a question, gets none of its repeats. It also notes that the
    /// window's last input is a key now, not a press: a bound key reaches no key listener. A modifier
    /// let go comes here too and is none (Ctrl held for a click).
    /// Once for the app: its keys are bound again with every changed shortcut, and a second one here
    /// would take each arrow for two.
    pub(crate) fn intercept_keys(cx: &mut App) {
        if cx.has_global::<Intercepts>() {
            return;
        }
        cx.set_global(Intercepts);
        cx.intercept_keystrokes(|e, window, cx| {
            let modifier = ["shift", "control", "alt", "platform", "function"];
            if modifier.contains(&e.keystroke.key.as_str()) {
                return;
            }
            typed_now(cx);
            let host = OverlayHost::for_window(window, cx);
            let menu = host.as_ref().is_some_and(|host| host.read(cx).menu.is_some());
            if !note_key(e, menu, window, cx) {
                return cx.stop_propagation();
            }
            let Some(host) = host else { return };
            let chosen = host.update(cx, |h, cx| {
                (h.last_press, h.key_press) = (None, None);
                if let Some(tip) = h.tip.take() {
                    h.hushed = Some(tip.owner);
                    cx.notify();
                }
                menu.then(|| h.menu_key(&e.keystroke, window, cx))
            });
            if let Some(chosen) = chosen {
                if let Some(run) = chosen {
                    run(window, cx);
                }
                cx.stop_propagation();
            }
        })
        .detach();
    }

    /// A key while a menu is open: what it chose, to run once the menu is closed.
    fn menu_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<OnSelect> {
        let did = self.menu.as_mut()?.key(k, mono_ms());
        cx.notify();
        match did {
            MenuKey::Done => None,
            MenuKey::Close => {
                self.close_menu(cx);
                None
            }
            MenuKey::Open(row) => {
                self.open_submenu(row, window, cx);
                if let Some(menu) = &mut self.menu {
                    menu.enter_submenu();
                }
                None
            }
            MenuKey::Choose(run) => {
                self.close_menu(cx);
                Some(run)
            }
        }
    }

    pub(crate) fn show_flash(
        &mut self,
        text: SharedString,
        refused: bool,
        by: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = self.flash_anchor(by, window);
        self.show_flash_at(text, refused, anchor, cx);
    }

    pub(crate) fn show_flash_at(
        &mut self,
        text: SharedString,
        refused: bool,
        anchor: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let seq = self.flash.as_ref().map_or(0, |f| f.seq + 1);
        let mut clock = HoldClock::default();
        clock.show(mono_ms(), &text);
        self.repaint_after(HoldClock::reading_ms(&text), cx);
        self.flash = Some(Flash { text, refused, anchor, clock, seq });
        cx.notify();
    }

    /// The last press; after a key the top dialog's card, else `by`, else the window's home, else
    /// the middle of its title bar.
    fn flash_anchor(&self, by: Option<Bounds<Pixels>>, window: &Window) -> Bounds<Pixels> {
        if let Some(at) = self.last_press {
            return Bounds::new(at, gpui::size(px(0.0), px(POINTER)));
        }
        let card = self.top_dialog_card();
        card.or(by).or_else(|| self.home.as_ref()?()).unwrap_or_else(|| {
            let bar = gpui::size(px(0.0), px(self.title_bar));
            Bounds::new(gpui::point(window.viewport_size().width / 2.0, px(0.0)), bar)
        })
    }

    /// Draw again once `ms` are over.
    fn repaint_after(&self, ms: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(ms + 10)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// How long the pointer rests on something before the look inside it shows.
    pub(crate) fn look_delay(&self, now: u64) -> u64 {
        let up = self.tip.as_ref().is_some_and(|tip| tip.says.look.is_some());
        if up { 0 } else { self.looks.delay(now) }
    }

    /// An element with a tooltip reports each frame what its tooltip shows, and how wide that may
    /// get; `None`: it does not show. Returns whether that changed what the layer shows; the
    /// caller, still drawing, then asks for a new frame.
    pub(crate) fn report_tip(
        &mut self,
        owner: &ElementId,
        says: Option<TipText>,
        anchor: Bounds<Pixels>,
        view: EntityId,
        chrome: Option<ChromeTheme>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.hushed.as_ref() == Some(owner) {
            self.hushed = self.hushed.take().filter(|_| says.is_some());
            return false;
        }
        let mine = self.tip.as_ref().is_some_and(|t| &t.owner == owner);
        // Of tips inside each other the innermost wins: it reports first in a frame (a name cut
        // with "…" inside a card with a tooltip of its own).
        let taken = self.tip.as_ref().is_some_and(|t| t.frame == self.frame && !mine);
        if says.is_some() && taken {
            return false;
        }
        let changed = if let Some(says) = says {
            let same = |t: &TipShown| t.anchor == anchor && t.says == says;
            let changed = !mine || !self.tip.as_ref().is_some_and(same);
            let frame = self.frame;
            let owner = owner.clone();
            self.tip = Some(TipShown { owner, says, anchor, frame, view, chrome });
            changed
        } else if mine {
            if self.tip.take().is_some_and(|tip| tip.says.look.is_some()) {
                self.looks.up(mono_ms());
            }
            true
        } else {
            false
        };
        if changed {
            cx.notify();
        }
        changed
    }

    /// The tooltip, unless a flash is up: the two would lie over each other at the pointer.
    fn render_tip(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let tip = self.tip.as_ref().filter(|_| !self.flash_showing())?;
        let t = tip.chrome.unwrap_or(*chrome(cx));
        let id = SharedString::from(format!("tip-{:?}", tip.owner));
        // Painted after every element that can own a tooltip, so this frame's report is in.
        let frame = self.frame;
        let owner = tip.owner.clone();
        let fade = motion::animation(cx, tokens::FADE_MS, Curve::EASE_OUT);
        let host = cx.weak_entity();
        let reported = move |window: &mut Window, cx: &mut App| {
            host.update(cx, |h, cx| {
                let Some((last, view, mine)) =
                    h.tip.as_ref().map(|t| (t.frame, t.view, t.owner == owner))
                else {
                    return false;
                };
                if last + 1 < frame {
                    h.tip = None;
                    return false;
                }
                // No report this frame: its element is gone, or its view is cached and reused its
                // drawing without running it (#416). Shown once more while that view draws again.
                if last < frame {
                    let host = cx.entity_id();
                    window.on_next_frame(move |_, cx| {
                        cx.notify(host);
                        cx.notify(view);
                    });
                }
                // Another element's report this frame is its own tooltip, drawn next frame.
                mine
            })
            .unwrap_or(false)
        };
        const PAD: f32 = 6.0;
        const GAP: f32 = 6.0;
        /// Less room than this beside a column is none.
        const TIP_LEAST: f32 = 160.0;
        let place = match tip.says.column {
            // The hairline round it, its padding and half a line of its text.
            Some(column) => {
                let line = match tip.says.look {
                    Some(_) => 1.0 + LOOK_HEAD / 2.0,
                    None => 1.0 + PAD + tokens::UI_FONT_XS * tokens::LINE_HEIGHT / 2.0,
                };
                Place::Column { of: tip.anchor, column, gap: GAP, line }
            }
            None if tip.says.above => {
                Place::Above(tip.anchor.origin - gpui::point(px(0.0), px(GAP)))
            }
            None => Place::Beside(tip.anchor, GAP),
        };
        if let Some(look) = &tip.says.look {
            let look = div()
                .debug_selector(|| "look".into())
                .child(look.clone())
                // One name for all of them: from one to the next nothing fades.
                .with_animation("look", fade, |el, delta| el.opacity(delta));
            return Some(Popup::new(place).paint_if(reported).child(look));
        }
        // Beside a column it breaks its lines rather than cover the column for want of room.
        let room = tip.says.column.map(|column| {
            let right = window.viewport_size().width - column.right();
            right.max(column.left()) - px(GAP + tokens::MENU_EDGE)
        });
        let widest = px(tip.says.width);
        let widest = room.filter(|&room| room >= px(TIP_LEAST)).map_or(widest, |r| widest.min(r));
        Some(
            Popup::new(place).paint_if(reported).child(
                div()
                    .debug_selector(|| "tooltip".into())
                    .max_w(widest)
                    .px(px(10.0))
                    .py(px(PAD))
                    .bg(hsla(t.bg_elev))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(crate::rpx(6.0))
                    .shadow(vec![shadow(tokens::SHADOW_TIP)])
                    .font_family(ui_font())
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(gpui::relative(tokens::LINE_HEIGHT))
                    .text_color(hsla(t.text))
                    .child(tip.says.text.clone())
                    .with_animation(id, fade, |el, delta| el.opacity(delta)),
            ),
        )
    }
}

impl Render for OverlayHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frame += 1;
        self.catch_lost_keys(window);
        let menu = self.menu.as_ref().map(|m| menu::render(m, window, cx));
        // Every press in the window, whatever it lands on: it ends the last one's menu button.
        let presses = canvas(
            |_, _, _| (),
            |_, _, window, _| {
                window.on_mouse_event(|e: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    // A key let go in a web page is not heard of here.
                    let_go(cx);
                    if let Some(host) = OverlayHost::for_window(window, cx) {
                        host.update(cx, |h, _| h.pressed(e));
                    }
                });
                window.on_mouse_event(|e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && let Some(host) = OverlayHost::for_window(window, cx)
                        && host.read(cx).rests.is_some_and(|(at, _)| moved(at, e.position))
                    {
                        host.update(cx, |h, _| h.rests = None);
                        window.refresh();
                    }
                });
            },
        );
        // Over everything else in the window; elements without listeners take no clicks.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(presses)
            .children(self.dialogs.iter().enumerate().map(|(i, (_, d))| {
                // A question's dialog keeps the default font, whatever the theme sets (#997).
                let dialog = d.clone().into_any_element();
                let shown = if d.read(cx).asks() {
                    crate::plain_font(dialog).into_any_element()
                } else {
                    dialog
                };
                deferred(shown).with_priority(DIALOGS + i)
            }))
            .children(menu.map(|m| deferred(m).with_priority(ABOVE_DIALOGS)))
            .children(
                self.render_tip(window, cx).map(|t| deferred(t).with_priority(ABOVE_DIALOGS + 1)),
            )
            .children(
                (self.flash.as_ref().filter(|f| f.showing()))
                    .map(|f| deferred(f.render(cx)).with_priority(ABOVE_DIALOGS + 1)),
            )
    }
}
