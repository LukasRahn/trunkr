//! When the toast and a tooltip show: the toast hides its reading time after its last message
//! (#394) but not while the pointer is on it; a tooltip comes 300 ms after the pointer, or
//! at once for keyboard focus. Esc twice in quick succession leaves a maximized pane
//! (`ESC_EXIT_WINDOW_MS`). Times are milliseconds on any monotonic clock.

/// The window's one toast.
#[derive(Default, Debug)]
pub struct ToastClock {
    shown: bool,
    /// When it hides; `None` while the pointer holds it.
    deadline: Option<u64>,
    hovered: bool,
    /// The message's reading time.
    stay_ms: u64,
}

impl ToastClock {
    /// The least a toast stays (Electron's `toast.ts`) and the most.
    pub const MIN_MS: u64 = 1100;
    pub const MAX_MS: u64 = 8000;

    /// How long `text` stays: about 55 ms a character, from 1.1 s up to 8 s (#394).
    pub fn reading_ms(text: &str) -> u64 {
        (900 + 55 * text.chars().count() as u64).clamp(Self::MIN_MS, Self::MAX_MS)
    }

    /// `text` arrived: (re)start the time it stays.
    pub fn show(&mut self, now_ms: u64, text: &str) {
        self.shown = true;
        self.stay_ms = Self::reading_ms(text);
        self.deadline = if self.hovered { None } else { Some(now_ms + self.stay_ms) };
    }

    /// The pointer entered or left the toast. Hovering keeps a visible toast; leaving restarts
    /// its time. Hovering where a hidden toast was does nothing.
    pub fn hover(&mut self, inside: bool, now_ms: u64) {
        if inside {
            if self.visible(now_ms) {
                self.hovered = true;
                self.deadline = None;
            }
        } else if self.hovered {
            self.hovered = false;
            self.deadline = Some(now_ms + self.stay_ms);
        }
    }

    pub fn visible(&self, now_ms: u64) -> bool {
        self.shown && self.deadline.is_none_or(|d| now_ms < d)
    }

    /// When the toast hides next, for scheduling a repaint; `None` while it is held or hidden.
    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }
}

/// One element's tooltip.
#[derive(Default, Debug)]
pub struct TooltipClock {
    hover_since: Option<u64>,
    focused: bool,
    escaped: bool,
}

impl TooltipClock {
    pub const DELAY_MS: u64 = 300;

    pub fn hover(&mut self, inside: bool, now_ms: u64) {
        if inside {
            self.hover_since = Some(now_ms);
            self.escaped = false;
        } else {
            self.hover_since = None;
        }
    }

    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        if focused {
            self.escaped = false;
        }
    }

    /// Esc hides it until the pointer comes back or focus arrives again.
    pub fn escape(&mut self) {
        self.escaped = true;
    }

    pub fn visible(&self, now_ms: u64) -> bool {
        !self.escaped
            && (self.focused
                || self.hover_since.is_some_and(|s| now_ms.saturating_sub(s) >= Self::DELAY_MS))
    }
}

/// A blinking cursor (xterm's `CursorBlinkStateManager`): shown for 600 ms, hidden for 600 ms,
/// from the moment it last moved or a key was typed on.
pub struct CursorBlink;

impl CursorBlink {
    pub const INTERVAL_MS: u64 = 600;

    /// Whether the cursor shows `since_restart_ms` after the last restart.
    pub fn shown(since_restart_ms: u64) -> bool {
        (since_restart_ms / Self::INTERVAL_MS).is_multiple_of(2)
    }

    /// How long until it next turns on or off.
    pub fn next_toggle_in(since_restart_ms: u64) -> u64 {
        Self::INTERVAL_MS - since_restart_ms % Self::INTERVAL_MS
    }
}

/// What an Esc does to a maximized pane (`requestExitMaximizeViaEsc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscPress {
    /// The first of the pair: it arms, and still reaches the terminal (vim and readline need it).
    Armed,
    /// The second within the window: the pane leaves full-frame, and the shell never sees it.
    Exit,
}

/// The double Esc that leaves a maximized pane: a second Esc within [`EscPair::WINDOW_MS`].
#[derive(Default, Debug)]
pub struct EscPair {
    armed_at: Option<u64>,
}

