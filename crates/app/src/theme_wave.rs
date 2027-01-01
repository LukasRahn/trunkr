//! The new colours of a theme run through the window as a wave of light: a circle from where a tile
//! was clicked, from the middle for a key, from above for an agent. When the system turns from day to
//! night it is a soft level front instead.
//!
//! Every view reads its colours while it paints, so two themes never show in one drawn frame. The
//! wave is laid over the frame instead (gpui's `Window::retouch`): the window is drawn once in its new
//! look, and what it showed before, a list of boxes, letters and pictures, is kept and shown where the
//! front has not been yet. So no view is drawn for a frame of the wave, the pointer already meets the
//! new look, and once the front has left the window nothing of it remains. A theme taken meanwhile
//! sends its own wave after the first.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Background, Bounds, ContentMask, Corners, Edges, Global, Hsla, MonochromeSprite, Path,
    PathId, Pixels, Point, PolychromeSprite, Quad, ScaledPixels, Scene, Shadow, SubpixelSprite,
    Underline, Window, WindowId, linear_color_stop, linear_gradient, point, size,
};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_core::wave::{Area, Field, Front, HUES, Stroke, farthest, pace, round_mix, strokes};
use trunkr_ui::{mono_ms, motion};

use crate::chat_pane::stage::{Ink, Paints, mix, smooth};

/// Where the next change of the theme comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    /// A click there, in that window; through the others it goes from their middle.
    Click(WindowId, Point<Pixels>),
    /// A key.
    Middle,
    /// An agent, or another device.
    Outside,
    /// The system, which went from day to night or back: the light comes from above and goes back
    /// up there, slowly.
    System { night: bool },
}

/// Set by who changes the theme, just before.
#[derive(Default)]
struct Next(Option<Origin>);

impl Global for Next {}

/// The waves that run, by window.
#[derive(Default)]
struct Waves(Vec<(WindowId, Rc<RefCell<Water>>)>);

impl Global for Waves {}

/// The next change of the theme comes from `origin`. Without one it shows at once, as a theme file
/// that is saved again does.
pub fn comes_from(origin: Origin, cx: &mut App) {
    cx.set_global(Next(Some(origin)));
    // It is of this moment alone, whether a theme came of it or not.
    cx.defer(|cx| cx.default_global::<Next>().0 = None);
}

/// The next change of the theme is what is being pressed in `window`.
pub fn is_pressed(window: &Window, cx: &mut App) {
    let origin = match window.last_input_was_keyboard() {
        true => Origin::Middle,
        false => Origin::Click(window.window_handle().window_id(), window.mouse_position()),
    };
    comes_from(origin, cx);
}

/// How long a wave takes over a window of a common size, and the system's.
const LASTS: u64 = 760;
const SYSTEM_LASTS: u64 = 1500;
/// What is left of a wave takes no longer than this once the user goes on: presses, types or scrolls.
const HURRIES: f64 = 180.0;
/// A wave whose first frame comes later than this is not begun: the window was hidden.
const LATE: f64 = 1000.0;
/// More of them at once are not told apart: the first one goes.
const MOST: usize = 3;

/// The theme changes to the one of the colours `new`: called before its first frame. What only the old
/// look has is let go after this: a window it still shows in keeps it as long (`Window::retouch`).
pub fn begin(new: &ChromeTheme, changed: bool, cx: &mut App) {
    let origin = cx.default_global::<Next>().0.take().filter(|_| changed);
    let Some(origin) = origin.filter(|_| motion::moving(cx)) else { return };
    let base = if matches!(origin, Origin::System { .. }) { SYSTEM_LASTS } else { LASTS };
    let was_dark = !crate::theme::palette(cx).chrome.is_light();
    let ms = motion::ms(cx, base) as f64 * slower();
    let colours = Colours::of(new, was_dark);
    // The window that is being updated is there again once that is over; no frame comes before.
    cx.defer(move |cx| {
        for handle in cx.windows() {
            let _ = handle.update(cx, |_, window, cx| start(origin, ms, colours, window, cx));
        }
    });
}

/// To look at a wave frame by frame, a debug build runs it so many times slower.
fn slower() -> f64 {
    #[cfg(debug_assertions)]
    if let Some(times) = std::env::var("TRUNKR_WAVE_SLOW").ok().and_then(|s| s.parse().ok()) {
        return times;
    }
    1.0
}

