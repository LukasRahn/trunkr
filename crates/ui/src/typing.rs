//! Where the user types: the lines around the caret of the field or terminal that has the
//! keyboard, so what comes up unasked can keep clear of them.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{App, Bounds, FocusHandle, Global, Pixels, WeakFocusHandle, Window, WindowId, point};

/// How many lines count as typed in, above the caret's own (a wrapped command, a composer of a few
/// lines) and below it (the hints and completions a program puts there).
const ABOVE: f32 = 3.0;
const BELOW: f32 = 2.0;

/// Per window what noted its caret last, and the lines around it.
#[derive(Default)]
pub(crate) struct Noted(RefCell<HashMap<WindowId, (WeakFocusHandle, Bounds<Pixels>)>>);

impl Global for Noted {}

/// `field`, drawn now with its caret at `caret`, takes the window's keys while `focus` has them.
/// Called as it paints; a field without the keyboard notes nothing.
pub fn note_typing(
    focus: &FocusHandle,
    field: Bounds<Pixels>,
    caret: Bounds<Pixels>,
    window: &Window,
    cx: &App,
) {
    let Some(noted) = cx.try_global::<Noted>().filter(|_| focus.is_focused(window)) else { return };
    let line = caret.size.height;
    let lines = Bounds::from_corners(
        point(field.left(), caret.top() - line * ABOVE),
        point(field.right(), caret.bottom() + line * BELOW),
    );
    let lines = lines.intersect(&field);
    noted.0.borrow_mut().insert(window.window_handle().window_id(), (focus.downgrade(), lines));
}

/// Where the user types in `window`, as last drawn; `None` while no field of it has the keyboard.
pub fn typing_at(window: &Window, cx: &App) -> Option<Bounds<Pixels>> {
    let noted = cx.try_global::<Noted>()?.0.borrow();
    let (focus, lines) = noted.get(&window.window_handle().window_id())?;
    let focused = focus.upgrade().is_some_and(|focus| focus.is_focused(window));
    (focused && !lines.is_empty()).then_some(*lines)
}
