//! A state's mark (#752): one shape per state wherever an agent's state shows, so the states read
//! apart without their colours too. Which state takes which shape is the caller's.

use gpui::{AnyElement, div, prelude::*, px, svg};
use trunkr_core::chrome::Rgba;

use crate::hsla;

/// The shapes a mark comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkShape {
    /// Filled: finished, or a plain colour dot.
    Dot,
    /// Three quarters of a ring, still: at work.
    Arc,
    /// A dot in a ring: waits on the user.
    Target,
    /// A small square: ended.
    Square,
}

/// The colour a mark in `colour` is drawn in over the opaque `ground` it sits on: the thin
/// outlines (arc, target) moved as far as 3:1, so they stand out on the light themes too (#773);
/// the filled dot and square keep the state's colour.
pub fn mark_colour(shape: MarkShape, colour: Rgba, ground: Rgba) -> Rgba {
    match shape {
        MarkShape::Arc | MarkShape::Target => colour.visible_on(ground),
        MarkShape::Dot | MarkShape::Square => colour,
    }
}

/// A mark `size` px square in `colour`, on the opaque `ground` it sits on ([`mark_colour`]).
pub fn mark(shape: MarkShape, colour: Rgba, ground: Rgba, size: f32) -> AnyElement {
    let c = hsla(mark_colour(shape, colour, ground));
    let base = div().flex_none().size(px(size));
    match shape {
        MarkShape::Dot => base.rounded_full().bg(c).into_any_element(),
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

#[cfg(test)]
mod tests {
    use super::{MarkShape, mark_colour};
    use trunkr_core::chrome::Rgba;
    use trunkr_core::contrast::{contrast_ratio, relative_luminance};
    use trunkr_core::palette::{Rgb, ThemeId};
    use trunkr_core::theme_file::STATE_DEFAULTS as STATES;

    const OUTLINES: [MarkShape; 2] = [MarkShape::Arc, MarkShape::Target];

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

    #[test]
    fn filled_marks_keep_the_state_colour() {
        let light = ThemeId::Light.chrome().bg;
        for c in STATES.map(Rgba::hex) {
            assert_eq!(mark_colour(MarkShape::Dot, c, light), c);
            assert_eq!(mark_colour(MarkShape::Square, c, light), c);
        }
    }
}
