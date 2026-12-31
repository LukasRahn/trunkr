//! The keyboard where nothing is typed: the arrows in a list, and Tab among the controls of one
//! part of a window.

use std::cell::RefCell;

use gpui::{
    App, Bounds, Div, FocusHandle, InteractiveElement, KeyDownEvent, Keystroke, Pixels,
    WeakFocusHandle, Window, canvas, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};

use crate::{FocusNext, FocusPrev, TABBING, hsla, rpx};

/// What a key does in a list of rows that has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKey {
    Up,
    Down,
    First,
    Last,
    PageUp,
    PageDown,
    /// Unfolds the row, or goes to the first in it.
    In,
    /// Folds the row, or goes to the one it is in.
    Out,
    /// Does what a click on the row does.
    Open,
    Rename,
    Menu,
    /// Back to where the keyboard was.
    Leave,
}

impl RowKey {
    pub fn of(k: &Keystroke) -> Option<RowKey> {
        let m = k.modifiers;
        if k.key == "f10" && m.shift && !m.control && !m.alt && !m.platform {
            return Some(RowKey::Menu);
        }
        if m.modified() {
            return None;
        }
        Some(match k.key.as_str() {
            "up" => RowKey::Up,
            "down" => RowKey::Down,
            "home" => RowKey::First,
            "end" => RowKey::Last,
            "pageup" => RowKey::PageUp,
            "pagedown" => RowKey::PageDown,
            "right" => RowKey::In,
            "left" => RowKey::Out,
            "enter" | "space" => RowKey::Open,
            "f2" => RowKey::Rename,
            "menu" => RowKey::Menu,
            "escape" => RowKey::Leave,
            _ => return None,
        })
    }

    /// The row it goes to from row `at` of `len`, of which `page` show at once. `None` for a key
    /// that goes to no row, and in an empty list.
    pub fn to(self, at: Option<usize>, len: usize, page: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
        Some(match self {
            RowKey::Up => at.map_or(last, |at| at.saturating_sub(1)),
            RowKey::Down => at.map_or(0, |at| at + 1).min(last),
            RowKey::First => 0,
            RowKey::Last => last,
            RowKey::PageUp => at.map_or(0, |at| at.saturating_sub(page.max(1))),
            RowKey::PageDown => at.map_or(0, |at| at + page.max(1)).min(last),
            _ => return None,
        })
    }
}

/// The ring in the row the keys are at, a row's corners being of `radius`: inside its edge, as a
/// list cuts what stands out of it.
pub fn row_ring(radius: f32, t: &ChromeTheme) -> Div {
    list_ring(0, radius, t)
}

/// [`row_ring`] in row `row` of a list whose rows have one focus between them: the scroll area
/// around it follows from row to row.
pub fn list_ring(row: usize, radius: f32, t: &ChromeTheme) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(rpx(radius))
        .border(px(tokens::RING_WIDTH))
        .border_color(hsla(t.ring()))
        .child(keys_are_at(row))
}

/// Lies in row `row` of a list whose rows are picked from a field that keeps the keyboard: the scroll
/// area around it follows from row to row, as it does with a ring.
pub fn picked_row(row: usize) -> impl IntoElement {
    keys_are_at(row)
}

/// Tab and Shift+Tab walk the controls of `el`, which tracks `around` and has the key context
/// `context` (or none, ""), and come round at the ends: they never leave it. Where `around` is a Tab
/// stop itself, it is one of them.
pub fn tabbing_in<E: InteractiveElement>(el: E, context: &str, around: &FocusHandle) -> E {
    let (next, prev) = (around.clone(), around.clone());
    el.key_context(format!("{context} {TABBING}").as_str())
        .on_action(move |_: &FocusNext, window, cx| walk(&next, false, window, cx))
        .on_action(move |_: &FocusPrev, window, cx| walk(&prev, true, window, cx))
}