fn start(origin: Origin, ms: f64, colours: Colours, window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let (view, scale) = (window.viewport_size(), window.scale_factor());
    let space = (f32::from(view.width) * scale, f32::from(view.height) * scale);
    let old = Old::of(window.drawn_scene());
    if old.is_empty() || space.0 < 1.0 || space.1 < 1.0 {
        return;
    }
    let middle = (space.0 / 2.0, space.1 / 2.0);
    let course = match origin {
        Origin::Click(there, at) if there == id => {
            Course::Round(f32::from(at.x) * scale, f32::from(at.y) * scale)
        }
        Origin::Click(..) | Origin::Middle => Course::Round(middle.0, middle.1),
        Origin::Outside => Course::Round(middle.0, -space.1 * 0.55),
        Origin::System { night } => Course::Level { up: night },
    };
    let wave = Wave { course, old, colours, ms, asked: mono_ms() as f64, begun: None };
    let waves = cx.default_global::<Waves>();
    waves.0.retain(|(_, water)| Rc::strong_count(water) > 1);
    if let Some((_, water)) = waves.0.iter().find(|(have, _)| *have == id) {
        let mut water = water.borrow_mut();
        if water.space == space && !water.waves.is_empty() {
            water.waves.insert(0, wave);
            water.waves.truncate(MOST);
            return;
        }
    }
    waves.0.retain(|(have, _)| *have != id);
    let water = Water { waves: vec![wave], space, scale, pieces: Vec::new(), spent: Vec::new() };
    let water = Rc::new(RefCell::new(water));
    waves.0.push((id, water.clone()));
    let shown = water.clone();
    window.retouch(Some(Box::new(move |drawn, out| {
        shown.borrow_mut().show(drawn, out, mono_ms() as f64)
    })));
    go_on(water, window);
}

/// Asks for the next frame until the last wave has left the window.
fn go_on(water: Rc<RefCell<Water>>, window: &mut Window) {
    let presses = window.presses();
    window.on_next_frame(move |window, _| {
        if window.presses() != presses {
            water.borrow_mut().hurry(mono_ms() as f64);
        }
        let view = window.viewport_size();
        let scale = window.scale_factor();
        let same = {
            let water = water.borrow();
            let space = (f32::from(view.width) * scale, f32::from(view.height) * scale);
            // Another size: what the window showed before does not lie on it any more.
            water.space == space && !water.waves.is_empty()
        };
        window.show_again();
        if same && window.is_retouched() {
            go_on(water, window);
        } else {
            window.retouch(None);
        }
    });
}

/// How a wave goes through the window.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Course {
    /// In a circle around this place.
    Round(f32, f32),
    /// As a soft level front, from below when it goes `up`.
    Level { up: bool },
}

struct Wave {
    course: Course,
    /// What the window showed before it.
    old: Old,
    colours: Colours,
    ms: f64,
    asked: f64,
    /// When its first frame showed.
    begun: Option<f64>,
}

/// How far a wave is in its first frame, in ms: it shows something already.
const FIRST: f64 = 8.0;
/// How far behind the front the last light is gone, in the window's pixels.
const TAIL: f32 = 130.0;
/// How deep a level front is, of the window's height.
const DEEP: f32 = 0.6;

impl Wave {
    /// How far it is at `now`, from 0 to 1.
    fn at(&self, now: f64) -> f32 {
        self.begun.map_or(0.0, |begun| ((now - begun + FIRST) / self.ms) as f32)
    }

    fn front(&self, now: f64, (wide, tall): (f32, f32), scale: f32) -> Front {
        let t = self.at(now).min(1.0);
        match self.course {
            Course::Round(x, y) => {
                // From above it begins at the window's edge.
                let from = (-y).max(0.0);
                let to = farthest((x, y), (wide, tall)) + TAIL * scale;
                Front::Round { x, y, r: from + (to - from) * pace(t) }
            }
            Course::Level { up } => {
                let deep = tall * DEEP;
                let far = motion::Curve::EASE_IN_OUT.at(t) * (tall + deep);
                match up {
                    true => Front::Level { y: tall + deep - far, deep: -deep },
                    false => Front::Level { y: far - deep, deep },
                }
            }
        }
    }
}

/// The waves in a window, the last one first.
struct Water {
    waves: Vec<Wave>,
    /// The window's size in its screen's pixels, and how many of them there are to one.
    space: (f32, f32),
    scale: f32,
    pieces: Vec<(Area, f32)>,
    spent: Vec<(Area, f32)>,
}

impl Water {
    /// The user goes on: what they see has to be what they work in.
    fn hurry(&mut self, now: f64) {
        for wave in self.waves.iter_mut().filter(|w| w.begun.is_some()) {
            let done = wave.at(now) as f64;
            let ms = HURRIES * slower() / (1.0 - done);
            if done < 1.0 && ms < wave.ms {
                // From where it is.
                (wave.ms, wave.begun) = (ms, Some(now + FIRST - done * ms));
            }
        }
    }

