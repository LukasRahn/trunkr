//! Whether a key is held down. Windows, macOS and Wayland say so with every press. X11 does not: it
//! tells each repeat as a press of its own, now and then with a key let go just before it, and a web
//! page's keys come with no word of it either. There the press before this one says it.

/// A key let go and down again within this was never let go, in ms: a repeat told as both.
const BOUNCE: u64 = 20;
/// The longest a held key takes to its next press, in ms: to its first repeat, which is the slowest.
/// So a key whose letting go never came here counts as let go soon.
const PATIENCE: u64 = 1200;

/// The key pressed last.
#[derive(Clone, Debug)]
struct Down {
    key: String,
    at: u64,
    /// When a key was let go since.
    up: Option<u64>,
}

/// The keys as they are pressed and let go, on one clock in ms.
#[derive(Clone, Debug, Default)]
pub struct HeldKeys {
    last: Option<Down>,
}

impl HeldKeys {
    /// `key` is pressed. `told`: whether it is held, where the system says so. Whether this press only
    /// repeats the one before it.
    pub fn press(&mut self, key: &str, told: Option<bool>, now: u64) -> bool {
        let still = self.last.as_ref().is_some_and(|last| {
            last.key == key
                && now.saturating_sub(last.at) < PATIENCE
                && last.up.is_none_or(|up| now.saturating_sub(up) < BOUNCE)
        });
        self.last = Some(Down { key: key.to_owned(), at: now, up: None });
        told.unwrap_or(still)
    }

    /// A key is let go. Which one does not matter: with two down the older one repeats no more.
    pub fn release(&mut self, now: u64) {
        if let Some(last) = &mut self.last {
            last.up.get_or_insert(now);
        }
    }

    /// The keys go elsewhere from now on: what is let go there is not heard of.
    pub fn forget(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_own_word_counts() {
        let mut keys = HeldKeys::default();
        assert!(!keys.press("w", Some(false), 0));
        assert!(!keys.press("w", Some(false), 30));
        assert!(keys.press("w", Some(true), 60));
        assert!(keys.press("a", Some(true), 90), "down since before the window had the keys");
    }

    /// As X11 tells it: only presses, the first repeat after a while.
    #[test]
    fn a_press_with_nothing_let_go_is_a_repeat() {
        let mut keys = HeldKeys::default();
        assert!(!keys.press("w", None, 1000));
        assert!(keys.press("w", None, 1660), "the first repeat");
        assert!(keys.press("w", None, 1690));
        keys.release(1700);
        assert!(!keys.press("w", None, 1800), "pressed anew");
        assert!(!keys.press("a", None, 1810), "another key");
        assert!(!keys.press("w", None, 1820));
    }

    /// X11 tells a repeat as let go and pressed at once, which may come here in two parts.
    #[test]
    fn a_key_let_go_and_down_at_once_is_still_held() {
        let mut keys = HeldKeys::default();
        assert!(!keys.press("w", None, 1000));
        for at in [1660, 1690, 1720] {
            keys.release(at);
            assert!(keys.press("w", None, at + 2), "at {at}");
        }
        keys.release(1730);
        assert!(!keys.press("w", None, 1780), "a quick second press is one");
    }

    /// A held Ctrl+W closes the terminal it was pressed in, and the web page beside it gets the
    /// keyboard: its first repeat goes there.
    #[test]
    fn a_held_key_goes_on_where_the_keyboard_went() {
        let mut app = HeldKeys::default();
        assert!(!app.press("w", None, 1000));
        let mut page = app.clone();
        app.forget();
        assert!(page.press("w", None, 1600), "pressed anew in the page");
        assert!(page.press("w", None, 1630));
        let mut page = app.clone();
        assert!(!page.press("w", None, 1600), "nothing was held before");
        app.press("w", None, 2000);
        let mut page = app.clone();
        page.release(2300);
        assert!(!page.press("w", None, 2600), "let go in the page meanwhile");
    }

    #[test]
    fn a_key_let_go_elsewhere_is_not_held_for_long() {
        let mut keys = HeldKeys::default();
        keys.press("w", None, 1000);
        assert!(!keys.press("w", None, 1000 + PATIENCE));
        keys.forget();
        assert!(!keys.press("w", None, 1010 + PATIENCE));
    }
}
