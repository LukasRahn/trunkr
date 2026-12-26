//! Hover transitions (#192): an element's colours ease into its hover look over 120 ms, where
//! gpui's `.hover()` switches at once. An element keeps where it is between its two looks in a
//! state of its own, by its id, while it is drawn frame after frame.

use std::rc::Rc;

use gpui::{
    App, Div, ElementId, Entity, MouseButton, Stateful, StatefulInteractiveElement, Svg,
    Transformation, Window, div, prelude::*, px, radians,
};
use trunkr_core::chrome::Rgba;
use trunkr_core::motion::{Curve, Tween};

use crate::button::{Handler, Pressed, as_button, own_focus};
use crate::{hsla, mono_ms, motion};

/// Where an element is between its look (0) and its hover look (1), and whether a press on it is
/// held.
#[derive(Clone)]
pub struct HoverFade(Entity<HoverState>);

#[derive(Clone, Copy)]
struct HoverState {
    tween: Tween,
    pressed: bool,
}

impl HoverState {
    fn head_for(&mut self, hovered: bool, cx: &App) {
        let ms = motion::ms(cx, HOVER_MS);
        self.tween.retarget(if hovered { 1.0 } else { 0.0 }, mono_ms(), ms);
    }
}

/// How long a hover transition takes.
const HOVER_MS: u64 = 120;

impl HoverFade {
    /// The fade of the element `id` (the element's own id).
    pub fn new(id: &ElementId, window: &mut Window, cx: &mut App) -> HoverFade {
        HoverFade(window.use_keyed_state(id.clone(), cx, |_, _| HoverState {
            tween: Tween::at(0.0, Curve::EASE),
            pressed: false,
        }))
    }

    /// How far into its hover look the element is now; asks for the next frame while it moves.
    pub fn amount(&self, window: &mut Window, cx: &App) -> f32 {
        let tween = self.0.read(cx).tween;
        let now = mono_ms();
        if tween.moving(now) {
            window.request_animation_frame();
        }
        tween.value(now)
    }

    /// Back in its plain look at once and not held (a button that went disabled: it gets no
    /// pointer events then, so it would come back in the look it had).
    pub fn rest(&self, cx: &mut App) {
        if self.0.read(cx).tween.target() != 0.0 || self.0.read(cx).pressed {
            self.0.update(cx, |s, _| {
                *s = HoverState { tween: Tween::at(0.0, Curve::EASE), pressed: false };
            });
        }
    }

    /// Follows the pointer on `el` (its one `on_hover`). gpui reports the pointer as gone while a
    /// press on the element moves; a held press keeps the hover look, as a browser's `:hover`
    /// does, until it is let go inside or outside.
    pub fn track<E: StatefulInteractiveElement>(&self, el: E) -> E {
        let (hover, down, up, up_out) =
            (self.0.clone(), self.0.clone(), self.0.clone(), self.0.clone());
        el.on_hover(move |hovered, _, cx| {
            hover.update(cx, |s, cx| {
                if *hovered || !s.pressed {
                    s.head_for(*hovered, cx);
                    cx.notify();
                }
            });
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            down.update(cx, |s, _| s.pressed = true);
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            up.update(cx, |s, cx| {
                s.pressed = false;
                s.head_for(true, cx);
                cx.notify();
            });
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            up_out.update(cx, |s, cx| {
                if s.pressed {
                    s.pressed = false;
                    s.head_for(false, cx);
                    cx.notify();
                }
            });
        })
    }
}

/// `from` on its way to `to`, `amount` (0 to 1) of it: CSS's premultiplied interpolation, so a
/// transparent fill only gains alpha.
pub fn between(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    to.mix(from, amount.clamp(0.0, 1.0))
}

/// The colours of an element without and with the pointer on it; `None` leaves that one alone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HoverLook {
    pub bg: Option<(Rgba, Rgba)>,
    pub fg: Option<(Rgba, Rgba)>,
    pub border: Option<(Rgba, Rgba)>,
}

impl HoverLook {
    pub fn bg(from: Rgba, to: Rgba) -> HoverLook {
        HoverLook { bg: Some((from, to)), ..HoverLook::default() }
    }

    pub fn fg(mut self, from: Rgba, to: Rgba) -> HoverLook {
        self.fg = Some((from, to));
        self
    }

    pub fn border(mut self, from: Rgba, to: Rgba) -> HoverLook {
        self.border = Some((from, to));
        self
    }
}

/// `el` (with the id `id`, and no `on_hover` or colour `.hover()` of its own) in `look`, eased
/// into its hover colours. For a row or a button an app view builds itself; the kit's own
/// buttons do this already.
#[derive(IntoElement)]
pub struct Hovering {
    id: ElementId,
    el: Stateful<Div>,
    look: HoverLook,
    forced: bool,
    press: Option<(f32, Handler)>,
}