    /// Makes what the window shows at `now` from `drawn`, its new look. `false`: that is all of it.
    fn show(&mut self, drawn: &Scene, out: &mut Scene, now: f64) -> bool {
        for wave in &mut self.waves {
            if wave.begun.is_none() && now - wave.asked < LATE {
                wave.begun = Some(now);
            }
        }
        // One that is over has nothing left of the look before it, and of none before that.
        if let Some(over) = self.waves.iter().position(|w| w.begun.is_none() || w.at(now) >= 1.0) {
            self.waves.truncate(over);
        }
        if self.waves.is_empty() {
            return false;
        }
        let (space, scale) = (self.space, self.scale);
        let fronts: Vec<Front> = self.waves.iter().map(|w| w.front(now, space, scale)).collect();
        let glows: Vec<Glow> =
            self.waves.iter().zip(&fronts).filter_map(|(w, f)| Glow::of(w, *f, scale)).collect();
        let (pieces, spent) = (&mut self.pieces, &mut self.spent);
        let mut lay = Lay { out, by: 0, scale, glows: &glows, pieces, spent };
        lay.all(&Lists::of(drawn), &fronts[..1], true);
        for (i, wave) in self.waves.iter().enumerate() {
            lay.all(&wave.old.lists(), &fronts[..=i], false);
        }
        let by = lay.by;
        for (wave, front) in self.waves.iter().zip(&fronts).rev() {
            light(wave, *front, now, (space, scale), by, &mut self.pieces, out);
        }
        true
    }
}

// ---- what a window shows ------------------------------------------------------------------------

/// All that a window showed in a frame.
#[derive(Default)]
pub(crate) struct Old {
    shadows: Vec<Shadow>,
    quads: Vec<Quad>,
    paths: Vec<Path<ScaledPixels>>,
    underlines: Vec<Underline>,
    letters: Vec<MonochromeSprite>,
    sharp: Vec<SubpixelSprite>,
    pictures: Vec<PolychromeSprite>,
}

/// The same lists, wherever they are.
pub(crate) struct Lists<'a> {
    pub shadows: &'a [Shadow],
    pub quads: &'a [Quad],
    pub paths: &'a [Path<ScaledPixels>],
    pub underlines: &'a [Underline],
    pub letters: &'a [MonochromeSprite],
    pub sharp: &'a [SubpixelSprite],
    pub pictures: &'a [PolychromeSprite],
}

impl Lists<'_> {
    pub(crate) fn of(scene: &Scene) -> Lists<'_> {
        Lists {
            shadows: &scene.shadows,
            quads: &scene.quads,
            paths: &scene.paths,
            underlines: &scene.underlines,
            letters: &scene.monochrome_sprites,
            sharp: &scene.subpixel_sprites,
            pictures: &scene.polychrome_sprites,
        }
    }

    /// The highest place in the order of painting: each list goes up to its last.
    pub(crate) fn top(&self) -> u32 {
        let last = [
            self.shadows.last().map(|p| p.order),
            self.quads.last().map(|p| p.order),
            self.paths.last().map(|p| p.order),
            self.underlines.last().map(|p| p.order),
            self.letters.last().map(|p| p.order),
            self.sharp.last().map(|p| p.order),
            self.pictures.last().map(|p| p.order),
        ];
        last.into_iter().flatten().max().unwrap_or(0)
    }
}

impl Old {
    pub(crate) fn of(scene: &Scene) -> Old {
        let lists = Lists::of(scene);
        Old {
            shadows: lists.shadows.to_vec(),
            quads: lists.quads.to_vec(),
            paths: lists.paths.to_vec(),
            underlines: lists.underlines.to_vec(),
            letters: lists.letters.to_vec(),
            sharp: lists.sharp.to_vec(),
            pictures: lists.pictures.to_vec(),
        }
    }

    pub(crate) fn lists(&self) -> Lists<'_> {
        Lists {
            shadows: &self.shadows,
            quads: &self.quads,
            paths: &self.paths,
            underlines: &self.underlines,
            letters: &self.letters,
            sharp: &self.sharp,
            pictures: &self.pictures,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.quads.is_empty() && self.pictures.is_empty()
    }
}

/// A thing in one of the lists.
pub(crate) trait Bit: Clone {
    /// Where it is in the order of painting.
    fn order(&self) -> u32;
    /// All it can reach, and the part of the window it may show in.
    fn reach(&self) -> Bounds<ScaledPixels>;
    fn mask(&self) -> Bounds<ScaledPixels>;
    fn put(&mut self, order: u32, mask: Bounds<ScaledPixels>, seen: f32);
    /// Its colour, where it is a letter or a sign of one colour.
    fn ink(&mut self) -> Option<&mut Hsla> {
        None
    }
}

macro_rules! bit {
    ($kind:ty, |$me:ident| $reach:expr, |$it:ident, $seen:ident| $fade:block $(, $ink:ident)?) => {
        impl Bit for $kind {
            fn order(&self) -> u32 {
                self.order
            }
            fn reach(&self) -> Bounds<ScaledPixels> {
                let $me = self;
                $reach
            }
            fn mask(&self) -> Bounds<ScaledPixels> {
                self.content_mask.bounds
            }
            fn put(&mut self, order: u32, mask: Bounds<ScaledPixels>, $seen: f32) {
                (self.order, self.content_mask) = (order, ContentMask { bounds: mask });
                if $seen < 1.0 {
                    let $it = self;
                    $fade
                }
            }
            $(fn ink(&mut self) -> Option<&mut Hsla> {
                Some(&mut self.$ink)
            })?
        }
    };
}

