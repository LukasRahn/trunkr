//! Dialogs: a dimmed backdrop, a card with title, text, optional content and buttons on the right.
//! Esc, a click on the backdrop and the ✕ dismiss, but no click beside a form: what was typed in it
//! would be gone. Enter takes the focused button or the default one: in a question the user opened the
//! coloured one, where it destroys something or comes unbidden the way out, which then wears its
//! focus ring from the start. Tab stays inside; only the top dialog acts; the focus goes back where it was. The safety rule (no destructive dismissal or
//! default) is `trunkr_core::dialog::check_safe_defaults`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyView, App, Bounds, Context, Entity, FocusHandle, Focusable, KeyBinding,
    KeyDownEvent, MouseButton, Pixels, ScrollHandle, SharedString, Task, WeakEntity,
    WeakFocusHandle, Window, actions, canvas, div, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::dialog::{ChoiceKind, ChoiceSpec, check_safe_defaults, enter_target};

use crate::motion::{self, Curve, Side};
use crate::overlay::{OverlayHost, key_held, types_for};
use crate::{
    Button, ButtonVariant, ForcedState, IconButton, IconKind, Problem, RowKey, ScrollArea, Size,
    TextField, TextFieldOptions, chrome, hsla, read_on, shadow, ui_font,
};

actions!(dialog, [Dismiss, Confirm, Submit, Save, NextStop, PrevStop]);

/// The key context of a dialog's card.
pub const CONTEXT: &str = "UiDialog";

pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("escape", Dismiss, c),
        KeyBinding::new("enter", Confirm, c),
        KeyBinding::new("secondary-s", Save, c),
        KeyBinding::new("secondary-enter", Submit, c),
        KeyBinding::new("tab", NextStop, c),
        KeyBinding::new("shift-tab", PrevStop, c),
    ]
}

/// A check run before a choice closes the dialog; `false` keeps it open.
pub type Validate = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

pub struct Choice<T> {
    pub label: SharedString,
    pub kind: ChoiceKind,
    pub value: T,
    pub validate: Option<Validate>,
}

impl<T> Choice<T> {
    pub fn new(label: impl Into<SharedString>, kind: ChoiceKind, value: T) -> Self {
        Choice { label: label.into(), kind, value, validate: None }
    }
}

pub struct DialogOptions<T> {
    pub title: SharedString,
    pub body: Option<SharedString>,
    pub content: Option<AnyView>,
    /// Under the content and outside its scroll, so it stays in view (a form's error line).
    pub footer: Option<AnyView>,
    pub choices: Vec<Choice<T>>,
    /// What Esc, the backdrop and the ✕ choose.
    pub dismiss: usize,
    /// What Enter chooses, and the button focused on opening unless `focus_view` is set: the main
    /// button where there is one, else the first. A guarded dialog without a field takes `dismiss`
    /// over its main button.
    pub focus: usize,
    /// What Ctrl+S chooses, in a question whose answer is to save.
    pub save: Option<usize>,
    /// What gets the focus on opening instead of a button: a form's first field, so a press beside
    /// the dialog does not close it.
    pub focus_view: Option<FocusHandle>,
    /// The one field a form of [`open_work`] asks for: it has the focus on opening, and what a try
    /// failed for is said under it.
    pub field: Option<Entity<TextField>>,
    pub close_button: bool,
    /// The card's whole width: 440 for a question, up to 560 for a form.
    pub width: f32,
    /// Its colours instead of the window's: a question that asks for a yes keeps the base theme's
    /// under a theme file (#815).
    pub chrome: Option<ChromeTheme>,
    /// A question that comes unbidden (ssh's yes/no, an agent's, #926): no choice counts while
    /// the window is not in front, nor within [`GUARD`] of the dialog or the window coming up,
    /// as the click that brings the window forward reaches the button under it; nor does a click
    /// on the backdrop then. Esc and the ✕ still close it. While the user types, what they type is
    /// meant for something else: it gets the keyboard once they paused ([`crate::QUIET`]), or by a
    /// click into it.
    pub guarded: bool,
    /// A question about one part of the window stands in that part, and only that is dimmed.
    pub within: Option<Within>,
}

/// The part of the window a question is about ([`DialogOptions::within`]).
#[derive(Clone)]
pub struct Within {
    /// Where it is now.
    pub bounds: Rc<dyn Fn() -> Bounds<Pixels>>,
    /// Its corners.
    pub radius: f32,
}

impl Within {
    /// The least a part must measure for a question to stand in it.
    pub const LEAST: (f32, f32) = (260.0, 230.0);
    /// Between the card and the edge of its part.
    const MARGIN: f32 = 12.0;

