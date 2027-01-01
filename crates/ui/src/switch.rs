//! The on/off switch (#580): a track with a knob, on the right of a Settings row. Its colours come
//! from `ChromeTheme::switch_colors`. It is round whatever corners a theme has: in a box of two halves
//! nothing says which one is the knob. A Tab stop that Enter or Space flips, like the buttons.

use std::rc::Rc;

use gpui::{App, ElementId, Window, div, prelude::*, px};

use crate::button::{CONTEXT, Press, own_focus};
use crate::{ForcedState, chrome, focus_ring, focus_visible, hsla};

type Toggle = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

const TRACK_W: f32 = 30.0;
const TRACK_H: f32 = 18.0;
const KNOB: f32 = 14.0;

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    on: bool,
    disabled: bool,
    force: ForcedState,
    on_toggle: Option<Toggle>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, on: bool) -> Self {
        Switch { id: id.into(), on, disabled: false, force: ForcedState::None, on_toggle: None }
    }

    /// Greyed out, no clicks, no Tab stop: a row whose switch above it is off.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn force(mut self, force: ForcedState) -> Self {
        self.force = force;
        self
    }

    /// Called with the new state.
    pub fn on_toggle(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let on = self.on;
        let (track, knob, edge) = t.switch_colors(on);
        // Inside its edge.
        let pad = (TRACK_H - KNOB) / 2.0 - 1.0;
        let body = div()
            .id(self.id.clone())
            .flex_none()
            .relative()
            .w(px(TRACK_W))
            .h(px(TRACK_H))
            .rounded_full()
            .bg(hsla(track))
            .border_1()
            .border_color(hsla(edge))
            .child(
                div()
                    .absolute()
                    .top(px(pad))
                    .left(px(if on { TRACK_W - KNOB - 2.0 - pad } else { pad }))
                    .size(px(KNOB))
                    .rounded_full()
                    .bg(hsla(knob)),
            );
        let focus = own_focus(&self.id, window, cx);
        // Disabled, it keeps its focus node (no Tab stop), as a button does: a switch turned off
        // under the keyboard leaves the keys in its dialog.
        if self.disabled {
            return body.track_focus(&focus.tab_stop(false)).opacity(0.5);
        }
        let ringed = self.force == ForcedState::Focus || focus_visible(&focus, window);
        let (click, press) = (self.on_toggle.clone(), self.on_toggle);
        body.key_context(CONTEXT)
            .track_focus(&focus)
            .cursor_pointer()
            .when(ringed, |d| d.child(focus_ring(TRACK_H / 2.0, 0.0, &t).rounded_full()))
            .on_click(move |_, window, cx| {
                if let Some(toggle) = &click {
                    toggle(&!on, window, cx);
                }
            })
            .on_action(move |_: &Press, window, cx| {
                if let Some(toggle) = &press {
                    toggle(&!on, window, cx);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};
    use trunkr_core::theme_style::Style;

    struct Two;

    impl Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let focused = Switch::new("off", false).force(ForcedState::Focus);
            div().flex().gap(px(8.0)).child(Switch::new("on", true)).child(focused)
        }
    }

    /// WHEN a theme has square corners THEN a switch is round all the same, its focus ring too: the
    /// knob is seen as one.
    #[gpui::test]
    fn a_switch_is_round_in_a_theme_with_square_corners(cx: &mut TestAppContext) {
        crate::set_style(&Style { radius: Some(0.0), ..Style::default() }, None);
        let (_, cx) = cx.add_window_view(|_, _| Two);
        cx.run_until_parked();
        let round = cx.update(|window, _| {
            let scale = window.scale_factor();
            let round = |q: &gpui::Quad| {
                let (high, corner) = (q.bounds.size.height, q.corner_radii.top_left);
                (high.as_f32() / scale, corner.as_f32() * 2.0 >= high.as_f32())
            };
            window.drawn_scene().quads.iter().map(round).collect::<Vec<_>>()
        });
        crate::set_style(&Style::default(), None);
        let of = |high: f32| round.iter().filter(move |(h, _)| *h == high);
        assert!(of(TRACK_H).count() >= 2 && of(KNOB).count() == 2, "{round:?}");
        assert!(round.iter().all(|(_, is)| *is), "{round:?}");
    }
}