impl EscPair {
    pub const WINDOW_MS: u64 = 500;

    /// An Esc while a pane is maximized.
    pub fn press(&mut self, now_ms: u64) -> EscPress {
        match self.armed_at.take() {
            Some(at) if now_ms.saturating_sub(at) < Self::WINDOW_MS => EscPress::Exit,
            _ => {
                self.armed_at = Some(now_ms);
                EscPress::Armed
            }
        }
    }

    /// Maximize ended (either way): a stale arm must not turn a later single Esc into an exit.
    pub fn disarm(&mut self) {
        self.armed_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{CursorBlink, EscPair, EscPress, ToastClock, TooltipClock};

    #[test]
    fn the_cursor_blinks_600_on_600_off_from_its_last_restart() {
        assert!(CursorBlink::shown(0) && CursorBlink::shown(599));
        assert!(!CursorBlink::shown(600) && !CursorBlink::shown(1199));
        assert!(CursorBlink::shown(1200));
        assert_eq!(CursorBlink::next_toggle_in(0), 600);
        assert_eq!(CursorBlink::next_toggle_in(599), 1);
        assert_eq!(CursorBlink::next_toggle_in(600), 600);
    }

    #[test]
    fn toast_hides_1100ms_after_the_last_show() {
        let mut t = ToastClock::default();
        assert!(!t.visible(0));
        t.show(0, "Ok");
        assert!(t.visible(1099));
        assert!(!t.visible(1100));
        t.show(500, "Ok");
        assert!(t.visible(1599));
        assert!(!t.visible(1600));
    }

    #[test]
    fn a_toast_stays_for_its_reading_time() {
        // 1.1 s at least, about 55 ms a character more, 8 s at most (#394).
        let long = "Not saved: notes.md changed on disk";
        let stay = ToastClock::reading_ms(long);
        assert_eq!(stay, 900 + 55 * 35);
        assert_eq!(ToastClock::reading_ms("Ok"), 1100);
        assert_eq!(ToastClock::reading_ms(&"x".repeat(400)), 8000);
        let mut t = ToastClock::default();
        t.show(0, long);
        assert!(t.visible(stay - 1));
        assert!(!t.visible(stay));
        // Leaving it after a hover gives it its own time again, not the shortest.
        t.show(10_000, long);
        t.hover(true, 10_500);
        t.hover(false, 20_000);
        assert!(t.visible(20_000 + stay - 1));
        assert!(!t.visible(20_000 + stay));
    }

    #[test]
    fn toast_stays_while_hovered() {
        let mut t = ToastClock::default();
        t.show(0, "Ok");
        t.hover(true, 1000);
        assert!(t.visible(5000));
        t.hover(false, 5000);
        assert!(t.visible(6099));
        assert!(!t.visible(6100));
        // Hovering where a hidden toast was brings nothing back.
        t.hover(true, 7000);
        assert!(!t.visible(7000));
    }

    #[test]
    fn tooltip_after_300ms_hover_and_at_once_on_focus() {
        let mut t = TooltipClock::default();
        t.hover(true, 0);
        assert!(!t.visible(299));
        assert!(t.visible(300));
        t.hover(false, 400);
        assert!(!t.visible(1000));
        t.focus(true);
        assert!(t.visible(1000));
        t.escape();
        assert!(!t.visible(2000));
        // Escape holds until the pointer comes back or focus arrives again.
        t.hover(true, 2000);
        assert!(t.visible(2300));
    }

    #[test]
    fn a_quick_second_esc_exits_and_a_slow_one_arms_again() {
        let mut esc = EscPair::default();
        assert_eq!(esc.press(1000), EscPress::Armed);
        assert_eq!(esc.press(1499), EscPress::Exit);
        // After an exit the next Esc starts a new pair.
        assert_eq!(esc.press(1500), EscPress::Armed);
        assert_eq!(esc.press(2000), EscPress::Armed);
        assert_eq!(esc.press(2100), EscPress::Exit);
        esc.press(3000);
        esc.disarm();
        assert_eq!(esc.press(3100), EscPress::Armed);
    }
}
