//! How a layout's header fits the window (#940). The free stretch (`space`) keeps at least
//! [`SPACE_MIN`], so the window stays movable by its header; every item keeps its natural width but
//! the tab chips, which shrink to [`CHIP_MIN`]; the tabs that still do not fit fold into a `+n`
//! chip, and then the items before the window buttons fold, from the right, into one `…` menu.

/// The least the free stretch keeps.
pub const SPACE_MIN: f32 = 48.0;
/// A tab chip's narrowest and widest.
pub const CHIP_MIN: f32 = 72.0;
pub const CHIP_MAX: f32 = 180.0;
/// Between two of the bar's children.
pub const GAP: f32 = 2.0;
/// The `+n` chip and the `…` button.
pub const MORE: f32 = 44.0;
pub const FOLD: f32 = 28.0;

/// Ctrl+K's button in the free stretch (#986): the pill, or the icon where it does not fit.
pub const SEARCH_PILL: f32 = 210.0;
pub const SEARCH_ICON: f32 = 28.0;
/// The Customise drawer's button beside it (#1035).
pub const ASK_BUTTON: f32 = 28.0;

/// What of the header shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// The tab chips shown, from the first; the rest are in `+n`.
    pub chips: usize,
    /// How many are in `+n`.
    pub more: usize,
    /// Each shown chip's width.
    pub chip_width: f32,
    /// The items folded into `…`, counted from the last.
    pub folded: usize,
}

/// The bar's width for `kept` items, the space at its least, `chips` chips `chip` wide, and the
/// `+n` and `…` when they show.
fn needs(kept: &[f32], chips: usize, chip: f32, more: bool, fold: bool) -> f32 {
    let children = kept.len() + 1 + chips + usize::from(more) + usize::from(fold);
    let widths = kept.iter().sum::<f32>() + SPACE_MIN + chips as f32 * chip;
    let extra = if more { MORE } else { 0.0 } + if fold { FOLD } else { 0.0 };
    widths + extra + GAP * children.saturating_sub(1) as f32
}

/// `items`: each item's natural width, in the header's order, but the space's and the tab chips';
/// `chips`: the tab chips there are (0: no tabs in the header); `avail`: the bar's width between
/// its insets.
pub fn fit(items: &[f32], chips: usize, avail: f32) -> Fit {
    for folded in 0..=items.len() {
        let kept = &items[..items.len() - folded];
        let fold = folded > 0;
        if chips == 0 {
            if needs(kept, 0, 0.0, false, fold) <= avail {
                return Fit { chips: 0, more: 0, chip_width: 0.0, folded };
            }
            continue;
        }
        if needs(kept, chips, CHIP_MIN, false, fold) <= avail {
            let free = avail - needs(kept, chips, 0.0, false, fold);
            let chip_width = (free / chips as f32).min(CHIP_MAX);
            return Fit { chips, more: 0, chip_width, folded };
        }
        let base = needs(kept, 0, 0.0, true, fold);
        let shown = ((avail - base) / (CHIP_MIN + GAP)).floor();
        if shown >= 1.0 {
            let shown = (shown as usize).min(chips - 1);
            let free = avail - needs(kept, shown, 0.0, true, fold);
            let chip_width = (free / shown as f32).clamp(CHIP_MIN, CHIP_MAX);
            return Fit { chips: shown, more: chips - shown, chip_width, folded };
        }
    }
    // Not even the space fits: everything folded, every tab in `+n`.
    Fit { chips: 0, more: chips, chip_width: CHIP_MIN, folded: items.len() }
}

/// How wide the free stretch is drawn with `fit` of `items` in `avail` (it grows past its least).
pub fn space(items: &[f32], fit: Fit, avail: f32) -> f32 {
    let kept = &items[..items.len() - fit.folded];
    let drawn = needs(kept, fit.chips, fit.chip_width, fit.more > 0, fit.folded > 0);
    avail - drawn + SPACE_MIN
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

    /// The bar `fit` chose, as wide as it draws.
    fn drawn(items: &[f32], f: Fit) -> f32 {
        let kept = &items[..items.len() - f.folded];
        needs(kept, f.chips, f.chip_width, f.more > 0, f.folded > 0)
    }

    #[test]
    fn everything_fits_at_its_width() {
        let items = [110.0, 28.0, 28.0];
        let f = fit(&items, 3, 1200.0);
        assert_eq!(f, Fit { chips: 3, more: 0, chip_width: CHIP_MAX, folded: 0 });
        assert_eq!(fit(&items, 0, 1200.0).folded, 0);
    }

    #[test]
    fn chips_shrink_before_anything_folds() {
        let items = [110.0, 28.0];
        let f = fit(&items, 6, 700.0);
        assert_eq!((f.chips, f.more, f.folded), (6, 0, 0), "{f:?}");
        assert!(f.chip_width > CHIP_MIN && f.chip_width < CHIP_MAX, "{f:?}");
        assert!(drawn(&items, f) <= 700.0 + 0.01);
    }

    #[test]
    fn tabs_that_do_not_fit_fold_into_more() {
        let items = [110.0, 28.0];
        let f = fit(&items, 12, 600.0);
        assert!(f.chips >= 1 && f.more == 12 - f.chips && f.folded == 0, "{f:?}");
        assert!(f.chip_width >= CHIP_MIN, "{f:?}");
        assert!(drawn(&items, f) <= 600.0 + 0.01);
        // One chip more would not fit.
        let one_more = needs(&items, f.chips + 1, CHIP_MIN, true, false);
        assert!(one_more > 600.0, "{f:?}");
    }

    #[test]
    fn items_fold_from_the_right_once_no_chip_fits() {
        let items = [110.0, 28.0, 28.0, 28.0, 28.0, 28.0];
        let f = fit(&items, 4, 330.0);
        assert!(f.folded > 0 && f.chips >= 1, "{f:?}");
        assert!(drawn(&items, f) <= 330.0 + 0.01, "{f:?}");
        // One item fewer folded would not fit a chip.
        let kept = &items[..items.len() - f.folded + 1];
        assert!(needs(kept, 1, CHIP_MIN, true, f.folded > 1) > 330.0, "{f:?}");
    }

    /// Whatever the width, the space keeps its least while anything is left to fold.
    #[test]
    fn the_space_keeps_its_least() {
        let items = [110.0, 28.0, 28.0, 60.0, 28.0];
        for chips in 0..14 {
            for avail in (80..2000).step_by(7) {
                let avail = avail as f32;
                let f = fit(&items, chips, avail);
                assert_eq!(f.chips + f.more, chips, "{avail} {f:?}");
                if f.folded < items.len() || f.chips > 0 {
                    assert!(drawn(&items, f) <= avail + 0.01, "{chips} {avail} {f:?}");
                }
            }
        }
    }

    /// #986: the free stretch grows with a wider window, and the pill shows only where it leaves
    /// the stretch its least on both sides; else the icon.
    #[test]
    fn the_search_is_a_pill_where_the_stretch_has_room() {
        let items = [100.0, 30.0];
        let wide = fit(&items, 0, 900.0);
        assert_eq!(space(&items, wide, 900.0), 900.0 - drawn(&items, wide) + SPACE_MIN);
        assert!(search_pill(space(&items, wide, 900.0)));
        let narrow = fit(&items, 0, 300.0);
        assert!(!search_pill(space(&items, narrow, 300.0)));
        let edge = SEARCH_PILL + 2.0 * SPACE_MIN - SEARCH_ICON - GAP;
        assert!(search_pill(edge) && !search_pill(edge - 1.0));
    }
}
