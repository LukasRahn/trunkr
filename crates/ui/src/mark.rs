//! A state's mark and badge (#752): one shape per state wherever an agent's state shows, so the
//! states read apart without their colours too. Which state takes which shape is the caller's.

use gpui::{AnyElement, Div, FontWeight, div, prelude::*, px, svg};
use manifold_core::chrome::{Rgba, tokens};

use crate::hsla;

/// The shapes a mark comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkShape {
    /// Filled: finished, or a plain colour dot.
    Dot,
    /// Hollow: at rest.
    Ring,
    /// Three quarters of a ring, still: at work.
    Arc,
    /// A dot in a ring: waits on the user.
    Target,
    /// A small square: ended.
    Square,
}

impl MarkShape {
    /// Whether a turn shows on it: the round shapes look the same at any turn, and the square is
    /// left as it is.
    pub fn turns(self) -> bool {
        self == Self::Arc
    }
}

/// The colour a mark in `colour` is drawn in over the opaque `ground` it sits on: the thin
/// outlines (arc, ring, target) moved as far as 3:1, so they stand out on the light themes too
/// (#773) and an idle grey stays apart from the quiet ring on the dark ones; the filled dot and
/// square keep the state's colour.
pub fn mark_colour(shape: MarkShape, colour: Rgba, ground: Rgba) -> Rgba {
    match shape {
        MarkShape::Arc | MarkShape::Ring | MarkShape::Target => colour.visible_on(ground),
        MarkShape::Dot | MarkShape::Square => colour,
    }
}

/// A mark `size` px square in `colour`, on the opaque `ground` it sits on ([`mark_colour`]).
pub fn mark(shape: MarkShape, colour: Rgba, ground: Rgba, size: f32) -> AnyElement {
    let c = hsla(mark_colour(shape, colour, ground));
    let base = div().flex_none().size(px(size));
    match shape {
        MarkShape::Dot => base.rounded_full().bg(c).into_any_element(),
        MarkShape::Ring => base.rounded_full().border_1().border_color(c).into_any_element(),
        MarkShape::Arc => svg()
            .data(crate::motion::SPINNER)
            .flex_none()
            .size(px(size))
            .text_color(c)
            .into_any_element(),
        MarkShape::Target => base
            .rounded_full()
            .border_1()
            .border_color(c)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px((size - 4.0).max(2.0))).rounded_full().bg(c))
            .into_any_element(),
        // Not the theme's radius: a large one would round the square into the dot (#752).
        MarkShape::Square => base.rounded(px(1.5)).bg(c).into_any_element(),
    }
}

/// A mark as [`mark`] draws it, turned by `turn` radians where that shows
/// ([`MarkShape::turns`]; a mod's `spin`, #1021).
pub fn mark_turned(
    shape: MarkShape,
    colour: Rgba,
    ground: Rgba,
    size: f32,
    turn: f32,
) -> AnyElement {
    if !shape.turns() || turn == 0.0 {
        return mark(shape, colour, ground, size);
    }
    svg()
        .data(crate::motion::SPINNER)
        .flex_none()
        .size(px(size))
        .text_color(hsla(mark_colour(shape, colour, ground)))
        .with_transformation(gpui::Transformation::rotate(gpui::radians(turn)))
        .into_any_element()
}

/// A badge's fill and words over `ground`: `colour` at 15 %, and the words in `colour` moved as
/// far as that fill needs to read them (the light themes).
pub fn badge_colours(colour: Rgba, ground: Rgba) -> (Rgba, Rgba) {
    let fill = colour.with_alpha(0.15).over(ground);
    (fill, colour.readable_on(fill))
}

/// The badge of a state that waits on the user ("Needs input"): its words, the caller's child, in
/// `colour` on a faint fill of it over `ground`, the row's own.
pub fn badge(colour: Rgba, ground: Rgba) -> Div {
    let (fill, words) = badge_colours(colour, ground);
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(16.0))
        .px(px(5.0))
        .rounded(crate::rpx(4.0))
        .bg(hsla(fill))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(words))
        .whitespace_nowrap()
}

#[cfg(test)]
mod tests {
    use super::{MarkShape, mark_colour};
    use manifold_core::chrome::Rgba;
    use manifold_core::contrast::{contrast_ratio, relative_luminance};
    use manifold_core::palette::{Rgb, ThemeId};

    const OUTLINES: [MarkShape; 3] = [MarkShape::Arc, MarkShape::Ring, MarkShape::Target];
    /// Pulse's state colours (`manifold_pulse::Status::color`, `APPROVAL_COLOR`): working, needs
    /// you, done, idle, ended, needs approval.
    const STATES: [u32; 6] = [0x5fa3a3, 0xd9b06c, 0x6c9ed9, 0x6e6e6e, 0xc96e6e, 0xe0863a];

    fn ratio(a: Rgba, b: Rgba) -> f64 {
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        contrast_ratio(lum(a), lum(b))
    }

    #[test]
    fn outline_marks_stand_out_on_every_ground_of_every_theme() {
        for theme in ThemeId::ALL {
            let t = theme.chrome();
            for ground in [t.bg, t.bg_active, t.bg_elev, t.ground] {
                for c in STATES.map(Rgba::hex) {
                    for shape in OUTLINES {
                        let drawn = mark_colour(shape, c, ground);
                        assert!(
                            ratio(drawn, ground) >= 3.0,
                            "{theme:?} {shape:?} {c:?} on {ground:?}"
                        );
                    }
                }
            }
        }
    }

    /// On Graphite an idle agent's ring keeps a grey of its own: lifted to 3:1 only, it stays apart
    /// from a plain shell's quiet ring (`text_faint`), and its own shade where it has 3:1 already.
    #[test]
    fn an_idle_ring_stays_apart_from_the_quiet_one_on_graphite() {
        let t = ThemeId::Graphite.chrome();
        let idle = Rgba::hex(0x6e6e6e);
        for ground in [t.bg, t.bg_elev, t.bg_active] {
            let quiet = mark_colour(MarkShape::Ring, t.text_faint, ground);
            assert_ne!(mark_colour(MarkShape::Ring, idle, ground), quiet, "{ground:?}");
        }
        assert_eq!(mark_colour(MarkShape::Ring, idle, t.bg), idle);
    }

    #[test]
    fn filled_marks_keep_the_state_colour() {
        let light = ThemeId::Light.chrome().bg;
        for c in STATES.map(Rgba::hex) {
            assert_eq!(mark_colour(MarkShape::Dot, c, light), c);
            assert_eq!(mark_colour(MarkShape::Square, c, light), c);
        }
    }
}
