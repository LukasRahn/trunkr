//! How the panes and the side columns glide from one layout to the next. Each edge of a card is a
//! spring on how far it still is from its place, so the cards follow a window that is resized
//! meanwhile, and a change halfway goes on from where they are, as fast as they were. Two cards
//! that lie side by side before and after stay a gap apart on the way.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::layout::{Dir, PaneId, Rect, axis, contains, pane_of, shares};
use crate::tree::{self, Node};

/// After this long, at normal speed, 98 % of the way is done.
pub const GLIDE_MS: u64 = 160;
/// What a spring takes for that: `(1 + x) * e^-x` is 0.02 there.
const MOST: f32 = 5.83;
/// Nearer than this to its place (px) and slower (px a second) an edge is there.
const NEAR: f32 = 0.5;
const SLOW: f32 = 25.0;
/// Two edges this near to each other are one.
const SAME: f32 = 1.0;
/// The first frame of a movement is this far in (seconds): it shows something already.
pub(crate) const BEAT: f64 = 0.008;

/// How hard the springs pull so that a glide takes `ms`; `None`: nothing moves.
pub fn pull(ms: u64) -> Option<f32> {
    (ms > 0).then(|| MOST * 1000.0 / ms as f32)
}

/// How far a value still is from its goal, and how fast it goes. Pulled back without ever going
/// past the goal from a rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spring {
    pub(crate) off: f32,
    pub(crate) speed: f32,
}

impl Spring {
    pub(crate) fn after(self, secs: f32, pull: f32) -> Spring {
        let start = self.speed + pull * self.off;
        let left = (-pull * secs).exp();
        let off = self.off + start * secs;
        Spring { off: off * left, speed: (start - pull * off) * left }
    }

    pub(crate) fn rests(self) -> bool {
        self.off.abs() < NEAR && self.speed.abs() < SLOW
    }
}

fn since(from: f64, now: f64) -> f32 {
    (now - from).max(0.0) as f32
}

// ---- a side column --------------------------------------------------------------------------------

/// A column beside the panes that slides out through the window's edge and back in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slide {
    /// How wide it was drawn last, its gap included, and whether it was shown; `None`: never drawn.
    was: Option<(f32, bool)>,
    spring: Spring,
    from: f64,
}

/// A column as this frame draws it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Column {
    /// What it takes from the panes, its gap included.
    pub room: f32,
    /// How wide it is with its gap, the part beyond the window's edge included.
    pub wide: f32,
    pub moves: bool,
}

impl Slide {
    /// The column at `now` (seconds), `wide` with its gap where it shows and `None` where it does
    /// not. Another width of one that shows is there at once.
    pub fn frame(&mut self, wide: Option<f32>, now: f64, pull: Option<f32>) -> Column {
        let shows = wide.is_some();
        let (last, showed) = self.was.unwrap_or((wide.unwrap_or_default(), shows));
        let width = wide.unwrap_or(last);
        self.was = Some((width, shows));
        let Some(pull) = pull else {
            self.spring = Spring::default();
            return Column { room: wide.unwrap_or_default(), wide: width, moves: false };
        };
        let mut spring = self.spring.after(since(self.from, now), pull);
        if showed != shows {
            // From what shows of it now to all of it, or to none.
            let (before, after) = if showed { (last, 0.0) } else { (0.0, width) };
            spring.off += before - after;
            (self.spring, self.from) = (spring, now - BEAT);
            spring = spring.after(BEAT as f32, pull);
        } else if spring.rests() {
            (self.spring, spring) = Default::default();
        }
        let room = (wide.unwrap_or_default() + spring.off).clamp(0.0, width);
        Column { room, wide: width, moves: spring != Spring::default() }
    }
}

// ---- where the panes belong -----------------------------------------------------------------------

/// A box by its edges: left, top, right, bottom. One that is squeezed away has nothing between them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges(pub [f32; 4]);

impl Edges {
    pub fn of(rect: Rect) -> Edges {
        Edges([rect.x, rect.y, rect.x + rect.w, rect.y + rect.h])
    }

    pub fn rect(self) -> Rect {
        let Edges([x, y, right, bottom]) = self;
        Rect { x, y, w: (right - x).max(0.0), h: (bottom - y).max(0.0) }
    }

    /// From its edges to those of `to`, each.
    pub fn to(self, to: Edges) -> [f32; 4] {
        std::array::from_fn(|i| to.0[i] - self.0[i])
    }

