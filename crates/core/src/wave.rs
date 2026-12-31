//! The wave a change of theme goes through the window as, without a UI: the front that moves over
//! the window, what of the old look still shows at each moment of it, and the strokes of light it
//! leaves behind. All of it is worked out from the time alone, so it can be broken off, and a second
//! one can follow the first. Lengths are the screen's pixels.

use std::f32::consts::{PI, TAU};

use crate::chrome::Rgba;
use crate::oklab;

/// Left, top, right, bottom.
pub type Area = [f32; 4];

/// A step in a round edge is at most this far beside it: the light on the edge covers that.
const STAIR: f32 = 1.5;
/// The highest piece an edge is made of.
const HIGHEST: f32 = 24.0;
/// How far within the circle the looks meet: under the middle of the line on its edge, which hides
/// the steps there.
const SEAM: f32 = 0.75;
/// How many steps a soft edge has: from one to the next no eye sees a line, however dark it is on one
/// side and light on the other.
const SOFT_STEPS: f32 = 150.0;

/// Where the new look begins and the old one ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Front {
    /// The new look is inside of a circle that grows.
    Round { x: f32, y: f32, r: f32 },
    /// It comes over the whole width: the old one is gone at `y` and whole at `y + deep`, which is
    /// above it when `deep` is less than 0.
    Level { y: f32, deep: f32 },
}

/// 0 up to `from`, 1 from `to` on, and soft in between.
fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let x = ((x - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl Front {
    /// How far the point lies outside of the new look; less than 0 inside of it.
    pub fn far(&self, x: f32, y: f32) -> f32 {
        match *self {
            Front::Round { x: cx, y: cy, r } => (x - cx).hypot(y - cy) - r,
            Front::Level { y: at, deep } => (y - at) * deep.signum(),
        }
    }

    /// How much of the old look is left at the point.
    pub fn left(&self, x: f32, y: f32) -> f32 {
        match *self {
            Front::Round { .. } => f32::from(u8::from(self.far(x, y) >= 0.0)),
            Front::Level { deep, .. } => smooth(0.0, deep.abs().max(1.0), self.far(x, y)),
        }
    }

    /// Whether the new look shows anywhere in `area`.
    pub fn reaches(&self, [left, top, right, foot]: Area) -> bool {
        match *self {
            Front::Round { x, y, .. } => self.far(x.clamp(left, right), y.clamp(top, foot)) < 0.0,
            Front::Level { deep, .. } => {
                let near = if deep < 0.0 { foot } else { top };
                self.far(0.0, near) < deep.abs()
            }
        }
    }

    /// The parts of `area` where the old look is left, each with how much of it.
    pub fn cut(&self, area: Area, out: &mut Vec<(Area, f32)>) {
        let [left, top, right, foot] = area;
        if right <= left || foot <= top {
            return;
        }
        match *self {
            Front::Round { x, y, r } => cut_round(area, (x, y, (r - SEAM).max(0.0)), out),
            Front::Level { y, deep } => {
                let (from, to) = if deep < 0.0 { (y + deep, y) } else { (y, y + deep) };
                let step = ((to - from) / SOFT_STEPS).max(1.0);
                // What it has not reached is whole, and stays one piece.
                let (whole, soft) = if deep < 0.0 {
                    ([left, top, right, foot.min(from)], [left, top.max(from), right, foot.min(to)])
                } else {
                    ([left, top.max(to), right, foot], [left, top.max(from), right, foot.min(to)])
                };
                if whole[3] > whole[1] {
                    out.push((whole, 1.0));
                }
                let mut at = soft[1];
                while at < soft[3] {
                    // The steps lie at the same places in every area.
                    let next = (((at - from) / step + 0.01).floor() + 1.0) * step + from;
                    let next = next.max(at + 0.5).min(soft[3]);
                    let left_of_it = self.left(0.0, (at + next) / 2.0);
                    if left_of_it > 0.0 {
                        out.push(([left, at, right, next], left_of_it));
                    }
                    at = next;
                }
            }
        }
    }
}

/// What of `area` lies outside of the circle, in bands: low ones where the edge runs level, high ones
/// where it is steep. They are the circle's and the same for every area, so what lies over each other
/// ends in one place.
fn cut_round(area: Area, (x, y, r): (f32, f32, f32), out: &mut Vec<(Area, f32)>) {
    let [left, top, right, foot] = area;
    let near = (x.clamp(left, right) - x).hypot(y.clamp(top, foot) - y);
    if near >= r {
        return out.push((area, 1.0));
    }
    let far = (left - x).abs().max((right - x).abs()).hypot((top - y).abs().max((foot - y).abs()));
    if far <= r {
        return;
    }
    if right - left <= 2.0 * STAIR && foot - top > right - left {
        // A line that stands is cut once at each end, not into bands.
        let from = out.len();
        cut_round([top, left, foot, right], (y, x, r), out);
        out[from..].iter_mut().for_each(|([a, b, c, d], _)| {
            std::mem::swap(a, b);
            std::mem::swap(c, d);
        });
        return;
    }
    let (over, under) = (y - r, y + r);
    if top < over {
        out.push(([left, top, right, over], 1.0));
    }
    // No band leaves the edge by more than STAIR, at neither of its ends.
    let low = 2.0 * STAIR;
    let high = |at: f32| (low * r / (at - y).abs().max(1.0)).clamp(low, HIGHEST);
    let mut at = over;
    while at < foot.min(under) {
        let next = at + high(at).min(high(at + high(at)));
        // The last two share what is left.
        let next = match under - at {
            rest if rest <= low => under,
            rest if rest < next - at + low => at + rest / 2.0,
            _ => next,
        };
        let (from, to) = (at.max(top), next.min(foot));
        if to > from {
            let middle = (at + next) / 2.0 - y;
            let half = (r * r - middle * middle).max(0.0).sqrt();
            if x - half > left {
                out.push(([left, from, right.min(x - half), to], 1.0));
            }
            if x + half < right {
                out.push(([left.max(x + half), from, right, to], 1.0));
            }
        }
        at = next;
    }
    if foot > under {
        out.push(([left, under, right, foot], 1.0));
    }
}

/// A number out of `n`, from 0 to 1, always the same one.
fn dice(n: f32) -> f32 {
    ((n * 127.1 + 311.7).sin() * 43_758.547).rem_euclid(1.0)
}

/// The colours a field of strokes has, one for each row, over and over.
pub const HUES: usize = 5;

/// A stroke of light at a front.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    /// Its middle.
    pub x: f32,
    pub y: f32,
    /// 1 where the front is, 0 where it has gone out.
    pub heat: f32,
    /// Which of the [`HUES`] it has.
    pub hue: usize,
    /// The front has not been here yet: it lies on the old look.
    pub ahead: bool,
}

/// The field the strokes stand in: how far apart they are, how far behind the front the last one goes
/// out, and how far ahead of it the first one is lit.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub pitch: (f32, f32),
    pub tail: f32,
    pub ahead: f32,
}