    /// Whether a question has room at `bounds`.
    pub fn fits(bounds: Bounds<Pixels>) -> bool {
        bounds.size.width >= px(Self::LEAST.0) && bounds.size.height >= px(Self::LEAST.1)
    }

    /// Where it is, while there is room for the question.
    fn room(&self) -> Option<Bounds<Pixels>> {
        Some((self.bounds)()).filter(|b| Self::fits(*b))
    }
}

/// How wide a question is.
pub const WIDTH: f32 = 440.0;

/// How long a guarded dialog takes no choice after it, or its window, came up.
pub const GUARD: Duration = Duration::from_millis(500);

/// How long work runs before the button that started it says so ([`CardHandle::working`]).
const WORK_SAID_AFTER: Duration = Duration::from_secs(1);

impl<T> DialogOptions<T> {
    pub fn new(title: impl Into<SharedString>, choices: Vec<Choice<T>>) -> Self {
        let main = choices.iter().position(|c| c.kind == ChoiceKind::Primary);
        DialogOptions {
            title: title.into(),
            body: None,
            content: None,
            footer: None,
            choices,
            dismiss: 0,
            focus: main.unwrap_or(0),
            save: None,
            focus_view: None,
            field: None,
            close_button: false,
            width: WIDTH,
            chrome: None,
            guarded: false,
            within: None,
        }
    }
}

impl DialogOptions<bool> {
    /// `[no][yes]`. A `Danger` yes destroys something, and Enter is the no then, as in [`confirm`];
    /// Enter is a `Primary` one, as in [`agree`].
    pub fn yes_no(
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        (yes, kind): (impl Into<SharedString>, ChoiceKind),
        no: impl Into<SharedString>,
    ) -> Self {
        let choices =
            vec![Choice::new(no, ChoiceKind::Normal, false), Choice::new(yes, kind, true)];
        let mut opts = DialogOptions::new(title, choices);
        opts.body = Some(body.into());
        opts
    }
}

type OnClose = Box<dyn FnOnce(usize, &mut Window, &mut App)>;
/// What a choice other than the dismissal starts while the dialog stays open ([`open_work`]).
type Work = Rc<dyn Fn(usize, CardHandle, &mut Window, &mut App)>;
/// Asked before Esc, the backdrop or the ✕ close a card; `false` keeps it open.
pub type CanDismiss = Rc<dyn Fn(&App) -> bool>;

struct ChoiceView {
    label: SharedString,
    kind: ChoiceKind,
    validate: Option<Validate>,
    focus: FocusHandle,
}

/// Work a dialog waits for.
struct Working {
    /// What the pressed button reads once it takes longer.
    label: SharedString,
    said: bool,
    _timer: Task<()>,
}

/// One open dialog, drawn by the window's overlay layer.
pub struct DialogView {
    pub(crate) id: u64,
    pub(crate) title: SharedString,
    pub(crate) body: Option<SharedString>,
    content: Option<AnyView>,
    footer: Option<AnyView>,
    choices: Vec<ChoiceView>,
    dismiss: usize,
    focus: usize,
    save: Option<usize>,
    /// The card itself: not a stop, but what tells whether the focus is inside.
    card_focus: FocusHandle,
    /// The content's scroll, once the card reaches its maximum height.
    scroll: ScrollHandle,
    close: Option<FocusHandle>,
    /// It has fields: a press beside it closes nothing.
    form: bool,
    /// The content is all of the card, up to its edges ([`open_bare_card`]).
    bare: bool,
    width: f32,
    pub(crate) chrome: Option<ChromeTheme>,
    on_close: Option<OnClose>,
    can_dismiss: Option<CanDismiss>,
    work: Option<Work>,
    /// The choice pressed last, the work it started while that runs, and what came of the last try.
    pressed: usize,
    working: Option<Working>,
    pub(crate) problem: Problem,
    /// What had the focus on opening: where the next try begins.
    first: FocusHandle,
    /// The field a failed try is said under ([`DialogOptions::field`]).
    pub(crate) field: Option<Entity<TextField>>,
    /// Where the focus was before the dialog opened.
    pub(crate) restore: Option<WeakFocusHandle>,
    /// A guarded dialog's ([`DialogOptions::guarded`]): when it or its window last came up.
    guard: Option<Instant>,
    /// It came up while the user typed, and they did not pause since.
    typing: bool,
    within: Option<Within>,
}

impl DialogView {
    /// A question: a dialog with its own chrome (ssh's yes/no) or a guarded one. It keeps the
    /// default font, whatever the theme sets (#997).
    pub(crate) fn asks(&self) -> bool {
        self.chrome.is_some() || self.guard.is_some()
    }
}

