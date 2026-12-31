//! How the window goes from one look to another one as if a camera moved: each thing that both have
//! goes from its place in the one to its place in the other, what only one has comes from beyond the
//! window's edge or goes there, and what both show at a place turns from the one into the other on the
//! way. Every edge is a spring on how far it still is, so a flight that turns round halfway goes on
//! from where all of it is, as fast as it was.

use std::collections::HashMap;

use crate::glide::{BEAT, Edges, Spring};
use crate::layout::Rect;

/// How long a flight takes at normal speed: 98 % of its way.
pub const FLIGHT_MS: u64 = 310;
pub const AMONG_MS: u64 = 220;

/// What goes: a pane.
pub type Key = u64;

/// Which way it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// A step back: the new look has everything smaller.
    Out,
    /// Up to one of them.
    In,
    /// All in the same measure, at other places.
    Among,
}

/// Something and where it is in a look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub key: Key,
    pub at: Edges,
}

/// A look seen from elsewhere: a place `p` in it is at `p * by + (x, y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub by: f32,
    pub x: f32,
    pub y: f32,
}

impl Camera {
    pub const REST: Camera = Camera { by: 1.0, x: 0.0, y: 0.0 };

    /// With `from` in the look at `to`: as wide as that, and middle on middle.
    fn onto(from: Edges, to: Edges) -> Camera {
        let (from, to) = (from.rect(), to.rect());
        let by = if from.w > 0.0 { to.w / from.w } else { 1.0 };
        let middle = |at: Rect| (at.x + at.w / 2.0, at.y + at.h / 2.0);
        let (a, b) = (middle(from), middle(to));
        Camera { by, x: b.0 - a.0 * by, y: b.1 - a.1 * by }
    }

    /// `by` times as large around the middle of `at`.
    fn around(at: Edges, by: f32) -> Camera {
        let Rect { x, y, w, h } = at.rect();
        Camera { by, x: (x + w / 2.0) * (1.0 - by), y: (y + h / 2.0) * (1.0 - by) }
    }

    pub fn see(self, at: Edges) -> Edges {
        let Edges([left, top, right, foot]) = at;
        let Camera { by, x, y } = self;
        Edges([left * by + x, top * by + y, right * by + x, foot * by + y])
    }

    fn mix(self, to: Camera, part: f32) -> Camera {
        let mix = |a: f32, b: f32| a + (b - a) * part;
        Camera { by: mix(self.by, to.by), x: mix(self.x, to.x), y: mix(self.y, to.y) }
    }
}

/// How large what comes or goes without the camera is there, and a whole look that has nothing the
/// other one has.
const SMALLER: f32 = 0.92;
const LARGER: f32 = 1.10;
/// The way itself is a spring too, in percent.
const WHOLE: f32 = 100.0;

/// One of them on its way.
#[derive(Clone, Copy, Debug)]
struct Way {
    key: Key,
    was: Option<Edges>,
    goes: Option<Edges>,
    end: Edges,
    springs: [Spring; 4],
}

/// One of them in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub key: Key,
    pub at: Edges,
    /// Where it is in the look it leaves and in the one it goes to, if it is there.
    pub was: Option<Edges>,
    pub goes: Option<Edges>,
}

/// What a frame shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// The last one lies on top.
    pub tiles: Vec<Tile>,
    /// How much of the new look there is to see, from 0 to 1.
    pub seen: f32,
    /// What is no tile, in the look it leaves and in the new one.
    pub old: Camera,
    pub new: Camera,
}

/// Where a flight is that another one takes over from.
#[derive(Clone, Debug)]
pub struct Before {
    tiles: HashMap<Key, (Edges, [f32; 4])>,
    seen: f32,
    old: Camera,
    new: Camera,
}

/// What a flight begins with.
#[derive(Clone, Debug)]
pub struct Start {
    pub turn: Turn,
    /// All there is of the window.
    pub view: Edges,
    /// The look it leaves.
    pub was: Vec<Spot>,
    /// The one the camera follows.
    pub follows: Option<Key>,
    /// How hard the springs pull (`glide::pull`).
    pub pull: f32,
    /// The flight it breaks off, and whether it goes back to where that one came from.
    pub before: Option<(Before, bool)>,
}