/// The strokes at the edge of the circle at `x`, `y` of the radius `r`, in a window `wide` and `tall`:
/// the picker's field of effort, over all of the window. Each has its place there, lights up a little
/// before the edge comes or a little after, and goes out sooner or later.
pub fn strokes(
    (x, y, r): (f32, f32, f32),
    (wide, tall): (f32, f32),
    field: &Field,
    mut each: impl FnMut(Stroke),
) {
    let (across, down) = field.pitch;
    let (reach, inner) = (r + field.ahead, (r - field.tail).max(0.0));
    let first = ((x - reach).max(0.0) / across).floor() as i32;
    let last = ((x + reach).min(wide) / across).ceil() as i32;
    for i in first..last {
        let at = (i as f32 + 0.5) * across;
        let off = at - x;
        if off.abs() >= reach {
            continue;
        }
        let outer = (reach * reach - off * off).sqrt();
        let hole = (inner * inner - off * off).max(0.0).sqrt();
        // Above the middle and below it; one piece where there is no hole between them.
        let halves = if hole > down {
            [Some((y - outer, y - hole)), Some((y + hole, y + outer))]
        } else {
            [Some((y - outer, y + outer)), None]
        };
        for (from, to) in halves.into_iter().flatten() {
            let from = (from.max(0.0) / down).floor() as i32;
            let to = (to.min(tall) / down).ceil() as i32;
            for j in from..to {
                let own = (j as f32 + 0.5) * down;
                let behind = r - off.hypot(own - y);
                let (i, row) = (i as f32, j as f32);
                let since = behind + field.ahead * (1.0 - 2.0 * dice(i * 1.37 + row * 91.7));
                let tail = field.tail * (0.35 + 0.65 * dice(i * 3.1 + row * 17.3));
                if since < 0.0 || since >= tail {
                    continue;
                }
                let heat = (1.0 - since / tail).powf(1.6);
                if heat >= 0.02 {
                    let hue = j as usize % HUES;
                    each(Stroke { x: at, y: own, heat, hue, ahead: behind < 0.0 });
                }
            }
        }
    }
}

