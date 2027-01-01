//! Shows how the window goes from one look to another (`trunkr_core::flight`): each pane from its
//! place in the one to its place in the other, what is round them fading over.
//!
//! No view is drawn for it. The window is drawn once in its new look, which stands at rest, and what
//! is shown meanwhile is made of that frame and the last one before it (gpui's `Window::retouch`):
//! lists of boxes, letters and pictures, each moved with the pane it belongs to. So the pointer meets
//! the new look at once, whatever is drawn anew meanwhile shows in its place, and nothing an agent
//! asks can be answered before all stands still (`Window::is_covered`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::Instant;

use gpui::{
    App, Bounds, ContentMask, Corners, Global, Hsla, MonochromeSprite, Path, Pixels, Point,
    PolychromeSprite, Quad, ScaledPixels, Scene, Shadow, Size, SubpixelSprite,
    TransformationMatrix, Underline, Window, WindowId,
};
use trunkr_core::flight::{Camera, Flight, Frame, Key, Onto, SHADE, Spot, Start, Turn};
use trunkr_core::glide::{self, Edges};
use trunkr_core::wave::Area;

use crate::theme_wave::{Bit, Lists, Old, area, bounds};

/// Where the panes are in a look, in the window's own measure.
pub(crate) type Places = Vec<(Key, Bounds<Pixels>)>;

/// Where a card was drawn last, if it was.
pub(crate) type Card = Rc<Cell<Bounds<Pixels>>>;

/// What a flight begins with.
pub(crate) struct Way {
    pub turn: Turn,
    /// Where the panes were in the look that shows now, and where they are in the next one, asked
    /// with every frame that is shown.
    pub was: Places,
    pub goes: Box<dyn Fn() -> Places>,
    /// The pane the camera follows.
    pub follows: Option<Key>,
    /// It goes back to where the flight under way came from.
    pub back: bool,
    /// Whose place in the next look is a hole (a page's, which lies under the window): what showed
    /// there stays until the end.
    pub holes: Vec<Key>,
    /// The cards that lie over everything in the look that shows now, and in the next one: they stay
    /// where they are.
    pub over: Vec<Bounds<Pixels>>,
    pub over_next: Vec<Card>,
    /// The window's own colour, and how high its title bar is, which stays.
    pub ground: Hsla,
    pub top: f32,
    /// How long it takes; 0: it is there at once.
    pub ms: u64,
}

/// A flight in a window.
struct Air {
    flight: Flight,
    old: Old,
    goes: Box<dyn Fn() -> Places>,
    holes: Vec<Key>,
    over: Vec<Area>,
    over_next: Vec<Card>,
    ground: Hsla,
    top: f32,
    /// The window's size in its screen's pixels, and how many of them there are to one.
    space: Size<ScaledPixels>,
    scale: f32,
    done: bool,
}

/// The flights under way, by window.
#[derive(Default)]
struct Flights(Vec<(WindowId, Weak<RefCell<Air>>)>);

impl Global for Flights {}

fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn spots(places: &Places, scale: f32) -> Vec<Spot> {
    let there = places.iter().filter(|(_, at)| !at.is_empty());
    there.map(|(key, at)| Spot { key: *key, at: Edges(area(at.scale(scale))) }).collect()
}

fn space_of(window: &Window) -> Size<ScaledPixels> {
    window.viewport_size().scale(window.scale_factor())
}

