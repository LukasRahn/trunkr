//! Which part of a block of text has been on screen (#680): an agent's question card takes its
//! yes only once all of its text was, so a long command's end cannot hide below what the card
//! shows. Kept as fractions of the block's height, so a card that moves between its pane and the
//! stack at the top right, and wraps its text a little differently there, keeps what was seen.

/// Slack in pixels at each edge of what was on screen: a fraction of a pixel left over by the
/// layout is no unseen text.
const SLACK: f32 = 1.0;

/// The parts of a text block seen so far. Once all of it was, it stays so.
#[derive(Clone, Debug, Default)]
pub struct SeenText {
    /// Seen ranges as fractions of the height, sorted and apart from each other.
    spans: Vec<(f32, f32)>,
    whole: bool,
}

impl SeenText {
    /// `top..bottom` of a block `height` tall (in the block's own coordinates) was on screen.
    /// True when that made all of it seen.
    pub fn saw(&mut self, top: f32, bottom: f32, height: f32) -> bool {
        if self.whole {
            return false;
        }
        // Nothing measured is nothing seen.
        if [top, bottom, height].iter().any(|v| v.is_nan()) || bottom <= top && height > SLACK {
            return false;
        }
        if height <= SLACK {
            self.whole = true;
            return true;
        }
        let at = |y: f32| (y / height).clamp(0.0, 1.0);
        let (lo, hi) = (at(top - SLACK), at(bottom + SLACK));
        self.spans.push((lo, hi));
        self.spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f32, f32)> = Vec::with_capacity(self.spans.len());
        for (lo, hi) in self.spans.drain(..) {
            match merged.last_mut() {
                Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        self.spans = merged;
        self.whole = self.spans == [(0.0, 1.0)];
        self.whole
    }

    /// Whether all of the text has been on screen.
    pub fn whole(&self) -> bool {
        self.whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_on_screen_at_once_is_seen() {
        let mut seen = SeenText::default();
        assert!(seen.saw(0.0, 100.0, 100.0));
        assert!(seen.whole());
        assert!(!seen.saw(0.0, 100.0, 100.0), "it became whole once only");
    }

    #[test]
    fn scrolling_through_it_sees_all_of_it() {
        let mut seen = SeenText::default();
        for top in (0..=700).step_by(100) {
            assert!(!seen.whole(), "seen whole before its end at {top}");
            seen.saw(top as f32, top as f32 + 300.0, 1000.0);
        }
        assert!(seen.whole());
    }

    #[test]
    fn its_end_alone_or_a_jump_over_its_middle_is_not_all_of_it() {
        let mut seen = SeenText::default();
        seen.saw(700.0, 1000.0, 1000.0);
        assert!(!seen.whole(), "only its end");
        seen.saw(0.0, 300.0, 1000.0);
        assert!(!seen.whole(), "its middle was never on screen");
        seen.saw(299.0, 701.0, 1000.0);
        assert!(seen.whole());
    }

    #[test]
    fn what_was_seen_stays_whatever_the_height_is_now() {
        let mut seen = SeenText::default();
        seen.saw(0.0, 500.0, 1000.0);
        // Wrapped anew elsewhere: the same half, a little taller.
        seen.saw(520.0, 1040.0, 1040.0);
        assert!(seen.whole());
        // Back up, or off screen: still seen.
        seen.saw(0.0, 0.0, 1000.0);
        assert!(seen.whole());
    }

    #[test]
    fn nothing_on_screen_sees_nothing_and_an_empty_block_is_seen() {
        let mut seen = SeenText::default();
        assert!(!seen.saw(400.0, 400.0, 1000.0));
        assert!(!seen.saw(f32::NAN, 10.0, 1000.0));
        assert!(!seen.whole());
        assert!(!seen.saw(0.0, 10.0, f32::NAN));
        assert!(!seen.whole());
        assert!(SeenText::default().saw(0.0, 0.0, 0.0));
    }
}