/// From `a` to `b` round the wheel of colours, so what lies between green and orange is a yellow and
/// no mud. Colours that lie across the wheel do not mix: it stays with `a`.
pub fn round_mix(a: Rgba, b: Rgba, p: f32) -> Rgba {
    const GREY: f32 = 0.03;
    let (a_lab, b_lab) = (oklab::of(a), oklab::of(b));
    let parts = |c: [f32; 3]| (c[1].hypot(c[2]), c[2].atan2(c[1]));
    let ((a_full, a_turn), (b_full, b_turn)) = (parts(a_lab), parts(b_lab));
    // A grey has no place on the wheel: it takes the other's.
    let a_at = if a_full < GREY { b_turn } else { a_turn };
    let b_at = if b_full < GREY { a_turn } else { b_turn };
    let turn = (b_at - a_at + PI).rem_euclid(TAU) - PI;
    let p = p * ((130.0 - turn.to_degrees().abs()) / 40.0).clamp(0.0, 1.0);
    let (full, at) = (a_full + (b_full - a_full) * p, a_at + turn * p);
    let light = a_lab[0] + (b_lab[0] - a_lab[0]) * p;
    oklab::to_rgba([light, full * at.cos(), full * at.sin()])
}

/// How far from `x`, `y` the farthest corner of a window is.
pub fn farthest((x, y): (f32, f32), (wide, tall): (f32, f32)) -> f32 {
    x.abs().max((wide - x).abs()).hypot(y.abs().max((tall - y).abs()))
}

