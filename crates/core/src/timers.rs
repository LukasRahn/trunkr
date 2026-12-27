//! When what the app says shows: a message or a flash hides its reading time after its
//! last text (#394) but not while the pointer is on it or its time is held; a tooltip comes 300 ms
//! after the pointer, or at once for keyboard focus; a look into a pane a little later, and at once
//! after another one. Esc twice in quick succession leaves a
//! maximized pane (`ESC_EXIT_WINDOW_MS`). Times are milliseconds on any monotonic clock.

/// How long something said shows. Its time stands while the pointer is on it ([`Self::hover`]) or
/// while it could pass unseen ([`Self::hold`]: the window behind another one, a dialog over it),
/// and starts anew after.
#[derive(Default, Debug)]
pub struct HoldClock {
    shown: bool,
    /// When it hides; `None` while its time stands, or for one that stays.
    deadline: Option<u64>,
    hovered: bool,
    held: bool,
    /// How long it shows; `None`: until it is taken away.
    stay_ms: Option<u64>,
}

impl HoldClock {
    /// The least a text stays and the most.
    pub const MIN_MS: u64 = 1100;
    pub const MAX_MS: u64 = 8000;

    /// How long `text` stays: about 55 ms a character, from 1.1 s up to 8 s (#394).
    pub fn reading_ms(text: &str) -> u64 {
        (900 + 55 * text.chars().count() as u64).clamp(Self::MIN_MS, Self::MAX_MS)
    }

    /// `text` arrived: (re)starts its reading time.
    pub fn show(&mut self, now_ms: u64, text: &str) {
        self.show_for(now_ms, Self::reading_ms(text));
    }

    /// Shows for `ms` from now on.
    pub fn show_for(&mut self, now_ms: u64, ms: u64) {
        (self.shown, self.stay_ms) = (true, Some(ms));
        self.restart(now_ms);
    }

    /// Shows until it is taken away: what it says still holds.
    pub fn stay(&mut self) {
        (self.shown, self.stay_ms, self.deadline) = (true, None, None);
    }

    /// The pointer came on it or left it. What is hidden stays hidden.
    pub fn hover(&mut self, inside: bool, now_ms: u64) {
        let up = self.visible(now_ms);
        let inside = inside && up;
        if inside != std::mem::replace(&mut self.hovered, inside) && up {
            self.restart(now_ms);
        }
    }

    pub fn hovered(&self) -> bool {
        self.hovered
    }

    /// Its time stands (`held`), or runs again. What is hidden stays hidden.
    pub fn hold(&mut self, held: bool, now_ms: u64) {
        let up = self.visible(now_ms);
        if held != std::mem::replace(&mut self.held, held) && up {
            self.restart(now_ms);
        }
    }

    fn restart(&mut self, now_ms: u64) {
        let runs = !self.hovered && !self.held;
        self.deadline = self.stay_ms.filter(|_| runs).map(|ms| now_ms + ms);
    }

    pub fn visible(&self, now_ms: u64) -> bool {
        self.shown && self.deadline.is_none_or(|d| now_ms < d)
    }

    /// When it hides next, for scheduling a repaint; `None` while its time stands, for one that
    /// stays, and before the first.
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
        self.visible_after(Self::DELAY_MS, now_ms)
    }

    /// [`Self::visible`] of one that comes `delay_ms` after the pointer.
    pub fn visible_after(&self, delay_ms: u64, now_ms: u64) -> bool {
        !self.escaped
            && (self.focused
                || self.hover_since.is_some_and(|s| now_ms.saturating_sub(s) >= delay_ms))
    }
}

/// When a look inside something comes up: once the pointer rests on it, and at once while another
/// one was up just now, so a hand that goes along a row sees one after the other.
#[derive(Default, Debug)]
pub struct LookClock {
    up_at: Option<u64>,
}

impl LookClock {
    pub const DELAY_MS: u64 = 350;
    /// How long after one was up the next still comes at once: the way over a gap.
    const JUST_NOW_MS: u64 = 250;

    /// One is up.
    pub fn up(&mut self, now_ms: u64) {
        self.up_at = Some(now_ms);
    }

    /// How long the pointer rests before the next one comes.
    pub fn delay(&self, now_ms: u64) -> u64 {
        let just_now = self.up_at.is_some_and(|at| now_ms.saturating_sub(at) <= Self::JUST_NOW_MS);
        if just_now { 0 } else { Self::DELAY_MS }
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
    use super::{CursorBlink, EscPair, EscPress, HoldClock, LookClock, TooltipClock};

    /// The first look waits for a hand that rests; along a row the next ones come at once.
    #[test]
    fn a_look_comes_at_once_after_another() {
        let (mut looks, mut chip) = (LookClock::default(), TooltipClock::default());
        chip.hover(true, 1000);
        assert_eq!(looks.delay(1000), 350);
        assert!(!chip.visible_after(looks.delay(1349), 1349));
        assert!(chip.visible_after(looks.delay(1350), 1350));
        looks.up(1350);
        chip.hover(true, 1500);
        assert!(chip.visible_after(looks.delay(1500), 1500), "the next one");
        assert_eq!(looks.delay(1601), 350, "long after the last");
    }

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
    fn it_hides_1100ms_after_the_last_show() {
        let mut t = HoldClock::default();
        assert!(!t.visible(0));
        t.show(0, "Ok");
        assert!(t.visible(1099));
        assert!(!t.visible(1100));
        t.show(500, "Ok");
        assert!(t.visible(1599));
        assert!(!t.visible(1600));
    }

    #[test]
    fn a_text_stays_for_its_reading_time() {
        // 1.1 s at least, about 55 ms a character more, 8 s at most (#394).
        let long = "Not saved: notes.md changed on disk";
        let stay = HoldClock::reading_ms(long);
        assert_eq!(stay, 900 + 55 * 35);
        assert_eq!(HoldClock::reading_ms("Ok"), 1100);
        assert_eq!(HoldClock::reading_ms(&"x".repeat(400)), 8000);
        let mut t = HoldClock::default();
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
    fn it_stays_while_hovered() {
        let mut t = HoldClock::default();
        t.show(0, "Ok");
        t.hover(true, 1000);
        assert!(t.visible(5000));
        t.hover(false, 5000);
        assert!(t.visible(6099));
        assert!(!t.visible(6100));
        // Hovering where a hidden one was brings nothing back.
        t.hover(true, 7000);
        assert!(!t.visible(7000));
    }

    /// A message's time stands while it could pass unseen, then starts anew; the pointer on it
    /// keeps it still; one that stays has no end.
    #[test]
    fn held_time_starts_anew_and_what_stays_never_ends() {
        let mut t = HoldClock::default();
        t.hold(true, 0);
        t.show_for(0, 6000);
        assert!(t.visible(60_000) && t.deadline().is_none(), "the window is behind another");
        t.hover(true, 60_000);
        t.hold(false, 61_000);
        assert!(t.deadline().is_none(), "the pointer is still on it");
        t.hover(false, 62_000);
        assert_eq!(t.deadline(), Some(68_000));
        // Said again every frame, it changes nothing.
        t.hold(false, 65_000);
        assert_eq!(t.deadline(), Some(68_000));
        // Gone, a hold brings nothing back.
        t.hold(true, 68_000);
        t.hold(false, 70_000);
        assert!(!t.visible(70_000));
        t.stay();
        t.hover(true, 80_000);
        t.hover(false, 90_000);
        assert!(t.visible(u64::MAX) && t.deadline().is_none());
        t.hold(false, 95_000);
        t.show_for(100_000, 1000);
        assert!(!t.visible(101_000), "a new text with a time of its own");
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
