//! Her picture (#748): the mockup's `drawCat` for the white cat, sharp shapes, as flat marks the
//! app paints with gpui's paths. Points in her own box first (feet on the line at 0, facing +x,
//! about 42 wide and 34 high), then turned, flipped and scaled into place. gpui clips no path, so
//! what the mockup clips is cut here: the lids cut the eye's ellipses, a part's shade is the part
//! once more a little smaller over the shade's colour, a leg or the tail is a filled capsule.

use std::f32::consts::PI;

use super::{Cat, Kind, Mode, climb_scale};

/// White fur, the soft grey outline (3:1 on a light theme too), blue eyes: in every theme.
const BODY: u32 = 0xf8f4ee;
const SHADE: u32 = 0xdbd1c5;
const LINE: u32 = 0x8c7f74;
const INK: u32 = 0x4a3f3a;
const EAR: u32 = 0xf5aab6;
const NOSE: u32 = 0xef8fa1;
const BLUSH: u32 = 0xf58ca5;
const EYE: u32 = 0x62bfd4;
const EYE_INK: u32 = 0x1f1b20;
const MOUTH: u32 = 0x6e2733;
const TONGUE: u32 = 0xee8fa1;
const WHITE: u32 = 0xffffff;
/// The outline's width.
const LW: f32 = 1.15;
/// How far a part's shade shows along its lower edge.
const SHADE_H: f32 = 1.7;
/// While she climbs: her drawing's middle across her height, and how far below the bar's base
/// line her tail's end is at the gap's top (her own box).
const CLIMB_MID: f32 = 16.6;
const CLIMB_TOP: f32 = 21.0;

/// How a mark is painted: filled (non-zero), or a line this wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Fill,
    Line(f32),
}

/// One shape of her picture, in window coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub points: Vec<[f32; 2]>,
    /// A line back to the first point.
    pub closed: bool,
    pub color: u32,
    pub alpha: f32,
    pub paint: Paint,
}

/// Her picture, and the box around her own shape, which takes her clicks (x, y, width, height).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    pub marks: Vec<Mark>,
    pub hit: Option<[f32; 4]>,
}

/// A 2D transform: x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Affine([f32; 6]);

impl Affine {
    const ID: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn apply(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }

    /// Moved by (`x`, `y`) in its own coordinates.
    fn translate(self, x: f32, y: f32) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        Affine([a, b, c, d, a * x + c * y + e, b * x + d * y + f])
    }

    /// Turned by `r` radians in its own coordinates (clockwise on the screen).
    fn rotate(self, r: f32) -> Affine {
        let (s, k) = r.sin_cos();
        let [a, b, c, d, e, f] = self.0;
        Affine([a * k + c * s, b * k + d * s, c * k - a * s, d * k - b * s, e, f])
    }

    fn scale(self, x: f32, y: f32) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        Affine([a * x, b * x, c * y, d * y, e, f])
    }
}

/// Draws marks through a transform; lines get its scale.
struct Pen {
    marks: Vec<Mark>,
    at: Affine,
    width: f32,
}

impl Pen {
    fn put(&mut self, points: &[[f32; 2]], closed: bool, color: u32, alpha: f32, paint: Paint) {
        if points.len() < 2 {
            return;
        }
        let points = points.iter().map(|p| self.at.apply(*p)).collect();
        let paint = match paint {
            Paint::Line(w) => Paint::Line(w * self.width),
            other => other,
        };
        self.marks.push(Mark { points, closed, color, alpha, paint });
    }

    fn fill(&mut self, points: &[[f32; 2]], color: u32) {
        self.put(points, true, color, 1.0, Paint::Fill);
    }

    fn fill_a(&mut self, points: &[[f32; 2]], color: u32, alpha: f32) {
        self.put(points, true, color, alpha, Paint::Fill);
    }

    fn line(&mut self, points: &[[f32; 2]], color: u32, width: f32) {
        self.put(points, false, color, 1.0, Paint::Line(width));
    }

    fn ring(&mut self, points: &[[f32; 2]], color: u32, width: f32) {
        self.put(points, true, color, 1.0, Paint::Line(width));
    }

    /// A part of her: filled, a soft shade along its lower edge, outlined.
    fn part(&mut self, points: &[[f32; 2]], shade: bool) {
        if shade {
            self.fill(points, SHADE);
            self.fill(&shrunk(points), BODY);
        } else {
            self.fill(points, BODY);
        }
        self.ring(points, LINE, LW);
    }