bit!(Shadow, |s| shadow_reach(s), |s, seen| { s.color.a *= seen });
bit!(Quad, |q| q.bounds, |q, seen| {
    q.background = q.background.opacity(seen);
    q.border_color.a *= seen;
});
bit!(Path<ScaledPixels>, |p| p.bounds, |p, seen| { p.color = p.color.opacity(seen) });
bit!(Underline, |u| u.bounds, |u, seen| { u.color.a *= seen });
bit!(MonochromeSprite, |s| s.bounds, |s, seen| { s.color.a *= seen }, color);
bit!(SubpixelSprite, |s| s.bounds, |s, seen| { s.color.a *= seen }, color);
bit!(PolychromeSprite, |s| s.bounds, |s, seen| { s.opacity *= seen });

/// A shadow goes beyond its box by as much as it is soft.
fn shadow_reach(s: &Shadow) -> Bounds<ScaledPixels> {
    match s.inset {
        0 => s.bounds.dilate(ScaledPixels(s.blur_radius.0 * 3.0)),
        _ => s.element_bounds,
    }
}

pub(crate) fn area(b: Bounds<ScaledPixels>) -> Area {
    [b.origin.x.0, b.origin.y.0, b.origin.x.0 + b.size.width.0, b.origin.y.0 + b.size.height.0]
}

pub(crate) fn bounds([left, top, right, foot]: Area) -> Bounds<ScaledPixels> {
    let px = ScaledPixels;
    Bounds { origin: point(px(left), px(top)), size: size(px(right - left), px(foot - top)) }
}

/// Up to this size a thing goes over as a whole: no letter is cut in two.
const SMALL: f32 = 26.0;

/// Lays the looks of a window over each other, the newest first.
struct Lay<'a> {
    out: &'a mut Scene,
    /// Above everything laid so far.
    by: u32,
    scale: f32,
    glows: &'a [Glow],
    pieces: &'a mut Vec<(Area, f32)>,
    spent: &'a mut Vec<(Area, f32)>,
}

impl Lay<'_> {
    /// All of `from`: where the front has been when it is the `new` look, else where none of the
    /// `fronts` has.
    fn all(&mut self, from: &Lists, fronts: &[Front], new: bool) {
        let (by, top) = (self.by, from.top());
        let mut lay = |pieces: &mut Vec<_>, spent: &mut Vec<_>| {
            let out = &mut *self.out;
            let mut how = How { by, fronts, new, small: SMALL * self.scale, pieces, spent };
            how.list(from.shadows, &mut out.shadows, &[]);
            how.list(from.quads, &mut out.quads, &[]);
            let first = out.paths.len();
            how.list(from.paths, &mut out.paths, &[]);
            for (i, path) in out.paths[first..].iter_mut().enumerate() {
                path.id = PathId(first + i);
            }
            how.list(from.underlines, &mut out.underlines, &[]);
            how.list(from.letters, &mut out.monochrome_sprites, self.glows);
            how.list(from.sharp, &mut out.subpixel_sprites, self.glows);
            how.list(from.pictures, &mut out.polychrome_sprites, &[]);
        };
        lay(self.pieces, self.spent);
        self.by = by + top + 1;
    }
}

struct How<'a> {
    by: u32,
    fronts: &'a [Front],
    new: bool,
    small: f32,
    pieces: &'a mut Vec<(Area, f32)>,
    spent: &'a mut Vec<(Area, f32)>,
}

impl How<'_> {
    fn list<B: Bit>(&mut self, from: &[B], to: &mut Vec<B>, glows: &[Glow]) {
        for bit in from {
            let mask = bit.mask();
            let seen = bit.reach().intersect(&mask);
            let [left, top, right, foot] = area(seen);
            if right <= left || foot <= top {
                continue;
            }
            let order = self.by + bit.order();
            let middle = ((left + right) / 2.0, (top + foot) / 2.0);
            let small = right - left <= self.small && foot - top <= self.small;
            if self.new {
                if self.fronts[0].reaches([left, top, right, foot]) {
                    let mut bit = bit.clone();
                    warm(&mut bit, middle, glows);
                    bit.put(order, mask, 1.0);
                    to.push(bit);
                }
            } else if small {
                let left: f32 = self.fronts.iter().map(|f| f.left(middle.0, middle.1)).product();
                if left > 0.004 {
                    let mut bit = bit.clone();
                    warm(&mut bit, middle, glows);
                    bit.put(order, mask, left);
                    to.push(bit);
                }
            } else {
                self.pieces.clear();
                self.pieces.push(([left, top, right, foot], 1.0));
                for front in self.fronts {
                    std::mem::swap(self.pieces, self.spent);
                    self.pieces.clear();
                    for (piece, seen) in self.spent.iter() {
                        let first = self.pieces.len();
                        front.cut(*piece, self.pieces);
                        self.pieces[first..].iter_mut().for_each(|(_, left)| *left *= seen);
                    }
                }
                for (piece, seen) in self.pieces.iter() {
                    let mut bit = bit.clone();
                    bit.put(order, bounds(*piece), *seen);
                    to.push(bit);
                }
            }
        }
    }
}