/// As [`tabbing_in`], and the arrows go with Tab: for a few buttons and rows, where no field and no
/// list has them for itself.
pub fn stepping_in<E: InteractiveElement>(el: E, around: &FocusHandle) -> E {
    let within = around.clone();
    tabbing_in(el, "", around).on_key_down(move |e: &KeyDownEvent, window, cx| {
        let backwards = match e.keystroke.key.as_str() {
            _ if e.keystroke.modifiers.modified() => return,
            "down" | "right" => false,
            "up" | "left" => true,
            _ => return,
        };
        cx.stop_propagation();
        walk(&within, backwards, window, cx);
    })
}

/// The keyboard into `around`: to its first control, or to itself without one.
pub fn go_into(around: &FocusHandle, window: &mut Window, cx: &mut App) {
    window.focus(around, cx);
    walk(around, false, window, cx);
}

thread_local! {
    /// The control with the keyboard, which row of it, and where that was drawn last.
    static AT_KEYS: RefCell<Option<Here>> = const { RefCell::new(None) };
}

pub(crate) type Here = ((WeakFocusHandle, usize), Bounds<Pixels>);

/// Lies in what shows where the keyboard is, so that the scroll area around it can bring it into
/// view ([`crate::ScrollArea`]).
pub(crate) fn keys_are_here() -> impl IntoElement {
    keys_are_at(0)
}

fn keys_are_at(row: usize) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let on = window.focused(cx).map(|focus| ((focus.downgrade(), row), bounds));
            AT_KEYS.replace(on);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// What [`keys_are_here`] said since the last call.
pub(crate) fn take_keys_at() -> Option<Here> {
    AT_KEYS.take()
}

pub(crate) fn put_keys_at(here: Option<Here>) {
    AT_KEYS.replace(here);
}

/// The focus to the next control inside `around`, `backwards` to the one before, and round at the
/// ends: what Tab does in [`tabbing_in`], for a view whose own Tab ends something first.
pub fn walk(around: &FocusHandle, backwards: bool, window: &mut Window, cx: &mut App) {
    if backwards {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    let inside = window.focused(cx).is_some_and(|now| now != *around || around.tab_stop);
    if inside && around.contains_focused(window, cx) {
        return;
    }
    let stops = stops(around, window, cx);
    let stop = if backwards { stops.last() } else { stops.first() };
    window.focus(stop.unwrap_or(around), cx);
}

/// Every control inside `around` in its order. It moves the focus to find them.
fn stops(around: &FocusHandle, window: &mut Window, cx: &mut App) -> Vec<FocusHandle> {
    let mut stops: Vec<_> = around.tab_stop.then(|| around.clone()).into_iter().collect();
    // From the area itself, the next stop is its first control.
    window.focus(around, cx);
    loop {
        window.focus_next(cx);
        let inside = around.contains_focused(window, cx);
        match window.focused(cx).filter(|stop| inside && stop != around) {
            Some(stop) if !stops.contains(&stop) => stops.push(stop),
            _ => return stops,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_of_a_list_stay_in_it() {
        let to = |key: RowKey, at| key.to(at, 10, 4);
        assert_eq!((to(RowKey::Down, None), to(RowKey::Up, None)), (Some(0), Some(9)));
        assert_eq!((to(RowKey::Down, Some(9)), to(RowKey::Up, Some(0))), (Some(9), Some(0)));
        assert_eq!(
            (to(RowKey::PageDown, Some(7)), to(RowKey::PageUp, Some(3))),
            (Some(9), Some(0))
        );
        assert_eq!((to(RowKey::Last, Some(2)), to(RowKey::Open, Some(2))), (Some(9), None));
        assert_eq!(RowKey::Down.to(None, 0, 4), None);
    }

    #[test]
    fn a_chord_is_no_key_of_a_list() {
        let of = |stroke| RowKey::of(&Keystroke::parse(stroke).unwrap());
        assert_eq!((of("down"), of("ctrl-down")), (Some(RowKey::Down), None));
        assert_eq!((of("shift-f10"), of("menu")), (Some(RowKey::Menu), Some(RowKey::Menu)));
        assert_eq!((of("f10"), of("a")), (None, None));
    }
}
