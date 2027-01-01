//! How the title bar and the tab strip fit the window. In the bar nothing folds: the free stretch
//! gives way first, then the overview's button loses its word, then Ctrl+K's button becomes an icon. In the strip each chip is as wide as its
//! name; once they do not fit the longest names are cut first, and those chips that still do not fit
//! go into one `+N` menu.

/// The free stretch the search pill leaves at least, so the window stays movable by its bar.
pub const SPACE_MIN: f32 = 48.0;
/// Between two of a bar's children.
pub const GAP: f32 = 2.0;

/// Ctrl+K's button (#986): the pill, or the icon where it does not fit.
pub const SEARCH_PILL: f32 = 210.0;
pub const SEARCH_ICON: f32 = 28.0;

/// The overview's button beside it: with its word, or the icon alone.
pub const OVERVIEW_WORD: f32 = 96.0;
pub const OVERVIEW_ICON: f32 = 28.0;
/// What keeps it off the pill.
pub const OVERVIEW_LEFT: f32 = 4.0;

/// The least a message takes as the one line in the bar, and its gap from the bell.
pub const MESSAGE: f32 = 200.0;
pub const MESSAGE_GAP: f32 = 6.0;

/// The widest a tab's chip gets.
pub const CHIP_MAX: f32 = 320.0;
/// The least a chip whose name is cut keeps before one of them goes into `+N`: room for some eight
/// letters. One with a shorter name never has it cut.
pub const CHIP_MIN: f32 = 108.0;
/// The same for the chip in front.
pub const CHIP_FRONT: f32 = 136.0;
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

/// Whether the overview's button has its word, with a free stretch `space` wide beside both icons: only
/// where the pill of Ctrl+K and a message in the bar have their room too.
pub fn overview_word(space: f32) -> bool {
    search_pill(space + OVERVIEW_ICON - OVERVIEW_WORD - MESSAGE - MESSAGE_GAP)
}

/// The chips a strip `avail` wide shows, in their order, and how wide each is. `wants`: how wide each
/// is with its whole name; `front`: the one in front, which never folds. While there is room each has
/// up to `spare` more, for the button that comes under the pointer; the one in front, whose button is
/// always there, has that in its `wants`.
pub fn chips(wants: &[f32], front: Option<usize>, spare: f32, avail: f32) -> Vec<(usize, f32)> {
    // Without one there is none to keep where the room is under none.
    if wants.is_empty() {
        return Vec::new();
    }
    let want = |i: usize| wants[i].min(CHIP_MAX);
    let least = |i: usize| want(i).min(if Some(i) == front { CHIP_FRONT } else { CHIP_MIN });
    let sum =
        |shown: &[usize], of: &dyn Fn(usize) -> f32| shown.iter().map(|&i| of(i)).sum::<f32>();
    let room = |shown: &[usize]| {
        let more = if shown.len() < wants.len() { MORE + GAP } else { 0.0 };
        avail - more - GAP * shown.len() as f32
    };
    let mut shown: Vec<usize> = (0..wants.len()).collect();
    if sum(&shown, &least) > room(&shown) {
        shown = vec![front.unwrap_or(0)];
        for i in (0..wants.len()).filter(|i| *i != shown[0]).collect::<Vec<_>>() {
            shown.push(i);
            if sum(&shown, &least) > room(&shown) {
                shown.pop();
                break;
            }
        }
        shown.sort_unstable();
    }
    let room = room(&shown);
    let left = room - sum(&shown, &want);
    if left >= 0.0 {
        let more = (left / shown.len().max(1) as f32).min(spare).floor();
        let more = |i: usize| if Some(i) == front { 0.0 } else { more };
        return shown.into_iter().map(|i| (i, want(i) + more(i))).collect();
    }
    // The width at which the longest are cut, so that all of them fit.
    let (mut low, mut high) = (0.0, CHIP_MAX);
    for _ in 0..16 {
        let cut = (low + high) / 2.0;
        let fits = sum(&shown, &|i| want(i).min(cut).max(least(i))) <= room;
        if fits { low = cut } else { high = cut }
    }
    let width = |i: usize| want(i).min(low.floor()).max(least(i)).min(room);
    shown.into_iter().map(|i| (i, width(i))).collect()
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
        // The word goes first.
        let word = edge + OVERVIEW_WORD - OVERVIEW_ICON + MESSAGE + MESSAGE_GAP;
        assert!(overview_word(word) && !overview_word(word - 1.0) && search_pill(word - 1.0));
    }

    /// Whatever the width, the chips and the `+N` button stay inside it, down to one chip, the one in
    /// front among them.
    #[test]
    fn the_chips_never_run_out_of_the_strip() {
        assert_eq!(chips(&[], None, 28.0, 600.0), []);
        assert_eq!(chips(&[], None, 28.0, -10.0), [], "a strip narrower than its own buttons");
        let wants: Vec<f32> = (0..30).map(|i| 60.0 + (i * 37 % 300) as f32).collect();
        for avail in (120..1600).step_by(7).map(|avail| avail as f32) {
            for count in 1..wants.len() {
                let front = count / 2;
                let shown = chips(&wants[..count], Some(front), 28.0, avail);
                let more = if shown.len() < count { MORE + GAP } else { 0.0 };
                let used: f32 = shown.iter().map(|(_, width)| width + GAP).sum::<f32>() + more;
                assert!(used <= avail + 0.01, "{count} in {avail}: {used}");
                assert!(shown.iter().any(|(i, _)| *i == front), "{count} in {avail}");
                assert!(shown.is_sorted_by_key(|(i, _)| *i));
            }
        }
    }

    #[test]
    fn a_name_is_cut_only_where_there_is_no_room_for_it() {
        let wide = [250.0, 90.0, 400.0];
        let shown = |avail| chips(&wide, Some(1), 28.0, avail);
        assert_eq!(shown(1000.0), [(0, 278.0), (1, 90.0), (2, 348.0)]);
        // The longest first, and a short one never.
        assert_eq!(shown(596.0), [(0, 250.0), (1, 90.0), (2, 250.0)]);
        assert_eq!(shown(321.0), [(0, 112.0), (1, 90.0), (2, 112.0)]);
        // Then the last one folds, unless it is the one in front.
        assert_eq!(shown(300.0).iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1]);
        let last = chips(&wide, Some(2), 28.0, 300.0);
        assert_eq!(last.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 2]);
        assert!(last[1].1 >= CHIP_FRONT, "{last:?}");
    }
}