    /// With each edge moved by its part of `by`.
    pub fn moved(self, by: [f32; 4]) -> Edges {
        Edges(std::array::from_fn(|i| self.0[i] + by[i]))
    }

    /// Whether all of `other` lies in it.
    pub fn holds(self, other: Edges) -> bool {
        let Edges([left, top, right, bottom]) = self.moved([-SAME, -SAME, SAME, SAME]);
        let Edges([a, b, c, d]) = other;
        left <= a && top <= b && right >= c && bottom >= d
    }

    /// Its edges along `dir`.
    fn along(self, dir: Dir) -> (f32, f32) {
        match dir {
            Dir::Row => (self.0[0], self.0[2]),
            Dir::Column => (self.0[1], self.0[3]),
        }
    }

    fn with_along(mut self, dir: Dir, (from, to): (f32, f32)) -> Edges {
        let first = usize::from(dir == Dir::Column);
        (self.0[first], self.0[first + 2]) = (from, to);
        self
    }

    /// Whether it and `other` are beside each other along `dir`: something of one is level with
    /// something of the other.
    fn level(self, other: Edges, dir: Dir) -> bool {
        let across = if dir == Dir::Row { Dir::Column } else { Dir::Row };
        let ((a, b), (c, d)) = (self.along(across), other.along(across));
        b.min(d) - a.max(c) > SAME
    }
}

/// A pane and where its card is, or belongs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub pane: PaneId,
    pub at: Edges,
}

/// Where the panes of `tree` belong in `area`, `gap` between two of them. With `alone`, that one has
/// all of it, and the others are squeezed out where they lay beside it.
pub fn places(tree: &Node, area: Rect, gap: f32, alone: Option<PaneId>) -> Vec<Spot> {
    let mut out = Vec::new();
    walk(tree, Edges::of(area), gap, alone.filter(|pane| contains(tree, *pane)), &mut out);
    out
}

fn walk(node: &Node, at: Edges, gap: f32, alone: Option<PaneId>, out: &mut Vec<Spot>) {
    if tree::is_leaf(node) {
        let pane = pane_of(tree::id_of(node));
        return out.extend(pane.map(|pane| Spot { pane, at }));
    }
    let (dir, children) = (axis(node), tree::children(node));
    let big = children.iter().position(|child| alone.is_some_and(|pane| contains(child, pane)));
    let (from, to) = at.along(dir);
    let room = to - from - gap * children.len().saturating_sub(1) as f32;
    let mut next = from;
    for (index, (child, share)) in children.iter().zip(shares(node)).enumerate() {
        let along = match big.map(|big| index.cmp(&big)) {
            Some(Ordering::Less) => (from - gap, from - gap),
            Some(Ordering::Equal) => (from, to),
            Some(Ordering::Greater) => (to + gap, to + gap),
            // Squeezed away itself, it has nothing to share.
            None if to <= from => (from, to),
            None => {
                let end = next + (room * share as f32).max(0.0);
                (std::mem::replace(&mut next, end + gap), end)
            }
        };
        walk(child, at.with_along(dir, along), gap, alone, out);
    }
}

// ---- the panes on their way -----------------------------------------------------------------------

/// What a frame draws: the panes where they are now, and what is left of those that went.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub panes: Vec<Spot>,
    pub gone: Vec<Edges>,
}

type Springs = [Spring; 4];

/// The cards of the tab in front, between two layouts of it.
#[derive(Debug, Default)]
pub struct Glide {
    /// The tab drawn last, how its area was divided, and where its panes belonged.
    tab: Option<u64>,
    layout: Vec<Spot>,
    spots: Vec<Spot>,
    ways: HashMap<PaneId, Springs>,
    gone: Vec<(Edges, Springs)>,
    from: f64,
    now: f64,
    pull: f32,
    /// The layout is another one since the last frame.
    turns: bool,
}

impl Glide {
    /// Nothing of the panes is drawn: the next ones stand in their places at once.
    pub fn forget(&mut self) {
        *self = Glide::default();
    }

