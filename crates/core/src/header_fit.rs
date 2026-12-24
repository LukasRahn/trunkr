//! How the title bar's items fit the window (#940). The free stretch keeps at least
//! [`SPACE_MIN`], so the window stays movable by its title bar; every item keeps its natural
//! width, and the items before the window buttons fold, from the right, into one `…` menu.

/// The least the free stretch keeps.
pub const SPACE_MIN: f32 = 48.0;
/// Between two of the bar's children.
pub const GAP: f32 = 2.0;
/// The `…` button.
pub const FOLD: f32 = 28.0;

/// Ctrl+K's button in the free stretch (#986): the pill, or the icon where it does not fit.
pub const SEARCH_PILL: f32 = 210.0;
pub const SEARCH_ICON: f32 = 28.0;

/// The bar's width for `kept` items, the space at its least, and the `…` when it shows.
fn needs(kept: &[f32], fold: bool) -> f32 {
    let children = kept.len() + 1 + usize::from(fold);
    let extra = if fold { FOLD } else { 0.0 };
    kept.iter().sum::<f32>() + SPACE_MIN + extra + GAP * children.saturating_sub(1) as f32
}

/// How many of `items` fold into `…`, counted from the last: each item's natural width, in the
/// bar's order, but the space's; `avail`: the bar's width between its insets.
pub fn fit(items: &[f32], avail: f32) -> usize {
    let fits = |&folded: &usize| needs(&items[..items.len() - folded], folded > 0) <= avail;
    (0..=items.len()).find(fits).unwrap_or(items.len())
}

/// How wide the free stretch is drawn with `folded` of `items` in `avail` (it grows past its
/// least).
pub fn space(items: &[f32], folded: usize, avail: f32) -> f32 {
    avail - needs(&items[..items.len() - folded], folded > 0) + SPACE_MIN
}

/// Whether Ctrl+K's button is the pill in a free stretch `space` wide, which already keeps the
/// icon's room ([`SEARCH_ICON`] and a gap) out of it: the pill needs the stretch's least on both
/// of its sides, so the window stays movable there.
pub fn search_pill(space: f32) -> bool {
    space + SEARCH_ICON + GAP >= SEARCH_PILL + 2.0 * SPACE_MIN
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_fold_from_the_right_once_the_bar_is_short() {
        let items = [110.0, 28.0, 28.0, 28.0, 28.0, 28.0];
        assert_eq!(fit(&items, 1200.0), 0);
        let folded = fit(&items, 270.0);
        assert!(folded > 0 && folded < items.len(), "{folded}");
        // One item fewer folded would not fit.
        assert!(needs(&items[..items.len() - folded + 1], folded > 1) > 270.0, "{folded}");
        assert_eq!(fit(&items, 10.0), items.len(), "not even the space fits");
    }

    /// Whatever the width, the space keeps its least while anything is left to fold.
    #[test]
    fn the_space_keeps_its_least() {
        let items = [110.0, 28.0, 28.0, 60.0, 28.0];
        for avail in (80..2000).step_by(7) {
            let avail = avail as f32;
            let folded = fit(&items, avail);
            if folded < items.len() {
                assert!(space(&items, folded, avail) >= SPACE_MIN, "{avail} {folded}");
            }
        }
    }

    /// #986: the free stretch grows with a wider window, and the pill shows only where it leaves
    /// the stretch its least on both sides; else the icon.
    #[test]
    fn the_search_is_a_pill_where_the_stretch_has_room() {
        let items = [100.0, 30.0];
        assert!(search_pill(space(&items, fit(&items, 900.0), 900.0)));
        assert!(!search_pill(space(&items, fit(&items, 300.0), 300.0)));
        let edge = SEARCH_PILL + 2.0 * SPACE_MIN - SEARCH_ICON - GAP;
        assert!(search_pill(edge) && !search_pill(edge - 1.0));
    }
}
