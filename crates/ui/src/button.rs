//! Buttons: the regular tier (34 px), the compact tier (30 px) and the small icon buttons.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, ElementId, FocusHandle, FontWeight, KeyBinding, KeyDownEvent,
    Pixels, SharedString, Stateful, Window, actions, canvas, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};

use crate::hover::{HoverFade, between};
use crate::overlay::OverlayHost;
use crate::{ForcedState, Size, chrome, focus_ring, focus_visible, hsla, row_ring, ui_font};

pub(crate) type Handler = Rc<dyn Fn(&Pressed, &mut Window, &mut App)>;

actions!(button, [Press]);

/// The key context of a focused button. Its Enter and Space are bindings, not a key listener:
/// gpui runs the bindings first, so a listener would lose Enter to a dialog's own binding.
pub const CONTEXT: &str = "UiButton";

pub(crate) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![KeyBinding::new("enter", Press, c), KeyBinding::new("space", Press, c)]
}

/// The event of a pressed button (click, Enter or Space), so `cx.listener` can take it.
#[derive(Clone, Copy, Debug)]
pub struct Pressed;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ButtonVariant {
    #[default]
    Standard,
    Primary,
    /// Deletes files or ends work: red words in a line, never a fill as the main one has.
    Danger,
    /// No fill, dim text; filled under the mouse.
    Ghost,
    /// A row's text button: no border, dim 12 px text, filled under the mouse. Its size is its
    /// own.
    Text,
    /// A text link (`ChromeTheme::link`): 13 px, underlined. Its size is its own.
    Link,
    /// A sign-in provider's "Continue with …" (#694): `ChromeTheme::logo_ground` as its fill, on
    /// which a logo keeps its own colours visible in every theme. The fill stays under the mouse
    /// (a lighter one takes Google's blue under 3:1 in Nord): the border shows the hover.
    Provider,
}