    /// A leg or the tail along `points`, `w` wide with its outline.
    fn limb(&mut self, points: &[[f32; 2]], w: f32, fill: u32) {
        self.fill(&capsule(points, (w + LW) / 2.0), LINE);
        self.fill(&capsule(points, (w - LW) / 2.0), fill);
    }

    /// What `draw` draws, through `at`.
    fn with(&mut self, at: Affine, draw: impl FnOnce(&mut Pen)) {
        let before = self.at;
        self.at = at;
        draw(self);
        self.at = before;
    }
}

/// A path flattened to points as it is drawn.
struct Path(Vec<[f32; 2]>);

impl Path {
    fn at(x: f32, y: f32) -> Path {
        Path(vec![[x, y]])
    }

    fn to(mut self, x: f32, y: f32) -> Path {
        self.0.push([x, y]);
        self
    }

    fn last(&self) -> [f32; 2] {
        self.0[self.0.len() - 1]
    }

    fn quad(mut self, c: [f32; 2], to: [f32; 2]) -> Path {
        let p = self.last();
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let u = 1.0 - t;
            let at = |k: usize| u * u * p[k] + 2.0 * u * t * c[k] + t * t * to[k];
            self.0.push([at(0), at(1)]);
        }
        self
    }

    fn cubic(mut self, c1: [f32; 2], c2: [f32; 2], to: [f32; 2]) -> Path {
        let p = self.last();
        for i in 1..=10 {
            let t = i as f32 / 10.0;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            let at = |k: usize| a * p[k] + b * c1[k] + c * c2[k] + d * to[k];
            self.0.push([at(0), at(1)]);
        }
        self
    }

    fn done(self) -> Vec<[f32; 2]> {
        self.0
    }
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<[f32; 2]> {
    (0..28)
        .map(|i| {
            let a = i as f32 * 2.0 * PI / 28.0;
            [cx + rx * a.cos(), cy + ry * a.sin()]
        })
        .collect()
}

/// A circle's arc from angle `a0` to `a1` (radians from +x, clockwise on the screen).
fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<[f32; 2]> {
    (0..=12)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / 12.0;
            [cx + r * a.cos(), cy + r * a.sin()]
        })
        .collect()
}

/// `points` a little smaller toward their topmost point: what is left of the part around them is
/// its shade, along the lower edge. Inside the part, as each part of her is near enough convex.
fn shrunk(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let top = points.iter().copied().min_by(|a, b| a[1].total_cmp(&b[1])).unwrap_or_default();
    let bottom = points.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
    let k = 1.0 - SHADE_H / (bottom - top[1]).max(SHADE_H * 2.0);
    points.iter().map(|&[x, y]| [top[0] + (x - top[0]) * k, top[1] + (y - top[1]) * k]).collect()
}

/// The outline of a line along `points` `r` to either side, its ends round.
fn capsule(points: &[[f32; 2]], r: f32) -> Vec<[f32; 2]> {
    let n = points.len();
    if n < 2 {
        return points.first().map_or(Vec::new(), |&[x, y]| ellipse(x, y, r, r));
    }
    let normal = |i: usize| {
        let ([ax, ay], [bx, by]) = (points[i.saturating_sub(1)], points[(i + 1).min(n - 1)]);
        let len = (bx - ax).hypot(by - ay).max(1e-4);
        [(ay - by) / len, (bx - ax) / len]
    };
    let side = |i: usize, k: f32| {
        let ([x, y], [nx, ny]) = (points[i], normal(i));
        [x + nx * r * k, y + ny * r * k]
    };
    let mut out: Vec<[f32; 2]> = (0..n).map(|i| side(i, 1.0)).collect();
    cap(&mut out, points[n - 1], normal(n - 1), r);
    out.extend((0..n).rev().map(|i| side(i, -1.0)));
    let [nx, ny] = normal(0);
    cap(&mut out, points[0], [-nx, -ny], r);
    out
}

/// Half a circle round `c`, from the side `n` points to, on round the way the line goes.
fn cap(out: &mut Vec<[f32; 2]>, [x, y]: [f32; 2], [nx, ny]: [f32; 2], r: f32) {
    let from = ny.atan2(nx);
    out.extend((1..8).map(|k| {
        let a = from - PI * k as f32 / 8.0;
        [x + r * a.cos(), y + r * a.sin()]
    }));
}

