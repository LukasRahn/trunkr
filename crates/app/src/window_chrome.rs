//! A window without the system's frame, as all of Electron's are (`titleBarStyle: 'hidden'`):
//! the app draws its own title bar, which moves the window, and on Windows the minimize,
//! maximize and close buttons over its right end. The main window, a torn-off pane, SFTP and the
//! office share it.

use gpui::{
    Div, SharedString, TitlebarOptions, Window, WindowControlArea, div, point, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_ui::hsla;

use crate::icons::{self, icon};

/// The title bar's height, which is also the native window controls' in Electron.
pub const TITLE_BAR_HEIGHT: f32 = manifold_core::window_layout::HEADER_HEIGHT;
/// One window button: Windows' caption button width.
pub const WINDOW_BUTTON_WIDTH: f32 = 46.0;
/// The close button under the mouse, as Windows draws it.
const CLOSE_HOVER: u32 = 0xe81123;

/// The options of a window whose title bar is the app's: the system's title only names it in
/// the taskbar, and macOS keeps its traffic lights, centred in the 40 px bar.
pub fn titlebar(title: impl Into<SharedString>) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: true,
        traffic_light_position: Some(point(px(14.0), px(13.0))),
    }
}

/// The room a title bar leaves at its ends for the system's buttons: macOS's traffic lights at
/// the left, Windows' buttons ([`window_buttons`]) at the right. `(left, right)` in pixels, with
/// `pad` where there are none.
pub fn insets(pad: f32) -> (f32, f32) {
    if cfg!(target_os = "macos") {
        (78.0, pad)
    } else if cfg!(windows) {
        (pad, 3.0 * WINDOW_BUTTON_WIDTH)
    } else {
        (pad, pad)
    }
}

/// Minimize, maximize/restore and close, as Windows draws them over Electron's title bar: in the
/// dim text colour on the ground (`theme.ts` sends that pair). The OS acts on them (gpui answers
/// its hit test with the area), Snap Layouts on the maximize button included. Drawn last, over
/// everything, at the window's top right.
pub fn window_buttons(window: &Window, t: &ChromeTheme) -> Option<Div> {
    if !cfg!(windows) {
        return None;
    }
    let symbol = t.text_dim;
    let button = |id: &'static str, area, glyph: &'static [u8], hover: Rgba, glyph_hover: Rgba| {
        div()
            .id(id)
            .group(id)
            .occlude()
            .window_control_area(area)
            .flex()
            .items_center()
            .justify_center()
            .w(px(WINDOW_BUTTON_WIDTH))
            .h_full()
            .hover(|s| s.bg(hsla(hover)))
            .child(
                icon(glyph, 10.0)
                    .text_color(hsla(symbol))
                    .group_hover(id, |s| s.text_color(hsla(glyph_hover))),
            )
    };
    let tint = symbol.with_alpha(0.1);
    let maximize =
        if window.is_maximized() { icons::RESTORE_WINDOW } else { icons::MAXIMIZE_WINDOW };
    Some(
        div()
            .absolute()
            .top(px(0.0))
            .right(px(0.0))
            .h(px(TITLE_BAR_HEIGHT))
            .flex()
            .child(button("minimize", WindowControlArea::Min, icons::MINIMIZE_WINDOW, tint, symbol))
            .child(button("maximize", WindowControlArea::Max, maximize, tint, symbol))
            .child(button(
                "close-window",
                WindowControlArea::Close,
                icons::CLOSE_WINDOW,
                Rgba::hex(CLOSE_HOVER),
                Rgba::hex(0xffffff),
            )),
    )
}

/// A title bar's strip that moves the window: `height` tall (one pixel more than the buttons
/// when it has a line under it, so the line runs on below them), the ground's colour so it meets
/// the buttons without a seam, with room left at its ends ([`insets`]). What is clicked in it
/// must `occlude()`, or the click moves the window instead.
pub fn drag_bar(t: &ChromeTheme, height: f32, pad: f32) -> Div {
    let (left, right) = insets(pad);
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(height))
        .pl(px(left))
        .pr(px(right))
        .bg(hsla(t.ground))
        .window_control_area(WindowControlArea::Drag)
}
