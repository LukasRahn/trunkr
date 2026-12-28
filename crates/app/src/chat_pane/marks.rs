//! The one stroke of a chat: a turn is a short line, as long as it took, whose colour says how it
//! went. The end of an answer, the rail and the bars of the plan all draw it.

use gpui::{Div, IntoElement, Styled, canvas, div, point, px};
use trunkr_chat::model::Outcome;
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_ui::hsla;

/// A stroke's thickness.
pub(super) const THICK: f32 = 2.0;
/// A wait for the user under this is none worth a word.
pub(super) const WAITED: u64 = 60_000;

/// How long a stroke is for a turn of `ms`: a minute is easily told from ten, an hour is the most.
pub(super) fn length(ms: Option<u64>) -> f32 {
    let Some(ms) = ms else { return 4.0 };
    let s = ms as f32 / 1000.0;
    4.0 + 24.0 * ((1.0 + s / 6.0).ln() / 601_f32.ln()).min(1.0)
}

/// How a turn went, the most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mood {
    Failed,
    Waited,
    Changed,
    Plain,
}

impl Mood {
    pub(super) fn of(outcome: Option<Outcome>, waited: u64, changed: bool) -> Mood {
        match outcome {
            Some(Outcome::Failed) => Mood::Failed,
            _ if waited >= WAITED => Mood::Waited,
            _ if changed => Mood::Changed,
            _ => Mood::Plain,
        }
    }

    pub(super) fn colour(self, t: &ChromeTheme) -> Rgba {
        match self {
            Mood::Failed => t.danger.visible_on(t.bg),
            Mood::Waited => t.warning.visible_on(t.bg),
            Mood::Changed => t.text,
            Mood::Plain => t.text_faint.with_alpha(0.6),
        }
    }
}

pub(super) fn stroke(ms: Option<u64>, colour: Rgba) -> Div {
    div().flex_none().w(px(length(ms))).h(px(THICK)).rounded(trunkr_ui::rpx(1.0)).bg(hsla(colour))
}

/// A circle of 16 px, filled along its line up to `part` (0 to 1).
pub(super) fn ring(part: f32, colour: Rgba, track: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (centre, r) = (bounds.center(), 6.5_f32);
            let at = |part: f32| {
                let turn = part * std::f32::consts::TAU;
                point(centre.x + px(r * turn.sin()), centre.y - px(r * turn.cos()))
            };
            let mut arc = |to: f32, colour: Rgba| {
                let mut path = gpui::PathBuilder::stroke(px(THICK));
                path.move_to(at(0.0));
                // Two arcs: one alone cannot be a whole circle.
                for end in [to / 2.0, to] {
                    path.arc_to(point(px(r), px(r)), px(0.0), false, true, at(end));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, hsla(colour));
                }
            };
            arc(1.0, track);
            if part > 0.0 {
                arc(part.clamp(0.02, 1.0), colour);
            }
        },
    )
    .size(px(16.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a turn took longer THEN its stroke is longer, up to an hour.
    #[test]
    fn a_stroke_is_as_long_as_its_turn() {
        let all: Vec<f32> =
            [0, 8, 48, 112, 370, 1260, 3600, 90_000].map(|s| length(Some(s * 1000))).to_vec();
        assert!(all.windows(2).all(|w| w[0] <= w[1]), "{all:?}");
        assert_eq!((all[0], all[6].round(), all[7]), (4.0, 28.0, 28.0));
        assert!((all[3] - 15.0).abs() < 0.6, "{all:?}");
    }

    #[test]
    fn what_went_wrong_leads() {
        assert_eq!(Mood::of(Some(Outcome::Failed), WAITED, true), Mood::Failed);
        assert_eq!(Mood::of(Some(Outcome::Done), WAITED, true), Mood::Waited);
        assert_eq!(Mood::of(Some(Outcome::Done), 0, true), Mood::Changed);
        assert_eq!(Mood::of(None, 0, false), Mood::Plain);
    }
}
