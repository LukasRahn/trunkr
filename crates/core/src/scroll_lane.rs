//! The scroll lane of a terminal pane: a thumb in a track, and marks for rows worth finding again.
//! Everything is in lines and pixels, so it holds for any font size; the marks lie where the thumb
//! is once their row stands in the middle of the view.

/// The shortest thumb that can still be taken hold of.
const MIN_THUMB: f32 = 28.0;

/// The rows a mark's row is shown below the view's top when it is gone to: some of what is before.
const LEAD: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lane {
    /// The track's height in pixels.
    pub track: f32,
    /// The rows above the screen, and the screen's.
    pub history: usize,
    pub rows: usize,
}

impl Lane {
    /// The thumb's height.
    pub fn length(&self) -> f32 {
        let part = self.rows as f32 / (self.history + self.rows).max(1) as f32;
        (self.track * part).clamp(MIN_THUMB.min(self.track), self.track)
    }

    /// How far the thumb's top can go.
    fn way(&self) -> f32 {
        (self.track - self.length()).max(0.0)
    }

    /// The thumb's top in a view `offset` rows above the end; between two rows while it glides.
    pub fn top(&self, offset: f32) -> f32 {
        if self.history == 0 {
            return 0.0;
        }
        self.way() * (1.0 - (offset / self.history as f32).clamp(0.0, 1.0))
    }

    /// How far above the end the view is with the thumb's top at `top`.
    pub fn offset(&self, top: f32) -> usize {
        let way = self.way();
        if way <= 0.0 {
            return 0;
        }
        (self.history as f32 * (1.0 - (top / way).clamp(0.0, 1.0))).round() as usize
    }

    /// Where the mark of `row`, counted from the oldest, lies.
    pub fn mark(&self, row: usize) -> f32 {
        let (row, rows, history) = (row as f32 + 0.5, self.rows as f32, self.history as f32);
        let top = (row - rows / 2.0).clamp(0.0, history);
        let at = if history > 0.0 { self.way() * top / history } else { 0.0 };
        at + self.length() * ((row - top) / rows.max(1.0)).clamp(0.0, 1.0)
    }

    /// How far above the end the view is with `row` near its top.
    pub fn show(&self, row: usize) -> usize {
        self.history.saturating_sub(row.saturating_sub(LEAD))
    }

    /// The marks of `rows` (in order), one for each pixel at most: of those that fall on one, the
    /// one that `weighs` most, the newest of equals. Each with its row.
    pub fn marks<T: Copy>(
        &self,
        rows: impl IntoIterator<Item = (usize, T)>,
        weighs: impl Fn(T) -> u8,
    ) -> Vec<(f32, usize, T)> {
        let mut out: Vec<(f32, usize, T)> = Vec::new();
        for (row, what) in rows {
            let y = self.mark(row).round();
            match out.last_mut() {
                Some(last) if last.0 == y => {
                    if weighs(what) >= weighs(last.2) {
                        *last = (y, row, what);
                    }
                }
                _ => out.push((y, row, what)),
            }
        }
        out
    }
}

/// The mark nearest to `y` of those no further than `reach` from it, the one that `weighs` most of
/// two as near.
pub fn nearest<T: Copy>(
    marks: &[(f32, usize, T)],
    y: f32,
    reach: f32,
    weighs: impl Fn(T) -> u8,
) -> Option<(f32, usize, T)> {
    let far = |mark: &(f32, usize, T)| (mark.0 - y).abs();
    let near = marks.iter().filter(|mark| far(mark) <= reach);
    near.min_by(|a, b| {
        let by_weight = weighs(b.2).cmp(&weighs(a.2));
        far(a).total_cmp(&far(b)).then(by_weight)
    })
    .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANE: Lane = Lane { track: 500.0, history: 960, rows: 40 };

    #[test]
    fn the_thumb_goes_from_end_to_end_and_back_to_the_row_it_shows() {
        assert_eq!(LANE.length(), MIN_THUMB, "20 px would be too short");
        assert_eq!((LANE.top(0.0), LANE.top(960.0)), (472.0, 0.0));
        for offset in [0, 1, 7, 480, 959, 960] {
            assert_eq!(LANE.offset(LANE.top(offset as f32)), offset);
        }
        assert_eq!((LANE.offset(-50.0), LANE.offset(9999.0)), (960, 0), "held past an end");
        let short = Lane { track: 500.0, history: 10, rows: 40 };
        assert_eq!((short.length(), short.top(0.0)), (400.0, 100.0));
        // Nothing to scroll, or no room at all.
        for lane in [Lane { history: 0, ..LANE }, Lane { track: 0.0, ..LANE }] {
            assert_eq!((lane.top(3.0), lane.offset(3.0)), (0.0, 0));
        }
    }

    #[test]
    fn a_mark_lies_in_the_thumb_whenever_its_row_is_in_view() {
        for lane in [LANE, Lane { track: 500.0, history: 10, rows: 40 }] {
            for row in 0..lane.history + lane.rows {
                let y = lane.mark(row);
                assert!(y >= lane.mark(row.saturating_sub(1)) && y <= lane.track);
                // The views with the row in their middle, or as near to it as they get.
                let top = row.saturating_sub(lane.rows / 2).min(lane.history);
                let at = lane.top((lane.history - top) as f32);
                assert!(y >= at - 1.0 && y <= at + lane.length() + 1.0, "{row}: {y} by {at}");
            }
        }
    }

    #[test]
    fn a_row_gone_to_stands_near_the_top() {
        assert_eq!(LANE.show(500), 960 - 498);
        assert_eq!((LANE.show(0), LANE.show(1)), (960, 960));
        assert_eq!(LANE.show(999), 0, "one on the screen is there already");
    }

    #[test]
    fn marks_that_fall_on_one_pixel_are_one_and_the_heavier_shows() {
        let weigh = |failed: bool| u8::from(failed);
        let all = LANE.marks((0..1000).map(|row| (row, row == 500)), weigh);
        assert!(all.len() <= 501, "{}", all.len());
        let failed: Vec<_> = all.iter().filter(|m| m.2).collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].1, 500);
        let y = failed[0].0;
        assert_eq!(nearest(&all, y + 0.4, 3.0, weigh).unwrap().1, 500);
        assert_eq!(nearest(&all, -20.0, 3.0, weigh), None);
        assert_eq!(nearest::<bool>(&[], 5.0, 3.0, weigh), None);
        let two = [(10.0, 1, false), (12.0, 2, true)];
        assert_eq!(nearest(&two, 11.0, 3.0, weigh).unwrap().1, 2);
    }
}