// ---- the light ----------------------------------------------------------------------------------

/// The light's colours, all of them the new theme's.
#[derive(Clone, Copy)]
struct Colours {
    dark: bool,
    accent: Ink,
    /// The strokes', from the accent to the theme's own amber: as the picker's under Ultracode.
    hues: [Ink; HUES],
    /// The line on the front: nearly white in the dark, the accent by day.
    line: Ink,
    letters: Ink,
    /// What falls on the old look ahead of the front. A light theme's accent is a dark colour: over a
    /// dark window it is its day that shines.
    spill: Ink,
    ahead: [Ink; HUES],
}

impl Colours {
    fn of(t: &ChromeTheme, was_dark: bool) -> Colours {
        let p = Paints::of(t);
        let (accent, amber) = (p.accent.rgba(), p.warn.rgba());
        let hues =
            [0.62, 0.48, 0.34, 0.18, 0.04].map(|part| Ink::from(round_mix(accent, amber, part)));
        let shines = !p.dark && was_dark;
        let day = Ink::from(t.bg);
        Colours {
            dark: p.dark,
            accent: p.accent,
            hues,
            line: if p.dark { mix(p.accent, p.ink, 0.55) } else { p.accent },
            letters: if p.dark { mix(hues[1], p.ink, 0.45) } else { p.accent },
            spill: if shines { mix(day, p.accent, 0.12) } else { p.accent },
            ahead: hues.map(|hue| if shines { mix(day, hue, 0.18) } else { hue }),
        }
    }

    /// The colour of a stroke, whitest where the front is.
    fn stroke(&self, s: &Stroke) -> Ink {
        let own = if s.ahead { self.ahead[s.hue] } else { self.hues[s.hue] };
        if self.dark {
            mix(own, Ink::from(Rgba::hex(0xffffff)), (s.heat - 0.55) * 1.6)
        } else {
            own
        }
    }
}

/// The letters a round front comes by glow, and cool down behind it.
struct Glow {
    front: Front,
    ahead: f32,
    behind: f32,
    colour: Ink,
    most: f32,
}

impl Glow {
    fn of(wave: &Wave, front: Front, scale: f32) -> Option<Glow> {
        let (ahead, behind) = (26.0 * scale, 120.0 * scale);
        let glow = Glow { front, ahead, behind, colour: wave.colours.letters, most: 0.88 };
        matches!(front, Front::Round { .. }).then_some(glow)
    }

    fn at(&self, (x, y): (f32, f32)) -> f32 {
        let far = self.front.far(x, y);
        let near = if far > 0.0 { far / self.ahead } else { -far / self.behind };
        if near >= 1.0 { 0.0 } else { self.most * (1.0 - near).powi(2) }
    }
}

fn warm(bit: &mut impl Bit, middle: (f32, f32), glows: &[Glow]) {
    let Some(ink) = (!glows.is_empty()).then(|| bit.ink()).flatten() else { return };
    for glow in glows {
        let heat = glow.at(middle);
        if heat > 0.01 {
            let (own, seen) = (Ink::from(*ink), ink.a);
            *ink = mix(own, glow.colour, heat).a(seen);
        }
    }
}

/// The light on the front of `wave` and behind it, above the order `by`.
fn light(
    wave: &Wave,
    front: Front,
    now: f64,
    (space, scale): ((f32, f32), f32),
    by: u32,
    pieces: &mut Vec<(Area, f32)>,
    out: &mut Scene,
) {
    let whole = ContentMask { bounds: bounds([0.0, 0.0, space.0, space.1]) };
    match front {
        Front::Round { x, y, r } => {
            // It is lit as it leaves its place, and goes out on the last of its way.
            let on = smooth(0.0, 0.10, wave.at(now)) * (1.0 - 0.6 * smooth(0.7, 1.0, wave.at(now)));
            round_light(&wave.colours, (x, y, r), on, (space, scale), (by, whole), pieces, out);
        }
        Front::Level { y, deep } => {
            level_light(&wave.colours, (y, deep), wave.course, space, (by, whole), out);
        }
    }
}

/// A stroke of light: as wide as the picker's, and as high once it has cooled down.
const STROKE: (f32, f32) = (2.0, 4.5);