impl DialogView {
    /// Tab walks every control in the card in its order (the content's, the buttons left to right,
    /// the ✕) and comes round from the last to the first; it never reaches the window behind.
    fn move_focus(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.waits(window) {
            return;
        }
        crate::keys::walk(&self.card_focus, backwards, window, cx);
    }

    /// Closes with choice `index`. A dismissal skips validation (there must be a way out).
    fn choose(
        &mut self,
        index: usize,
        dismissing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A card's own controls do its work: Enter on it chooses nothing.
        if !dismissing && self.choices.is_empty() {
            return;
        }
        // One that opened the dialog answers nothing in it.
        let repeats = key_held(cx) && window.last_input_was_keyboard();
        if !dismissing && (repeats || self.held(window)) {
            return;
        }
        // Its work cannot be taken back: the dialog waits for what comes of it.
        if self.working.is_some() {
            return;
        }
        if dismissing && self.can_dismiss.as_ref().is_some_and(|can| !can(cx)) {
            return;
        }
        if !dismissing
            && let Some(validate) = self.choices.get(index).and_then(|c| c.validate.clone())
            && !validate(window, cx)
        {
            return;
        }
        if let Some(work) = self.work.clone().filter(|_| !dismissing && index != self.dismiss) {
            self.pressed = index;
            self.problem.clear();
            if let Some(field) = &self.field {
                field.update(cx, |field, cx| field.accept(cx));
            }
            cx.notify();
            let handle = CardHandle(cx.weak_entity());
            return window.defer(cx, move |window, cx| work(index, handle, window, cx));
        }
        let Some(on_close) = self.on_close.take() else { return };
        self.take_down(window, cx);
        on_close(index, window, cx);
    }

    /// A guarded dialog's press that is too soon, the click that brings the window forward,
    /// which reaches what lies under it (#926), or one while the look before a change of theme
    /// still lies over it.
    fn held(&self, window: &Window) -> bool {
        self.guard.is_some_and(|since| {
            !window.is_window_active() || since.elapsed() < GUARD || !window.is_as_drawn_for(GUARD)
        })
    }

    /// Whether what is typed is still meant for something else: the card has the keyboard, and does
    /// nothing with it.
    fn waits(&self, window: &Window) -> bool {
        self.typing && self.card_focus.is_focused(window)
    }