/// A flight under way.
#[derive(Clone, Debug)]
pub struct Flight {
    start: Start,
    from: f64,
    /// `None`: no frame of it was shown yet.
    ways: Option<Vec<Way>>,
    left: Spring,
    /// What is no tile: where it begins in the new look, where it is in the old one as the flight
    /// begins, and where it goes there.
    comes: Camera,
    was: Camera,
    goes: Camera,
    /// How much of the new look there is to see from the start.
    seen: f32,
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let x = ((x - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn springs(off: [f32; 4], speeds: [f32; 4]) -> [Spring; 4] {
    std::array::from_fn(|i| Spring { off: off[i], speed: speeds[i] })
}

fn find(of: &[Spot], key: Key) -> Option<Edges> {
    of.iter().find(|spot| spot.key == key).map(|spot| spot.at)
}

impl Flight {
    pub fn begin(start: Start) -> Flight {
        let rest = Camera::REST;
        Flight {
            start,
            from: 0.0,
            ways: None,
            left: Spring::default(),
            comes: rest,
            was: rest,
            goes: rest,
            seen: 0.0,
        }
    }

    /// The look it goes to has things at `goes`.
    fn set_out(&mut self, goes: &[Spot], now: f64) {
        let Start { turn, view, ref was, follows, ref before, .. } = self.start;
        let on_way = |key: Key| before.as_ref()?.0.tiles.get(&key).copied();
        let pair = |key: Key| Some((find(was, key)?, find(goes, key)?));
        let followed = follows.and_then(|key| Some((on_way(key).map(|(at, _)| at), pair(key)?)));
        // Where the new look is seen from at first, and where the old one is seen from at last.
        let (comes, goes_to) = match (turn, followed) {
            (Turn::Among, _) => (Camera::REST, Camera::REST),
            (_, Some((at, (old, new)))) => {
                (Camera::onto(new, at.unwrap_or(old)), Camera::onto(old, new))
            }
            (Turn::Out, None) => (Camera::around(view, LARGER), Camera::around(view, SMALLER)),
            (Turn::In, None) => (Camera::around(view, SMALLER), Camera::around(view, LARGER)),
        };
        let small = |at: Edges| Camera::around(at, SMALLER).see(at);
        let mut ways: Vec<Way> = Vec::new();
        for &Spot { key, at } in was {
            let goes = find(goes, key);
            let end = goes.unwrap_or(if turn == Turn::Among { small(at) } else { goes_to.see(at) });
            let (now, speeds) = on_way(key).unwrap_or((at, [0.0; 4]));
            ways.push(Way {
                key,
                was: Some(at),
                goes,
                end,
                springs: springs(end.to(now), speeds),
            });
        }
        for &Spot { key, at } in goes.iter().filter(|spot| find(was, spot.key).is_none()) {
            let from = || if turn == Turn::Among { small(at) } else { comes.see(at) };
            let (now, speeds) = on_way(key).unwrap_or_else(|| (from(), [0.0; 4]));
            let springs = springs(at.to(now), speeds);
            ways.push(Way { key, was: None, goes: Some(at), end: at, springs });
        }
        // What both have lies over what comes and goes, and the one that is followed over all;
        // among tiles of a wall the one with the longest way.
        let far = |way: &Way| way.springs.iter().map(|s| s.off.abs()).fold(0.0, f32::max) as i32;
        ways.sort_by_key(|way| {
            let both = way.was.is_some() && way.goes.is_some();
            (Some(way.key) == follows, both, if turn == Turn::Among { far(way) } else { 0 })
        });
        self.ways = Some(ways);
        (self.from, self.left) = (now - BEAT, Spring { off: WHOLE, speed: 0.0 });
        // The step back leaves what is beside the panes where it is, and the way in finds it there.
        self.comes = if turn == Turn::Out { comes } else { Camera::REST };
        self.goes = if turn == Turn::In { goes_to } else { Camera::REST };
        if let Some((before, back)) = &self.start.before {
            self.was = before.new;
            if *back {
                (self.comes, self.seen) = (before.old, 1.0 - before.seen);
            }
        }
    }

    /// Something of the new look has another place than it had: it goes there from where it is.
    fn follow(&mut self, goes: &[Spot], now: f64) {
        let Some(ways) = &self.ways else { return };
        let same = |way: &Way| match (way.goes, find(goes, way.key)) {
            (Some(was), Some(is)) => was.to(is).iter().all(|by| by.abs() < 0.5),
            (was, is) => was.is_none() && is.is_none(),
        };
        let count = ways.iter().filter(|way| way.goes.is_some()).count();
        if count == goes.len() && ways.iter().all(same) {
            return;
        }
        let secs = self.secs(now);
        let mut next: Vec<Way> = Vec::new();
        for way in ways {
            let springs = way.springs.map(|spring| spring.after(secs, self.start.pull));
            let goes = find(goes, way.key);
            let is = way.end.moved(springs.map(|spring| spring.off));
            let end = goes.unwrap_or(way.end);
            let springs = self::springs(end.to(is), springs.map(|spring| spring.speed));
            next.push(Way { goes, end, springs, ..*way });
        }
        for &Spot { key, at } in goes {
            if !next.iter().any(|way| way.key == key) {
                let springs = [Spring::default(); 4];
                next.insert(0, Way { key, was: None, goes: Some(at), end: at, springs });
            }
        }
        let left = self.left.after(secs, self.start.pull);
        (self.ways, self.left, self.from) = (Some(next), left, now);
    }

    fn secs(&self, now: f64) -> f32 {
        (now - self.from).max(0.0) as f32
    }

    /// What there is to see at `now` (seconds), with the new look's things at `goes`; `None`: it is
    /// there.
    pub fn frame(&mut self, goes: &[Spot], now: f64) -> Option<Frame> {
        match self.ways {
            None => self.set_out(goes, now),
            Some(_) => self.follow(goes, now),
        }
        let frame = self.at(now);
        let (secs, pull) = (self.secs(now), self.start.pull);
        let rests = |spring: &Spring| spring.after(secs, pull).rests();
        let ways = self.ways.iter().flatten();
        let all = ways.filter(|way| way.goes.is_some()).all(|way| way.springs.iter().all(rests));
        (!all || !rests(&self.left)).then_some(frame)
    }

    fn at(&self, now: f64) -> Frame {
        let (secs, pull) = (self.secs(now), self.start.pull);
        let ways = self.ways.iter().flatten();
        let tiles = ways.map(|way| Tile {
            key: way.key,
            at: way.end.moved(way.springs.map(|spring| spring.after(secs, pull).off)),
            was: way.was,
            goes: way.goes,
        });
        let done = 1.0 - (self.left.after(secs, pull).off / WHOLE).clamp(0.0, 1.0);
        Frame {
            tiles: tiles.collect(),
            seen: self.seen + (1.0 - self.seen) * smooth(0.10, 0.78, done),
            old: self.was.mix(self.goes, done),
            new: self.comes.mix(Camera::REST, done),
        }
    }

    /// Where it is at `now`, for one that takes over. `None`: no frame of it was shown.
    pub fn broken_off(&self, now: f64) -> Option<Before> {
        let ways = self.ways.as_ref()?;
        let Frame { tiles, seen, old, new } = self.at(now);
        let (secs, pull) = (self.secs(now), self.start.pull);
        let speeds = ways.iter().map(|way| way.springs.map(|s| s.after(secs, pull).speed));
        let tiles = tiles.iter().zip(speeds).map(|(tile, speeds)| (tile.key, (tile.at, speeds)));
        Some(Before { tiles: tiles.collect(), seen, old, new })
    }
}

/// How what is drawn in a box `from` is drawn in the box `to`: what is in it by its width, from the
/// top; its frame goes with the edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Onto {
    from: Edges,
    to: Edges,
    pub by: f32,
    edge: f32,
}

/// So near to an edge of the box (px) a thing's own edge goes with it.
const EDGE: f32 = 3.5;
/// A shadow reaches further.
pub const SHADE: f32 = 48.0;

impl Onto {
    /// `scale`: how many of the edges' pixels there are to one of the window's.
    pub fn new(from: Edges, to: Edges, scale: f32) -> Onto {
        let (wide, now) = (from.0[2] - from.0[0], to.0[2] - to.0[0]);
        let by = if wide > 0.0 { (now / wide).max(0.0) } else { 0.0 };
        Onto { from, to, by, edge: EDGE * scale }
    }

    /// Something in the box.
    pub fn inside(&self, at: Edges) -> Edges {
        let (Edges(from), Edges(to), by) = (self.from, self.to, self.by);
        Edges(std::array::from_fn(|i| to[i % 2] + (at.0[i] - from[i % 2]) * by))
    }

    /// Something that may reach to the box's edges, `near` px beside one or less: it does so there
    /// as well.
    pub fn framed(&self, at: Edges, near: f32) -> Edges {
        let inside = self.inside(at);
        Edges(std::array::from_fn(|i| {
            let off = at.0[i] - self.from.0[i];
            if off.abs() <= near { self.to.0[i] + off } else { inside.0[i] }
        }))
    }

    /// The same for one of its lines and grounds.
    pub fn plain(&self, at: Edges) -> Edges {
        self.framed(at, self.edge)
    }

    /// Whether that goes along two of the box's edges or more: it is a part of its frame.
    pub fn is_frame(&self, at: Edges) -> bool {
        at.to(self.from).iter().filter(|off| off.abs() <= self.edge).count() >= 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Edges = Edges([0.0, 0.0, 1600.0, 1000.0]);
    const PULL: f32 = 17.0;

    fn spot(key: Key, x: f32, y: f32, w: f32, h: f32) -> Spot {
        Spot { key, at: Edges::of(Rect { x, y, w, h }) }
    }

    fn start(turn: Turn, was: Vec<Spot>, follows: Key) -> Start {
        Start { turn, view: VIEW, was, follows: Some(follows), pull: PULL, before: None }
    }

    /// One pane over all of the window, and the wall it is on with three others.
    fn looks() -> (Vec<Spot>, Vec<Spot>) {
        let big = vec![spot(1, 300.0, 40.0, 1200.0, 900.0)];
        let wall = [(1, 500.0, 300.0), (2, 820.0, 300.0), (3, 500.0, 540.0), (4, 820.0, 540.0)];
        let wall = wall.map(|(key, x, y)| spot(key, x, y, 300.0, 210.0));
        (big, wall.to_vec())
    }

    fn tile(frame: &Frame, key: Key) -> Tile {
        *frame.tiles.iter().find(|tile| tile.key == key).expect("it is not there")
    }

    fn near(a: Edges, b: Edges, by: f32) -> bool {
        a.to(b).iter().all(|off| off.abs() <= by)
    }

    /// WHEN the window steps back THEN the pane goes from its place to its tile, one way, the others
    /// come from beyond the edge as far apart as they are on the wall, and all of it is over soon.
    #[test]
    fn a_step_back_is_one_camera() {
        let (big, wall) = looks();
        let mut flight = Flight::begin(start(Turn::Out, big.clone(), 1));
        let first = flight.frame(&wall, 5.0).expect("it is there at once");
        assert!(near(tile(&first, 1).at, big[0].at, 12.0), "{first:?}");
        assert!(tile(&first, 2).at.0[0] > 1500.0, "the next one is in view already: {first:?}");
        assert_eq!(first.tiles.last().unwrap().key, 1, "it lies under another");
        assert!(first.seen < 0.01);
        let (mut wide, mut end) = (f32::INFINITY, None);
        for n in 1..80 {
            let Some(frame) = flight.frame(&wall, 5.0 + f64::from(n) * 0.01) else {
                end = Some(n);
                break;
            };
            let (one, two) = (tile(&frame, 1).at.rect(), tile(&frame, 2).at.rect());
            assert!(one.w <= wide, "it grows again");
            wide = one.w;
            // Their gap grows with them: 20 px on the wall.
            let by = two.w / 300.0;
            assert!((two.x - (one.x + one.w) - 20.0 * by).abs() < 1.0, "{one:?} {two:?}");
        }
        assert!((40..=70).contains(&end.expect("it never ends")), "{end:?} hundredths of a second");
    }

    /// WHEN the user goes up to a tile THEN that is the pane, and the others go beyond the edge.
    #[test]
    fn a_way_in_ends_at_the_pane() {
        let (big, wall) = looks();
        let goes = vec![spot(4, 300.0, 40.0, 1200.0, 900.0)];
        let mut flight = Flight::begin(start(Turn::In, wall, 4));
        flight.frame(&goes, 0.0);
        let mut last = None;
        let mut now = 0.0;
        while let Some(frame) = flight.frame(&goes, now) {
            (last, now) = (Some(frame), now + 0.01);
            assert!(now < 1.0, "it never ends");
        }
        let last = last.unwrap();
        assert!(near(tile(&last, 4).at, big[0].at, 1.0));
        assert!(tile(&last, 1).at.0[2] < 300.0, "{last:?}");
        assert!(last.seen > 0.99);
        // What is no tile stands there from the start.
        assert_eq!(last.new, Camera::REST);
    }

    /// WHEN the user turns round halfway THEN everything goes on from where it is and as fast, and
    /// as much of either look is to see.
    #[test]
    fn a_flight_turns_round() {
        let (big, wall) = looks();
        let mut out = Flight::begin(start(Turn::Out, big.clone(), 1));
        out.frame(&wall, 0.0);
        let half = out.frame(&wall, 0.12).unwrap();
        let before = out.broken_off(0.12).unwrap();
        let mut back = Flight::begin(Start {
            before: Some((before, true)),
            ..start(Turn::In, wall.clone(), 1)
        });
        let first = back.frame(&big, 0.12).unwrap();
        // As far as it goes in one frame, and no further.
        for key in 1..=4 {
            let (was, is) = (tile(&half, key).at, tile(&first, key).at);
            assert!(near(was, is, 48.0), "{key} jumps: {was:?} {is:?}");
        }
        assert!((first.seen - (1.0 - half.seen)).abs() < 0.02, "{} {}", first.seen, half.seen);
        assert!(near(half.new.see(VIEW), first.old.see(VIEW), 48.0));
    }

    /// WHEN tiles change places on the wall THEN each goes there, one that is new grows in its place,
    /// and one that went shrinks in its own.
    #[test]
    fn tiles_change_places() {
        let (_, wall) = looks();
        let mut goes = vec![wall[1], wall[0], wall[2], wall[3]];
        (goes[0].key, goes[1].key, goes[2].key) = (1, 2, 9);
        let mut flight = Flight::begin(start(Turn::Among, wall.clone(), 1));
        let first = flight.frame(&goes, 0.0).unwrap();
        assert_eq!((first.old, first.new), (Camera::REST, Camera::REST));
        assert!(near(tile(&first, 1).at, wall[0].at, 4.0));
        let new = tile(&first, 9).at;
        assert!(goes[2].at.holds(new) && new.rect().w < 290.0, "{new:?}");
        assert!(tile(&first, 3).goes.is_none());
        // One of them is given another place meanwhile: no jump.
        let mid = flight.frame(&goes, 0.05).unwrap();
        goes[0].at = goes[0].at.moved([0.0, 200.0, 0.0, 200.0]);
        let next = flight.frame(&goes, 0.05).unwrap();
        assert!(near(tile(&mid, 1).at, tile(&next, 1).at, 0.01));
        assert!(near(tile(&mid, 2).at, tile(&next, 2).at, 0.01));
    }

    /// WHEN a card is drawn smaller THEN its frame is round all of it, and what is in it keeps its
    /// shape.
    #[test]
    fn a_frame_goes_with_the_edges() {
        let from = Edges([100.0, 100.0, 900.0, 700.0]);
        let to = Edges([10.0, 10.0, 410.0, 230.0]);
        let onto = Onto::new(from, to, 1.0);
        assert_eq!(onto.by, 0.5);
        assert_eq!(onto.plain(from), to);
        // The head's line: as wide as the card, at half the height.
        assert_eq!(
            onto.plain(Edges([101.0, 132.0, 899.0, 133.0])),
            Edges([11.0, 26.0, 409.0, 26.5])
        );
        assert_eq!(
            onto.inside(Edges([200.0, 200.0, 220.0, 240.0])),
            Edges([60.0, 60.0, 70.0, 80.0])
        );
    }
}