fn round_light(
    c: &Colours,
    (x, y, r): (f32, f32, f32),
    on: f32,
    (space, scale): ((f32, f32), f32),
    (order, content_mask): (u32, ContentMask<ScaledPixels>),
    pieces: &mut Vec<(Area, f32)>,
    out: &mut Scene,
) {
    let circle = bounds([x - r, y - r, x + r, y + r]);
    let corners = Corners::all(ScaledPixels(r));
    let soft = |blur: f32| (blur * scale).min(r / 2.0).max(0.5);
    let glow = |colour: Ink, seen: f32, blur: f32, content_mask, inset: u32| Shadow {
        order,
        blur_radius: ScaledPixels(soft(blur)),
        bounds: circle,
        corner_radii: corners,
        content_mask,
        color: colour.a(seen * on),
        element_bounds: circle,
        element_corner_radii: corners,
        inset,
        pad: 0,
    };
    // Long behind the front, short ahead of it.
    let (behind, edge, ahead) = if c.dark { (0.60, 0.45, 0.55) } else { (0.26, 0.26, 0.62) };
    // A day's accent is dark: in a small circle it would lie all over the new day.
    let grown = if c.dark { 1.0 } else { smooth(50.0 * scale, 320.0 * scale, r) };
    // By day over day there is no dark for it to shine into.
    let ahead = if c.dark || c.spill != c.accent { ahead } else { 0.28 };
    out.shadows.push(glow(c.accent, behind * grown, 64.0, content_mask, 1));
    out.shadows.push(glow(c.hues[1], edge * grown, 16.0, content_mask, 1));
    // A shadow falls under all of its circle: it is let through only where the old look still is.
    let blur = 26.0;
    let far = r + 3.0 * soft(blur);
    let around =
        [(x - far).max(0.0), (y - far).max(0.0), (x + far).min(space.0), (y + far).min(space.1)];
    pieces.clear();
    Front::Round { x, y, r }.cut(around, pieces);
    for (piece, _) in pieces.iter() {
        let mask = ContentMask { bounds: bounds(*piece) };
        out.shadows.push(glow(c.spill, ahead, blur, mask, 0));
    }
    let pitch = (8.0 * scale, 10.0 * scale);
    let field = Field { pitch, tail: TAIL * scale, ahead: 17.0 * scale };
    strokes((x, y, r), space, &field, |s| {
        let (wide, high) = (STROKE.0 * scale, STROKE.1 * scale * (1.0 + 0.7 * s.heat));
        // On whole pixels: a line this thin blurs between two.
        let (left, top) = ((s.x - wide / 2.0).round(), (s.y - high / 2.0).round());
        out.quads.push(Quad {
            order,
            bounds: bounds([left, top, left + wide.round(), top + high.round()]),
            content_mask,
            background: c.stroke(&s).a(0.95 * s.heat * on).into(),
            corner_radii: Corners::all(ScaledPixels(scale)),
            ..Quad::default()
        });
    });
    out.quads.push(Quad {
        order,
        bounds: circle,
        content_mask,
        background: gpui::transparent_black().into(),
        border_color: c.line.a(on * if c.dark { 0.6 } else { 0.35 }),
        corner_radii: corners,
        border_widths: Edges::all(ScaledPixels((1.5 * scale).min(r))),
        ..Quad::default()
    });
}