pub fn hovering(id: impl Into<ElementId>, el: Stateful<Div>, look: HoverLook) -> Hovering {
    Hovering { id: id.into(), el, look, forced: false, press: None }
}

impl Hovering {
    /// Drawn in its hover look whatever the pointer does (the gallery, a held drag).
    pub fn forced(mut self, forced: bool) -> Self {
        self.forced = forced;
        self
    }

    /// A button too, its corners of `radius` ([`crate::pressable`]).
    pub fn on_press(
        mut self,
        radius: f32,
        press: impl Fn(&Pressed, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.press = Some((radius, Rc::new(press)));
        self
    }
}

impl RenderOnce for Hovering {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let fade = HoverFade::new(&self.id, window, cx);
        let a = if self.forced { 1.0 } else { fade.amount(window, cx) };
        let look = self.look;
        let el = match self.press {
            Some((radius, press)) => {
                let focus = own_focus(&self.id, window, cx);
                as_button(self.el, focus, radius, press, window, cx)
            }
            None => self.el,
        };
        el.when_some(look.bg, |el, (from, to)| el.bg(hsla(between(from, to, a))))
            .when_some(look.fg, |el, (from, to)| el.text_color(hsla(between(from, to, a))))
            .when_some(look.border, |el, (from, to)| el.border_color(hsla(between(from, to, a))))
            .map(|d| fade.track(d))
    }
}

/// `el` (with the id `id`, a square of `side` px, no `on_hover` of its own) grown by `scale`
/// about its centre under the pointer, eased; the row around it keeps its place. The menu's
/// colour swatches (`transform: scale(1.15)`).
///
/// gpui has no transform, so the element really grows: centred in a box that stays `side` px
/// square, out of which it hangs, and nothing measures it (#219). It used to keep its place with
/// a negative margin, which taffy counts wrong when it sizes a parent to its content (the margin
/// goes in as a negative flex fraction times the element's size): a grown swatch made its menu
/// 35 px narrower. A menu pushed in from the window's right edge then jumped 35 px away from the
/// pointer, the swatch shrank, the menu came back under it, and so on every frame.
#[derive(IntoElement)]
pub struct Grow {
    id: ElementId,
    el: Stateful<Div>,
    side: f32,
    scale: f32,
}

pub fn grow(id: impl Into<ElementId>, el: Stateful<Div>, side: f32, scale: f32) -> Grow {
    Grow { id: id.into(), el, side, scale }
}

impl RenderOnce for Grow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let fade = HoverFade::new(&self.id, window, cx);
        let size = self.side * (1.0 + (self.scale - 1.0) * fade.amount(window, cx));
        // Larger than its box, it hangs out of it evenly on every side.
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(self.side))
            .child(self.el.flex_none().size(px(size)).map(|d| fade.track(d)))
    }
}

/// An icon that turns between its rest and `angle` (radians), eased. The first frame shows it where
/// it is, unturned.
#[derive(IntoElement)]
pub struct Turn {
    id: ElementId,
    icon: Svg,
    turned: bool,
    angle: f32,
}

pub fn turn(id: impl Into<ElementId>, icon: Svg, turned: bool, angle: f32) -> Turn {
    Turn { id: id.into(), icon, turned, angle }
}

impl RenderOnce for Turn {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let to = if self.turned { 1.0 } else { 0.0 };
        let tween = window.use_keyed_state(self.id, cx, |_, _| Tween::at(to, Curve::EASE));
        let now = mono_ms();
        let ms = motion::ms(cx, HOVER_MS);
        let tween = tween.update(cx, |t, _| {
            t.retarget(to, now, ms);
            *t
        });
        if tween.moving(now) {
            window.request_animation_frame();
        }
        self.icon
            .with_transformation(Transformation::rotate(radians(self.angle * tween.value(now))))
    }
}

#[cfg(test)]
mod tests {
    use super::between;
    use trunkr_core::chrome::Rgba;

    #[test]
    fn between_starts_and_ends_on_the_two_colours() {
        let (a, b) = (Rgba::hex(0x202020), Rgba::hex(0x606060));
        assert_eq!(between(a, b, 0.0), a);
        assert_eq!(between(a, b, 1.0), b);
        assert_eq!(between(a, b, 0.5), Rgba::hex(0x404040));
        // Out of range is the nearer end.
        assert_eq!(between(a, b, 1.5), b);
        // From transparent: the colour stays, only its alpha grows.
        let half = between(Rgba::hexa(0, 0.0), b, 0.5);
        assert_eq!((half.r, half.g, half.b), (0x60, 0x60, 0x60));
        assert!((half.a - 0.5).abs() < 1e-6);
    }
}