    /// A frame at `now` (seconds) draws `tree` of tab `tab`. Whether anything glides in it: the tab
    /// is the one of the last frame, and how it divides its area is new, or the last change is not
    /// over. `held`: a divider is dragged, which the panes follow at once.
    pub fn begin(
        &mut self,
        tab: u64,
        (tree, alone): (&Node, Option<PaneId>),
        held: bool,
        now: f64,
        pull: Option<f32>,
    ) -> bool {
        let layout = places(tree, Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, 0.0, alone);
        let turns = layout != self.layout;
        let stays = self.tab == Some(tab);
        (self.tab, self.layout, self.now, self.turns) = (Some(tab), layout, now, false);
        let Some(pull) = pull.filter(|_| stays && !(turns && held)) else {
            self.stop();
            return false;
        };
        let secs = since(self.from, now);
        let after = |springs: &Springs| springs.map(|spring| spring.after(secs, self.pull));
        if turns {
            // What is on its way got there with the pull it had.
            self.ways = self.ways.iter().map(|(pane, way)| (*pane, after(way))).collect();
            self.gone = self.gone.iter().map(|(at, way)| (*at, after(way))).collect();
            (self.from, self.pull, self.turns) = (now - BEAT, pull, true);
            return true;
        }
        let mut all = self.ways.values().chain(self.gone.iter().map(|(_, way)| way));
        let moves = all.any(|way| !after(way).iter().all(|spring| spring.rests()));
        if !moves {
            self.stop();
        }
        moves
    }

    fn stop(&mut self) {
        self.ways.clear();
        self.gone.clear();
    }

    /// Where the panes that belong at `spots` are in this frame, `gap` between two of them.
    pub fn place(&mut self, spots: &[Spot], gap: f32) -> Frame {
        if std::mem::take(&mut self.turns) {
            self.turn(spots, gap);
        }
        self.spots = spots.to_vec();
        let secs = since(self.from, self.now);
        let on_way = |at: Edges, way: &Springs| at.moved(way.map(|s| s.after(secs, self.pull).off));
        let panes = spots.iter().map(|spot| match self.ways.get(&spot.pane) {
            Some(way) => Spot { at: on_way(spot.at, way), ..*spot },
            None => *spot,
        });
        let gone = self.gone.iter().map(|(at, way)| on_way(*at, way));
        Frame { panes: panes.collect(), gone: gone.collect() }
    }

    /// The panes belong at `spots` from now on. Each goes there from where it is; a new one grows
    /// from where its neighbours met, and one that went shrinks to where they meet now.
    fn turn(&mut self, spots: &[Spot], gap: f32) {
        let find = |of: &[Spot], pane| of.iter().find(|spot| spot.pane == pane).map(|spot| spot.at);
        let was = |pane: PaneId| {
            let at = find(&self.spots, pane)?;
            let way = self.ways.get(&pane).copied().unwrap_or_default();
            Some((at.moved(way.map(|spring| spring.off)), way.map(|spring| spring.speed)))
        };
        let belongs = |pane: PaneId| find(spots, pane);
        for old in self.spots.iter().filter(|old| belongs(old.pane).is_none()) {
            let end = squeezed(old.at, &self.spots, &belongs, gap);
            if let Some((at, speeds)) = was(old.pane).filter(|_| end != old.at) {
                self.gone.push((end, springs(end.to(at), speeds)));
            }
        }
        let ways = spots.iter().map(|spot| {
            let new = || (squeezed(spot.at, spots, &|p| was(p).map(|(at, _)| at), gap), [0.0; 4]);
            let (at, speeds) = was(spot.pane).unwrap_or_else(new);
            (spot.pane, springs(spot.at.to(at), speeds))
        });
        self.ways = ways.collect();
    }
}

fn springs(off: [f32; 4], speeds: [f32; 4]) -> Springs {
    std::array::from_fn(|i| Spring { off: off[i], speed: speeds[i] })
}