    /// Gives the keyboard to what gets it on opening, once the user paused.
    fn wait_for_pause(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.typing = true;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(Some(left)) = cx.update(|_, cx| types_for(cx)) {
                cx.background_executor().timer(left).await;
            }
            let _ = cx.update(|window, cx| {
                this.update(cx, |d, cx| {
                    if d.waits(window) {
                        window.focus(&d.first, cx);
                    }
                    d.typing = false;
                })
            });
        })
        .detach();
    }

    /// Removes the dialog and gives the focus back.
    fn take_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id;
        let mut top = true;
        if let Some(host) = OverlayHost::for_window(window, cx) {
            top = host.update(cx, |h, cx| h.remove_dialog(id, window, cx));
        }
        // Closed under another dialog (a card its work closed): that one keeps the focus.
        if !top && !self.card_focus.contains_focused(window, cx) {
            return;
        }
        // Back to where the focus was, or to the window's root if that element is gone.
        match self.restore.as_ref().and_then(|w| w.upgrade()) {
            Some(handle) => window.focus(&handle, cx),
            None => {
                if let Some(root) =
                    OverlayHost::for_window(window, cx).and_then(|h| h.read(cx).root_focus())
                {
                    window.focus(&root, cx);
                }
            }
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(self.dismiss, true, window, cx);
    }

    /// Enter where nothing focused takes it itself: a focused button (a choice, the ✕, one in
    /// the content) presses itself through its own binding and never gets here.
    fn on_confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.waits(window) {
            return;
        }
        let focused = self.choices.iter().position(|c| c.focus.is_focused(window));
        self.choose(enter_target(focused, self.focus), false, window, cx);
    }

    /// Ctrl+Enter: Enter for whoever writes in a field that takes that itself.
    fn on_submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.waits(window) {
            self.choose(self.focus, false, window, cx);
        }
    }

    /// Ctrl+S is the habit of whoever is asked whether to save.
    fn on_save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        match self.save {
            Some(index) if !self.waits(window) => self.choose(index, false, window, cx),
            _ => cx.propagate(),
        }
    }

    /// A single-line field passes its Enter on (when it is not composing): the default button.
    fn on_field_enter(
        &mut self,
        _: &crate::text_input::Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.choose(self.focus, false, window, cx);
    }

    fn on_next(&mut self, _: &NextStop, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(false, window, cx);
    }

    fn on_prev(&mut self, _: &PrevStop, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(true, window, cx);
    }
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let view = window.viewport_size();
        // The part of the window it is about, while there is room in it.
        let part = self.within.as_ref().and_then(|w| Some((w.room()?, w.radius)));
        // Never wider than the window less 40 px, nor taller than it less 2 × 40 px: the title, the
        // text and the buttons keep their height, and only the content scrolls.
        let (most_width, most_height) = match part {
            Some((at, _)) => {
                let margin = px(2.0 * Within::MARGIN);
                (at.size.width - margin, at.size.height - margin)
            }
            None => (view.width - px(40.0), view.height - px(80.0)),
        };
        let width = px(self.width).min(most_width);
        let max_height = most_height.max(px(0.0));
        // Enter does not press the coloured button here: that is seen before, not after.
        let safe = !self.form && self.choices.len() > 1 && self.focus == self.dismiss;
        let buttons = self.choices.iter().enumerate().map(|(i, c)| {
            let ringed = safe && i == self.focus && c.focus.is_focused(window);
            let variant = match c.kind {
                ChoiceKind::Normal => ButtonVariant::Standard,
                ChoiceKind::Primary => ButtonVariant::Primary,
                ChoiceKind::Danger => ButtonVariant::Danger,
            };
            let said = self.working.as_ref().filter(|w| w.said && i == self.pressed);
            let label = said.map_or(&c.label, |w| &w.label);
            Button::new(("dialog-choice", i), label.clone())
                .chrome(t)
                .variant(variant)
                .size(Size::Regular)
                .disabled(self.working.is_some())
                .focus_handle(&c.focus)
                .force(if ringed { ForcedState::Focus } else { ForcedState::None })
                .on_press(cx.listener(move |this, _, window, cx| this.choose(i, false, window, cx)))
        });
        let id = self.id;
        let card = div()
            .id(("dialog-card", id as usize))
            .key_context(CONTEXT)
            .track_focus(&self.card_focus)
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_field_enter))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_prev))
            // What a control in it has no use for reads on in the content.
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if RowKey::of(&e.keystroke).is_some_and(|key| read_on(&this.scroll, key)) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .w(width)
            .max_h(max_height)
            .when(!self.bare, |d| d.p(px(tokens::SPACE_XL)))
            .bg(hsla(t.bg_elev))
            .border(crate::line())
            .border_color(hsla(t.border))
            .rounded(crate::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_MODAL)])
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            // A click on the card is not a click on the backdrop.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children((!self.bare).then(|| {
                div()
                    .flex_none()
                    // Closer to its text than to a field's label.
                    .mb(px(if self.body.is_some() { tokens::SPACE_SM } else { tokens::SPACE_LG }))
                    .when(self.close.is_some(), |d| d.pr(px(tokens::SPACE_XL)))
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    // One line, cut with "…" and whole on hover (#1184): a long name in it.
                    .child(crate::cut_text("dialog-title", self.title.clone()))
            }))
            .children(self.body.clone().map(|body| {
                div()
                    .flex_none()
                    .mb(px(tokens::SPACE_LG))
                    .text_size(px(tokens::UI_FONT_MD))
                    .line_height(relative(1.5))
                    .text_color(hsla(t.text_dim))
                    .child(body)
            }))
            .children(self.content.clone().filter(|_| self.bare))
            .children(self.content.clone().filter(|_| !self.bare).map(|content| {
                // The scroll area cuts at its edge: room there for the ring of a focused control.
                let ring = px(1.0 + tokens::RING_GAP + tokens::RING_WIDTH);
                let area = ScrollArea::new(("dialog-content", self.id as usize), &self.scroll);
                let area = area.chrome(t).fit().child(div().p(ring).child(content));
                // Cut at its end it has no margin of its own there: a gap to the buttons.
                let cut = self.scroll.max_offset().y > px(0.5);
                let gap = if cut { px(tokens::SPACE_MD) } else { -ring };
                let part = div().debug_selector(|| "dialog-content".into());
                part.flex().flex_col().min_h(px(0.0)).m(-ring).mb(gap).child(area)
            }))
            .children(self.footer.clone().map(|footer| div().flex_none().child(footer)))
            // Without content nothing moves when the line comes: the buttons are the card's end.
            .children({
                let form = self.content.is_some() && self.field.is_none();
                (self.work.is_some() && (form || self.problem.is_set()))
                    .then(|| self.problem.line(&t).flex_none())
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(tokens::SPACE_SM))
                    .children(buttons),
            )
            // Where the card is, for a flash under it.
            .child(
                canvas(
                    move |bounds, window, cx| {
                        if let Some(host) = OverlayHost::for_window(window, cx) {
                            host.update(cx, |h, _| h.dialog_drawn(id, bounds));
                        }
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .inset_0(),
            )
            .children(self.close.clone().map(|handle| {
                // Level with the title, its glyph above the last button's edge.
                div().absolute().top(px(20.0)).right(px(tokens::SPACE_LG)).child(
                    IconButton::close("dialog-close", IconKind::Close)
                        .chrome(t)
                        .focus_handle(&handle)
                        .on_press(cx.listener(|this, _, window, cx| {
                            this.choose(this.dismiss, true, window, cx)
                        })),
                )
            }))
            // Fades in while it drops 8 px into place.
            .with_animation(
                ("dialog-in", self.id as usize),
                motion::animation(cx, tokens::DIALOG_IN_MS, Curve::EASE_OUT),
                |el, delta| el.opacity(delta).top(px(Side::Above.offset(8.0, delta))),
            );
        // Dimmed: the window, or the part the question is about.
        let ground = div()
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(crate::style::backdrop()));
        let ground = match part {
            Some((at, radius)) => ground
                .debug_selector(|| "dialog-within".into())
                .left(at.origin.x)
                .top(at.origin.y)
                .w(at.size.width)
                .h(at.size.height)
                .rounded(crate::rpx(radius)),
            None => ground.top_0().left_0().size_full(),
        };
        div()
            .id(("dialog-backdrop", self.id as usize))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Nothing under the backdrop gets the mouse: no click, right-click (the terminal
            // pastes on it), wheel or hover, and of stacked dialogs only the top one.
            .occlude()
            // Not the click that brings the window forward onto a guarded one: it would lose the
            // question unseen (Esc and the ✕ still close it). Nor the second half of a double click
            // on what asked.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if event.click_count < 2 && !this.form && !this.held(window) {
                        this.choose(this.dismiss, true, window, cx)
                    }
                }),
            )
            .child(ground.child(card))
            .with_animation(
                ("dialog-backdrop-in", self.id as usize),
                motion::animation(cx, tokens::FADE_MS, Curve::EASE_OUT),
                |el, delta| el.opacity(delta),
            )
    }
}