/// How far a front is at `t` of its time, from 0 to 1: it leaves at once, and is quickest on its way.
pub fn pace(t: f32) -> f32 {
    crate::motion::Curve::new(0.42, 0.16, 0.62, 0.86).at(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(pieces: &[(Area, f32)]) -> f32 {
        pieces.iter().map(|([l, t, r, b], _)| (r - l) * (b - t)).sum()
    }

    #[test]
    fn what_is_outside_of_the_circle_stays_and_nothing_twice() {
        let window = [0.0, 0.0, 1600.0, 1000.0];
        for (x, y, r) in [(300.0, 700.0, 250.0), (1590.0, 10.0, 900.0), (800.0, -500.0, 1000.0)] {
            let front = Front::Round { x, y, r };
            let mut pieces = Vec::new();
            front.cut(window, &mut pieces);
            assert!(pieces.len() < 1400, "{} pieces", pieces.len());
            // Counted point by point, but for the steps along the edge.
            let mut open = 0.0;
            for i in 0..160 {
                for j in 0..100 {
                    let (px, py) = (i as f32 * 10.0 + 5.0, j as f32 * 10.0 + 5.0);
                    let inside = |([l, t, r, b], _): &&(Area, f32)| {
                        (*l..*r).contains(&px) && (*t..*b).contains(&py)
                    };
                    let on = pieces.iter().filter(inside).count();
                    assert!(on <= 1, "twice at {px}, {py}");
                    let far = front.far(px, py) + SEAM;
                    let there = far.abs() < STAIR + 0.01 || (on == 1) == (far > 0.0);
                    assert!(there, "{px}, {py}: {far}");
                    open += on as f32 * 100.0;
                }
            }
            assert!((size(&pieces) - open).abs() < 16_000.0);
        }
    }

    #[test]
    fn what_lies_over_each_other_ends_in_one_place() {
        let front = Front::Round { x: 700.0, y: 520.0, r: 333.0 };
        let (whole, part) = ([0.0, 0.0, 1600.0, 1000.0], [351.0, 187.3, 1101.5, 871.9]);
        let shows = |area: Area| {
            let mut pieces = Vec::new();
            front.cut(area, &mut pieces);
            move |x: f32, y: f32| {
                let has = |([l, t, r, b], _): &(Area, f32)| {
                    (*l..*r).contains(&x) && (*t..*b).contains(&y)
                };
                pieces.iter().any(has)
            }
        };
        let (under, over) = (shows(whole), shows(part));
        for y in 188..871 {
            for x in 352..1101 {
                let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                assert_eq!(under(x, y), over(x, y), "{x}, {y}");
            }
        }
    }

    #[test]
    fn a_line_is_cut_into_few_pieces_and_what_is_covered_into_none() {
        let front = Front::Round { x: 500.0, y: 500.0, r: 200.0 };
        for line in [[480.0, 0.0, 481.0, 1000.0], [0.0, 480.0, 1000.0, 481.0]] {
            let mut pieces = Vec::new();
            front.cut(line, &mut pieces);
            assert_eq!(pieces.len(), 2, "{pieces:?}");
            // The line's middle lies 19.5 beside the circle's.
            let half = ((200.0 - SEAM).powi(2) - 19.5_f32.powi(2)).sqrt();
            let open = 1000.0 - 2.0 * half;
            assert!((size(&pieces) - open).abs() < 2.0 * STAIR, "{pieces:?}");
        }
        let mut pieces = Vec::new();
        front.cut([450.0, 450.0, 550.0, 550.0], &mut pieces);
        assert!(pieces.is_empty());
        front.cut([0.0, 0.0, 100.0, 100.0], &mut pieces);
        assert_eq!(pieces, [([0.0, 0.0, 100.0, 100.0], 1.0)]);
        assert!(front.reaches([600.0, 400.0, 900.0, 600.0]));
        assert!(!front.reaches([0.0, 0.0, 300.0, 300.0]));
    }

    #[test]
    fn a_level_front_leaves_less_and_less_towards_where_it_came_from() {
        for (deep, whole, gone) in [(200.0, 700.0, 300.0), (-200.0, 100.0, 500.0)] {
            let front = Front::Level { y: 400.0, deep };
            assert_eq!((front.left(0.0, whole), front.left(0.0, gone)), (1.0, 0.0));
            let mut pieces = Vec::new();
            front.cut([0.0, 0.0, 100.0, 1000.0], &mut pieces);
            assert!((100..160).contains(&pieces.len()), "{}", pieces.len());
            let mut soft: Vec<_> = pieces.iter().filter(|(_, left)| *left < 1.0).collect();
            soft.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
            assert!(soft.windows(2).all(|p| (p[0].1 < p[1].1) == (deep > 0.0)));
            assert!(soft.windows(2).all(|p| (p[0].0[3] - p[1].0[1]).abs() < 0.01), "no gap");
        }
    }

    #[test]
    fn the_strokes_keep_their_places_and_glow_only_at_the_front() {
        let field = Field { pitch: (8.0, 10.0), tail: 130.0, ahead: 17.0 };
        let at = |r: f32| {
            let mut all = Vec::new();
            strokes((800.0, 500.0, r), (1600.0, 1000.0), &field, |s| all.push(s));
            all
        };
        let (first, later) = (at(400.0), at(408.0));
        assert!(first.len() > 500 && first.len() < 5000, "{}", first.len());
        for s in &first {
            let behind = 400.0 - (s.x - 800.0).hypot(s.y - 500.0);
            assert!((-17.0..=147.0).contains(&behind) && s.ahead == (behind < 0.0), "{s:?}");
        }
        let same = |s: &&Stroke| later.iter().any(|l| (l.x, l.y) == (s.x, s.y));
        assert!(first.iter().filter(same).count() * 10 > first.len() * 8);
        assert!(at(4000.0).is_empty(), "out of the window nothing is left");
        assert!(!at(3.0).is_empty(), "and it shows from the first frame on");
    }

    #[test]
    fn colours_mix_round_the_wheel_or_not_at_all() {
        let (green, orange) = (Rgba::hex(0xa8d88c), Rgba::hex(0xffa04d));
        assert_eq!(round_mix(green, orange, 0.0), green);
        assert_eq!(round_mix(green, orange, 1.0), orange);
        let between = round_mix(green, orange, 0.5);
        assert!(between.r > 200 && between.g > 180 && between.b < 130, "a yellow: {between:?}");
        let blue = Rgba::hex(0x2a4ea0);
        assert_eq!(round_mix(blue, orange, 0.6), blue, "they lie across the wheel");
        let white = round_mix(Rgba::hex(0xffffff), orange, 0.5);
        assert!(white.r > white.g && white.g > white.b, "{white:?}");
    }

    #[test]
    fn it_goes_all_the_way() {
        assert_eq!((pace(0.0), pace(1.0)), (0.0, 1.0));
        assert!((0..20).all(|i| pace(i as f32 / 20.0) < pace((i + 1) as f32 / 20.0)));
        assert_eq!(farthest((0.0, 0.0), (30.0, 40.0)), 50.0);
        assert_eq!(farthest((30.0, -60.0), (30.0, 40.0)), 104.403_07);
    }
}
