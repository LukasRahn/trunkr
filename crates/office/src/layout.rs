//! The agent office's layout rules (Electron's `src/shared/office-layout.ts` at 1d9af70f): where
//! the desks of a room stand, how a room grows, how rooms sit on the building's grid, who keeps
//! which desk between updates, how name tags stay off each other, and the page's zoom and pan.
//! Nothing here draws, so every rule that once shipped wrong (desks on the meeting table, figures
//! changing desks when a neighbour left, tags piling up) is testable without a canvas.
//!
//! Coordinates are tiles: `i` runs along the right-back wall, `j` along the left-back wall, a
//! room's back corner is (0, 0). The screen projection is the scene's business.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt2 {
    pub i: f32,
    pub j: f32,
}

/// A room is `ROOM_W` tiles along i; along j it grows with the desks it needs ([`room_height`]).
pub const ROOM_W: f32 = 11.0;
pub const ROOM_H_MIN: f32 = 9.0;
/// Tiles of corridor between rooms.
pub const ROOM_GAP: f32 = 2.0;

/// The round meeting table, its rug and the radius of the six seats around it.
pub const TABLE: Pt2 = Pt2 { i: 4.6, j: 4.4 };
pub const TABLE_RUG_R: f32 = 2.8;
pub const TABLE_SEAT_R: f32 = 2.05;
pub const EASEL: Pt2 = Pt2 { i: 2.4, j: 0.9 };
pub const BOARD_SPOT: Pt2 = Pt2 { i: 2.4, j: 1.75 };

/// The strip along a room's front edge where the sofa, coffee machine and cabinet stand: nothing
/// else goes inside it (tiles from the room's far edge).
pub const FURNITURE_BAND: f32 = 1.6;

/// Where the first floor row of desks starts along j: behind the rug (it reaches
/// `TABLE.j + TABLE_RUG_R` = 7.2, the table's front chairs sit at 6.45).
pub const FLOOR_ROW_J0: f32 = 7.8;
const FLOOR_ROW_STEP: f32 = 3.0;
const WALL_SEATS: usize = 5;