/// Opens a dialog; `on_close` gets the chosen value. A dialog whose dismissal or default is the
/// destructive choice is a bug: it panics in a debug build and does not open in a release one.
pub fn open_dialog<T: Clone + 'static>(
    window: &mut Window,
    cx: &mut App,
    opts: DialogOptions<T>,
    on_close: impl FnOnce(T, &mut Window, &mut App) + 'static,
) {
    open_dialog_handle(window, cx, opts, on_close);
}

/// [`open_dialog`], with a handle for its content to close it quietly by a button of its own (a
/// form's "Open in pane", #706); `None` where it did not open.
pub fn open_dialog_handle<T: Clone + 'static>(
    window: &mut Window,
    cx: &mut App,
    opts: DialogOptions<T>,
    on_close: impl FnOnce(T, &mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    open(window, cx, opts, None, on_close)
}

/// A dialog that stays open until what it asks for is done: any choice but the dismissal runs
/// `work`, which ends in [`CardHandle::close`] or, with the reason said, in [`CardHandle::fail`]. It
/// may run again after that. `on_dismiss`: the user gave up.
pub fn open_work<T: Clone + 'static>(
    window: &mut Window,
    cx: &mut App,
    opts: DialogOptions<T>,
    work: impl Fn(T, CardHandle, &mut Window, &mut App) + 'static,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    let values: Vec<T> = opts.choices.iter().map(|c| c.value.clone()).collect();
    let work: Work = Rc::new(move |i, handle, window, cx| {
        work(values[i].clone(), handle, window, cx);
    });
    open(window, cx, opts, Some(work), |_, window, cx| on_dismiss(window, cx))
}

