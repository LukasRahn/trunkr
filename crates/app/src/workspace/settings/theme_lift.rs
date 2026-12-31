//! A theme's tile under the pointer: it comes up a little from the page, and what is behind it lights
//! up in the colour of the theme the pointer is on, in and out as every hover does.

use gpui::{AnyElement, App, BoxShadow, Corners, Pixels, Window, div, point, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, Rgba};

use trunkr_ui::{HoverFade, hsla, motion};

/// How far a tile comes up.
const UP: f32 = 3.0;
/// How strong its light is, and how soft.
const LIGHT: f32 = 0.55;
const SOFT: f32 = 18.0;

/// One theme of a tile: its small window, the light it gives, and the corners it has there.
pub(super) struct Side {
    pub(super) window: AnyElement,
    pub(super) light: Rgba,
    pub(super) corners: Corners<Pixels>,
}

/// The small windows of a tile beside each other, which come up as one.
#[derive(IntoElement)]
pub(super) struct Lift {
    pub(super) id: gpui::SharedString,
    pub(super) sides: Vec<Side>,
}

/// What a theme of the colours `c` lights a page of the colours `page` with: its accent, but a light
/// one's is a dark colour, and in the dark it is its day that shines.
pub(super) fn light_of(c: &ChromeTheme, page: &ChromeTheme) -> Rgba {
    if c.is_light() && !page.is_light() { c.ground } else { c.accent }
}

impl RenderOnce for Lift {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Lift { id, sides } = self;
        let whole = (id.clone(), sides.len()).into();
        let fade = HoverFade::new(&whole, window, cx);
        // Without motion it is lit and stays where it is.
        let up = if motion::moving(cx) { UP * fade.amount(window, cx) } else { 0.0 };
        let (mut lights, mut windows) = (Vec::new(), Vec::new());
        for (i, side) in sides.into_iter().enumerate() {
            let id = (id.clone(), i).into();
            let fade = HoverFade::new(&id, window, cx);
            let lit = fade.amount(window, cx);
            let light = BoxShadow {
                color: hsla(side.light.with_alpha(LIGHT * lit)),
                offset: point(px(0.0), px(UP)),
                blur_radius: px(SOFT),
                spread_radius: px(0.0),
                inset: false,
            };
            // Behind all of the tile, so none falls on the side beside it.
            lights.push(super::theme_tiles::with_corners(
                div().flex_1().h_full().when(lit > 0.0, |d| d.shadow(vec![light])),
                side.corners,
            ));
            windows.push(fade.track(div().id(id).flex_1().min_w(px(0.0))).child(side.window));
        }
        // The pointer meets the place, not what moves in it: at its lower edge it would come and go.
        fade.track(div().id(whole)).child(
            div()
                .relative()
                .top(px(-up))
                .child(div().absolute().inset_0().flex().children(lights))
                .child(div().relative().flex().children(windows)),
        )
    }
}
