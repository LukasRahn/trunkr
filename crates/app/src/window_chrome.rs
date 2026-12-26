//! A window without the system's frame: the app draws its own title bar, which moves the window,
//! and on Windows the minimize, maximize and close buttons over its right end. The main window, a
//! torn-off pane and SFTP share it. On Linux the desktop draws the frame; one that draws none
//! (GNOME under Wayland) gets those buttons too, and edges that resize the window.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, CursorStyle, Decorations, Div, MouseButton, MouseDownEvent, MouseMoveEvent,
    ResizeEdge, SharedString, Tiling, TitlebarOptions, Window, WindowControlArea, div, point,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_ui::{Tip, hsla};

use crate::icons::{self, icon};

/// The title bar's height, the window buttons' too.
pub const TITLE_BAR_HEIGHT: f32 = trunkr_core::window_layout::HEADER_HEIGHT;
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

/// Which of the window's edges lie at the screen's or another window's, on Linux where the
/// desktop draws no frame around the window; `None` everywhere else.
fn bare(window: &Window) -> Option<Tiling> {
    match window.window_decorations() {
        Decorations::Client { tiling } if cfg!(target_os = "linux") => Some(tiling),
        _ => None,
    }
}

/// The room a title bar leaves at its ends for the window's buttons: macOS's traffic lights at
/// the left, ours ([`frame`]) at the right. `(left, right)` in pixels, with `pad` where there are
/// none.
pub fn insets(pad: f32, window: &Window) -> (f32, f32) {
    if cfg!(target_os = "macos") {
        (78.0, pad)
    } else if cfg!(windows) || bare(window).is_some() {
        (pad, 3.0 * WINDOW_BUTTON_WIDTH)
    } else {
        (pad, pad)
    }
}

/// `element` moves the window. On Windows the OS does it (gpui answers its hit test with the
/// area); on Linux the desktop is asked to, which also maximizes on a double click and shows the
/// window's menu on a right click.
pub fn moves_window<E: InteractiveElement>(element: E) -> E {
    thread_local! {
        /// The button went down on such an element and the pointer has not moved since. Asked for
        /// at once, the desktop would take the pointer, and with it a double click.
        static HELD: Cell<bool> = const { Cell::new(false) };
    }
    let element = element.window_control_area(WindowControlArea::Drag);
    if !cfg!(target_os = "linux") {
        return element;
    }
    element
        .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, cx| {
            HELD.set(event.click_count == 1);
            if event.click_count == 2 {
                window.zoom_window();
                // One such element may lie in another.
                cx.stop_propagation();
            }
        })
        .on_mouse_move(|event: &MouseMoveEvent, window, _| {
            if HELD.take() && event.dragging() {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |event: &MouseDownEvent, window, cx| {
            window.show_window_menu(event.position);
            cx.stop_propagation();
        })
}

/// What a window draws of its frame, last, over everything: its buttons, and on Linux its edges.
/// `close` is asked as the platform asks for a click on its own ×: `false` keeps the window.
/// `closes`: what that × does on hover, where it is not the plain end of the window.
pub fn frame(
    window: &Window,
    t: &ChromeTheme,
    closes: Option<&'static str>,
    close: impl Fn(&mut Window, &mut App) -> bool + 'static,
) -> Vec<AnyElement> {
    let bare = bare(window);
    let mut frame = Vec::new();
    if cfg!(windows) || bare.is_some() {
        frame.push(window_buttons(window, t, closes, Rc::new(close)).into_any_element());
    }
    if let Some(tiling) = bare.filter(|_| !window.is_maximized() && !window.is_fullscreen()) {
        frame.push(resize_edges(tiling, t).into_any_element());
    }
    frame
}

/// A line around the window and, over it, the strips that resize it: the sides, then the corners.
/// A side at the screen's edge has none.
fn resize_edges(tiling: Tiling, t: &ChromeTheme) -> Div {
    /// How far a side's strip and a corner's reach into the window.
    const SIDE: f32 = 5.0;
    const CORNER: f32 = 12.0;
    let strip = |edge: ResizeEdge, cursor| {
        div().absolute().occlude().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_: &MouseDownEvent, window, cx| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            },
        )
    };
    let (zero, side, corner) = (px(0.0), px(SIDE), px(CORNER));
    let (top, bottom) = (!tiling.top, !tiling.bottom);
    let (left, right) = (!tiling.left, !tiling.right);
    let (up_down, left_right) = (CursorStyle::ResizeUpDown, CursorStyle::ResizeLeftRight);
    let (falling, rising) =
        (CursorStyle::ResizeUpLeftDownRight, CursorStyle::ResizeUpRightDownLeft);
    div()
        .absolute()
        .top(zero)
        .left(zero)
        .size_full()
        .border_1()
        .border_color(hsla(t.border))
        .when(top, |d| d.child(strip(ResizeEdge::Top, up_down).top(zero).w_full().h(side)))
        .when(bottom, |d| d.child(strip(ResizeEdge::Bottom, up_down).bottom(zero).w_full().h(side)))
        .when(left, |d| d.child(strip(ResizeEdge::Left, left_right).left(zero).h_full().w(side)))
        .when(right, |d| d.child(strip(ResizeEdge::Right, left_right).right(zero).h_full().w(side)))
        .when(top && left, |d| {
            d.child(strip(ResizeEdge::TopLeft, falling).top(zero).left(zero).size(corner))
        })
        .when(top && right, |d| {
            d.child(strip(ResizeEdge::TopRight, rising).top(zero).right(zero).size(corner))
        })
        .when(bottom && left, |d| {
            d.child(strip(ResizeEdge::BottomLeft, rising).bottom(zero).left(zero).size(corner))
        })
        .when(bottom && right, |d| {
            d.child(strip(ResizeEdge::BottomRight, falling).bottom(zero).right(zero).size(corner))
        })
}