fn open<T: Clone + 'static>(
    window: &mut Window,
    cx: &mut App,
    opts: DialogOptions<T>,
    work: Option<Work>,
    on_close: impl FnOnce(T, &mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    let mut opts = opts;
    let main = opts.choices.get(opts.focus).is_some_and(|c| c.kind == ChoiceKind::Primary);
    if opts.guarded && opts.focus_view.is_none() && main {
        opts.focus = opts.dismiss;
    }
    let specs: Vec<ChoiceSpec> = opts
        .choices
        .iter()
        .map(|c| ChoiceSpec { kind: c.kind, validates: c.validate.is_some() })
        .collect();
    if let Err(e) = check_safe_defaults(&specs, opts.dismiss, opts.focus) {
        if cfg!(debug_assertions) {
            panic!("dialog \"{}\": {e}", opts.title);
        }
        log::error!("dialog \"{}\" not opened: {e}", opts.title);
        return None;
    }
    let host = OverlayHost::for_window(window, cx)?;
    let values: Vec<T> = opts.choices.iter().map(|c| c.value.clone()).collect();
    let restore = window.focused(cx).map(|h| h.downgrade());
    let guarded = opts.guarded;
    let id = host.update(cx, |h, _| h.next_dialog_id());
    let choices: Vec<ChoiceView> = opts
        .choices
        .into_iter()
        .map(|c| ChoiceView {
            label: c.label,
            kind: c.kind,
            validate: c.validate,
            focus: cx.focus_handle().tab_stop(true),
        })
        .collect();
    let begins = opts.field.as_ref().map(|field| field.focus_handle(cx)).or(opts.focus_view);
    let form = begins.is_some();
    let first = begins.unwrap_or_else(|| choices[opts.focus].focus.clone());
    let view = cx.new(|cx| DialogView {
        id,
        title: opts.title,
        body: opts.body,
        content: opts.content,
        footer: opts.footer,
        choices,
        dismiss: opts.dismiss,
        focus: opts.focus,
        save: opts.save,
        card_focus: cx.focus_handle(),
        scroll: ScrollHandle::new(),
        close: opts.close_button.then(|| cx.focus_handle().tab_stop(true)),
        form,
        bare: false,
        width: opts.width,
        chrome: opts.chrome,
        on_close: Some(Box::new(move |i, window, cx| on_close(values[i].clone(), window, cx))),
        can_dismiss: None,
        work,
        pressed: opts.focus,
        working: None,
        problem: Problem::default(),
        first: first.clone(),
        field: opts.field,
        restore,
        guard: guarded.then(Instant::now),
        typing: false,
        within: opts.within,
    });
    let typing = guarded && types_for(cx).is_some();
    if typing {
        view.update(cx, |d, cx| d.wait_for_pause(window, cx));
    }
    let keys = if typing { view.read(cx).card_focus.clone() } else { first };
    if guarded {
        // The window came forward: the dialog waits as one that just came up.
        view.update(cx, |_, cx| {
            cx.observe_window_activation(window, |this, window, _| {
                if window.is_window_active() {
                    this.guard = Some(Instant::now());
                }
            })
            .detach();
        });
    }
    keep_keys(&view, window, cx);
    let handle = CardHandle(view.downgrade());
    host.update(cx, |h, cx| h.push_dialog(id, view, window, cx));
    window.focus(&keys, cx);
    Some(handle)
}

/// What had the keys can go with the press on it ("Change…" makes room for what it changes): they
/// stay in the card then, or Esc and Tab would reach nothing.
fn keep_keys(view: &Entity<DialogView>, window: &mut Window, cx: &mut App) {
    view.update(cx, |_, cx| {
        cx.on_focus_lost(window, |dialog, window, cx| {
            let near = window.focus_lost_restore_target(cx);
            if let Some(near) = near.filter(|near| dialog.card_focus.contains(near, window)) {
                window.focus(&near, cx);
            }
        })
        .detach();
    });
}

/// What a card shows: its content brings its own controls and keeps the card open across work
/// (a sign-in form whose button says "Signing in…").
pub struct CardOptions {
    pub title: SharedString,
    pub content: AnyView,
    /// What gets the focus on opening (the form's first field).
    pub focus: FocusHandle,
    /// The card's whole width, as [`DialogOptions::width`].
    pub width: f32,
    /// It has fields: a press beside the card does not close it.
    pub form: bool,
    pub can_dismiss: Option<CanDismiss>,
    /// The ✕; without it, and with `can_dismiss` saying no, only the content closes the card.
    pub close_button: bool,
}

/// An open card, for its content to close it when its work is done.
#[derive(Clone)]
pub struct CardHandle(WeakEntity<DialogView>);

impl CardHandle {
    /// Closes the card without telling `on_dismiss`.
    pub fn close(&self, window: &mut Window, cx: &mut App) {
        let Some(view) = self.0.upgrade() else { return };
        view.update(cx, |d, cx| {
            if d.on_close.take().is_some() {
                d.take_down(window, cx);
            }
        });
    }

    /// Buttons under the content and outside its scroll, so a low window has them in view too.
    pub fn footer(&self, footer: impl Into<AnyView>, cx: &mut App) {
        let footer = footer.into();
        let _ = self.0.update(cx, |d, cx| {
            d.footer = Some(footer);
            cx.notify();
        });
    }