/// A text button. Enter and Space press it while it has the keyboard focus.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    variant: ButtonVariant,
    size: Size,
    disabled: bool,
    busy: bool,
    menu: bool,
    fold: Option<bool>,
    force: ForcedState,
    focus: Option<FocusHandle>,
    on_press: Option<Handler>,
    leading: Option<AnyElement>,
    chrome: Option<ChromeTheme>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Button {
            id: id.into(),
            label: label.into(),
            variant: ButtonVariant::Standard,
            size: Size::Regular,
            disabled: false,
            busy: false,
            menu: false,
            fold: None,
            force: ForcedState::None,
            focus: None,
            on_press: None,
            leading: None,
            chrome: None,
        }
    }

    /// Draws it in `t` instead of the window's theme: a card that asks for a yes keeps the
    /// base theme's colours under a theme file (#815).
    pub fn chrome(mut self, t: ChromeTheme) -> Self {
        self.chrome = Some(t);
        self
    }

    /// An element at the button's left edge (a provider's logo, #694). The label stays centred,
    /// so a column of such buttons lines its logos up.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn size(mut self, size: Size) -> Self {
        self.size = size;
        self
    }

    /// 45 % opacity, no hover, no press.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draw a hover or focus state without the mouse or keyboard (the gallery's screenshots).
    pub fn force(mut self, force: ForcedState) -> Self {
        self.force = force;
        self
    }

    /// A turning ring before the label while a request runs (disable the button too).
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// An arrow after the label: a press opens a menu.
    pub fn menu(mut self, menu: bool) -> Self {
        self.menu = menu;
        self
    }

    /// An arrow before the label: a press shows what is under it, or puts it away while it is `open`.
    pub fn fold(mut self, open: bool) -> Self {
        self.fold = Some(open);
        self
    }

    /// Use this focus handle (a dialog moves focus between its buttons); otherwise the button
    /// keeps its own.
    pub fn focus_handle(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(as_made(handle));
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&Pressed, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

/// Fill, text and line of one variant, at rest and under the mouse. The line is the provider
/// button's border and the one under a link; no other variant draws one.
#[derive(Clone, Copy)]
struct Look {
    bg: Rgba,
    fg: Rgba,
    line: Rgba,
    hover_bg: Rgba,
    hover_fg: Rgba,
    hover_line: Rgba,
    weight: FontWeight,
}

fn look(variant: ButtonVariant, t: &ChromeTheme) -> Look {
    let none = Rgba::hexa(0, 0.0);
    let filled = |bg, hover_bg, fg, weight| Look {
        bg,
        fg,
        line: none,
        hover_bg,
        hover_fg: fg,
        hover_line: none,
        weight,
    };
    let (regular, strong) = (FontWeight::NORMAL, FontWeight::SEMIBOLD);
    match variant {
        ButtonVariant::Standard => filled(t.button(), t.button_hover(), t.text, regular),
        ButtonVariant::Primary => filled(t.accent, t.primary_hover(), t.accent_contrast, strong),
        ButtonVariant::Danger => Look {
            line: t.danger_line(),
            hover_line: t.danger,
            ..filled(none, t.danger_hover(), t.danger, strong)
        },
        ButtonVariant::Ghost => {
            Look { fg: t.text_dim, ..filled(none, t.hover_step(), t.text, regular) }
        }
        ButtonVariant::Text => {
            Look { fg: t.text_dim, ..filled(none, t.hover_step(), t.text, regular) }
        }
        ButtonVariant::Link => {
            let (text, line) = t.link();
            Look { line, hover_line: text, ..filled(none, none, text, regular) }
        }
        ButtonVariant::Provider => {
            let fill = t.logo_ground();
            Look {
                line: t.field_line(),
                hover_line: t.ring(),
                ..filled(fill, fill, t.text, regular)
            }
        }
    }
}

/// Height, horizontal padding, radius and font size of a tier; the text variants have their own.
fn metrics(variant: ButtonVariant, size: Size) -> (f32, f32, f32, f32) {
    let line = |font: f32| (font * tokens::LINE_HEIGHT).round();
    match (variant, size) {
        // 4 px above and below, 12 px text.
        (ButtonVariant::Text, _) => {
            (line(tokens::UI_FONT_XS) + 8.0, 8.0, tokens::RADIUS_XS, tokens::UI_FONT_XS)
        }
        // No padding, 13 px text; the radius only rounds the focus ring.
        (ButtonVariant::Link, _) => (line(tokens::UI_FONT_SM), 0.0, 4.0, tokens::UI_FONT_SM),
        (_, Size::Regular) => (tokens::CTL_H, 16.0, tokens::CTL_RADIUS, tokens::CTL_FONT),
        (_, Size::Compact) => (tokens::CTL_H_SM, 12.0, tokens::CTL_RADIUS_SM, tokens::CTL_FONT_SM),
    }
}

/// Enter or Space without modifiers (a checkbox toggles on Space).
pub(crate) fn is_press_key(event: &KeyDownEvent) -> bool {
    let k = &event.keystroke;
    !k.modifiers.modified() && matches!(k.key.as_str(), "enter" | "space")
}

/// `el`, a button: when a key presses it, a menu it opens hangs off it, as after a click.
fn hangs_menus<E: InteractiveElement + ParentElement>(el: E) -> E {
    let drawn = Rc::<Cell<Bounds<Pixels>>>::default();
    let at = drawn.clone();
    el.capture_action(move |_: &Press, window, cx| {
        if let Some(host) = OverlayHost::for_window(window, cx) {
            host.update(cx, |h, _| h.pressed_by_key(at.get()));
        }
    })
    .child(canvas(move |bounds, _, _| drawn.set(bounds), |_, _, _, _| {}).absolute().inset_0())
}

/// `el`, a row or a tile with the id `id`, as a button of its own look: a Tab stop with a ring
/// inside its corners of `radius`, which a click, Enter or Space presses.
pub fn pressable(
    id: impl Into<ElementId>,
    el: Stateful<Div>,
    radius: f32,
    on_press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
) -> Pressable {
    Pressable { id: id.into(), el, radius, inset: 0.0, focus: None, on_press: Rc::new(on_press) }
}

#[derive(IntoElement)]
pub struct Pressable {
    id: ElementId,
    el: Stateful<Div>,
    radius: f32,
    inset: f32,
    focus: Option<FocusHandle>,
    on_press: Handler,
}

impl Pressable {
    /// Its ring this far inside its edge: for an element that is larger than what it shows.
    pub fn ring_inset(mut self, inset: f32) -> Self {
        self.inset = inset;
        self
    }

    /// Its focus, for a view that gives it the keyboard; it must be a Tab stop. One of its own
    /// otherwise.
    pub fn focus_handle(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }
}

impl RenderOnce for Pressable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = self.focus.unwrap_or_else(|| own_focus(&self.id, window, cx));
        as_button(self.el, focus, (self.radius, self.inset), self.on_press, window, cx)
    }
}

/// See [`pressable`]; the ring by its radius and how far it is inside the edge.
pub(crate) fn as_button(
    el: Stateful<Div>,
    focus: FocusHandle,
    (radius, inset): (f32, f32),
    on_press: Handler,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let ringed = focus_visible(&focus, window);
    let (click, key) = (on_press.clone(), on_press);
    el.relative()
        .key_context(CONTEXT)
        .track_focus(&focus)
        .cursor_pointer()
        .on_click(move |_, window, cx| click(&Pressed, window, cx))
        .on_action(move |_: &Press, window, cx| {
            // Not for a switch or a button in it that has the keyboard itself.
            if focus.is_focused(window) {
                key(&Pressed, window, cx);
            } else {
                cx.propagate();
            }
        })
        .map(hangs_menus)
        .when(ringed, |el| el.child(row_ring(radius, chrome(cx)).inset(px(inset))))
}

