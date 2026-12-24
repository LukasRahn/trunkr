//! Buttons as in Electron: the regular tier (`.confirm-btn`, 34 px), the compact tier
//! (`.settings-btn`, 30 px) and the small icon buttons (`.settings-close`, `.nav-btn`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ElementId, FocusHandle, FontWeight, KeyBinding, KeyDownEvent, SharedString,
    Window, actions, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};

use crate::hover::{HoverFade, between};
use crate::{ForcedState, Size, chrome, focus_ring, focus_visible, hsla, ui_font};

type Handler = Rc<dyn Fn(&Pressed, &mut Window, &mut App)>;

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
    Danger,
    /// Electron's `.ssh-btn-secondary`: no fill, dim text, a faint border.
    Ghost,
    /// A row's text button (`.acct-edit`, `.acct-dup`, `.acct-action`): no border, faint 12 px
    /// text, filled under the mouse. Its size is its own.
    Text,
    /// An accent text link (`.bug-link`): 13 px, underlined under the mouse. Its size is its own.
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

    /// Electron's `:disabled`: 45 % opacity, no hover, no press.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Draw a hover or focus state without the mouse or keyboard (the gallery's screenshots).
    pub fn force(mut self, force: ForcedState) -> Self {
        self.force = force;
        self
    }

    /// Electron's `.loading`: a turning ring before the label while a request runs (disable the
    /// button too).
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// Use this focus handle (a dialog moves focus between its buttons); otherwise the button
    /// keeps its own.
    pub fn focus_handle(mut self, handle: &FocusHandle) -> Self {
        self.focus = Some(handle.clone());
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&Pressed, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

/// Fill, text, border and hover fill of one variant.
#[derive(Clone, Copy)]
struct Look {
    bg: Rgba,
    fg: Rgba,
    border: Rgba,
    hover_bg: Rgba,
    hover_fg: Rgba,
    hover_border: Rgba,
    weight: FontWeight,
}

fn look(variant: ButtonVariant, size: Size, t: &ChromeTheme) -> Look {
    let none = Rgba::hexa(0, 0.0);
    match (variant, size) {
        (ButtonVariant::Standard, _) => Look {
            bg: t.bg_active,
            fg: t.text,
            border: t.border_active,
            hover_bg: t.button_hover(),
            hover_fg: t.text,
            hover_border: t.border_active,
            weight: FontWeight::NORMAL,
        },
        (ButtonVariant::Primary, Size::Regular) => Look {
            bg: t.accent,
            fg: t.accent_contrast,
            border: t.accent,
            hover_bg: t.primary_hover(),
            hover_fg: t.accent_contrast,
            hover_border: t.primary_hover(),
            weight: FontWeight::SEMIBOLD,
        },
        // `.settings-btn`: the accent fill with a transparent border, a brighter hover.
        (ButtonVariant::Primary, Size::Compact) => Look {
            bg: t.accent,
            fg: t.accent_contrast,
            border: none,
            hover_bg: t.compact_primary_hover(),
            hover_fg: t.accent_contrast,
            hover_border: none,
            weight: FontWeight::SEMIBOLD,
        },
        (ButtonVariant::Danger, _) => Look {
            bg: t.danger,
            fg: t.accent_contrast,
            border: t.danger,
            hover_bg: t.danger_hover(),
            hover_fg: t.accent_contrast,
            hover_border: t.danger_hover(),
            weight: FontWeight::SEMIBOLD,
        },
        (ButtonVariant::Ghost, _) => Look {
            bg: none,
            fg: t.text_dim,
            border: t.border,
            hover_bg: t.hover,
            hover_fg: t.text,
            hover_border: t.border_active,
            weight: FontWeight::MEDIUM,
        },
        (ButtonVariant::Text, _) => Look {
            bg: none,
            fg: t.text_faint,
            border: none,
            hover_bg: t.hover,
            hover_fg: t.text,
            hover_border: none,
            weight: FontWeight::NORMAL,
        },
        (ButtonVariant::Link, _) => Look {
            bg: none,
            fg: t.accent,
            border: none,
            hover_bg: none,
            hover_fg: t.accent,
            hover_border: none,
            weight: FontWeight::NORMAL,
        },
        (ButtonVariant::Provider, _) => Look {
            bg: t.logo_ground(),
            fg: t.text,
            border: t.border_active,
            hover_bg: t.logo_ground(),
            hover_fg: t.text,
            hover_border: t.text_dim,
            weight: FontWeight::NORMAL,
        },
    }
}

/// Height, horizontal padding, radius and font size of a tier; the text variants have their own.
fn metrics(variant: ButtonVariant, size: Size) -> (f32, f32, f32, f32) {
    let line = |font: f32| (font * tokens::LINE_HEIGHT).round();
    match (variant, size) {
        // `padding: 2px 8px; border-radius: 5px`, 12 px text.
        (ButtonVariant::Text, _) => (line(tokens::UI_FONT_XS) + 4.0, 8.0, 5.0, tokens::UI_FONT_XS),
        // `padding: 0`, 13 px text; the radius only rounds the focus ring.
        (ButtonVariant::Link, _) => (line(tokens::UI_FONT_SM), 0.0, 3.0, tokens::UI_FONT_SM),
        (_, Size::Regular) => (tokens::CTL_H, 16.0, tokens::CTL_RADIUS, tokens::CTL_FONT),
        (_, Size::Compact) => (tokens::CTL_H_SM, 13.0, tokens::CTL_RADIUS_SM, tokens::CTL_FONT_SM),
    }
}

/// Enter or Space without modifiers (a checkbox toggles on Space).
pub(crate) fn is_press_key(event: &KeyDownEvent) -> bool {
    let k = &event.keystroke;
    !k.modifiers.modified() && matches!(k.key.as_str(), "enter" | "space")
}

/// The keyboard focus of an element without a view of its own: kept per element id.
pub(crate) fn own_focus(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    let state = window.use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle().tab_stop(true));
    state.read(cx).clone()
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.chrome.unwrap_or(*chrome(cx));
        let l = look(self.variant, self.size, &t);
        let (h, pad, radius, font) = metrics(self.variant, self.size);
        let link = self.variant == ButtonVariant::Link;
        let text_only = matches!(self.variant, ButtonVariant::Text | ButtonVariant::Link);
        let focus = self.focus.clone().unwrap_or_else(|| own_focus(&self.id, window, cx));
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let enabled = !self.disabled;
        // How far into its hover look (eased, Electron's `.12s ease`); none while disabled.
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
        let spinner = self.busy.then(|| crate::motion::spinner("busy", 11.0, hsla(l.fg), cx));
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
            .when(!text_only, |d| d.border_1())
            .font_family(ui_font())
            .text_size(px(font))
            .font_weight(l.weight)
            .whitespace_nowrap()
            .bg(hsla(between(l.bg, l.hover_bg, a)))
            .text_color(hsla(between(l.fg, l.hover_fg, a)))
            .border_color(hsla(between(l.border, l.hover_border, a)))
            .relative()
            .when(ringed && enabled, |d| {
                // The text variants have no border to colour or to ring outside of.
                let border = if text_only { 0.0 } else { 1.0 };
                d.when(!text_only, |d| d.border_color(hsla(t.accent)))
                    .child(focus_ring(radius, border, &t))
            })
            .when(enabled, |d| {
                d.cursor_pointer()
                    .map(|d| fade.track(d))
                    .when(link, |d| d.hover(|s| s.underline()))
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
            .when(spinner.is_some(), |d| d.gap(px(7.0)))
            .children(leading)
            .children(spinner)
            .child(self.label)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconKind {
    /// The dialog's and the settings' ✕: 26×26, radius 6.
    Close,
    /// A small row button like the sidebar's: 22×22, radius 5.
    Nav,
    /// A panel header's glyph (`.sf-icon-btn`, the Files and Memory headers): dim, padding
    /// 2 px 5 px, radius 5, `--hover` under the mouse.
    Header,
}

/// A square button with one glyph.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    kind: IconKind,
    glyph: SharedString,
    force: ForcedState,
    focus: Option<FocusHandle>,
    on_press: Option<Handler>,
    chrome: Option<ChromeTheme>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, kind: IconKind, glyph: impl Into<SharedString>) -> Self {
        IconButton {
            id: id.into(),
            kind,
            glyph: glyph.into(),
            force: ForcedState::None,
            focus: None,
            on_press: None,
            chrome: None,
        }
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
        let (side, radius, hover_bg, rest) = match self.kind {
            IconKind::Close => (Some(26.0), 6.0, t.hover, t.text_faint),
            IconKind::Nav => (Some(22.0), 5.0, t.bg_active, t.text_faint),
            IconKind::Header => (None, 5.0, t.hover, t.text_dim),
        };
        let focus = self.focus.clone().unwrap_or_else(|| own_focus(&self.id, window, cx));
        let fade = HoverFade::new(&self.id, window, cx);
        let a = if self.force == ForcedState::Hover { 1.0 } else { fade.amount(window, cx) };
        let press = self.on_press.clone();
        let key_press = self.on_press.clone();
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        div()
            .id(self.id)
            .key_context(CONTEXT)
            .track_focus(&focus)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .map(|d| match side {
                Some(side) => d.size(px(side)),
                None => d.px(px(5.0)).py(px(2.0)),
            })
            .rounded(crate::rpx(radius))
            .font_family(ui_font())
            .text_size(px(tokens::UI_FONT_MD))
            .cursor_pointer()
            .text_color(hsla(between(rest, t.text, a)))
            .bg(hsla(between(Rgba::hexa(0, 0.0), hover_bg, a)))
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
            .child(self.glyph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::palette::ThemeId;

    /// #815: a button given a chrome draws in it, not in the window's.
    #[test]
    fn a_button_draws_in_a_given_chrome() {
        let t = *ThemeId::Light.chrome();
        assert_eq!(look(ButtonVariant::Primary, Size::Regular, &t).bg, t.accent);
        assert_eq!(Button::new("b", "B").chrome(t).chrome, Some(t));
        assert_eq!(IconButton::new("i", IconKind::Close, "x").chrome(t).chrome, Some(t));
    }
}