    /// Its content became another question, called `title`.
    pub fn retitle(&self, title: impl Into<SharedString>, cx: &mut App) {
        let title = title.into();
        let _ = self.0.update(cx, |d, cx| {
            if d.title != title {
                d.title = title;
                cx.notify();
            }
        });
    }

    /// The field the next try begins in, once that is not the one the dialog began with.
    pub fn starts_in(&self, field: &Entity<TextField>, cx: &mut App) {
        let first = field.focus_handle(cx);
        let _ = self.0.update(cx, |d, _| {
            d.first = first;
            d.field = Some(field.clone());
        });
    }

    /// The work of [`open_work`] runs: nothing can be pressed, and after a second the button that
    /// started it reads `label` ("Checking…"). Until [`Self::fail`] or [`Self::close`].
    pub fn working(&self, label: impl Into<SharedString>, cx: &mut App) {
        let label = label.into();
        let _ = self.0.update(cx, |d, cx| {
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WORK_SAID_AFTER).await;
                let _ = this.update(cx, |d, cx| {
                    if let Some(working) = &mut d.working {
                        working.said = true;
                        cx.notify();
                    }
                });
            });
            d.working = Some(Working { label, said: false, _timer: timer });
            cx.notify();
        });
    }

    /// The work of [`open_work`] did not succeed: the focus goes back to where the next try begins,
    /// and `why` stands under the field that is, until its text changes; without one over the
    /// buttons, until the next try.
    pub fn fail(&self, why: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
        let why = why.into();
        let next = self.0.update(cx, |d, cx| {
            d.working = None;
            if d.field.is_none() {
                d.problem.set(why.clone());
            }
            cx.notify();
            (d.first.clone(), d.field.clone())
        });
        match next {
            Ok((_, Some(field))) => field.update(cx, |field, cx| field.refuse(why, window, cx)),
            Ok((first, None)) => window.focus(&first, cx),
            Err(_) => {}
        }
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.0.upgrade().is_some_and(|v| v.read(cx).on_close.is_some())
    }

    /// Choice `index` reads `label` from now on: what it does follows a pick in the content.
    pub fn relabel(&self, index: usize, label: impl Into<SharedString>, cx: &mut App) {
        let _ = self.0.update(cx, |d, cx| {
            if let Some(choice) = d.choices.get_mut(index) {
                choice.label = label.into();
                cx.notify();
            }
        });
    }
}

/// A dialog without buttons of its own: Esc, the backdrop and the ✕ (when it has one) close it
/// (unless `can_dismiss` says no) and call `on_dismiss`; [`CardHandle::close`] closes it quietly.
pub fn open_card(
    window: &mut Window,
    cx: &mut App,
    opts: CardOptions,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    put_card(window, cx, opts, false, on_dismiss)
}

/// As [`open_card`], for a content that is the whole card: it lies up to the edges, sets the height,
/// scrolls by itself and has its own ✕. The title is not drawn.
pub fn open_bare_card(
    window: &mut Window,
    cx: &mut App,
    opts: CardOptions,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    put_card(window, cx, opts, true, on_dismiss)
}

fn put_card(
    window: &mut Window,
    cx: &mut App,
    opts: CardOptions,
    bare: bool,
    on_dismiss: impl FnOnce(&mut Window, &mut App) + 'static,
) -> Option<CardHandle> {
    let host = OverlayHost::for_window(window, cx)?;
    let restore = window.focused(cx).map(|h| h.downgrade());
    let id = host.update(cx, |h, _| h.next_dialog_id());
    let view = cx.new(|cx| DialogView {
        id,
        title: opts.title,
        body: None,
        content: Some(opts.content),
        footer: None,
        choices: Vec::new(),
        dismiss: 0,
        focus: 0,
        save: None,
        card_focus: cx.focus_handle(),
        scroll: ScrollHandle::new(),
        close: opts.close_button.then(|| cx.focus_handle().tab_stop(true)),
        form: opts.form,
        bare,
        width: opts.width,
        chrome: None,
        on_close: Some(Box::new(move |_, window, cx| on_dismiss(window, cx))),
        can_dismiss: opts.can_dismiss,
        work: None,
        pressed: 0,
        working: None,
        problem: Problem::default(),
        first: opts.focus.clone(),
        field: None,
        restore,
        guard: None,
        typing: false,
        within: None,
    });
    keep_keys(&view, window, cx);
    let handle = CardHandle(view.downgrade());
    host.update(cx, |h, cx| h.push_dialog(id, view, window, cx));
    window.focus(&opts.focus, cx);
    Some(handle)
}

