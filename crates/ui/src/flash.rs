//! A flash: the answer to what the user just did ("Copied", "Queued", "No room for another pane
//! here"). It looks like a tooltip beside the press it answers and goes after its reading time.
//! After a key it hangs under the top dialog, or under the window's home
//! ([`OverlayHost::set_home`]). What comes later than the click, or without one, is no flash.

use gpui::{AnimationExt, App, Bounds, Pixels, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;
use trunkr_core::timers::HoldClock;

use crate::motion::{self, Curve};
use crate::overlay::{OverlayHost, mono_ms};
use crate::popup::{Place, Popup};
use crate::{chrome, hsla, shadow, ui_font};

/// What a window's overlay layer keeps of its last flash.
pub(crate) struct Flash {
    pub text: SharedString,
    /// It says something was refused or failed: a dot in front, so it does not look like a success.
    pub refused: bool,
    /// The place it answers for.
    pub anchor: Bounds<Pixels>,
    pub clock: HoldClock,
    /// Counts flashes, so each one fades in anew.
    pub seq: usize,
}

impl Flash {
    pub fn showing(&self) -> bool {
        self.clock.visible(mono_ms())
    }

    /// It takes no mouse: the clicks and the wheel go to what lies under it.
    pub fn render(&self, cx: &App) -> impl IntoElement + use<> {
        let t = *chrome(cx);
        let id = SharedString::from(format!("flash-{}", self.seq));
        let fade = motion::animation(cx, tokens::FADE_MS, Curve::EASE_OUT);
        let dot = self.refused.then(|| {
            div()
                .flex_none()
                .size(px(7.0))
                .rounded_full()
                .bg(hsla(t.warning))
                .debug_selector(|| "flash-dot".into())
        });
        Popup::new(Place::Beside(self.anchor, 6.0)).child(
            div()
                .debug_selector(|| "flash".into())
                .flex()
                .items_center()
                .gap(px(8.0))
                .max_w(px(280.0))
                .px(px(10.0))
                .py(px(6.0))
                .bg(hsla(t.bg_elev))
                .border_1()
                .border_color(hsla(t.border))
                .rounded(crate::rpx(6.0))
                .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
                .font_family(ui_font())
                .text_size(px(tokens::UI_FONT_XS))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .text_color(hsla(t.text))
                .children(dot)
                // Shrinks below its text's width, so a long one wraps beside the dot.
                .child(div().min_w(px(0.0)).child(self.text.clone()))
                .with_animation(id, fade, |el, delta| el.opacity(delta)),
        )
    }
}

/// Says `text` where the user just pressed, for its reading time. One flash replaces the other.
pub fn flash(window: &Window, cx: &mut App, text: impl Into<SharedString>) {
    show(window, cx, text.into(), false, None);
}

/// [`flash`] for a refusal or a failure: with a dot in front.
pub fn flash_refused(window: &Window, cx: &mut App, text: impl Into<SharedString>) {
    show(window, cx, text.into(), true, None);
}

/// [`flash`] for `Ok`, [`flash_refused`] for `Err`.
pub fn flash_result(
    window: &Window,
    cx: &mut App,
    said: Result<impl Into<SharedString>, impl Into<SharedString>>,
) {
    match said {
        Ok(text) => flash(window, cx, text),
        Err(text) => flash_refused(window, cx, text),
    }
}

/// [`flash_result`] of a control that is away from the panes: after a key it hangs under `by`,
/// not under the window's home.
pub fn flash_by(
    window: &Window,
    cx: &mut App,
    by: Bounds<Pixels>,
    said: Result<impl Into<SharedString>, impl Into<SharedString>>,
) {
    match said {
        Ok(text) => show(window, cx, text.into(), false, Some(by)),
        Err(text) => show(window, cx, text.into(), true, Some(by)),
    }
}

/// [`flash`] under `at`, wherever the last press was: for what took so long that the mouse is
/// somewhere else by now.
pub fn flash_at(window: &Window, cx: &mut App, at: Bounds<Pixels>, text: impl Into<SharedString>) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| h.show_flash_at(text.into(), false, at, cx));
    }
}

fn show(
    window: &Window,
    cx: &mut App,
    text: SharedString,
    refused: bool,
    by: Option<Bounds<Pixels>>,
) {
    if let Some(host) = OverlayHost::for_window(window, cx) {
        host.update(cx, |h, cx| h.show_flash(text, refused, by, window, cx));
    }
}
