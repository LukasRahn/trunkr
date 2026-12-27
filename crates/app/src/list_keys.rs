//! The keyboard in the list of one of the right panel's tabs. The tab itself has it: the arrows go
//! from row to row, and Tab goes on to its fields and buttons and comes back to the list.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{App, Bounds, Div, FocusHandle, KeyDownEvent, Pixels, Window, point, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{RowKey, focus_visible, list_ring};

use crate::workspace::onboarding::probe;

/// `K`: what a row stands for.
pub(crate) struct ListKeys<K> {
    /// The tab's: tracked by all of it, whatever it shows.
    pub(crate) focus: FocusHandle,
    /// The row the keys are at.
    mark: Option<K>,
    /// Which it was from the top: where the keys go on once it is gone.
    last: Cell<usize>,
    /// Where it was drawn.
    at: Rc<Cell<Bounds<Pixels>>>,
}

impl<K> ListKeys<K> {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            mark: None,
            last: Cell::default(),
            at: Rc::default(),
        }
    }

    pub(crate) fn mark(&mut self, row: K) {
        self.mark = Some(row);
    }

    /// Which of the list's rows the keys are at: the first until they went somewhere.
    pub(crate) fn place<R>(&self, rows: &[R], is: impl Fn(&R, &K) -> bool) -> Option<usize> {
        let end = rows.len().checked_sub(1)?;
        let Some(mark) = &self.mark else { return Some(0) };
        let at = rows.iter().position(|row| is(row, mark));
        let at = at.unwrap_or_else(|| self.last.get().min(end));
        self.last.set(at);
        Some(at)
    }

    /// Whether the row the keys are at is ringed.
    pub(crate) fn show(&self, window: &Window) -> bool {
        focus_visible(&self.focus, window)
    }

    /// Into the row the keys are at, row `row` of its list.
    pub(crate) fn ring(&self, row: usize, t: &ChromeTheme) -> Div {
        let ring = list_ring(row, tokens::RADIUS_SM, t).debug_selector(|| "row-keys".into());
        ring.child(probe(&self.at))
    }

    /// What that row's menu hangs off: the row, from where its text begins.
    pub(crate) fn menu_at(&self) -> Bounds<Pixels> {
        off_row(&self.at)
    }
}

/// [`ListKeys::menu_at`] for a row that was drawn at `row`.
pub(crate) fn off_row(row: &Cell<Bounds<Pixels>>) -> Bounds<Pixels> {
    let row = row.get();
    let from = point(row.left() + px(tokens::SPACE_MD), row.top());
    Bounds::from_corners(from, row.bottom_right())
}

/// Whether `key` asks for the menu of the row with the keyboard.
pub(crate) fn asks_for_menu(key: &KeyDownEvent) -> bool {
    RowKey::of(&key.keystroke) == Some(RowKey::Menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys stay at their row while the list changes round it, and near its place once it is
    /// gone: a file that was staged leaves its group.
    #[gpui::test]
    fn the_keys_stay_near_a_row_that_goes(cx: &mut gpui::TestAppContext) {
        let mut keys = cx.update(|cx| ListKeys::<char>::new(cx));
        let place = |keys: &ListKeys<char>, rows: &str| {
            keys.place(&rows.chars().collect::<Vec<_>>(), |row, mark| row == mark)
        };
        assert_eq!((place(&keys, "abc"), place(&keys, "")), (Some(0), None));
        keys.mark('b');
        assert_eq!((place(&keys, "abc"), place(&keys, "xabc")), (Some(1), Some(2)));
        assert_eq!((place(&keys, "xacd"), place(&keys, "x")), (Some(2), Some(0)));
    }
}