/// The window goes from what it shows now to its next look. Called before that is drawn. Whether it
/// does: not while nothing moves, nor while a theme's wave runs through it.
pub(crate) fn begin(way: Way, window: &mut Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let flights = cx.default_global::<Flights>();
    let running = flights.0.iter().find(|(have, _)| *have == id).and_then(|(_, air)| air.upgrade());
    flights.0.retain(|(have, air)| *have != id && air.strong_count() > 0);
    let running = running.filter(|air| !air.borrow().done);
    let Some(pull) = glide::pull(way.ms).filter(|_| running.is_some() || !window.is_retouched())
    else {
        return false;
    };
    let (space, scale) = (space_of(window), window.scale_factor());
    let old = Old::of(window.drawn_scene());
    if old.is_empty() || space.width.0 < 1.0 || space.height.0 < 1.0 {
        return false;
    }
    let before = running.filter(|air| air.borrow().space == space);
    let before = before.and_then(|air| air.borrow().flight.broken_off(now()));
    let air = Air {
        flight: Flight::begin(Start {
            turn: way.turn,
            view: Edges([0.0, way.top * scale, space.width.0, space.height.0]),
            was: spots(&way.was, scale),
            follows: way.follows,
            pull,
            before: before.map(|before| (before, way.back)),
        }),
        old,
        goes: way.goes,
        holes: way.holes,
        over: way.over.iter().map(|at| area(at.scale(scale))).collect(),
        over_next: way.over_next,
        ground: way.ground,
        top: way.top * scale,
        space,
        scale,
        done: false,
    };
    let air = Rc::new(RefCell::new(air));
    flights_of(cx).push((id, Rc::downgrade(&air)));
    let shown = air.clone();
    window.retouch(Some(Box::new(move |drawn, out| shown.borrow_mut().show(drawn, out, now()))));
    go_on(Rc::downgrade(&air), window);
    true
}

fn flights_of(cx: &mut App) -> &mut Vec<(WindowId, Weak<RefCell<Air>>)> {
    &mut cx.default_global::<Flights>().0
}

/// Asks for the next frame until it is there. Another one, or a theme's wave, takes its place and
/// shows itself.
fn go_on(air: Weak<RefCell<Air>>, window: &mut Window) {
    window.on_next_frame(move |window, _| {
        let Some(at) = air.upgrade() else { return };
        // Another size: what the window showed before does not lie on it any more.
        let same = at.borrow().space == space_of(window);
        if !same || at.borrow_mut().frame(now()).is_none() {
            at.borrow_mut().done = true;
            drop(at);
            return window.retouch(None);
        }
        window.show_again();
        go_on(air, window);
    });
}

/// How what belongs together is moved in a frame.
#[derive(Clone, Copy)]
enum Move<'a> {
    Not,
    Onto(&'a Onto),
    Camera(Camera),
}

struct How<'a> {
    by: Move<'a>,
    /// Where it may show, and a shadow, which reaches beyond its pane.
    clip: Area,
    shade: Area,
    seen: f32,
    /// Where it lies in the order: from here on as the look has it, or just here.
    order: u32,
    flat: bool,
}

impl How<'_> {
    fn scale(&self) -> f32 {
        match self.by {
            Move::Not => 1.0,
            Move::Onto(onto) => onto.by,
            Move::Camera(camera) => camera.by,
        }
    }

    /// Where a letter or a picture goes, and a box, whose edges may be the pane's own.
    fn inside(&self, at: Area) -> Area {
        match self.by {
            Move::Not => at,
            Move::Onto(onto) => onto.inside(Edges(at)).0,
            Move::Camera(camera) => camera.see(Edges(at)).0,
        }
    }

    fn boxed(&self, at: Area, near: Option<f32>) -> Area {
        match (self.by, near) {
            (Move::Onto(onto), Some(near)) => onto.framed(Edges(at), near).0,
            (Move::Onto(onto), None) => onto.plain(Edges(at)).0,
            _ => self.inside(at),
        }
    }

    /// Whether the box is the pane's own, or goes along its edges.
    fn is_frame(&self, at: Area) -> bool {
        matches!(self.by, Move::Onto(onto) if onto.is_frame(Edges(at)))
    }

    fn corners(&self, corners: Corners<ScaledPixels>, by: f32) -> Corners<ScaledPixels> {
        Corners {
            top_left: corners.top_left * by,
            top_right: corners.top_right * by,
            bottom_right: corners.bottom_right * by,
            bottom_left: corners.bottom_left * by,
        }
    }

    fn mask(&self, mask: Area, shade: bool) -> Bounds<ScaledPixels> {
        let clip = if shade { self.shade } else { self.clip };
        bounds(meet(self.boxed(mask, None), clip))
    }
}