/// Where the box `at` of a layout is in one without it: between its neighbours there, `there`
/// saying where a pane is in that one. Without a neighbour that is in both, it stays where it is.
fn squeezed(
    at: Edges,
    layout: &[Spot],
    there: &dyn Fn(PaneId) -> Option<Edges>,
    gap: f32,
) -> Edges {
    let mut out = at;
    for dir in [Dir::Row, Dir::Column] {
        let (from, to) = at.along(dir);
        let beside = |after: bool| {
            let level = |spot: &&Spot| spot.at != at && at.level(spot.at, dir);
            layout.iter().filter(level).find_map(|spot| {
                let (start, stop) = spot.at.along(dir);
                let apart = if after { start - gap - to } else { stop + gap - from };
                let (start, stop) = there(spot.pane).filter(|_| apart.abs() < SAME)?.along(dir);
                Some(if after { start - gap } else { stop + gap })
            })
        };
        let along = match (beside(false), beside(true)) {
            (None, None) => continue,
            // An edge without a neighbour stays, unless the other one is beyond it: then all of it
            // is there, a gap from that neighbour.
            (Some(a), None) => (a, to.max(a)),
            (None, Some(b)) => (from.min(b), b),
            (Some(a), Some(b)) if a > b => ((a + b) / 2.0, (a + b) / 2.0),
            (Some(a), Some(b)) => (a, b),
        };
        out = out.with_along(dir, along);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PULL: f32 = 36.4;
    const AREA: Rect = Rect { x: 0.0, y: 0.0, w: 1008.0, h: 600.0 };
    const GAP: f32 = 8.0;

    fn leaf(pane: PaneId) -> Node {
        json!({"type": "leaf", "id": format!("pane-{pane}")})
    }

    fn split(way: &str, children: &[Node]) -> Node {
        let sizes = vec![1.0 / children.len() as f64; children.len()];
        json!({"type": "split", "id": "s", "direction": way, "children": children, "sizes": sizes})
    }

    fn row(panes: &[PaneId]) -> Node {
        split("row", &panes.iter().map(|pane| leaf(*pane)).collect::<Vec<_>>())
    }

    /// The frame at `now`; `None`: nothing glides.
    fn frame(g: &mut Glide, tree: &Node, alone: Option<PaneId>, now: f64) -> Option<Frame> {
        let moves = g.begin(1, (tree, alone), false, now, Some(PULL));
        let frame = g.place(&places(tree, AREA, GAP, alone), GAP);
        moves.then_some(frame)
    }

    fn across(frame: &Frame) -> Vec<(f32, f32)> {
        let round = |v: f32| (v * 10.0).round() / 10.0;
        frame.panes.iter().map(|p| (round(p.at.0[0]), round(p.at.0[2]))).collect()
    }

    /// WHEN a pane opens beside another THEN the two stay a gap apart all the way, the old one never
    /// past its place, and all is over within a quarter of a second.
    #[test]
    fn a_new_pane_grows_beside_the_old_one() {
        let mut g = Glide::default();
        assert_eq!(frame(&mut g, &leaf(1), None, 0.0), None, "the first frame stands");
        let two = row(&[1, 2]);
        let first = frame(&mut g, &two, None, 1.0).expect("it glides");
        assert!(first.panes[0].at.0[2] > 900.0, "it begins where it was: {first:?}");
        let (mut last, mut end) = (1008.0, None);
        for n in 1..40 {
            let Some(now) = frame(&mut g, &two, None, 1.0 + f64::from(n) * 0.01) else {
                end = end.or(Some(n));
                continue;
            };
            assert_eq!(end, None, "it begins anew");
            let (left, right) = (now.panes[0].at, now.panes[1].at);
            assert!((right.0[0] - left.0[2] - GAP).abs() < 0.01, "a gap apart: {now:?}");
            assert!(left.0[2] <= last && left.0[2] >= 499.9, "one way, and no further");
            last = left.0[2];
        }
        let end = end.expect("it ends");
        assert!((15..=27).contains(&end), "{end} hundredths of a second");
    }

    /// WHEN a pane in the middle closes THEN its neighbours grow and what is left of it goes between
    /// them; WHEN it opens again halfway THEN all go on from where they are, without a jump.
    #[test]
    fn a_pane_goes_between_its_neighbours_and_turns_around() {
        let mut g = Glide::default();
        frame(&mut g, &row(&[1, 2, 3]), None, 0.0);
        let two = row(&[1, 3]);
        frame(&mut g, &two, None, 1.0).unwrap();
        let now = frame(&mut g, &two, None, 1.05).unwrap();
        let gone = now.gone[0];
        let gaps = [gone.0[0] - now.panes[0].at.0[2], now.panes[1].at.0[0] - gone.0[2]];
        assert!((gaps[0] - gaps[1]).abs() < 0.01 && gaps[0] > GAP / 2.0 - 0.01, "{now:?}");
        assert!(gone.0[2] > gone.0[0], "{now:?}");
        let three = row(&[1, 4, 3]);
        let before = across(&frame(&mut g, &two, None, 1.06).unwrap());
        let turned = frame(&mut g, &three, None, 1.06).unwrap();
        let after = across(&turned);
        for (before, after) in [(before[0], after[0]), (before[1], after[2])] {
            assert!((before.1 - after.1).abs() + (before.0 - after.0).abs() < 25.0, "it jumps");
        }
        let left =
            (0..60).find(|n| frame(&mut g, &three, None, 1.07 + f64::from(*n) * 0.01).is_none());
        assert!(left.is_some(), "it never rests");
    }

    /// WHEN a pane is maximized THEN it grows to all of the area, and the others are squeezed to
    /// nothing at the side they were on.
    #[test]
    fn one_pane_alone_squeezes_the_others_out() {
        let tree = split("row", &[leaf(1), split("column", &[leaf(2), leaf(3)])]);
        let spots = places(&tree, AREA, GAP, Some(3));
        assert_eq!(spots[0].at, Edges([-8.0, 0.0, -8.0, 600.0]));
        assert_eq!(spots[1].at, Edges([0.0, -8.0, 1008.0, -8.0]));
        assert_eq!(spots[2].at, Edges::of(AREA));
        let mut g = Glide::default();
        frame(&mut g, &tree, None, 0.0);
        let now = frame(&mut g, &tree, Some(3), 1.0).unwrap();
        assert_eq!(now.panes.len(), 3);
        assert!(frame(&mut g, &tree, Some(3), 2.0).is_none());
        // Back again.
        assert!(frame(&mut g, &tree, None, 3.0).is_some());
        assert_eq!(places(&tree, AREA, GAP, Some(9)), places(&tree, AREA, GAP, None));
    }

    /// WHEN another tab comes, a divider is dragged or nothing may move THEN the panes stand at
    /// once, and WHEN the window is resized on the way THEN they stay in it.
    #[test]
    fn what_does_not_glide_stands_at_once() {
        let (one, two) = (row(&[1, 2]), split("column", &[leaf(1), leaf(2)]));
        let mut g = Glide::default();
        frame(&mut g, &one, None, 0.0);
        assert!(!g.begin(2, (&two, None), false, 1.0, Some(PULL)), "another tab");
        assert!(!g.begin(2, (&one, None), true, 1.0, Some(PULL)), "a divider");
        assert!(!g.begin(2, (&two, None), false, 1.0, None), "no motion");
        g.place(&places(&two, AREA, GAP, None), GAP);
        assert!(g.begin(2, (&one, None), false, 1.0, Some(PULL)));
        g.place(&places(&one, AREA, GAP, None), GAP);
        assert!(g.begin(2, (&one, None), true, 1.05, Some(PULL)), "a held divider ends no glide");
        g.forget();
        assert!(!g.begin(2, (&two, None), false, 2.0, Some(PULL)));
    }

    /// WHEN a column goes and comes THEN it slides by its whole width, turned around from where it
    /// is, and a new width of one that shows is there at once.
    #[test]
    fn a_column_slides_out_and_in() {
        let mut s = Slide::default();
        let at = |s: &mut Slide, wide: Option<f32>, now: f64| s.frame(wide, now, Some(PULL));
        assert_eq!(at(&mut s, Some(300.0), 0.0), Column { room: 300.0, wide: 300.0, moves: false });
        assert_eq!(at(&mut s, Some(340.0), 0.1).room, 340.0);
        let first = at(&mut s, None, 1.0);
        assert!(first.moves && first.wide == 340.0 && first.room > 300.0, "{first:?}");
        let half = at(&mut s, None, 1.05);
        assert!(half.room < first.room);
        let back = at(&mut s, Some(340.0), 1.05);
        assert!(back.moves && (back.room - half.room).abs() < 40.0, "{half:?} {back:?}");
        let end = at(&mut s, Some(340.0), 1.4);
        assert_eq!(end, Column { room: 340.0, wide: 340.0, moves: false });
        at(&mut s, None, 2.0);
        assert_eq!(at(&mut s, None, 3.0), Column { room: 0.0, wide: 340.0, moves: false });
        assert_eq!(s.frame(Some(300.0), 4.0, None).room, 300.0, "nothing moves");
    }

    #[test]
    fn a_box_holds_what_lies_in_it() {
        let all = Edges::of(AREA);
        assert!(all.holds(Edges([0.0, 0.0, 500.0, 600.0])) && all.holds(all));
        assert!(!Edges([0.0, 0.0, 500.0, 600.0]).holds(all));
        assert_eq!(all.moved(all.to(Edges([1.0; 4]))), Edges([1.0; 4]));
    }
}
