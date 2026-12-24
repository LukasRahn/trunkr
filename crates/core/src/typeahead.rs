//! Typing in a list jumps to the matching entry, as Windows lists do: letters typed within
//! 0.7 s form a prefix; the same letter again moves on to the next entry with that letter.

/// The letters typed so far and when the last one came.
#[derive(Default)]
pub struct TypeAhead {
    typed: String,
    last_ms: Option<u64>,
}

impl TypeAhead {
    /// After this long without a key the typed prefix starts over.
    pub const TIMEOUT_MS: u64 = 700;

    pub fn new() -> Self {
        Self::default()
    }

    /// The entry of `labels` to jump to after typing `ch` at `now_ms`, `current` being the entry
    /// marked now. `None`: nothing matches, the marking stays.
    pub fn key(
        &mut self,
        ch: char,
        now_ms: u64,
        labels: &[&str],
        current: Option<usize>,
    ) -> Option<usize> {
        if self.last_ms.is_none_or(|last| now_ms.saturating_sub(last) > Self::TIMEOUT_MS) {
            self.typed.clear();
        }
        self.last_ms = Some(now_ms);
        self.typed.extend(ch.to_lowercase());
        let first = self.typed.chars().next()?;
        // "pp": the same letter again means the next entry with that letter, not a "pp" prefix.
        let (prefix, start) = if self.typed.chars().all(|c| c == first) {
            (first.to_string(), current.map_or(0, |c| c + 1))
        } else {
            (self.typed.clone(), current.unwrap_or(0))
        };
        let n = labels.len();
        (0..n).map(|i| (start + i) % n).find(|&i| labels[i].to_lowercase().starts_with(&prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::TypeAhead;

    const THEMES: [&str; 4] = ["Graphite", "Light", "Ocean", "Nord"];

    #[test]
    fn typeahead_prefix_and_timeout() {
        let mut t = TypeAhead::new();
        assert_eq!(t.key('o', 0, &THEMES, None), Some(2));
        // 800 ms later the "o" has expired: "n" alone.
        assert_eq!(t.key('n', 800, &THEMES, Some(2)), Some(3));
        let mut t = TypeAhead::new();
        t.key('g', 0, &THEMES, None);
        assert_eq!(t.key('r', 300, &THEMES, Some(0)), Some(0));
        assert_eq!(TypeAhead::new().key('O', 0, &THEMES, None), Some(2));
        assert_eq!(TypeAhead::new().key('z', 0, &THEMES, None), None);
    }

    #[test]
    fn typeahead_same_letter_cycles() {
        let shells = ["pwsh", "powershell", "cmd", "sh"];
        let mut t = TypeAhead::new();
        assert_eq!(t.key('p', 0, &shells, Some(0)), Some(1));
        assert_eq!(t.key('p', 200, &shells, Some(1)), Some(0));
    }

    #[test]
    fn typeahead_multi_char_searches_from_current() {
        let labels = ["sh", "shell", "zsh"];
        let mut t = TypeAhead::new();
        t.key('s', 0, &labels, Some(1));
        // "sh" from the current entry on: the current one itself counts.
        assert_eq!(t.key('h', 100, &labels, Some(1)), Some(1));
    }
}