/// What both have; with nothing between its edges where they are apart.
fn meet([a, b, c, d]: Area, [left, top, right, foot]: Area) -> Area {
    let (a, b) = (a.max(left), b.max(top));
    [a, b, c.min(right).max(a), d.min(foot).max(b)]
}

fn is_empty([left, top, right, foot]: Area) -> bool {
    right <= left || foot <= top
}

/// A thing of a look that is moved.
trait Goes: Bit {
    fn go(&mut self, how: &How);
    const SHADE: bool = false;
    /// A picture: of a page, say, whose place is a hole in the new look.
    const PICTURE: bool = false;
}

impl Goes for Shadow {
    const SHADE: bool = true;

    fn go(&mut self, how: &How) {
        self.bounds = bounds(how.boxed(area(self.bounds), Some(SHADE * 2.0)));
        self.element_bounds = bounds(how.boxed(area(self.element_bounds), Some(SHADE * 2.0)));
    }
}

impl Goes for Quad {
    fn go(&mut self, how: &How) {
        let at = area(self.bounds);
        if !how.is_frame(at) {
            let by = how.scale();
            self.corner_radii = how.corners(self.corner_radii, by);
            let widths = &mut self.border_widths;
            let sides = [&mut widths.top, &mut widths.right, &mut widths.bottom, &mut widths.left];
            sides.into_iter().for_each(|side| *side *= by);
        }
        self.bounds = bounds(how.boxed(at, None));
    }
}

impl Goes for Path<ScaledPixels> {
    fn go(&mut self, how: &How) {
        for vertex in &mut self.vertices {
            let Point { x, y } = vertex.xy_position;
            let [x, y, ..] = how.inside([x.0, y.0, x.0, y.0]);
            vertex.xy_position = Point { x: ScaledPixels(x), y: ScaledPixels(y) };
        }
        self.bounds = bounds(how.inside(area(self.bounds)));
    }
}

impl Goes for Underline {
    fn go(&mut self, how: &How) {
        self.bounds = bounds(how.inside(area(self.bounds)));
        self.thickness *= how.scale();
    }
}

/// `turned`, which is about a place in the look, for the place it has now.
fn turned(mut turned: TransformationMatrix, how: &How) -> TransformationMatrix {
    if turned == TransformationMatrix::unit() {
        return turned;
    }
    let ([x, y, ..], by) = (how.inside([0.0; 4]), how.scale());
    let [[a, b], [c, d]] = turned.rotation_scale;
    let [right, down] = turned.translation;
    turned.translation = [right * by + x - (a * x + b * y), down * by + y - (c * x + d * y)];
    turned
}

impl Goes for MonochromeSprite {
    fn go(&mut self, how: &How) {
        self.transformation = turned(self.transformation, how);
        self.bounds = bounds(how.inside(area(self.bounds)));
    }
}

impl Goes for SubpixelSprite {
    fn go(&mut self, how: &How) {
        self.transformation = turned(self.transformation, how);
        self.bounds = bounds(how.inside(area(self.bounds)));
    }
}

impl Goes for PolychromeSprite {
    const PICTURE: bool = true;

    fn go(&mut self, how: &How) {
        self.corner_radii = how.corners(self.corner_radii, how.scale());
        self.bounds = bounds(how.inside(area(self.bounds)));
    }
}

/// A tile of a frame as one of the two looks has it.
struct Tile {
    /// Where it is in that look.
    from: Area,
    onto: Onto,
    clip: Area,
    seen: f32,
    order: u32,
    /// The new look has a hole there: a picture stays as it is, and under what is new.
    hole: Option<u32>,
}

/// A card that lies over everything in one of the looks.
struct Over {
    at: Area,
    /// Where it begins in the order: what is under that there lies under the card.
    from: u32,
    seen: f32,
}