/// The keyboard focus of an element without a view of its own: kept per element id.
pub(crate) fn own_focus(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    let state = window.use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle().tab_stop(true));
    as_made(state.read(cx))
}

/// `focus` as whoever made it wants it: every copy of a handle is told when one becomes no Tab stop,
/// as a disabled button's does, and it would stay none once the button can be pressed.
fn as_made(focus: &FocusHandle) -> FocusHandle {
    focus.clone().tab_stop(focus.tab_stop)
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let l = look(self.variant, &t);
        let (h, pad, radius, font) = metrics(self.variant, self.size);
        let link = self.variant == ButtonVariant::Link;
        let bordered = matches!(self.variant, ButtonVariant::Provider | ButtonVariant::Danger);
        let focus = self.focus.clone().unwrap_or_else(|| own_focus(&self.id, window, cx));
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let enabled = !self.disabled;
        // How far into its hover look (eased); none while disabled.
        let fade = HoverFade::new(&self.id, window, cx);
        if !enabled {
            fade.rest(cx);
        }
        let a = match (self.force == ForcedState::Hover, enabled) {
            (true, _) => 1.0,
            (false, true) => fade.amount(window, cx),
            (false, false) => 0.0,
        };
        let press = self.on_press.clone();
        let key_press = self.on_press.clone();
        let spinner = self.busy.then(|| crate::motion::spinner("busy", 12.0, hsla(l.fg), cx));
        // 12 px in from the edge, as Google's rules place its logo.
        let leading = self.leading.map(|el| {
            div().absolute().left(px(12.0)).top_0().bottom_0().flex().items_center().child(el)
        });
        let name = self.id.clone();
        div()
            .id(self.id)
            // A window test finds the button's bounds as `button:<id>`.
            .debug_selector(move || format!("button:{name}"))
            .key_context(CONTEXT)
            // A disabled button is no Tab stop, as in a browser. It still tracks its focus: one
            // that disables itself while focused keeps the keys going to the dialog around it.
            .track_focus(&if enabled { focus.clone() } else { focus.clone().tab_stop(false) })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(h))
            .px(px(pad))
            .rounded(crate::rpx(radius))
            .when(bordered, |d| d.border_1())
            .font_family(ui_font())
            .text_size(px(font))
            .font_weight(l.weight)
            .whitespace_nowrap()
            .bg(hsla(between(l.bg, l.hover_bg, a)))
            .text_color(hsla(between(l.fg, l.hover_fg, a)))
            .border_color(hsla(between(l.line, l.hover_line, a)))
            .when(link, |d| {
                d.underline().text_decoration_color(hsla(between(l.line, l.hover_line, a)))
            })
            .relative()
            .when(ringed && enabled, |d| {
                d.child(focus_ring(radius, if bordered { 1.0 } else { 0.0 }, &t))
            })
            .when(enabled, |d| {
                d.cursor_pointer()
                    .map(|d| fade.track(d))
                    .on_click(move |_, window, cx| {
                        if let Some(press) = &press {
                            press(&Pressed, window, cx);
                        }
                    })
                    .on_action(move |_: &Press, window, cx| {
                        if let Some(press) = &key_press {
                            press(&Pressed, window, cx);
                        }
                    })
            })
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, hangs_menus)
            .when(spinner.is_some(), |d| d.gap(px(tokens::SPACE_SM)))
            .children(leading)
            .children(spinner)
            .children(self.fold.map(|open| {
                let arrow = if open { crate::icons::CHEVRON } else { crate::icons::RIGHT };
                // Its own air stands at the button's edge, not beside the padding.
                let arrow = crate::icons::icon(arrow, 14.0).ml(px(-4.0)).mr(px(tokens::SPACE_XS));
                arrow.text_color(hsla(between(l.fg, l.hover_fg, a)))
            }))
            .child(self.label)
            .when(self.menu, |d| {
                let arrow = crate::icons::icon(crate::icons::CHEVRON, 14.0);
                // Its own air stands at the button's edge, not beside the padding.
                let arrow = arrow.ml(px(tokens::SPACE_XS)).mr(px(-4.0));
                d.child(arrow.text_color(hsla(between(l.fg, l.hover_fg, a))))
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconKind {
    /// The dialog's and the settings' ✕: 28×28.
    Close,
    /// A small button at a row's end: 24×24, which leaves a row's own edge around it.
    Nav,
    /// A button of a panel's or a document's header: dim, 28×28.
    Header,
}

/// A square button with one icon.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    kind: IconKind,
    icon: &'static [u8],
    /// A switch that is on: filled, its icon in the text's own colour.
    on: bool,
    disabled: bool,
    force: ForcedState,
    focus: Option<FocusHandle>,
    on_press: Option<Handler>,
    chrome: Option<ChromeTheme>,
}

impl IconButton {
    pub fn svg(id: impl Into<ElementId>, kind: IconKind, icon: &'static [u8]) -> Self {
        IconButton {
            id: id.into(),
            kind,
            icon,
            on: false,
            disabled: false,
            force: ForcedState::None,
            focus: None,
            on_press: None,
            chrome: None,
        }
    }

    /// The × that closes what it stands on.
    pub fn close(id: impl Into<ElementId>, kind: IconKind) -> Self {
        Self::svg(id, kind, crate::icons::CLOSE)
    }

    /// Whether the switch it stands for is on.
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    /// Faint, and a press does nothing.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draws it in `t` instead of the window's theme: a card that asks for a yes keeps the
    /// base theme's colours under a theme file (#815).
    pub fn chrome(mut self, t: ChromeTheme) -> Self {
        self.chrome = Some(t);
        self
    }

    pub fn force(mut self, force: ForcedState) -> Self {
        self.force = force;
        self
    }

    pub fn focus_handle(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&Pressed, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let (side, hover_bg, rest) = match self.kind {
            IconKind::Close => (28.0, t.hover_step(), t.text_faint),
            IconKind::Nav => (24.0, t.button(), t.text_faint),
            IconKind::Header => (28.0, t.hover_step(), t.text_dim),
        };
        let none = Rgba::hexa(0, 0.0);
        let (fill, rest) = if self.on { (t.button(), t.text) } else { (none, rest) };
        let radius = tokens::RADIUS_XS;
        let focus = self.focus.clone().unwrap_or_else(|| own_focus(&self.id, window, cx));
        let fade = HoverFade::new(&self.id, window, cx);
        let a = match self.force {
            _ if self.disabled => 0.0,
            ForcedState::Hover => 1.0,
            _ => fade.amount(window, cx),
        };
        let press = self.on_press.filter(|_| !self.disabled);
        let key_press = press.clone();
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let fg = hsla(between(rest, t.text, a));
        let icon = crate::icons::icon(self.icon, tokens::ICON).text_color(fg);
        let name = self.id.clone();
        div()
            .id(self.id)
            .debug_selector(move || format!("button:{name}"))
            .key_context(CONTEXT)
            .track_focus(&focus)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded(crate::rpx(radius))
            .map(|d| if self.disabled { d.opacity(0.45) } else { d.cursor_pointer() })
            .bg(hsla(between(fill, if self.on { t.button_hover() } else { hover_bg }, a)))
            .relative()
            .when(ringed, |d| d.child(focus_ring(radius, 0.0, &t)))
            .map(|d| fade.track(d))
            .on_click(move |_, window, cx| {
                if let Some(press) = &press {
                    press(&Pressed, window, cx);
                }
            })
            .on_action(move |_: &Press, window, cx| {
                if let Some(press) = &key_press {
                    press(&Pressed, window, cx);
                }
            })
            .map(hangs_menus)
            .child(icon)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::palette::ThemeId;

    /// WHEN a button deletes THEN it is no filled one as the main button is, in any theme.
    #[test]
    fn a_delete_button_is_never_taken_for_the_main_one() {
        for id in ThemeId::ALL {
            let t = id.chrome();
            let (main, delete) = (look(ButtonVariant::Primary, t), look(ButtonVariant::Danger, t));
            assert_eq!((main.bg, delete.bg.a), (t.accent, 0.0), "{}", id.id());
            assert_eq!((delete.fg, main.fg), (t.danger, t.accent_contrast), "{}", id.id());
        }
    }

    /// A text button is no fine print: 24 px to hit, and no fainter than a line's other words.
    #[test]
    fn a_text_button_can_be_seen_and_hit() {
        assert_eq!(metrics(ButtonVariant::Text, Size::Compact).0, 24.0);
        for id in ThemeId::ALL {
            let t = id.chrome();
            assert_eq!(look(ButtonVariant::Text, t).fg, t.text_dim, "{}", id.id());
        }
    }

    /// #815: a button given a chrome draws in it, not in the window's.
    #[test]
    fn a_button_draws_in_a_given_chrome() {
        let t = *ThemeId::Light.chrome();
        assert_eq!(look(ButtonVariant::Primary, &t).bg, t.accent);
        assert_eq!(Button::new("b", "B").chrome(t).chrome, Some(t));
        assert_eq!(IconButton::close("i", IconKind::Close).chrome(t).chrome, Some(t));
    }
}