/// `[cancel][confirm]` for what deletes files, ends work that runs or has no way back: the confirm
/// button red, Cancel the one Enter takes. What loses nothing is [`agree`]'s.
pub fn confirm(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    confirm_label: impl Into<SharedString>,
    cancel_label: impl Into<SharedString>,
    on_close: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let yes = (confirm_label, ChoiceKind::Danger);
    open_dialog(window, cx, DialogOptions::yes_no(title, body, yes, cancel_label), on_close);
}

/// As [`confirm`], where a yes destroys nothing: it is the main button and not a red one, and Enter
/// takes it. Only for a question the user opened.
pub fn agree(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    yes: impl Into<SharedString>,
    no: impl Into<SharedString>,
    on_close: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let yes = (yes, ChoiceKind::Primary);
    open_dialog(window, cx, DialogOptions::yes_no(title, body, yes, no), on_close);
}

/// As [`agree`], for a question that only follows on work the user started: they may type elsewhere
/// by then, so it is guarded, and Enter is the no.
pub fn agree_later(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    yes: impl Into<SharedString>,
    no: impl Into<SharedString>,
    on_close: impl FnOnce(bool, &mut Window, &mut App) + 'static,
) {
    let mut opts = DialogOptions::yes_no(title, body, (yes, ChoiceKind::Primary), no);
    opts.guarded = true;
    open_dialog(window, cx, opts, on_close);
}

/// The field of a prompt, or of another dialog with one alone.
pub struct OneField(pub Entity<TextField>);

impl Render for OneField {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        one_field(&self.0)
    }
}

/// `field` alone over a form's buttons, with room for what it may refuse, so the card does not jump.
pub fn one_field(field: &Entity<TextField>) -> gpui::Div {
    let line = tokens::SPACE_XS + tokens::UI_FONT_SM * tokens::LINE_HEIGHT;
    div().mb(px(tokens::SPACE_MD)).min_h(px(tokens::CTL_H + line)).child(field.clone())
}

/// Checks a prompt's text: `Err` carries the message shown under the field.
pub type CheckText = Rc<dyn Fn(&str) -> Result<(), SharedString>>;

/// What a prompt asks.
pub struct PromptOptions {
    pub title: SharedString,
    pub initial: SharedString,
    /// The faint example in the empty field.
    pub placeholder: SharedString,
    pub ok_label: SharedString,
    pub cancel_label: SharedString,
    pub validate: Option<CheckText>,
}

/// A field (focused, its text selected) and `[cancel][ok]`. `validate` and `on_close` get the text
/// trimmed; a failing check shows its message under the field until its text changes, and selects
/// the text again.
pub fn prompt(
    window: &mut Window,
    cx: &mut App,
    opts: PromptOptions,
    on_close: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    prompt_saying(window, cx, None, opts, on_close);
}

/// [`prompt`] with a line over the field: what comes of it beyond the name.
pub fn prompt_saying(
    window: &mut Window,
    cx: &mut App,
    says: Option<SharedString>,
    opts: PromptOptions,
    on_close: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    let PromptOptions { title, initial, placeholder, ok_label, cancel_label, validate } = opts;
    let field = cx.new(|cx| {
        let opts = TextFieldOptions { initial, placeholder, ..TextFieldOptions::default() };
        TextField::new(opts, cx)
    });
    field.update(cx, |f, cx| f.select_all(cx));
    let content = cx.new(|_| OneField(field.clone()));
    let check_field = field.clone();
    let mut ok = Choice::new(ok_label, ChoiceKind::Primary, true);
    if let Some(validate) = validate {
        ok.validate = Some(Rc::new(move |window: &mut Window, cx: &mut App| {
            let text = check_field.read(cx).text(cx);
            match validate(text.trim()) {
                Ok(()) => true,
                Err(message) => {
                    check_field.update(cx, |f, cx| {
                        f.select_all(cx);
                        f.refuse(message, window, cx);
                    });
                    false
                }
            }
        }));
    }
    let mut opts =
        DialogOptions::new(title, vec![Choice::new(cancel_label, ChoiceKind::Normal, false), ok]);
    opts.body = says;
    opts.content = Some(content.into());
    opts.close_button = true;
    opts.focus = 1;
    opts.focus_view = Some(field.focus_handle(cx));
    let read = field.clone();
    open_dialog(window, cx, opts, move |accepted, window, cx| {
        let text = accepted.then(|| read.read(cx).text(cx).trim().to_owned());
        on_close(text, window, cx);
    });
}