/// Minimize, maximize/restore and close, in the dim text colour on the ground, at the window's top
/// right. On Windows the OS acts on them (gpui answers its hit test with the area), Snap Layouts
/// on the maximize button included; on Linux a click does.
fn window_buttons(
    window: &Window,
    t: &ChromeTheme,
    closes: Option<&'static str>,
    close: Rc<impl Fn(&mut Window, &mut App) -> bool + 'static>,
) -> Div {
    let symbol = t.text_dim;
    let button = |id: &'static str, area, glyph: &'static [u8], hover: Rgba, glyph_hover: Rgba| {
        let close = close.clone();
        div()
            .id(id)
            .group(id)
            .occlude()
            .window_control_area(area)
            .when(!cfg!(windows), |d| {
                d.on_click(move |_, window, cx| match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Max => window.zoom_window(),
                    WindowControlArea::Drag => {}
                    WindowControlArea::Close => {
                        if close(window, cx) {
                            window.remove_window();
                        }
                    }
                })
            })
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
    div()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .h(px(TITLE_BAR_HEIGHT))
        .flex()
        .child(button("minimize", WindowControlArea::Min, icons::MINIMIZE_WINDOW, tint, symbol))
        .child(button("maximize", WindowControlArea::Max, maximize, tint, symbol))
        .child(
            button(
                "close-window",
                WindowControlArea::Close,
                icons::CLOSE_WINDOW,
                Rgba::hex(CLOSE_HOVER),
                Rgba::hex(0xffffff),
            )
            .children(closes.map(|says| {
                let whole = div().size_full();
                div()
                    .absolute()
                    .inset_0()
                    .child(Tip::new("close-window-tip", says, whole).size_full())
            })),
        )
}

/// A title bar's strip that moves the window: `height` tall (one pixel more than the buttons
/// when it has a line under it, so the line runs on below them), the ground's colour so it meets
/// the buttons without a seam, with room left at its ends ([`insets`]). What is clicked in it
/// must `occlude()`, or the click moves the window instead.
pub fn drag_bar(t: &ChromeTheme, height: f32, pad: f32, window: &Window) -> Div {
    let (left, right) = insets(pad, window);
    let bar = div().flex().flex_none().items_center().h(px(height));
    moves_window(bar.pl(px(left)).pr(px(right)).bg(hsla(t.ground)))
}