/// One look, and what of it is where.
struct Look<'a> {
    lists: Lists<'a>,
    tiles: Vec<Tile>,
    cards: Vec<Over>,
    new: bool,
    rest: Camera,
    seen: f32,
    /// Where it lies in the order: what is the ground of the window, what is no tile, and what lies
    /// over everything.
    orders: (u32, u32, u32),
}

/// What of a look a thing belongs to.
enum Part {
    /// The ground of all of it.
    Whole,
    /// The title bar.
    Still,
    /// A card that lies over everything, which is there this much.
    Card(f32),
    Rest,
    Tile(usize),
}

impl Air {
    /// Where all of it is at `now`; `None`: it is there.
    fn frame(&mut self, now: f64) -> Option<Frame> {
        let goes = spots(&(self.goes)(), self.scale);
        self.flight.frame(&goes, now).filter(|_| !self.done)
    }

    /// Makes what the window shows at `now` of `drawn`, its new look. `false`: that is all of it.
    fn show(&mut self, drawn: &Scene, out: &mut Scene, now: f64) -> bool {
        let Some(Frame { tiles, seen, old, new }) = self.frame(now) else {
            self.done = true;
            return false;
        };
        let body = [0.0, self.top, self.space.width.0, self.space.height.0];
        let (old_lists, new_lists) = (self.old.lists(), Lists::of(drawn));
        let (under, over) = (old_lists.top() + 1, new_lists.top() + 1);
        // The ground, what is no tile of either look, then the tiles.
        let whole = 1;
        let rest = whole + over;
        let mut next = rest + over + under;
        let mut old_tiles = Vec::new();
        let mut new_tiles = Vec::new();
        for tile in &tiles {
            let clip = meet(grown(tile.at.0, self.scale * 4.0), body);
            let hole = tile.goes.is_some() && self.holes.contains(&tile.key);
            let made = |from: Edges, seen: f32, order: u32, hole: Option<u32>| {
                let onto = Onto::new(from, tile.at, self.scale);
                Tile { from: from.0, onto, clip, seen, order, hole }
            };
            if let Some(goes) = tile.goes {
                // What was there lies over it, and goes from it.
                let seen = if tile.was.is_some() { 1.0 } else { seen };
                new_tiles.push(made(goes, seen, next + 1, None));
            }
            if let Some(was) = tile.was {
                let under = hole.then_some(next);
                old_tiles.push(made(was, 1.0 - seen, next + 1 + over, under));
            }
            next += 1 + over + under;
        }
        out.quads.push(Quad {
            order: 0,
            bounds: bounds(body),
            content_mask: ContentMask { bounds: bounds(body) },
            background: self.ground.into(),
            ..Quad::default()
        });
        // A card that both looks have at the same place stays; else it comes, or goes.
        let near = 2.0 * self.scale;
        let next_over = self.over_next.iter().map(|at| area(at.get().scale(self.scale)));
        let mut new_cards = cards_of(&new_lists, next_over, near, seen);
        let mut old_cards = cards_of(&old_lists, self.over.iter().copied(), near, 1.0 - seen);
        for old in &mut old_cards {
            if let Some(new) = new_cards.iter_mut().find(|new| is_near(new.at, old.at, near)) {
                (old.seen, new.seen) = (0.0, 1.0);
            }
        }
        let mut lay = Lay { out, body, scale: self.scale };
        lay.look(&Look {
            lists: new_lists,
            tiles: new_tiles,
            cards: new_cards,
            new: true,
            rest: new,
            seen,
            orders: (whole, rest, next),
        });
        lay.look(&Look {
            lists: old_lists,
            tiles: old_tiles,
            cards: old_cards,
            new: false,
            rest: old,
            seen: 1.0 - seen,
            orders: (whole, rest + over, next),
        });
        for (index, path) in out.paths.iter_mut().enumerate() {
            path.id = gpui::PathId(index);
        }
        out.finish();
        true
    }
}