/// The six seats around the meeting table.
pub fn table_seats() -> [Pt2; 6] {
    std::array::from_fn(|k| {
        let a = (k as f32 + 0.5) / 6.0 * std::f32::consts::TAU;
        Pt2 { i: TABLE.i + a.cos() * TABLE_SEAT_R, j: TABLE.j + a.sin() * TABLE_SEAT_R }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Along {
    I,
    J,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Desk {
    pub i0: f32,
    pub j0: f32,
    pub along: Along,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seat {
    pub desk: Desk,
    /// Where the figure sits.
    pub at: Pt2,
    /// Where the monitor stands on the desk.
    pub screen: Pt2,
}

fn wall_j(j0: f32) -> Seat {
    let desk = Desk { i0: 0.4, j0, along: Along::J };
    Seat { desk, at: Pt2 { i: 1.85, j: j0 + 1.0 }, screen: Pt2 { i: 0.7, j: j0 + 1.0 } }
}

fn wall_i(i0: f32) -> Seat {
    let desk = Desk { i0, j0: 0.4, along: Along::I };
    Seat { desk, at: Pt2 { i: i0 + 1.0, j: 1.85 }, screen: Pt2 { i: i0 + 1.0, j: 0.7 } }
}

fn floor_i(i0: f32, j0: f32) -> Seat {
    let desk = Desk { i0, j0, along: Along::I };
    Seat { desk, at: Pt2 { i: i0 + 1.0, j: j0 + 1.45 }, screen: Pt2 { i: i0 + 1.0, j: j0 + 0.3 } }
}

/// Wall desks first (a small workspace fills the walls and never looks half-built), then rows of
/// three across the floor, each row three tiles deeper, starting behind the meeting table.
pub fn seats_for(count: usize) -> Vec<Seat> {
    let mut seats = vec![wall_j(1.0), wall_i(3.2), wall_j(4.0), wall_i(6.2), wall_i(9.2)];
    let mut row = 0.0;
    while seats.len() < count {
        let j0 = FLOOR_ROW_J0 + row * FLOOR_ROW_STEP;
        seats.extend([floor_i(2.4, j0), floor_i(5.4, j0), floor_i(8.4, j0)]);
        row += 1.0;
    }
    seats
}

/// A room's depth along j for `count` panes: the minimum, plus one row's worth per floor row.
pub fn room_height(count: usize) -> f32 {
    ROOM_H_MIN + count.saturating_sub(WALL_SEATS).div_ceil(3) as f32 * FLOOR_ROW_STEP
}

/// Where one room stands on the building grid.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomFrame {
    /// Tile offset of the room's back corner.
    pub oi: f32,
    pub oj: f32,
    /// The room's depth along j: its row's depth, so rooms side by side share a front edge.
    pub h: f32,
    pub seats: Vec<Seat>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoomGrid {
    /// One per room, in the order of the pane counts handed in.
    pub frames: Vec<RoomFrame>,
    /// The building's extent in tiles.
    pub ti: f32,
    pub tj: f32,
}

/// Rooms (given by their pane counts) on one grid: up to three in a row, beyond that a near-square
/// grid that keeps the building from turning into a corridor. Each row is as deep as its deepest
/// room, not the whole building: a one-pane room does not turn into an empty hall because a room in
/// another row has twelve.
///
/// A count is the seats a room needs, not its figures: figures keep their desk (`assign_stable`),
/// so after others leave the highest desk still held may lie beyond the figure count. Electron's
/// scene passes `max(figures, highest kept slot + 1)` (`office-scene.ts`, `render`); the scene of
/// part B has to do the same.
pub fn layout_rooms(counts: &[usize]) -> RoomGrid {
    let n = counts.len();
    if n == 0 {
        return RoomGrid { frames: vec![], ti: ROOM_W, tj: ROOM_H_MIN };
    }
    let cols = if n <= 3 { n } else { (n as f32).sqrt().ceil() as usize };
    let mut frames = Vec::with_capacity(n);
    let mut oj = 0.0;
    for row in counts.chunks(cols) {
        let h = row.iter().map(|&c| room_height(c)).fold(ROOM_H_MIN, f32::max);
        for (col, &count) in row.iter().enumerate() {
            let oi = col as f32 * (ROOM_W + ROOM_GAP);
            frames.push(RoomFrame { oi, oj, h, seats: seats_for(count) });
        }
        oj += h + ROOM_GAP;
    }
    RoomGrid { frames, ti: cols as f32 * ROOM_W + (cols - 1) as f32 * ROOM_GAP, tj: oj - ROOM_GAP }
}

/// Slots (desks, room colours) by id, kept between updates: an id that holds a slot keeps it, a
/// newcomer gets the lowest slot nobody holds, an id that left frees its slot. Seats by list index
/// moved every figure one desk over when the first pane closed. Two ids arriving with the same slot
/// (a pane moved between rooms) are pulled apart: the first in order keeps it.
pub fn assign_stable(prev: &HashMap<String, usize>, ids: &[&str]) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    let mut taken = HashSet::new();
    let mut pending = Vec::new();
    for &id in ids {
        match prev.get(id) {
            Some(&slot) if !taken.contains(&slot) => {
                taken.insert(slot);
                out.insert(id.to_string(), slot);
            }
            _ => pending.push(id),
        }
    }
    let mut next = 0;
    for id in pending {
        while taken.contains(&next) {
            next += 1;
        }
        taken.insert(next);
        out.insert(id.to_string(), next);
    }
    out
}

/// A name tag on screen, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LabelBox {
    fn overlaps(&self, o: &LabelBox) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// Push overlapping tags apart, up only. The lowest tag on screen (the figure nearest the camera)
/// stays; every tag that would cover one already placed moves up until it is `gap` clear of all of
/// them. Up rather than sideways: a tag's x is its figure's x. Returns the boxes in input order.
pub fn resolve_label_overlaps(boxes: &[LabelBox], gap: f32) -> Vec<LabelBox> {
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    // Lowest first; a stable sort keeps input order among equals, as Electron's `|| a - b`. The
    // `+ 0.0` makes -0 equal to 0 as JavaScript's subtraction does (`total_cmp` alone puts 0 above
    // -0), and a tag rounded up from just below 0 is -0.
    order.sort_by(|&a, &b| (boxes[b].y + 0.0).total_cmp(&(boxes[a].y + 0.0)));
    let mut out = boxes.to_vec();
    let mut placed: Vec<LabelBox> = Vec::with_capacity(boxes.len());
    for idx in order {
        let mut b = boxes[idx];
        let mut moved = true;
        while moved {
            moved = false;
            for p in &placed {
                if b.overlaps(p) {
                    b.y = p.y - b.h - gap;
                    moved = true;
                }
            }
        }
        placed.push(b);
        out[idx] = b;
    }
    out
}

const MAX_ZOOM: u8 = 3;

/// The zoom stops for a scene whose largest fitting scale is `fit`: the fit itself when the scene
/// is bigger than the window (a fraction, blitted smoothly), else the whole number under it (a
/// fraction above 1 would need smoothing or uneven pixels), then whole numbers up to 3x.
pub fn zoom_levels(fit: f32) -> Vec<f32> {
    let base = if fit >= 1.0 { fit.floor().min(f32::from(MAX_ZOOM)) } else { fit };
    let mut levels = vec![base];
    levels.extend((1..=MAX_ZOOM).map(f32::from).filter(|&z| z > base));
    levels
}

/// One stop up or down from `current`; a value between stops (the fit moved under a resize) snaps
/// to the nearest stop on that side. Stays put at either end. `levels` are [`zoom_levels`]'s, never
/// empty.
pub fn step_zoom(levels: &[f32], current: f32, up: bool) -> f32 {
    const EPS: f32 = 1e-6;
    let (first, last) = (levels[0], levels[levels.len() - 1]);
    if up {
        levels.iter().copied().find(|&l| l > current + EPS).unwrap_or(last)
    } else {
        levels.iter().rev().copied().find(|&l| l < current - EPS).unwrap_or(first)
    }
}

/// Where the scene's top-left goes (x, y): centred on an axis where it fits, else clamped so the
/// scene always covers the whole window on that axis (no dragging it out of view).
pub fn clamp_pan(pan: (f32, f32), scene: (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let axis = |p: f32, s: f32, w: f32| if s <= w { (w - s) / 2.0 } else { p.max(w - s).min(0.0) };
    (axis(pan.0, scene.0, window.0), axis(pan.1, scene.1, window.1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Daylight {
    Day,
    Evening,
    Night,
}

/// What the windows show and whether the lamps are on, by the local hour: daylight from 7 to 17,
/// dusk until 21, night otherwise. An agent running at 2 a.m. sits under a desk lamp.
pub fn daylight(hour: u32) -> Daylight {
    match hour {
        7..=17 => Daylight::Day,
        18..=20 => Daylight::Evening,
        _ => Daylight::Night,
    }
}

/// A palette index (of `n > 0`) for an id: the same id always dresses the same, whatever order the
/// figures appeared in. FNV-1a over the id's UTF-16 units, as Electron's `charCodeAt`.
pub fn look_index(id: &str, n: usize) -> usize {
    let h = id
        .encode_utf16()
        .fold(0x811c_9dc5_u32, |h, c| (h ^ u32::from(c)).wrapping_mul(0x0100_0193));
    h as usize % n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pane_gets_a_seat_wall_desks_first() {
        for n in [0, 1, 5, 6, 8, 12, 20] {
            assert!(seats_for(n).len() >= n, "{n}");
        }
        // The five wall desks are always there.
        assert_eq!(seats_for(3).len(), 5);
    }

    #[test]
    fn floor_rows_start_behind_the_tables_rug() {
        // The first cut put row one at j = 6.6 while the rug reaches 7.2 and the table's front
        // chairs sit at 6.45: with six or more panes the desks stood on the rug and the chairs.
        const { assert!(FLOOR_ROW_J0 >= TABLE.j + TABLE_RUG_R) };
        for s in &seats_for(12)[5..] {
            assert!(s.desk.j0 >= TABLE.j + TABLE_RUG_R);
        }
    }

    #[test]
    fn every_seat_chair_and_screen_lies_inside_the_room_above_the_furniture_band() {
        for n in [5, 6, 9, 12, 20] {
            let h = room_height(n);
            for s in &seats_for(n)[..n] {
                for p in [s.at, s.screen, Pt2 { i: s.desk.i0, j: s.desk.j0 }] {
                    assert!(p.i > 0.0 && p.i < ROOM_W, "{n}: {p:?}");
                    assert!(p.j > 0.0 && p.j < h - FURNITURE_BAND, "{n}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn the_table_seats_ring_the_table_off_the_rug_edge() {
        for s in table_seats() {
            let r = ((s.i - TABLE.i).powi(2) + (s.j - TABLE.j).powi(2)).sqrt();
            assert!((r - TABLE_SEAT_R).abs() < 1e-5 && r < TABLE_RUG_R);
        }
    }

    #[test]
    fn a_room_never_shrinks_below_the_minimum_and_grows_a_row_at_a_time() {
        assert_eq!(room_height(0), ROOM_H_MIN);
        assert_eq!(room_height(5), ROOM_H_MIN);
        assert!(room_height(6) > ROOM_H_MIN);
        assert_eq!(room_height(8), room_height(6));
        assert!(room_height(9) > room_height(8));
    }

    fn slots(pairs: &[(&str, usize)]) -> HashMap<String, usize> {
        pairs.iter().map(|&(id, s)| (id.to_string(), s)).collect()
    }

    #[test]
    fn existing_slots_stay_and_a_newcomer_gets_the_lowest_free_one() {
        let next = assign_stable(&slots(&[("a", 0), ("b", 1), ("c", 2)]), &["a", "c", "d"]);
        // b's freed desk, not a fourth one.
        assert_eq!(next, slots(&[("a", 0), ("c", 2), ("d", 1)]));
    }

    #[test]
    fn closing_the_first_pane_leaves_the_others_where_they_are() {
        let first = assign_stable(&HashMap::new(), &["a", "b", "c"]);
        assert_eq!(first, slots(&[("a", 0), ("b", 1), ("c", 2)]));
        assert_eq!(assign_stable(&first, &["b", "c"]), slots(&[("b", 1), ("c", 2)]));
    }

    #[test]
    fn two_ids_with_the_same_slot_are_pulled_apart_the_first_keeps_it() {
        let next = assign_stable(&slots(&[("a", 1), ("b", 1)]), &["a", "b"]);
        assert_eq!(next, slots(&[("a", 1), ("b", 0)]));
    }

    fn label(x: f32, y: f32) -> LabelBox {
        LabelBox { x, y, w: 60.0, h: 18.0 }
    }

    #[test]
    fn labels_that_do_not_touch_stay_where_they_are() {
        let input = [label(0.0, 0.0), label(100.0, 0.0), label(0.0, 40.0)];
        assert_eq!(resolve_label_overlaps(&input, 2.0), input);
    }

    #[test]
    fn an_overlapping_label_moves_up_never_sideways_or_down() {
        let out = resolve_label_overlaps(&[label(0.0, 100.0), label(10.0, 104.0)], 2.0);
        let (a, b) = (out[0], out[1]);
        assert_eq!((a.x, b.x), (0.0, 10.0));
        assert!(!a.overlaps(&b));
        // The lower one stays; the other went up.
        assert_eq!(b.y, 104.0);
        assert!(a.y < 100.0);
    }

    #[test]
    fn labels_at_minus_zero_and_zero_are_a_tie_kept_in_input_order() {
        // Electron: a stays at -0, b goes up to -20.
        let out = resolve_label_overlaps(&[label(0.0, -0.0), label(10.0, 0.0)], 2.0);
        assert_eq!((out[0].y, out[1].y), (0.0, -20.0));
        let out = resolve_label_overlaps(&[label(0.0, 100.0), label(10.0, 100.0)], 2.0);
        assert_eq!((out[0].y, out[1].y), (100.0, 80.0));
    }

    #[test]
    fn a_pile_of_six_tags_becomes_a_clean_stack_with_the_gap_between() {
        let input: Vec<_> = (0..6).map(|k| label(5.0 * k as f32, 200.0 - k as f32)).collect();
        let out = resolve_label_overlaps(&input, 2.0);
        for (i, a) in out.iter().enumerate() {
            for b in &out[i + 1..] {
                assert!(!a.overlaps(b), "{a:?} vs {b:?}");
            }
        }
        let mut ys: Vec<f32> = out.iter().map(|l| l.y).collect();
        ys.sort_by(|p, q| q.total_cmp(p));
        for w in ys.windows(2) {
            assert!(w[0] - w[1] >= 18.0 + 2.0);
        }
        // Every label keeps its x: its place in input order.
        assert!(out.iter().zip(&input).all(|(o, i)| o.x == i.x));
    }

    #[test]
    fn a_larger_scene_starts_at_its_fractional_fit_and_steps_to_whole_numbers() {
        assert_eq!(zoom_levels(0.62), [0.62, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn a_scene_with_room_to_spare_starts_at_the_whole_number_under_the_fit() {
        assert_eq!(zoom_levels(1.36), [1.0, 2.0, 3.0]);
        assert_eq!(zoom_levels(2.5), [2.0, 3.0]);
        assert_eq!(zoom_levels(1.0), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn zoom_never_goes_beyond_3x_or_below_the_fit() {
        assert_eq!(zoom_levels(4.2), [3.0]);
        assert_eq!(zoom_levels(0.2)[0], 0.2);
    }

    #[test]
    fn step_zoom_walks_the_levels_and_stops_at_both_ends() {
        let levels = [0.62, 1.0, 2.0, 3.0];
        assert_eq!(step_zoom(&levels, 0.62, true), 1.0);
        assert_eq!(step_zoom(&levels, 1.0, true), 2.0);
        assert_eq!(step_zoom(&levels, 3.0, true), 3.0);
        assert_eq!(step_zoom(&levels, 1.0, false), 0.62);
        assert_eq!(step_zoom(&levels, 0.62, false), 0.62);
        // Between levels (the fit changed under a resize): the nearest stop on that side.
        assert_eq!(step_zoom(&levels, 1.5, true), 2.0);
        assert_eq!(step_zoom(&levels, 1.5, false), 1.0);
    }

    #[test]
    fn a_scene_smaller_than_the_window_is_centred_whatever_the_pan_says() {
        assert_eq!(clamp_pan((500.0, -900.0), (400.0, 300.0), (1000.0, 800.0)), (300.0, 250.0));
    }

    #[test]
    fn a_larger_scene_drags_until_its_far_edge_reaches_the_window_edge() {
        let (scene, window) = ((2000.0, 1600.0), (1000.0, 800.0));
        assert_eq!(clamp_pan((0.0, 0.0), scene, window), (0.0, 0.0));
        assert_eq!(clamp_pan((300.0, 300.0), scene, window), (0.0, 0.0));
        assert_eq!(clamp_pan((-5000.0, -5000.0), scene, window), (-1000.0, -800.0));
        assert_eq!(clamp_pan((-250.0, -100.0), scene, window), (-250.0, -100.0));
    }

    #[test]
    fn a_wide_short_scene_is_centred_on_the_short_axis_only() {
        assert_eq!(clamp_pan((-50.0, 999.0), (2000.0, 300.0), (1000.0, 800.0)), (-50.0, 250.0));
    }

    #[test]
    fn up_to_three_rooms_share_a_row_beyond_that_a_near_square_grid() {
        let three = layout_rooms(&[1, 1, 1]);
        let at: Vec<_> = three.frames.iter().map(|f| (f.oi, f.oj)).collect();
        assert_eq!(at, [(0.0, 0.0), (ROOM_W + 2.0, 0.0), (2.0 * (ROOM_W + 2.0), 0.0)]);
        let seven = layout_rooms(&[1; 7]);
        assert!(seven.frames[3].oj > 0.0);
        assert_eq!(seven.frames[3].oi, 0.0);
    }

    #[test]
    fn a_small_room_shares_its_rows_height_but_not_another_rows() {
        let big = room_height(12);
        let l = layout_rooms(&[12, 1, 1, 1]);
        let h: Vec<_> = l.frames.iter().map(|f| f.h).collect();
        assert_eq!(h, [big, big, ROOM_H_MIN, ROOM_H_MIN]);
        // Four rooms: two columns, so the third one opens the next row.
        assert_eq!(l.frames[3].oj, big + 2.0);
        assert_eq!(l.tj, big + 2.0 + ROOM_H_MIN);
    }

    #[test]
    fn no_rooms_is_an_empty_grid_of_one_rooms_size() {
        assert_eq!(layout_rooms(&[]), RoomGrid { frames: vec![], ti: ROOM_W, tj: ROOM_H_MIN });
    }

    #[test]
    fn day_from_7_to_17_evening_until_21_night_otherwise() {
        for (hour, want) in [
            (7, Daylight::Day),
            (12, Daylight::Day),
            (17, Daylight::Day),
            (18, Daylight::Evening),
            (20, Daylight::Evening),
            (21, Daylight::Night),
            (23, Daylight::Night),
            (0, Daylight::Night),
            (6, Daylight::Night),
        ] {
            assert_eq!(daylight(hour), want, "{hour}");
        }
    }

    #[test]
    fn a_look_follows_the_id_and_spreads_over_the_palette() {
        assert_eq!(look_index("pane-7", 8), look_index("pane-7", 8));
        let seen: HashSet<_> = (0..40).map(|k| look_index(&format!("pane-{k}"), 8)).collect();
        assert!(seen.len() >= 6 && seen.iter().all(|&v| v < 8));
        assert_ne!(look_index("pane-1", 8), look_index("pane-2", 8));
    }

    #[test]
    fn a_look_is_the_one_electron_picks() {
        // Electron's `lookIndex` at 1d9af70f, run as it ships.
        assert_eq!(look_index("", 8), 5);
        assert_eq!(look_index("pane-7", 8), 7);
        assert_eq!(look_index("pane-7", 1_000_003), 335_799);
        assert_eq!(look_index("leaf-\u{e4}", 1_000_003), 563_081);
        assert_eq!(look_index("x\u{1F600}y", 1_000_003), 559_361);
        assert_eq!(look_index(&"a".repeat(100), 7), 5);
    }
}
