//! When a menu's submenu opens and closes under the pointer. A submenu opens beside its row, so
//! the pointer on its way there crosses the rows below or above: switching at once would close
//! the submenu before the pointer reaches it. With one open, another row takes over only after
//! the pointer has rested on it for `SWITCH_MS`; reaching the submenu cancels that.

/// How long the pointer rests on another row before the open submenu follows it.
pub const SWITCH_MS: u64 = 250;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubmenuHover {
    open: Option<usize>,
    /// The row whose submenu opens next (`None`: none), and when.
    pending: Option<(Option<usize>, u64)>,
}

impl SubmenuHover {
    /// The row whose submenu is open.
    pub fn open(&self) -> Option<usize> {
        self.open
    }

    /// The pointer is over `row` of the menu; `has_submenu` says whether that row opens one.
    pub fn over_row(&mut self, row: usize, has_submenu: bool, now: u64) {
        let next = has_submenu.then_some(row);
        if self.open.is_none() {
            // Nothing to keep open: follow the pointer at once.
            self.open = next;
            self.pending = None;
        } else if next == self.open {
            self.pending = None;
        } else if self.pending.map(|(to, _)| to) != Some(next) {
            self.pending = Some((next, now + SWITCH_MS));
        }
    }

    /// The pointer reached the open submenu: whatever it crossed on the way doesn't count.
    pub fn over_submenu(&mut self) {
        self.pending = None;
    }

    /// A key left it: it closes at once.
    pub fn close(&mut self) {
        (self.open, self.pending) = (None, None);
    }

    /// A click on `row`, which opens a submenu: open it now.
    pub fn click(&mut self, row: usize) {
        self.open = Some(row);
        self.pending = None;
    }

    /// Applies the pending switch; `true` when `open()` changed. Called by the timer set for
    /// `due()`, without asking a clock again: a timer can wake a little early on another clock,
    /// and every change of the pending switch replaces its timer anyway.
    pub fn fire(&mut self) -> bool {
        let Some((to, _)) = self.pending.take() else { return false };
        let changed = self.open != to;
        self.open = to;
        changed
    }

    /// When the pending switch is due.
    pub fn due(&self) -> Option<u64> {
        self.pending.map(|(_, at)| at)
    }
}

#[cfg(test)]
mod tests {
    use super::{SWITCH_MS, SubmenuHover};

    #[test]
    fn hovering_a_submenu_row_opens_it_at_once_when_none_is_open() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        assert_eq!(h.open(), Some(2));
        h.over_row(0, false, 10); // a plain row while one is open: close after the pause
        assert_eq!(h.due(), Some(10 + SWITCH_MS));
        let mut idle = SubmenuHover::default();
        idle.over_row(0, false, 0); // nothing open, nothing to switch
        assert_eq!(idle.due(), None);
        assert_eq!(idle.open(), None);
    }

    #[test]
    fn crossing_a_row_on_the_way_keeps_the_submenu() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        h.over_row(3, false, 100);
        assert_eq!(h.due(), Some(100 + SWITCH_MS));
        assert_eq!(h.open(), Some(2), "it closed at once");
        h.over_submenu();
        assert_eq!(h.due(), None);
        assert!(!h.fire());
        assert_eq!(h.open(), Some(2));
    }

    #[test]
    fn resting_on_another_row_switches_after_the_pause() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        h.over_row(4, true, 50);
        assert_eq!(h.due(), Some(50 + SWITCH_MS));
        assert!(h.fire());
        assert_eq!(h.open(), Some(4));
        h.over_row(0, false, 400);
        assert!(h.fire());
        assert_eq!(h.open(), None);
        assert!(!h.fire(), "a second fire with nothing pending changed something");
    }

    #[test]
    fn moving_within_the_row_does_not_restart_the_pause() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        h.over_row(4, true, 50);
        h.over_row(4, true, 200);
        assert_eq!(h.due(), Some(50 + SWITCH_MS));
    }

    #[test]
    fn coming_back_to_the_open_row_cancels_the_switch() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        h.over_row(3, false, 10);
        h.over_row(2, true, 20);
        assert_eq!(h.due(), None);
        assert!(!h.fire());
        assert_eq!(h.open(), Some(2));
    }

    #[test]
    fn a_click_opens_at_once() {
        let mut h = SubmenuHover::default();
        h.over_row(2, true, 0);
        h.over_row(3, false, 10);
        h.click(5);
        assert_eq!(h.open(), Some(5));
        assert_eq!(h.due(), None);
    }
}