fn is_near(a: Area, b: Area, by: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
}

/// The cards at `places` that `lists` has: a box as wide as that, or most of it, and its shadow.
fn cards_of(lists: &Lists, places: impl Iterator<Item = Area>, near: f32, seen: f32) -> Vec<Over> {
    let wide = |at: Area| at[2] - at[0];
    let card = |place: Area| {
        let holds = grown(place, near);
        let is = |at: Area| {
            wide(at) >= wide(place) * 0.5
                && (0..2).all(|i| at[i] >= holds[i] && at[i + 2] <= holds[i + 2])
        };
        let boxes = lists.quads.iter().filter(|quad| is(area(quad.bounds))).map(|quad| quad.order);
        let shades = lists.shadows.iter().filter(|shade| is(area(shade.element_bounds)));
        let from = boxes.chain(shades.map(|shade| shade.order)).min()?;
        Some(Over { at: place, from, seen })
    };
    places.filter(|at| !is_empty(*at)).filter_map(card).collect()
}

fn grown([left, top, right, foot]: Area, by: f32) -> Area {
    [left - by, top - by, right + by, foot + by]
}

struct Lay<'a> {
    out: &'a mut Scene,
    body: Area,
    scale: f32,
}

impl Lay<'_> {
    fn look(&mut self, look: &Look) {
        let place = Place { body: self.body, scale: self.scale };
        let (lists, out) = (&look.lists, &mut *self.out);
        place.list(look, lists.shadows, &mut out.shadows);
        place.list(look, lists.quads, &mut out.quads);
        place.list(look, lists.paths, &mut out.paths);
        place.list(look, lists.underlines, &mut out.underlines);
        place.list(look, lists.letters, &mut out.monochrome_sprites);
        place.list(look, lists.sharp, &mut out.subpixel_sprites);
        place.list(look, lists.pictures, &mut out.polychrome_sprites);
    }
}

struct Place {
    body: Area,
    scale: f32,
}

/// A frame round a tile lies at most so far beside it (px).
const ROUND: f32 = 6.0;

impl Place {
    fn list<B: Goes>(&self, look: &Look, from: &[B], to: &mut Vec<B>) {
        let (whole, rest, still) = look.orders;
        // Neighbours in a list mostly belong to one tile.
        let mut last = 0;
        for bit in from {
            let (mask, reach) = (area(bit.mask()), area(bit.reach()));
            let seen = meet(reach, mask);
            if is_empty(seen) {
                continue;
            }
            let own = bit.order();
            let shade = self.body;
            let how = |by, clip, seen, order| How { by, clip, shade, seen, order, flat: false };
            let how = match self.part((reach, seen, own), look, &mut last) {
                Part::Whole | Part::Still if !look.new => continue,
                Part::Whole => how(Move::Not, self.body, 1.0, whole),
                Part::Still | Part::Card(1.0) => {
                    let mut bit = bit.clone();
                    bit.put(still + own, bit.mask(), 1.0);
                    to.push(bit);
                    continue;
                }
                Part::Card(seen) => how(Move::Not, self.body, seen, still),
                Part::Rest => how(Move::Camera(look.rest), self.body, look.seen, rest),
                Part::Tile(index) => {
                    let tile = &look.tiles[index];
                    let by = Move::Onto(&tile.onto);
                    match tile.hole.filter(|_| B::PICTURE && is_large(seen, tile.from)) {
                        // Under all that is new there.
                        Some(under) => How { flat: true, ..how(by, tile.clip, 1.0, under) },
                        None => how(by, tile.clip, tile.seen, tile.order),
                    }
                }
            };
            if how.seen < 0.004 {
                continue;
            }
            let mut bit = bit.clone();
            bit.go(&how);
            let mask = how.mask(mask, B::SHADE);
            if is_empty(meet(area(bit.reach()), area(mask))) {
                continue;
            }
            bit.put(how.order + if how.flat { 0 } else { own }, mask, how.seen);
            to.push(bit);
        }
    }