/// A breath of the new light on a level front: the morning's is warm, the evening's goes.
fn level_light(
    c: &Colours,
    (y, deep): (f32, f32),
    course: Course,
    (wide, _): (f32, f32),
    (order, content_mask): (u32, ContentMask<ScaledPixels>),
    out: &mut Scene,
) {
    let most = if course == (Course::Level { up: true }) { 0.07 } else { 0.12 };
    let (light, middle, half) = (c.hues[1], y + deep / 2.0, deep.abs() / 2.0);
    let mut veil = |area: Area, above: f32, below: f32| {
        let stop = |seen: f32, at: f32| linear_color_stop(light.a(seen), at);
        let background: Background = linear_gradient(180.0, stop(above, 0.0), stop(below, 1.0));
        let bounds = bounds(area);
        out.quads.push(Quad { order, bounds, content_mask, background, ..Quad::default() });
    };
    veil([0.0, middle - half, wide, middle], 0.0, most);
    veil([0.0, middle, wide, middle + half], most, 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, TestAppContext, VisualTestContext, div, prelude::*, px, rgb};
    use trunkr_core::motion::{Mode, Motion};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::theme_file::Palette;

    const SPACE: (f32, f32) = (800.0, 600.0);

    /// A window of one ground of `hue`, with a letter in each corner of its middle.
    fn scene(hue: f32) -> Scene {
        let mut scene = Scene::default();
        let content_mask = ContentMask { bounds: bounds([0.0, 0.0, SPACE.0, SPACE.1]) };
        let color = gpui::hsla(hue, 1.0, 0.5, 1.0);
        scene.quads.push(Quad {
            order: 3,
            bounds: content_mask.bounds,
            content_mask,
            background: color.into(),
            ..Quad::default()
        });
        for (x, y) in [(300.0, 200.0), (500.0, 200.0), (300.0, 400.0), (790.0, 590.0)] {
            scene.underlines.push(Underline {
                order: 7,
                pad: 0,
                bounds: bounds([x, y, x + 8.0, y + 2.0]),
                content_mask,
                color,
                thickness: ScaledPixels(1.0),
                wavy: false.into(),
            });
        }
        scene
    }

    fn colours() -> Colours {
        Colours::of(&Palette::builtin(ThemeId::Light).chrome, true)
    }

    fn wave(old: &Scene, asked: f64) -> Wave {
        let course = Course::Round(400.0, 300.0);
        Wave { course, old: Old::of(old), colours: colours(), ms: 100.0, asked, begun: None }
    }

    fn water(waves: Vec<Wave>) -> Water {
        Water { waves, space: SPACE, scale: 1.0, pieces: Vec::new(), spent: Vec::new() }
    }

    /// The hues that show at a point, the highest last.
    fn at(scene: &Scene, (x, y): (f32, f32)) -> Vec<f32> {
        let here = |b: Bounds<ScaledPixels>| b.contains(&point(ScaledPixels(x), ScaledPixels(y)));
        let mut hues: Vec<(u32, f32)> = scene
            .quads
            .iter()
            .filter(|q| {
                q.bounds.size.width.0 > 100.0 && here(q.bounds) && here(q.content_mask.bounds)
            })
            .filter_map(|q| q.background.as_solid().filter(|c| c.a > 0.0).map(|c| (q.order, c.h)))
            .collect();
        hues.sort_by_key(|(order, _)| *order);
        hues.into_iter().map(|(_, hue)| hue).collect()
    }

    /// WHEN a theme changes THEN its colours are inside of the wave and the last ones outside, no
    /// letter is there twice, the light lies above all of it, and nothing of it is left at the end.
    #[test]
    fn the_new_look_is_inside_and_the_old_one_outside() {
        let (old, new) = (scene(0.1), scene(0.6));
        let mut water = water(vec![wave(&old, 1000.0)]);
        let mut out = Scene::default();
        assert!(water.show(&new, &mut out, 1010.0), "it begins with its first frame");
        assert_eq!(at(&out, (10.0, 10.0)).last(), Some(&0.1));
        out.clear();
        assert!(water.show(&new, &mut out, 1050.0));
        let Front::Round { r, .. } = water.waves[0].front(1050.0, SPACE, 1.0) else { panic!() };
        assert!((150.0..480.0).contains(&r), "on its way: {r}");
        assert_eq!(at(&out, (400.0, 300.0)).last(), Some(&0.6), "inside");
        assert_eq!(at(&out, (2.0, 2.0)).last(), Some(&0.1), "outside");
        assert_eq!(out.underlines.len(), 3 + 1, "three new ones inside, one old one outside");
        let top = out.underlines.iter().map(|u| u.order).max().unwrap();
        assert!(out.shadows.iter().all(|s| s.order > top), "the light is above");
        out.clear();
        assert!(!water.show(&new, &mut out, 1111.0), "over: the window as it is drawn");
        assert!(water.waves.is_empty());
    }

    /// WHEN another theme is taken while a wave runs THEN its wave follows the first one, and what
    /// lies between them is the look between; WHEN a window was hidden THEN no wave begins later.
    #[test]
    fn a_second_wave_follows_the_first() {
        let (first, between, new) = (scene(0.1), scene(0.4), scene(0.6));
        let mut water = water(vec![wave(&first, 1000.0)]);
        let mut out = Scene::default();
        assert!(water.show(&between, &mut out, 1000.0));
        water.waves.insert(0, wave(&between, 1040.0));
        out.clear();
        assert!(water.show(&new, &mut out, 1040.0));
        out.clear();
        assert!(water.show(&new, &mut out, 1062.0));
        let radius = |i: usize| match water.waves[i].front(1062.0, SPACE, 1.0) {
            Front::Round { r, .. } => r,
            Front::Level { .. } => panic!(),
        };
        let (inner, outer) = (radius(0), radius(1));
        assert!(inner + 20.0 < outer && outer < 490.0, "{inner}, {outer}");
        assert_eq!(at(&out, (400.0, 300.0)).last(), Some(&0.6));
        assert_eq!(at(&out, (400.0 + (inner + outer) / 2.0, 300.0)).last(), Some(&0.4));
        assert_eq!(at(&out, (2.0, 2.0)).last(), Some(&0.1));
        out.clear();
        assert!(water.show(&new, &mut out, 1110.0), "the first is over, the second goes on");
        assert_eq!(water.waves.len(), 1);
        // The user goes on: from where it is it takes no longer than that.
        water.waves[0].ms = 1000.0;
        let far = water.waves[0].at(1110.0);
        water.hurry(1110.0);
        assert!((water.waves[0].at(1110.0) - far).abs() < 0.001);
        assert!(water.waves[0].at(1110.0 + HURRIES + 1.0) >= 1.0);
        let mut hidden = super::tests::water(vec![wave(&first, 1000.0)]);
        assert!(!hidden.show(&new, &mut out, 1000.0 + LATE));
    }

    /// WHEN the system turns THEN the old look goes softly: from above by day, from below by night.
    #[test]
    fn the_systems_front_is_soft_and_level() {
        let (old, new) = (scene(0.1), scene(0.6));
        for up in [false, true] {
            let mut water = water(vec![Wave { course: Course::Level { up }, ..wave(&old, 0.0) }]);
            let mut out = Scene::default();
            assert!(water.show(&new, &mut out, 0.0));
            out.clear();
            assert!(water.show(&new, &mut out, 50.0));
            let left = |y: f32| {
                let here = |q: &&Quad| {
                    let b = q.content_mask.bounds;
                    (b.origin.y.0..b.origin.y.0 + b.size.height.0).contains(&y)
                };
                let old = |q: &Quad| q.background.as_solid().filter(|c| c.h == 0.1).map(|c| c.a);
                out.quads.iter().filter(here).filter_map(old).fold(0.0, f32::max)
            };
            let (above, below) = (left(150.0), left(450.0));
            let (first, last) = if up { (below, above) } else { (above, below) };
            assert!(first < 0.5 && last > 0.5 && last - first > 0.5, "{first}, {last}");
        }
    }

    struct Ground;

    impl Render for Ground {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let light = crate::theme::palette(cx).chrome.is_light();
            div().size_full().bg(rgb(if light { 0xffffff } else { 0x000000 }))
        }
    }

    fn take(theme: ThemeId, origin: Option<Origin>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| {
            if let Some(origin) = origin {
                comes_from(origin, cx);
            }
            crate::theme::activate(Palette::builtin(theme), None, cx);
        });
        cx.run_until_parked();
        cx.update(|window, _| window.is_retouched())
    }

    /// WHEN a theme is taken by a click, a key or an agent THEN a wave goes through the window; WHEN
    /// the same one is taken again, or a theme file is only saved again, or nothing is to move THEN
    /// it is there at once.
    #[gpui::test]
    fn a_wave_goes_only_through_what_changed_by_a_hand(cx: &mut TestAppContext) {
        cx.update(|cx| {
            trunkr_ui::init(cx);
            motion::set(cx, Motion { mode: Mode::On, ..Motion::default() });
        });
        let (_, cx) = cx.add_window_view(|_, _| Ground);
        let id = cx.update(|window, _| window.window_handle().window_id());
        let click = Origin::Click(id, point(px(20.0), px(30.0)));
        assert!(!take(ThemeId::Light, None, cx), "nobody took it");
        assert!(!take(ThemeId::Light, Some(click), cx), "it is there already");
        assert!(!take(ThemeId::Nord, None, cx), "and that click is forgotten");
        let origins = [click, Origin::Middle, Origin::Outside, Origin::System { night: false }];
        for (origin, wide) in origins.into_iter().zip([700.0, 750.0, 800.0, 850.0]) {
            assert!(take(ThemeId::Light, Some(origin), cx), "{origin:?}");
            // Another size ends it: what was there does not lie on it any more.
            cx.simulate_resize(size(px(wide), px(700.0)));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            assert!(!cx.update(|window, _| window.is_retouched()));
            assert_eq!(cx.update(|window, cx| window.simulate_next_frame(cx)), 0, "it rests");
            assert!(!take(ThemeId::Nord, None, cx));
        }
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        assert!(!take(ThemeId::Light, Some(click), cx), "nothing moves");
    }

    /// WHEN a picture is let go while an older look still shows it THEN it stays until that is gone.
    #[gpui::test]
    fn a_picture_the_old_look_shows_stays_as_long_as_it(cx: &mut TestAppContext) {
        let frame = || image::Frame::new(image::RgbaImage::new(4, 4));
        let picture = std::sync::Arc::new(gpui::RenderImage::new(vec![frame()]));
        struct Pictured(std::sync::Arc<gpui::RenderImage>);
        impl Render for Pictured {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(gpui::img(self.0.clone()).size(px(4.0)))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Pictured(picture.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(window.has_image_atlas_entry(&picture), "it was drawn");
            window.retouch(Some(Box::new(|_, _| true)));
            cx.drop_image(picture.clone(), Some(window));
            assert!(window.has_image_atlas_entry(&picture));
            window.retouch(None);
            assert!(!window.has_image_atlas_entry(&picture));
        });
    }
}
