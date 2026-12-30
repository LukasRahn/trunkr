//! The boot screen: the mark, the name, a line and a bar that slides without pretending to measure
//! anything. It covers the window until the first shell prints (the window can be moved by it
//! meanwhile), then fades out, and the clicks go to what shows through. While nothing may move
//! (`trunkr_ui::motion`) the bar is full and still and the screen goes at once.

use gpui::{AnimationExt, AnyElement, App, FontWeight, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::hsla;
use trunkr_ui::motion::{self, Curve};

use crate::icons::mark;

const BAR_WIDTH: f32 = 190.0;
/// The sliding part: 40 % of the bar, from 105 % of itself left of it to 255 % right.
const SLIDER_WIDTH: f32 = BAR_WIDTH * 0.4;
const SLIDE_FROM: f32 = -1.05 * SLIDER_WIDTH;
const SLIDE_TO: f32 = 2.55 * SLIDER_WIDTH;

/// How long the screen takes to fade out.
const FADE_MS: u64 = 220;

pub(super) fn screen(t: &ChromeTheme, fading: bool, cx: &App) -> AnyElement {
    let slider =
        div().absolute().top(px(0.0)).h_full().rounded(trunkr_ui::rpx(2.0)).bg(hsla(t.text_dim));
    let slider = if motion::moving(cx) {
        slider
            .w(px(SLIDER_WIDTH))
            .with_animation(
                "boot-slide",
                motion::animation(cx, 1100, Curve::EASE_IN_OUT).repeat(),
                |slider, d| slider.left(px(SLIDE_FROM + (SLIDE_TO - SLIDE_FROM) * d)),
            )
            .into_any_element()
    } else {
        slider.left(px(0.0)).w_full().into_any_element()
    };
    let screen = div()
        .when(!fading, |screen| crate::window_chrome::moves_window(screen.occlude()))
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.0))
        .bg(hsla(t.ground))
        // With the light the theme has in it, so what comes is the same window.
        .children(crate::ground::cover(cx))
        .text_color(hsla(t.text))
        .child(mark(48.0))
        .child(
            div()
                .text_size(px(tokens::UI_FONT_LG))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Trunkr"),
        )
        .child(
            div()
                .min_h(px(15.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child("Starting…"),
        )
        .child(
            div()
                .relative()
                .w(px(BAR_WIDTH))
                .h(px(3.0))
                .rounded(trunkr_ui::rpx(2.0))
                .bg(hsla(t.border))
                .overflow_hidden()
                .child(slider),
        );
    if fading {
        screen
            .with_animation(
                "boot-fade",
                motion::animation(cx, FADE_MS, Curve::EASE),
                |screen, d| screen.opacity(1.0 - d),
            )
            .into_any_element()
    } else {
        screen.into_any_element()
    }
}