    /// What a thing belongs to that reaches so far, of which so much is to see, and that lies there
    /// in the order.
    fn part(&self, (reach, seen, order): (Area, Area, u32), look: &Look, last: &mut usize) -> Part {
        let [left, top, right, foot] = seen;
        let (x, y) = ((left + right) / 2.0, (top + foot) / 2.0);
        let holds = |at: &Area| x >= at[0] && x <= at[2] && y >= at[1] && y <= at[3];
        let (wide, high) = (self.body[2], self.body[3]);
        if right - left >= wide * 0.9 && foot - top >= (high - self.body[1]) * 0.8 {
            return Part::Whole;
        }
        if y < self.body[1] {
            return Part::Still;
        }
        if let Some(card) = look.cards.iter().find(|card| order >= card.from && holds(&card.at)) {
            return Part::Card(card.seen);
        }
        // How far a tile's own shadow reaches, on both sides.
        let room = 2.0 * SHADE * self.scale;
        let its = |tile: &Tile| {
            let at = &tile.from;
            let inside = holds(at)
                && right - left <= at[2] - at[0] + room
                && foot - top <= at[3] - at[1] + room;
            // A frame is drawn side by side: of its upper one little lies in the tile.
            inside || is_near(reach, *at, ROUND * self.scale)
        };
        if look.tiles.get(*last).is_some_and(its) {
            return Part::Tile(*last);
        }
        match look.tiles.iter().position(its) {
            Some(index) => {
                *last = index;
                Part::Tile(index)
            }
            None => Part::Rest,
        }
    }
}

/// Whether a picture has a good part of its tile: a page's, no icon.
fn is_large([left, top, right, foot]: Area, [a, b, c, d]: Area) -> bool {
    (right - left) * (foot - top) >= (c - a) * (d - b) * 0.4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(from: Area) -> Tile {
        let onto = Onto::new(Edges(from), Edges(from), 1.0);
        Tile { from, onto, clip: from, seen: 1.0, order: 0, hole: None }
    }

    /// WHEN a card lies over a pane THEN it stays while what is under it goes with the pane, and a
    /// frame round a pane, which is drawn side by side, goes with it whole.
    #[test]
    fn each_thing_goes_with_what_it_belongs_to() {
        let scene = Scene::default();
        let look = Look {
            lists: Lists::of(&scene),
            tiles: vec![tile([100.0, 100.0, 500.0, 400.0]), tile([516.0, 100.0, 916.0, 400.0])],
            cards: vec![Over { at: [600.0, 120.0, 900.0, 180.0], from: 40, seen: 0.5 }],
            new: true,
            rest: Camera::REST,
            seen: 1.0,
            orders: (0, 0, 0),
        };
        let place = Place { body: [0.0, 40.0, 1000.0, 800.0], scale: 1.0 };
        let part = |reach: Area, seen: Area, order: u32| match place.part(
            (reach, seen, order),
            &look,
            &mut 0,
        ) {
            Part::Whole => "whole".to_owned(),
            Part::Still => "still".to_owned(),
            Part::Card(seen) => format!("card {seen}"),
            Part::Rest => "rest".to_owned(),
            Part::Tile(index) => format!("tile {index}"),
        };
        let word = [700.0, 130.0, 760.0, 146.0];
        assert_eq!(part(word, word, 41), "card 0.5");
        assert_eq!(part(word, word, 12), "tile 1");
        let ring = [97.0, 97.0, 503.0, 403.0];
        assert_eq!(part(ring, [97.0, 97.0, 503.0, 99.0], 60), "tile 0");
        let head = [100.0, 70.0, 300.0, 90.0];
        assert_eq!(part(head, head, 5), "rest");
        let title = [100.0, 5.0, 300.0, 30.0];
        assert_eq!(part(title, title, 5), "still");
        let ground = [0.0, 40.0, 1000.0, 800.0];
        assert_eq!(part(ground, ground, 1), "whole");
    }
}