/// What of `poly` lies on `keep`'s side of the line through `a` and `b`.
fn clip(poly: &[[f32; 2]], a: [f32; 2], b: [f32; 2], keep: [f32; 2]) -> Vec<[f32; 2]> {
    let side = |[x, y]: [f32; 2]| (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
    let want = side(keep).signum();
    let mut out = Vec::with_capacity(poly.len() + 2);
    for (i, &p) in poly.iter().enumerate() {
        let q = poly[(i + 1) % poly.len()];
        let (sp, sq) = (side(p) * want, side(q) * want);
        if sp >= 0.0 {
            out.push(p);
        }
        if (sp >= 0.0) != (sq >= 0.0) {
            let t = sp / (sp - sq);
            out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pose {
    Stand,
    Crouch,
    Stretch,
    Sit,
    Groom,
    Loaf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Eyes {
    Open,
    Wide,
    Closed,
    Happy,
    Half,
    Grumpy,
}

/// How she looks in this frame (the mockup's `pose()`).
struct Look {
    pose: Pose,
    bob: f32,
    lash: f32,
    tail_up: f32,
    ears: f32,
    eyes: Eyes,
    blink: bool,
    look_x: f32,
    look_y: f32,
    mouth: f32,
    sleep: bool,
    moving: bool,
    leg: f32,
    /// Her animation's clock: 0 while nothing moves, so a still cat draws the same each time.
    time: f32,
}

fn look(cat: &Cat) -> Look {
    let time = if cat.animating() { cat.time } else { 0.0 };
    let stride = |k: f32| -cat.leg.sin().abs() * k;
    let mut p = Look {
        pose: Pose::Stand,
        bob: 0.0,
        lash: 0.0,
        tail_up: 0.5,
        ears: 0.0,
        eyes: Eyes::Open,
        blink: cat.blink > 0.0,
        look_x: 0.0,
        look_y: 0.0,
        mouth: 0.0,
        sleep: false,
        moving: cat.moving,
        leg: cat.leg,
        time,
    };
    match cat.mode {
        Mode::Walk | Mode::ToGap => {
            p.bob = stride(0.8);
            p.tail_up = 0.7;
        }
        Mode::Trot => {
            p.bob = stride(1.4);
            p.tail_up = 1.0;
        }
        Mode::Stand => {
            p.look_x = (time * 0.9).sin() * 0.8;
            p.tail_up = 0.6;
        }
        Mode::Sit => {
            p.pose = Pose::Sit;
            p.look_x = (time * 0.5).sin() * 0.6;
        }
        Mode::Groom => {
            p.pose = Pose::Groom;
            p.eyes = Eyes::Closed;
        }
        Mode::Loaf => {
            p.pose = Pose::Loaf;
            p.eyes = if cat.busy_for > 0.0 { Eyes::Half } else { Eyes::Open };
        }
        Mode::Sleep => {
            p.pose = Pose::Loaf;
            p.eyes = Eyes::Closed;
            p.sleep = true;
            p.ears = 0.15;
        }
        Mode::Yawn => {
            p.pose = Pose::Sit;
            p.mouth = (PI * (cat.t / cat.dur * 1.2).min(1.0)).sin();
            p.eyes = Eyes::Closed;
        }
        Mode::Stretch => {
            p.pose = Pose::Stretch;
            p.eyes = Eyes::Closed;
            p.tail_up = 1.0;
        }
        Mode::Petted => {
            p.pose = Pose::Sit;
            p.eyes = Eyes::Happy;
            p.tail_up = 1.0;
            p.bob = (time * 30.0).sin() * 0.35;
        }
        Mode::Grumpy => {
            p.pose = Pose::Sit;
            p.eyes = Eyes::Grumpy;
            p.ears = if cat.softening { 0.5 } else { 1.0 };
            p.lash = if cat.softening { 0.5 } else { 1.6 };
        }
        Mode::Sulk => {
            p.eyes = Eyes::Grumpy;
            p.ears = 0.8;
            p.tail_up = 0.1;
            p.lash = 0.8;
            p.bob = stride(0.5);
        }
        Mode::Perk => {
            p.eyes = Eyes::Wide;
            p.ears = -0.15;
            p.tail_up = 1.0;
            p.look_x = 0.8;
            p.look_y = 0.4;
        }
        Mode::Watch => {
            p.pose = Pose::Loaf;
            p.look_y = 1.0;
            p.look_x = 0.3 * (time * 0.7).sin();
        }
        Mode::Attend => {
            p.pose = Pose::Sit;
            p.look_y = 0.2;
            p.tail_up = 0.6;
        }
        Mode::Play => {
            p.eyes = Eyes::Wide;
            p.tail_up = 1.0;
            p.bob = stride(1.4);
        }
        Mode::Pounce => {
            let wound = cat.t / cat.dur < 0.4;
            p.pose = if wound { Pose::Crouch } else { Pose::Stand };
            p.eyes = Eyes::Wide;
            p.tail_up = if wound { 0.3 } else { 1.0 };
            p.lash = if wound { 1.5 } else { 0.0 };
        }
        Mode::ClimbDown | Mode::ClimbUp => p.tail_up = 0.8,
        Mode::Hang => p.tail_up = 0.6,
    }
    if cat.meowing > 0.0 {
        p.mouth = p.mouth.max((PI * cat.meowing / 0.6).sin());
    }
    if cat.ear_flick > 0.0 {
        p.ears = (cat.ear_flick * 25.0).sin() * 0.4;
    }
    p.look_x = p.look_x.clamp(-1.0, 1.0);
    p.look_y = p.look_y.clamp(-1.0, 1.0);
    p
}

/// Her picture over a title bar whose base line is at `base`.
pub(super) fn draw(cat: &Cat, base: f32) -> Picture {
    let look = look(cat);
    let mut pen = Pen { marks: Vec::new(), at: Affine::ID, width: 1.0 };
    let bar = Affine::ID.translate(0.0, base);
    if let Some(ball) = cat.ball {
        pen.with(bar.translate(ball.x, -5.5 - ball.y).rotate(ball.rot), yarn);
    }
    let (at, scale) = placed(cat, base);
    let first = pen.marks.len();
    pen.width = scale;
    pen.with(at, |pen| body(pen, &look));
    pen.width = 1.0;
    let hit = bounds(&pen.marks[first..]);
    if matches!(cat.mode, Mode::Grumpy | Mode::Sulk) {
        let alpha = if cat.softening { 0.45 } else { 0.9 };
        let x = cat.x - cat.dir * 14.0;
        pen.with(bar.translate(x, -30.0 - cat.lift), |pen| cloud(pen, alpha));
    }
    for p in &cat.particles {
        let alpha = (p.life / p.max * 1.5).clamp(0.0, 1.0);
        pen.with(bar.translate(p.x, p.y), |pen| particle(pen, p.kind, p.size, alpha));
    }
    Picture { marks: pen.marks, hit }
}

/// Where her own box goes, and how big she is: on the bar's base line facing her way, or turned
/// down (or up) the gap she climbs, as big as it fits.
fn placed(cat: &Cat, base: f32) -> (Affine, f32) {
    match cat.gap.filter(|_| cat.mode.in_gap()) {
        Some(gap) => {
            let s = climb_scale(&gap);
            let (rot, side) = match cat.mode {
                Mode::ClimbUp => (-PI / 2.0, 1.0),
                _ => (PI / 2.0, -1.0),
            };
            let x = gap.x + side * CLIMB_MID * s;
            let at = Affine::ID.translate(x, base + CLIMB_TOP * s + cat.depth);
            (at.rotate(rot).scale(s, s), s)
        }
        None => (Affine::ID.translate(cat.x, base - cat.lift).scale(cat.dir, 1.0), 1.0),
    }
}

/// The box around `marks`: x, y, width, height.
fn bounds(marks: &[Mark]) -> Option<[f32; 4]> {
    let mut points = marks.iter().flat_map(|m| m.points.iter());
    let &[x, y] = points.next()?;
    let (lo, hi) = points.fold(([x, y], [x, y]), |(lo, hi), &[x, y]| {
        ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)])
    });
    Some([lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]])
}

fn body(pen: &mut Pen, p: &Look) {
    let sway = (p.time * (2.2 + p.lash * 2.6)).sin() * (2.0 + p.lash.min(1.6) * 2.5);
    match p.pose {
        Pose::Stand => stand(pen, p, sway),
        Pose::Crouch => crouch(pen, p, sway),
        Pose::Stretch => stretch(pen, p, sway),
        Pose::Sit | Pose::Groom => sit(pen, p, sway),
        Pose::Loaf => loaf(pen, p, sway),
    }
}

fn leg(pen: &mut Pen, from: [f32; 2], to: [f32; 2], far: bool) {
    pen.limb(&[from, to], 5.0, if far { SHADE } else { BODY });
}

/// Her tail from its root: `up` 0 hangs, 1 stands; the sway moves the tip across its direction.
fn tail(pen: &mut Pen, bx: f32, by: f32, up: f32, sway: f32) {
    let (sx, sy) = (sway * up, sway * (1.0 - up) * 0.8);
    let c1 = [bx - 6.0, by + 1.0 - up * 2.0];
    let c2 = [bx - 10.0 + up * 2.0 + sx * 0.4, by + 3.0 - up * 14.0 + sy * 0.4];
    let end = [bx - 7.0 + up * 3.0 + sx, by + 7.0 - up * 23.0 + sy];
    pen.limb(&Path::at(bx, by).cubic(c1, c2, end).done(), 5.4, BODY);
}

/// Her body: an ellipse at (`x`, `y`) with radii `r`, turned by `rot`.
fn trunk(pen: &mut Pen, x: f32, y: f32, r: [f32; 2], rot: f32) {
    let at = pen.at.translate(x, y).rotate(rot);
    pen.with(at, |pen| pen.part(&ellipse(0.0, 0.0, r[0], r[1]), true));
}

fn stand(pen: &mut Pen, p: &Look, sway: f32) {
    let by = -11.2 + p.bob;
    let hip = by + 2.5;
    let go = if p.moving { 1.0 } else { 0.0 };
    // A step: the foot swings ahead off the ground and comes back on it.
    let step = |pen: &mut Pen, x: f32, a: f32, far: bool| {
        let foot = [x + a.sin() * 3.3 * go, -3.0 - a.cos().max(0.0) * 1.6 * go];
        leg(pen, [x, hip], foot, far);
    };
    step(pen, -6.5, p.leg + PI, true);
    step(pen, 6.5, p.leg, true);
    tail(pen, -10.5, by - 2.0, p.tail_up, sway);
    trunk(pen, -2.0, by, [10.5, 7.3], 0.0);
    step(pen, -9.0, p.leg, false);
    step(pen, 3.8, p.leg + PI, false);
    head(pen, 8.5, -19.3 + p.bob, p, 0.0);
}

/// Wound up for the pounce: chest down, rear up and wiggling.
fn crouch(pen: &mut Pen, p: &Look, sway: f32) {
    let wig = (p.time * 25.0).sin();
    let by = -9.0;
    leg(pen, [-7.5 + wig * 0.5, by - 1.0], [-6.5, -3.0], true);
    leg(pen, [7.5, by + 3.0], [13.5, -3.0], true);
    tail(pen, -12.0, by - 5.0, p.tail_up, sway);
    trunk(pen, -2.5 + wig * 0.4, by, [11.0, 6.6], 0.24 + wig * 0.05);
    leg(pen, [-10.5 + wig * 0.5, by - 0.5], [-9.5, -3.0], false);
    leg(pen, [5.0, by + 3.5], [11.5, -3.0], false);
    head(pen, 10.5, -12.0, p, 0.0);
}

/// Front paws far ahead, chest on the ground, rear in the air.
fn stretch(pen: &mut Pen, p: &Look, sway: f32) {
    let by = -10.5;
    leg(pen, [-8.0, by - 1.5], [-7.5, -3.0], true);
    leg(pen, [8.0, -6.5], [19.0, -3.6], true);
    tail(pen, -12.5, by - 5.0, p.tail_up, sway);
    trunk(pen, -2.0, by, [12.0, 6.6], 0.3);
    leg(pen, [-11.0, by - 1.0], [-10.5, -3.0], false);
    leg(pen, [6.0, -5.0], [17.5, -3.0], false);
    head(pen, 11.5, -12.0, p, 0.12);
}

fn sitting() -> Vec<[f32; 2]> {
    Path::at(-3.0, -16.0)
        .cubic([-8.0, -14.0], [-12.5, -8.0], [-12.0, -3.5])
        .cubic([-11.8, -0.8], [-10.0, 0.0], [-7.5, 0.0])
        .to(3.0, 0.0)
        .cubic([6.0, 0.0], [8.0, -3.0], [8.0, -8.0])
        .cubic([8.0, -12.0], [7.0, -15.0], [5.0, -16.5])
        .done()
}

fn sit(pen: &mut Pen, p: &Look, sway: f32) {
    let groom = p.pose == Pose::Groom;
    let lick = if groom { (p.time * 8.0).sin() } else { 0.0 };
    let at = pen.at.translate(2.0, 0.0);
    pen.with(at, |pen| {
        let up = p.tail_up;
        let (sx, sy) = (sway * up, sway * (1.0 - up) * 0.8);
        let c2 = [-21.0 + sx * 0.3, -4.0 - up * 4.0 + sy * 0.3];
        let end = [-18.0 + sx, -9.0 - up * 9.0 + sy];
        pen.limb(&Path::at(-9.0, -3.4).cubic([-17.0, -1.5], c2, end).done(), 5.4, BODY);
        leg(pen, [6.6, -9.0], [6.6, -3.0], true);
        pen.part(&sitting(), true);
        pen.line(&arc(-5.2, -5.2, 5.2, -0.8 * PI, 0.45 * PI), LINE, LW);
        if !groom {
            leg(pen, [4.0, -9.0], [4.0, -3.0], false);
        }
        let (lift, tilt) = if groom { (1.4 + lick * 0.6, 0.14) } else { (0.0, 0.0) };
        head(pen, 3.2, -19.5 + p.bob + lift, p, tilt);
        if groom {
            // The paw she licks, in front of her face.
            leg(pen, [4.5, -8.5], [8.4, -13.4 + lick * 1.1], false);
            if lick > 0.0 {
                pen.fill(&ellipse(6.6, -15.4 + lick * 0.6, 1.0, 0.8), TONGUE);
            }
        }
    });
}

/// Lying like a loaf, or asleep so.
fn loaf(pen: &mut Pen, p: &Look, sway: f32) {
    let br = (p.time * 1.6).sin() * 0.5;
    let top = -13.4 - br;
    let shape = Path::at(-8.5, 0.0)
        .to(7.0, 0.0)
        .cubic([10.5, 0.0], [11.5, -2.5], [11.0, -5.5])
        .cubic([10.0, -10.5], [4.5, top], [-1.5, top])
        .cubic([-8.0, top], [-12.5, -10.0], [-12.5, -5.0])
        .cubic([-12.5, -1.8], [-11.0, 0.0], [-8.5, 0.0])
        .done();
    pen.part(&shape, true);
    let end = [-4.0 + sway * 0.2, -3.0];
    pen.limb(&Path::at(-11.5, -6.0).cubic([-16.5, -2.5], [-11.0, -3.0], end).done(), 5.4, BODY);
    for x in [4.5, 10.0] {
        let paw = ellipse(x, -1.6, 2.7, 1.7);
        pen.fill(&paw, BODY);
        pen.ring(&paw, LINE, LW);
    }
    if p.sleep {
        head(pen, 8.5, -8.0 - br * 0.4, p, 0.2);
    } else {
        head(pen, 7.5, -11.6 - br * 0.4, p, 0.0);
    }
}

fn skull() -> Vec<[f32; 2]> {
    Path::at(0.0, -8.2)
        .cubic([6.2, -8.2], [9.8, -4.6], [9.8, 0.8])
        .cubic([9.8, 5.2], [5.4, 7.4], [0.0, 7.4])
        .cubic([-5.4, 7.4], [-9.8, 5.2], [-9.8, 0.8])
        .cubic([-9.8, -4.6], [-6.2, -8.2], [0.0, -8.2])
        .done()
}

/// Her head at (`x`, `y`), tilted by `tilt`: as big as her body, no whiskers.
fn head(pen: &mut Pen, x: f32, y: f32, p: &Look, tilt: f32) {
    let at = pen.at.translate(x, y).rotate(tilt);
    pen.with(at, |pen| face(pen, p));
}

fn face(pen: &mut Pen, p: &Look) {
    ear(pen, -1.0, p.ears);
    ear(pen, 1.0, p.ears);
    pen.part(&skull(), true);
    // Her face sits a little toward where she walks, and turns with her look.
    let (fx, fy) = (1.0 + p.look_x * 0.7, 0.9 + p.look_y * 0.5);
    pen.fill_a(&ellipse(fx - 6.7, fy + 3.1, 1.8, 1.15), BLUSH, 0.55);
    pen.fill_a(&ellipse(fx + 6.7, fy + 3.1, 1.8, 1.15), BLUSH, 0.55);
    eye(pen, fx - 3.9, fy, -1.0, p);
    eye(pen, fx + 3.9, fy, 1.0, p);
    pen.fill(&[[fx - 1.15, fy + 2.1], [fx + 1.15, fy + 2.1], [fx, fy + 3.2]], NOSE);
    if p.mouth > 0.05 {
        let (my, ry) = (fy + 4.0 + p.mouth * 0.5, 0.5 + p.mouth * 1.6);
        pen.fill(&ellipse(fx, my, 1.3 + p.mouth * 0.5, ry), MOUTH);
        pen.fill(&ellipse(fx, my + ry * 0.55, 0.9, ry * 0.45), TONGUE);
    } else {
        for s in [-1.0, 1.0] {
            let (c, end) = ([fx + s * 0.3, fy + 4.5], [fx + s * 1.8, fy + 4.1]);
            pen.line(&Path::at(fx, fy + 3.2).quad(c, end).done(), INK, 0.9);
        }
    }
}

/// An ear on side `s`: up (`flat` 0), laid back and out (1), or perked a little taller (below 0).
fn ear(pen: &mut Pen, s: f32, flat: f32) {
    let up = flat.max(-0.15);
    let rise = if up < 0.0 { 6.0 } else { 8.2 };
    let o = [s * 8.9, -3.0];
    let i = [s * 1.9, -7.2];
    let tip = [s * (7.7 + up * 5.2), -13.9 + up * rise];
    let c1 = [s * (9.6 + up * 2.5), -9.0 + up * 3.5];
    let c2 = [s * (3.6 + up * 3.0), -11.2 + up * 5.0];
    pen.part(&Path::at(o[0], o[1]).quad(c1, tip).quad(c2, i).done(), false);
    let g = [(o[0] + i[0] + tip[0]) / 3.0, (o[1] + i[1] + tip[1]) / 3.0 + 0.6];
    let inner = [o, tip, i].map(|[x, y]| [x + (g[0] - x) * 0.4, y + (g[1] - y) * 0.4]);
    pen.fill(&inner, EAR);
}

/// An eye at (`x`, `y`), its outer side toward `s`: blue, a pupil after her look, a lid when
/// sleepy or cross.
fn eye(pen: &mut Pen, x: f32, y: f32, s: f32, p: &Look) {
    let kind = match p.eyes {
        Eyes::Open | Eyes::Wide if p.blink => Eyes::Closed,
        other => other,
    };
    if kind == Eyes::Closed {
        pen.line(&arc(x, y - 1.3, 2.3, 0.15 * PI, 0.85 * PI), INK, 1.3);
        return;
    }
    if kind == Eyes::Happy {
        pen.line(&arc(x, y + 2.0, 2.4, 1.15 * PI, 1.85 * PI), INK, 1.3);
        return;
    }
    let big = if kind == Eyes::Wide { 1.18 } else { 1.0 };
    let (rx, ry) = (1.95 * big, 2.45 * big);
    // A lid, as its height at the eye's outer and inner side: level when sleepy, slanted when
    // cross.
    let lid = match kind {
        Eyes::Half => Some((y - 0.3, y - 0.3)),
        Eyes::Grumpy => Some((y - 2.3, y + 0.2)),
        _ => None,
    };
    let (xo, xi) = (x + s * 2.5, x - s * 2.5);
    let cut = |poly: Vec<[f32; 2]>| match lid {
        Some((outer, inner)) => clip(&poly, [xo - s, outer], [xi + s, inner], [x, y + 5.0]),
        None => poly,
    };
    pen.fill(&cut(ellipse(x, y, rx + 0.55, ry + 0.55)), EYE_INK);
    pen.fill(&cut(ellipse(x, y, rx, ry)), EYE);
    let (px, py) = (x + p.look_x * 0.8, y + p.look_y * 0.55);
    let (prx, pry) = if kind == Eyes::Wide { (rx * 0.86, ry * 0.88) } else { (1.2, 1.85) };
    pen.fill(&cut(ellipse(px, py, prx, pry)), EYE_INK);
    pen.fill_a(&cut(ellipse(px - 0.65, py - 0.85, 0.62, 0.62)), WHITE, 0.95);
    if let Some((outer, inner)) = lid {
        pen.line(&[[xo, outer], [xi, inner]], INK, 1.15);
    }
}

/// The ball of yarn.
fn yarn(pen: &mut Pen) {
    let ball = ellipse(0.0, 0.0, 5.5, 5.5);
    pen.fill(&ball, 0xc9739a);
    pen.ring(&ball, 0x3a1a28, LW);
    pen.line(&arc(-2.0, 0.0, 4.5, -1.0, 1.0), 0x8f4466, 1.0);
    pen.line(&arc(2.0, 0.0, 4.5, PI - 1.0, PI + 1.0), 0x8f4466, 1.0);
}

/// The grumpy cloud over her, with its little bolt.
fn cloud(pen: &mut Pen, alpha: f32) {
    for [x, y, r] in [[-4.0, 0.0, 3.5], [0.0, -2.0, 4.5], [4.5, 0.0, 3.5]] {
        pen.fill_a(&ellipse(x, y, r, r), 0x6b6f78, alpha);
    }
    let bolt = [[0.0, 3.0], [-2.0, 6.5], [1.0, 6.5], [-1.0, 10.0]];
    pen.put(&bolt, false, 0xe8c35a, alpha, Paint::Line(1.4));
}

/// A heart, a "z" or a "!", `s` the heart's size.
fn particle(pen: &mut Pen, kind: Kind, s: f32, alpha: f32) {
    match kind {
        Kind::Heart => {
            let heart = Path::at(0.0, s * 0.4)
                .cubic([-s * 1.1, -s * 0.3], [-s * 0.45, -s * 1.05], [0.0, -s * 0.4])
                .cubic([s * 0.45, -s * 1.05], [s * 1.1, -s * 0.3], [0.0, s * 0.4])
                .done();
            pen.fill_a(&heart, 0xff6b8a, alpha);
        }
        Kind::Z => {
            let z = [[-2.5, -3.5], [2.5, -3.5], [-2.5, 3.5], [2.5, 3.5]];
            pen.put(&z, false, 0x9aa3b5, alpha, Paint::Line(1.6));
        }
        Kind::Bang => {
            pen.put(&[[0.0, -9.0], [0.0, -3.5]], false, 0x5fa3a3, alpha, Paint::Line(2.2));
            pen.fill_a(&ellipse(0.0, -0.5, 1.2, 1.2), 0x5fa3a3, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lid_cuts_the_eye_and_keeps_its_lower_part() {
        let eye = ellipse(0.0, 0.0, 2.0, 2.0);
        let cut = clip(&eye, [-3.0, 0.0], [3.0, 0.0], [0.0, 5.0]);
        assert!(cut.iter().all(|p| p[1] >= -1e-4), "above the lid: {cut:?}");
        assert!(cut.iter().any(|p| p[1] > 1.9));
    }

    #[test]
    fn a_shade_stays_inside_its_part() {
        let part = ellipse(0.0, 0.0, 10.5, 7.3);
        let inner = shrunk(&part);
        let inside = |[x, y]: [f32; 2]| (x / 10.5).powi(2) + (y / 7.3).powi(2) <= 1.0001;
        assert!(inner.iter().all(|p| inside(*p)));
        let bottom = inner.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
        assert!((7.3 - bottom - SHADE_H).abs() < 0.01, "{bottom}");
    }

    #[test]
    fn a_limb_is_round_at_both_ends() {
        let out = capsule(&[[0.0, 0.0], [10.0, 0.0]], 2.0);
        let xs = out.iter().map(|p| p[0]);
        let (lo, hi) = xs.fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x), h.max(x)));
        assert!((lo + 2.0).abs() < 0.05 && (hi - 12.0).abs() < 0.05, "{lo} {hi}");
        assert!(out.iter().all(|p| p[1].abs() <= 2.0001));
    }

    #[test]
    fn a_turn_and_a_flip_land_where_a_canvas_puts_them() {
        let at = Affine::ID.translate(10.0, 20.0).rotate(PI / 2.0);
        let [x, y] = at.apply([0.0, -5.0]);
        assert!((x - 15.0).abs() < 1e-4 && (y - 20.0).abs() < 1e-4, "{x} {y}");
        let [x, _] = Affine::ID.translate(10.0, 0.0).scale(-1.0, 1.0).apply([3.0, 0.0]);
        assert_eq!(x, 7.0);
    }
}
