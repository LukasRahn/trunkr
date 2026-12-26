//! How the title bar and the tab strip fit the window. In the bar nothing folds: the free stretch
//! gives way first, then Ctrl+K's button becomes an icon. In the strip the chips shrink first, and
//! those that still do not fit go into one `+N` menu.

/// The free stretch the search pill leaves at least, so the window stays movable by its bar.
pub const SPACE_MIN: f32 = 48.0;
/// Between two of a bar's children.
pub const GAP: f32 = 2.0;

/// Ctrl+K's button (#986): the pill, or the icon where it does not fit.
pub const SEARCH_PILL: f32 = 210.0;
pub const SEARCH_ICON: f32 = 28.0;

/// A tab's chip: never narrower, not even alone beside `+N` in the narrowest strip, and never wider.
pub const CHIP_MIN: f32 = 72.0;
pub const CHIP_MAX: f32 = 200.0;
/// The room a chip needs for some letters of its name beside its icon and the ×: without it, chips
/// fold.
pub const CHIP_FIT: f32 = 96.0;
/// The `+N` button.
pub const MORE: f32 = 44.0;

/// How wide the free stretch is beside `items` (their widths) in a bar `avail` wide.
pub fn space(items: &[f32], avail: f32) -> f32 {
    avail - items.iter().sum::<f32>() - GAP * items.len() as f32
}

/// Whether Ctrl+K's button is the pill, with a free stretch `space` wide beside the icon.
pub fn search_pill(space: f32) -> bool {
    space + SEARCH_ICON >= SEARCH_PILL + SPACE_MIN
}

/// How many of `count` chips a strip `avail` wide shows: all of them while each has room for its
/// name, else as many as do beside the `+N` button.
pub fn chips(count: usize, avail: f32) -> usize {
    let each = CHIP_FIT + GAP;
    if count as f32 * each <= avail {
        return count;
    }
    let fit = ((avail - MORE - GAP) / each).floor().max(1.0) as usize;
    fit.min(count)
}

/// Which of `count` chips are drawn when `shown` fit: the first ones, the last of them replaced by
/// the `active` one when that would fold.
pub fn drawn(count: usize, shown: usize, active: Option<usize>) -> Vec<usize> {
    let mut drawn: Vec<usize> = (0..shown.min(count)).collect();
    if let Some(active) = active.filter(|a| (shown..count).contains(a))
        && let Some(last) = drawn.last_mut()
    {
        *last = active;
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #986: the free stretch gives way first, and the search is the pill only where that leaves
    /// the stretch its least; else the icon.
    #[test]
    fn the_search_is_a_pill_where_the_stretch_has_room() {
        let items = [100.0, 30.0];
        assert!(search_pill(space(&items, 900.0)));
        assert!(!search_pill(space(&items, 300.0)));
        let edge = SEARCH_PILL + SPACE_MIN - SEARCH_ICON;
        assert!(search_pill(edge) && !search_pill(edge - 1.0));
    }

    /// Whatever the width, the chips at their least and the `+N` button stay inside it, down to one
    /// chip, and none folds while they all fit.
    #[test]
    fn the_chips_never_run_out_of_the_strip() {
        for avail in (120..1600).step_by(7) {
            let avail = avail as f32;
            assert_eq!(chips(0, avail), 0);
            for count in 1..30 {
                let shown = chips(count, avail);
                assert!((1..=count).contains(&shown), "{count} in {avail}: {shown}");
                let more = if shown < count { MORE + GAP } else { 0.0 };
                let used = shown as f32 * (CHIP_MIN + GAP) + more;
                assert!(used <= avail, "{count} in {avail}: {used}");
                let all = count as f32 * (CHIP_FIT + GAP) <= avail;
                assert_eq!(shown == count, all, "{count} in {avail}");
            }
        }
    }

    #[test]
    fn the_active_chip_is_always_drawn() {
        assert_eq!(drawn(5, 5, Some(4)), [0, 1, 2, 3, 4]);
        assert_eq!(drawn(5, 3, Some(1)), [0, 1, 2]);
        assert_eq!(drawn(5, 3, Some(4)), [0, 1, 4]);
        assert_eq!(drawn(5, 3, None), [0, 1, 2]);
        assert_eq!(drawn(0, 0, None), [0usize; 0]);
    }
}
