//! A drawing painted anew in every frame. Each place, size and colour in it is a number on a
//! spring: whatever changes its mind glides on from where it is, at the speed it has. What is drawn
//! is a list of boxes, words and icons ([`Sheet`]), and what a click means is looked up in it.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use gpui::{
    App, Bounds, BoxShadow, Canvas, ContentMask, Font, FontWeight, Hsla, Pixels, Radians,
    SharedString, TextAlign, TextRun, TransformationMatrix, TruncateFrom, UnderlineStyle, Window,
    canvas, font, linear_color_stop, linear_gradient, point, px, quad, size,
};
use trunkr_core::chrome::{ChromeTheme, Rgba};
use trunkr_ui::ui_font;

pub(crate) mod light;

// ---- numbers ------------------------------------------------------------------------------------

pub(crate) fn part(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

pub(crate) fn lerp(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

/// 0 up to `from`, 1 from `to` on, and soft in between.
pub(crate) fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let x = part((x - from) / (to - from));
    x * x * (3.0 - 2.0 * x)
}

/// Fast first, then slower: how something arrives.
pub(crate) fn arrives(p: f32) -> f32 {
    1.0 - (1.0 - part(p)).powi(3)
}

/// A number out of `n`, from 0 to 1, always the same one.
pub(crate) fn dice(n: f32) -> f32 {
    ((n * 127.1 + 311.7).sin() * 43_758.547).rem_euclid(1.0)
}

// ---- springs ------------------------------------------------------------------------------------

/// How a spring pulls and how it is held back, for a mass of 1.
pub(crate) type Pull = (f32, f32);
/// What moves from place to place.
pub(crate) const GLIDE: Pull = (460.0, 40.0);
/// What changes its shape.
pub(crate) const MORPH: Pull = (330.0, 34.0);
pub(crate) const KNOB: Pull = (620.0, 36.0);
pub(crate) const LIFT: Pull = (760.0, 46.0);
pub(crate) const FADE: Pull = (900.0, 60.0);
pub(crate) const SOFT: Pull = (200.0, 27.0);
/// What the pointer holds.
pub(crate) const HELD: Pull = (3000.0, 105.0);
pub(crate) const SHUT: Pull = (1000.0, 62.0);

/// One step of a spring, in seconds: small enough for the stiffest one.
const STEP: f32 = 0.004;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Spring {
    pub now: f32,
    pub to: f32,
    pub speed: f32,
    pub pull: Pull,
}

impl Spring {
    pub(crate) fn new(at: f32, pull: Pull) -> Spring {
        Spring { now: at, to: at, speed: 0.0, pull }
    }

    pub(crate) fn set(&mut self, at: f32) {
        (self.now, self.to, self.speed) = (at, at, 0.0);
    }

    fn step(&mut self, dt: f32) {
        self.speed += ((self.to - self.now) * self.pull.0 - self.speed * self.pull.1) * dt;
        let (was, far) = (self.now, (self.to - self.now).abs());
        self.now += self.speed * dt;
        // Far from zero the last steps are too small to be told from none: it would never rest.
        let stuck = self.now == was && far < 0.05;
        if stuck || (self.to - self.now).abs() < 0.0005 && self.speed.abs() < 0.005 {
            (self.now, self.speed) = (self.to, 0.0);
        }
    }

    pub(crate) fn run(&mut self, secs: f32) {
        steps(secs).for_each(|dt| self.step(dt));
    }

    pub(crate) fn rests(&self) -> bool {
        self.now == self.to && self.speed == 0.0
    }
}

/// `secs` in steps a spring stays calm in.
pub(crate) fn steps(secs: f32) -> impl Iterator<Item = f32> {
    let n = (secs / STEP).ceil().max(0.0) as usize;
    (0..n).map(move |_| secs / n as f32)
}

/// The time since the last frame. After a rest a drawing goes on as if none had passed.
#[derive(Default)]
pub(crate) struct Beat {
    last: Option<f64>,
}

impl Beat {
    /// Seconds since the last frame; `moves`: whether it moved in that one.
    pub(crate) fn passed(&mut self, moves: bool) -> f32 {
        static START: OnceLock<Instant> = OnceLock::new();
        let now = START.get_or_init(Instant::now).elapsed().as_secs_f64();
        let last = self.last.replace(now).filter(|_| moves);
        // The first frame of a movement is one long: it shows something already.
        last.map_or(0.008, |last| (now - last) as f32).clamp(0.0, 0.05)
    }
}

fn key(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// How a spring of a [`Stage`] begins and follows.
#[derive(Clone, Copy, Default)]
pub(crate) struct How {
    /// Where it stands when it is asked for first; `None`: at its goal.
    pub from: Option<f32>,
    /// Milliseconds it waits before it follows a new goal.
    pub delay: f32,
    /// It is at its goal at once.
    pub snap: bool,
}

pub(crate) const fn from(at: f32) -> How {
    How { from: Some(at), delay: 0.0, snap: false }
}

impl How {
    pub(crate) const fn after(self, delay: f32) -> How {
        How { delay, ..self }
    }

    pub(crate) const fn snaps(self, snap: bool) -> How {
        How { snap, ..self }
    }
}

struct Slot {
    spring: Spring,
    goal: f32,
    /// When it follows its goal.
    at: f64,
    frame: u64,
}

/// A word that is turning into another.
struct Turning {
    now: SharedString,
    was: Option<(SharedString, Vec<Look>)>,
    looks: Vec<Look>,
    since: f64,
    up: bool,
    frame: u64,
}

/// The springs of a drawing by name: one asked for in a frame is there, one not asked for goes.
#[derive(Default)]
pub(crate) struct Stage {
    springs: HashMap<u64, Slot>,
    words: HashMap<u64, Turning>,
    beat: Beat,
    frame: u64,
    /// Milliseconds it has been running.
    pub time: f64,
    /// Nothing moves: everything is where it goes.
    pub still: bool,
}

impl Stage {
    /// Begins a frame; how many seconds passed since the last one. `busy`: something else in the
    /// drawing moved.
    pub(crate) fn begin(&mut self, still: bool, busy: bool) -> f32 {
        let secs = self.beat.passed(busy || self.moves());
        self.still = still;
        self.pass(secs);
        secs
    }

    fn pass(&mut self, secs: f32) {
        self.frame += 1;
        for dt in steps(secs) {
            self.time += f64::from(dt) * 1000.0;
            for slot in self.springs.values_mut() {
                if self.time >= slot.at {
                    slot.spring.to = slot.goal;
                }
                slot.spring.step(dt);
            }
        }
    }

    /// Ends a frame: what was not asked for in it is forgotten. Whether another frame is needed.
    pub(crate) fn end(&mut self) -> bool {
        let frame = self.frame;
        self.springs.retain(|_, slot| slot.frame == frame);
        self.words.retain(|_, word| word.frame == frame);
        self.moves()
    }

    fn moves(&self) -> bool {
        !self.still
            && (self.springs.values().any(|s| !s.spring.rests() || s.spring.to != s.goal)
                || self.words.values().any(|w| w.was.is_some()))
    }

    /// The spring `name` on its way to `to`.
    pub(crate) fn go(&mut self, name: impl Hash, to: f32, pull: Pull, how: How) -> f32 {
        let (time, frame) = (self.time, self.frame);
        let slot = self.springs.entry(key(name)).or_insert_with(|| {
            let at = how.from.unwrap_or(to);
            Slot { spring: Spring::new(at, pull), goal: at, at: time, frame }
        });
        (slot.spring.pull, slot.frame) = (pull, frame);
        if slot.goal != to {
            (slot.goal, slot.at) = (to, time + f64::from(how.delay));
            if how.delay <= 0.0 {
                slot.spring.to = to;
            }
        }
        if self.still || how.snap {
            slot.spring.set(to);
        }
        slot.spring.now
    }

    pub(crate) fn glide(&mut self, name: impl Hash, to: f32) -> f32 {
        self.go(name, to, GLIDE, How::default())
    }

    pub(crate) fn fade(&mut self, name: impl Hash, on: bool) -> f32 {
        self.go(name, f32::from(u8::from(on)), FADE, How::default())
    }

    /// Where `name` is and how fast, if it was asked for in the last frame or this one.
    pub(crate) fn at(&self, name: impl Hash) -> Option<(f32, f32)> {
        self.springs.get(&key(name)).map(|slot| (slot.spring.now, slot.spring.speed))
    }

    /// Words that turn into others over `far` px: the old ones leave upwards (`up`) and the new
    /// ones come from below, or the other way round.
    pub(crate) fn turn<K>(
        &mut self,
        name: impl Hash,
        text: Text,
        far: f32,
        up: bool,
        sheet: &mut Sheet<K>,
    ) {
        const MS: f64 = 240.0;
        let (time, frame) = (self.time, self.frame);
        let word = self.words.entry(key(name)).or_insert_with(|| Turning {
            now: text.words.clone(),
            was: None,
            looks: Vec::new(),
            since: 0.0,
            up,
            frame,
        });
        word.frame = frame;
        if word.now != text.words {
            let was = std::mem::replace(&mut word.now, text.words.clone());
            word.was = Some((was, std::mem::take(&mut word.looks)));
            (word.since, word.up) = (time, up);
        }
        word.looks.clone_from(&text.looks);
        let p = if self.still { 1.0 } else { part(((time - word.since) / MS) as f32) };
        if p >= 1.0 {
            word.was = None;
        }
        let Some((was, looks)) = word.was.clone() else { return sheet.text(text) };
        let (e, way) = (arrives(p), if word.up { 1.0 } else { -1.0 });
        let (goes, comes) = match far < 8.0 {
            true => (1.0 - p * 3.0, (p - 0.22) * 1.8),
            false => (1.0 - p * 2.3, p * 2.6 - 0.3),
        };
        let mut old = Text { words: was, looks, ..text.clone() };
        old.at.1 -= way * far * e;
        old.fade *= part(goes);
        sheet.text(old);
        let mut new = text;
        new.at.1 += way * far * (1.0 - e);
        new.fade *= part(comes);
        sheet.text(new);
    }

    /// Whether `name` turns into `text`, or is about to in the [`Stage::turn`] that follows. While
    /// it does not, its words can be painted together with those beside them.
    pub(crate) fn turns(&mut self, name: impl Hash, text: &Text) -> bool {
        let (still, since, frame) = (self.still, self.time, self.frame);
        let word = self.words.entry(key(name)).or_insert_with(|| Turning {
            now: text.words.clone(),
            was: None,
            looks: Vec::new(),
            since,
            up: true,
            frame,
        });
        word.frame = frame;
        if still {
            (word.now, word.was) = (text.words.clone(), None);
        }
        let turns = word.was.is_some() || word.now != text.words;
        if !turns {
            word.looks.clone_from(&text.looks);
        }
        turns
    }
}

// ---- colours ------------------------------------------------------------------------------------

/// A colour to mix with: its channels from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ink([f32; 3]);

impl From<Rgba> for Ink {
    fn from(c: Rgba) -> Ink {
        Ink([c.r, c.g, c.b].map(|v| f32::from(v) / 255.0))
    }
}

impl From<Hsla> for Ink {
    fn from(c: Hsla) -> Ink {
        let c = gpui::Rgba::from(c);
        Ink([c.r, c.g, c.b])
    }
}

/// From `a` on towards `b`, over it as well.
fn beyond(a: Ink, b: Ink, p: f32) -> Ink {
    Ink(std::array::from_fn(|i| part(lerp(a.0[i], b.0[i], p))))
}

pub(crate) fn mix(a: Ink, b: Ink, p: f32) -> Ink {
    beyond(a, b, part(p))
}

impl Ink {
    pub(crate) fn a(self, alpha: f32) -> Hsla {
        let [r, g, b] = self.0;
        gpui::Rgba { r, g, b, a: part(alpha) }.into()
    }

    pub(crate) fn rgba(self) -> Rgba {
        let [r, g, b] = self.0.map(|v| (v * 255.0).round() as u8);
        Rgba { r, g, b, a: 1.0 }
    }
}

/// The theme as materials: the ground of a floating card, what can be chosen on it, what is chosen
/// (raised and lit), and what is sunk into it.
#[derive(Clone, Copy)]
pub(crate) struct Paints {
    pub dark: bool,
    pub elev: Ink,
    pub active: Ink,
    pub strong: Ink,
    /// What is not used yet, and the thumb of a list: never the accent.
    pub track: Ink,
    pub text: Ink,
    pub dim: Ink,
    pub faint: Ink,
    pub accent: Ink,
    pub on_accent: Ink,
    pub danger: Ink,
    pub warn: Ink,
    pub added: Ink,
    /// White on a dark theme, black on a light one.
    pub ink: Ink,
    pub line: Hsla,
    pub ground: Ink,
    /// A plate's upper and lower end.
    pub plate: (Ink, Ink),
    pub rest: Ink,
    pub well: Ink,
    /// How dark shadows are.
    shade: f32,
}

impl Paints {
    pub(crate) fn of(t: &ChromeTheme) -> Paints {
        let dark = !t.is_light();
        let (bg, elev, active) = (Ink::from(t.bg), Ink::from(t.bg_elev), Ink::from(t.bg_active));
        let ground = mix(elev, bg, if dark { 0.10 } else { 0.34 });
        let plate = match dark {
            true => (beyond(elev, active, 2.0), beyond(elev, active, 1.15)),
            false => (elev, mix(elev, bg, 0.06)),
        };
        // Whatever a theme's own colours are, what is said on a plate or beside it can be read.
        let read = |c: Rgba| Ink::from(c.readable_on(ground.rgba()));
        let text = Ink::from(t.text.readable_on(plate.0.rgba()));
        Paints {
            dark,
            elev,
            active,
            strong: t.border_active.into(),
            track: t.track().over(ground.rgba()).into(),
            text,
            dim: read(t.text_dim),
            faint: read(t.text_faint),
            accent: Ink::from(t.accent.visible_on(ground.rgba())),
            on_accent: t.accent_contrast.into(),
            danger: read(t.danger),
            warn: read(t.warning),
            added: read(t.added),
            ink: Ink(if dark { [1.0; 3] } else { [0.0; 3] }),
            line: trunkr_ui::hsla(t.border),
            ground,
            plate,
            rest: if dark { mix(elev, active, 0.38) } else { mix(elev, bg, 0.10) },
            well: mix(elev, bg, if dark { 0.62 } else { 0.80 }),
            shade: if dark { 1.0 } else { 0.38 },
        }
    }

    /// The agent `id`'s own colour.
    pub(crate) fn agent(&self, id: &str, t: &ChromeTheme) -> Ink {
        crate::icons::agent_colour(id, t).into()
    }

    fn falls(&self, y: f32, blur: f32, dark: f32) -> BoxShadow {
        let shade = Ink::from(trunkr_ui::shadow_colour()).a(dark * self.shade);
        BoxShadow::new(px(0.0), px(y), shade).blur_radius(px(blur))
    }

    /// A light around a shape.
    pub(crate) fn glow(colour: Ink, alpha: f32, blur: f32) -> BoxShadow {
        BoxShadow::new(px(0.0), px(0.0), colour.a(alpha)).blur_radius(px(blur))
    }

    /// A line of 1 px just inside a shape.
    pub(crate) fn rim_of(colour: Ink, alpha: f32) -> BoxShadow {
        let line = BoxShadow::new(px(0.0), px(0.0), colour.a(alpha));
        line.spread_radius(px(1.0)).inset()
    }

    pub(crate) fn rim(&self) -> BoxShadow {
        Paints::rim_of(self.ink, if self.dark { 0.055 } else { 0.075 })
    }

    /// Under a floating card.
    pub(crate) fn under_card(&self) -> Vec<BoxShadow> {
        vec![self.falls(16.0, 44.0, 0.50), self.falls(2.0, 8.0, 0.34)]
    }

    /// Under a large plate that floats over another card.
    pub(crate) fn under_plate(&self) -> Vec<BoxShadow> {
        vec![self.falls(12.0, 30.0, 0.46), self.falls(2.0, 6.0, 0.34), self.rim()]
    }

    /// Under a card on the ground, `lifted` as much as it is.
    pub(crate) fn under_tile(&self, lifted: f32) -> Vec<BoxShadow> {
        vec![self.falls(6.0, 18.0, 0.30 * lifted), self.falls(1.0, 3.0, 0.34 * lifted), self.rim()]
    }

    /// Under a small plate.
    pub(crate) fn under_key(&self) -> Vec<BoxShadow> {
        vec![self.falls(3.0, 8.0, 0.20), self.falls(1.0, 2.0, 0.34), self.rim()]
    }

    /// Inside of what is sunk.
    pub(crate) fn in_well(&self) -> Vec<BoxShadow> {
        vec![self.falls(1.0, 3.0, if self.dark { 0.55 } else { 0.30 }).inset()]
    }

    /// How bright the light on a plate's upper edge is: none on a light theme.
    pub(crate) fn lamp(&self) -> f32 {
        if self.dark { 0.5 } else { 0.0 }
    }
}

// ---- the list of what is drawn -------------------------------------------------------------------

/// x, y, width, height.
pub(crate) type Rect = (f32, f32, f32, f32);

fn holds((x, y, w, h): Rect, at: (f32, f32)) -> bool {
    at.0 >= x && at.0 < x + w && at.1 >= y && at.1 < y + h
}

fn cut(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    let (right, foot) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x, y, (right - x).max(0.0), (foot - y).max(0.0))
}

#[derive(Clone, Copy)]
pub(crate) enum Fill {
    None,
    Flat(Hsla),
    /// From the top down.
    Down(Hsla, Hsla),
    /// From the left to the right.
    Along(Hsla, Hsla),
}

/// A box: rounded, filled, with a line around it and its shadows.
#[derive(Clone)]
pub(crate) struct Shape {
    pub at: Rect,
    pub round: f32,
    pub fill: Fill,
    pub edge: Option<Hsla>,
    pub shadows: Vec<BoxShadow>,
    pub fade: f32,
    pub z: i16,
}

pub(crate) fn shape(at: Rect) -> Shape {
    Shape { at, round: 0.0, fill: Fill::None, edge: None, shadows: Vec::new(), fade: 1.0, z: 1 }
}

impl Shape {
    pub(crate) fn round(self, round: f32) -> Shape {
        Shape { round, ..self }
    }

    pub(crate) fn flat(self, colour: Hsla) -> Shape {
        Shape { fill: Fill::Flat(colour), ..self }
    }

    pub(crate) fn down(self, top: Hsla, foot: Hsla) -> Shape {
        Shape { fill: Fill::Down(top, foot), ..self }
    }

    pub(crate) fn along(self, left: Hsla, right: Hsla) -> Shape {
        Shape { fill: Fill::Along(left, right), ..self }
    }

    pub(crate) fn edge(self, colour: Hsla) -> Shape {
        Shape { edge: Some(colour), ..self }
    }

    pub(crate) fn shadows(self, shadows: Vec<BoxShadow>) -> Shape {
        Shape { shadows, ..self }
    }

    pub(crate) fn fade(self, fade: f32) -> Shape {
        Shape { fade, ..self }
    }

    pub(crate) fn z(self, z: i16) -> Shape {
        Shape { z, ..self }
    }
}

/// How `len` bytes of a text look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub len: usize,
    pub colour: Hsla,
    pub bold: bool,
    /// The line under it.
    pub under: Option<Hsla>,
}

#[derive(Clone)]
pub(crate) struct Text {
    pub at: (f32, f32),
    pub words: SharedString,
    pub looks: Vec<Look>,
    /// The letters' size and a line's height.
    pub size: (f32, f32),
    /// Longer than this it ends in "…".
    pub wide: Option<f32>,
    pub lines: usize,
    pub align: TextAlign,
    pub fade: f32,
    pub z: i16,
}

/// `words` with their upper left at `at`, `size` high in lines of `line`.
pub(crate) fn text(
    words: impl Into<SharedString>,
    at: (f32, f32),
    size: (f32, f32),
    colour: Hsla,
) -> Text {
    let words = words.into();
    let looks = vec![Look { len: words.len(), colour, bold: false, under: None }];
    let align = TextAlign::Left;
    Text { at, words, looks, size, wide: None, lines: 1, align, fade: 1.0, z: 4 }
}

impl Text {
    pub(crate) fn bold(mut self) -> Text {
        self.looks.iter_mut().for_each(|look| look.bold = true);
        self
    }

    pub(crate) fn looks(self, looks: Vec<Look>) -> Text {
        Text { looks, ..self }
    }

    pub(crate) fn wide(self, wide: f32) -> Text {
        Text { wide: Some(wide), ..self }
    }

    pub(crate) fn lines(self, lines: usize) -> Text {
        Text { lines, ..self }
    }

    pub(crate) fn align(self, align: TextAlign) -> Text {
        Text { align, ..self }
    }

    pub(crate) fn fade(self, fade: f32) -> Text {
        Text { fade, ..self }
    }

    pub(crate) fn z(self, z: i16) -> Text {
        Text { z, ..self }
    }

    fn paint(self, origin: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
        let (high, line) = (px(self.size.0), px(self.size.1));
        let runs: Vec<TextRun> = self.looks.iter().map(|look| run(look, self.fade)).collect();
        let at = origin + point(px(self.at.0), px(self.at.1));
        let system = window.text_system().clone();
        let words = shaped_part(&self, &runs, high, &system);
        let (words, runs) = words.unwrap_or((self.words, runs));
        let wide = self.wide.map(px);
        // What cannot be shaped is not drawn; the rest of the frame is.
        let _ = match (self.lines, wide) {
            (2.., Some(wide)) => {
                let lines = system.shape_text(words, high, &runs, Some(wide), Some(self.lines));
                let bounds = Bounds::new(at, size(wide, line * self.lines as f32));
                lines.map(|lines| {
                    let mut at = at;
                    for part in lines {
                        let _ = part.paint(at, line, self.align, Some(bounds), window, cx);
                        at.y += part.size(line).height;
                    }
                })
            }
            _ => {
                let shaped = system.shape_line(words, high, &runs, None);
                shaped.paint(at, line, self.align, wide, window, cx)
            }
        };
    }
}

fn own_font(bold: bool) -> Font {
    let weight = if bold { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
    Font { weight, ..font(ui_font()) }
}

fn run(look: &Look, fade: f32) -> TextRun {
    let under = look.under.map(|colour| UnderlineStyle {
        thickness: px(2.0),
        color: Some(colour.opacity(fade)),
        wavy: false,
    });
    TextRun {
        len: look.len,
        font: own_font(look.bold),
        color: look.colour.opacity(fade),
        background_color: None,
        underline: under,
        strikethrough: None,
    }
}

/// The words cut to their room, where they are longer.
fn shaped_part(
    text: &Text,
    runs: &[TextRun],
    high: Pixels,
    system: &std::sync::Arc<gpui::WindowTextSystem>,
) -> Option<(SharedString, Vec<TextRun>)> {
    let wide = text.wide?;
    let heavy = runs.iter().any(|run| run.font.weight == FontWeight::SEMIBOLD);
    let mut wrapper = system.line_wrapper(own_font(heavy), high);
    let (words, runs) = match text.lines {
        0 | 1 => {
            wrapper.truncate_line(text.words.clone(), px(wide), "\u{2026}", runs, TruncateFrom::End)
        }
        n => wrapper.truncate_wrapped_line(
            text.words.clone(),
            px(wide),
            n,
            "\u{2026}",
            runs,
            TruncateFrom::End,
        ),
    };
    Some((words, runs.into_owned()))
}

/// How wide `words` are in one line.
pub(crate) fn wide(words: &str, high: f32, bold: bool, window: &Window) -> f32 {
    let words = SharedString::from(words.to_owned());
    let look = Look { len: words.len(), colour: gpui::black(), bold, under: None };
    let line = window.text_system().shape_line(words, px(high), &[run(&look, 1.0)], None);
    f32::from(line.width)
}

/// How many of `most` lines `words` take in `room`.
pub(crate) fn lines(
    words: &str,
    high: f32,
    bold: bool,
    room: f32,
    most: usize,
    window: &Window,
) -> usize {
    let words = SharedString::from(words.to_owned());
    let look = Look { len: words.len(), colour: gpui::black(), bold, under: None };
    let runs = [run(&look, 1.0)];
    let all = window.text_system().shape_text(words, px(high), &runs, Some(px(room)), Some(most));
    let count = |all: &[gpui::WrappedLine]| {
        all.iter().map(|line| line.wrap_boundaries().len() + 1).sum::<usize>()
    };
    all.map_or(1, |all| count(&all)).clamp(1, most)
}

#[derive(Clone)]
struct Icon {
    at: Rect,
    data: &'static [u8],
    colour: Hsla,
    turn: f32,
}

#[derive(Clone)]
enum What {
    Shape(Shape),
    Text(Text),
    Icon(Icon),
}

struct Item {
    z: i16,
    clip: Option<Rect>,
    what: What,
}

/// Everything of one frame, and what is where for the pointer: `K` says what a click does.
pub(crate) struct Sheet<K> {
    items: Vec<Item>,
    hits: Vec<(i16, Rect, K)>,
    /// What is added next is moved by this much, and as clear as this.
    pub by: (f32, f32),
    pub fade: f32,
    /// What is added next shows only in here.
    pub clip: Option<Rect>,
}

impl<K> Default for Sheet<K> {
    fn default() -> Sheet<K> {
        Sheet { items: Vec::new(), hits: Vec::new(), by: (0.0, 0.0), fade: 1.0, clip: None }
    }
}

/// Less than this shows nothing.
const SEEN: f32 = 0.004;

impl<K> Sheet<K> {
    fn moved(&self, (x, y, w, h): Rect) -> Rect {
        (x + self.by.0, y + self.by.1, w, h)
    }

    fn add(&mut self, z: i16, what: What) {
        self.items.push(Item { z, clip: self.clip, what });
    }

    pub(crate) fn shape(&mut self, mut shape: Shape) {
        shape.fade = part(shape.fade * self.fade);
        shape.at = self.moved(shape.at);
        let empty = shape.at.2 <= 0.0 || shape.at.3 <= 0.0 && shape.shadows.is_empty();
        if shape.fade >= SEEN && !empty {
            self.add(shape.z, What::Shape(shape));
        }
    }

    /// A stroke: a box of one colour with its ends 1 px round.
    pub(crate) fn stroke(&mut self, at: Rect, colour: Hsla, z: i16) {
        self.shape(shape(at).round(1.0).flat(colour).z(z));
    }

    pub(crate) fn text(&mut self, mut text: Text) {
        text.fade = part(text.fade * self.fade);
        text.at = (text.at.0 + self.by.0, text.at.1 + self.by.1);
        if text.fade >= SEEN && !text.words.is_empty() {
            self.add(text.z, What::Text(text));
        }
    }

    /// `turn` in degrees, around its middle.
    pub(crate) fn icon(
        &mut self,
        data: &'static [u8],
        at: Rect,
        colour: Hsla,
        fade: f32,
        turn: f32,
        z: i16,
    ) {
        let fade = part(fade * self.fade);
        if fade >= SEEN {
            let (at, colour) = (self.moved(at), colour.opacity(fade));
            self.add(z, What::Icon(Icon { at, data, colour, turn }));
        }
    }

    /// The pointer at `at` means `k`; what lies higher comes first, then what was added later.
    pub(crate) fn hit(&mut self, at: Rect, z: i16, k: K) {
        let at = self.moved(at);
        let at = self.clip.map_or(at, |clip| cut(at, clip));
        if at.2 > 0.0 && at.3 > 0.0 {
            self.hits.push((z, at, k));
        }
    }

    /// What is where, the topmost last.
    pub(crate) fn places(&mut self) -> Vec<(Rect, K)> {
        let mut all = std::mem::take(&mut self.hits);
        all.sort_by_key(|(z, ..)| *z);
        all.into_iter().map(|(_, at, k)| (at, k)).collect()
    }

    /// The element that paints it, with its upper left in the element's.
    pub(crate) fn paint(self) -> Canvas<()> {
        let items = self.sorted();
        canvas(|_, _, _| (), move |b, (), window, cx| paint(items, b.origin, window, cx))
    }

    /// [`Self::paint`] of what lies on something else: as far as that moved until it is painted, this
    /// moves with it. Only what is `within` shows.
    pub(crate) fn paint_on(self, on: Rc<Cell<Bounds<Pixels>>>, within: Rect) -> Canvas<()> {
        let (items, was) = (self.sorted(), on.get().origin);
        canvas(
            |_, _, _| (),
            move |b, (), window, cx| {
                let mask = ContentMask { bounds: bounds(b.origin, within) };
                let origin = b.origin + (on.get().origin - was);
                window.with_content_mask(Some(mask), |window| paint(items, origin, window, cx));
            },
        )
    }

    fn sorted(mut self) -> Vec<Item> {
        self.items.sort_by_key(|item| item.z);
        self.items
    }
}

fn paint(items: Vec<Item>, origin: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
    for item in items {
        let clip = item.clip.map(|at| ContentMask { bounds: bounds(origin, at) });
        window.with_content_mask(clip, |window| match item.what {
            What::Shape(shape) => shape.paint(origin, window),
            What::Text(text) => text.paint(origin, window, cx),
            What::Icon(icon) => icon.paint(origin, window, cx),
        });
    }
}

/// What lies at `at`, of the topmost first.
pub(crate) fn found<K>(places: &[(Rect, K)], at: (f32, f32)) -> Option<&K> {
    places.iter().rev().find(|(rect, _)| holds(*rect, at)).map(|(_, k)| k)
}

fn bounds(origin: gpui::Point<Pixels>, (x, y, w, h): Rect) -> Bounds<Pixels> {
    Bounds::new(origin + point(px(x), px(y)), size(px(w), px(h)))
}

impl Shape {
    fn paint(self, origin: gpui::Point<Pixels>, window: &mut Window) {
        let (at, fade) = (bounds(origin, self.at), self.fade);
        let most = self.at.2.min(self.at.3).max(0.0) / 2.0;
        let corners = gpui::Corners::all(trunkr_ui::rpx(self.round).min(px(most)));
        let faded: Vec<BoxShadow> = self
            .shadows
            .iter()
            .map(|s| BoxShadow { color: s.color.opacity(fade), ..s.clone() })
            .collect();
        window.paint_drop_shadows(at, corners, &faded);
        let stops = |angle: f32, a: Hsla, b: Hsla| {
            let stop = |c: Hsla, at: f32| linear_color_stop(c.opacity(fade), at);
            linear_gradient(angle, stop(a, 0.0), stop(b, 1.0))
        };
        let fill = match self.fill {
            Fill::None => gpui::transparent_black().into(),
            Fill::Flat(colour) => colour.opacity(fade).into(),
            Fill::Down(a, b) => stops(180.0, a, b),
            Fill::Along(a, b) => stops(90.0, a, b),
        };
        let edge = self.edge.map(|edge| edge.opacity(fade));
        let line = if edge.is_some() { trunkr_ui::line() } else { px(0.0) };
        let edge = edge.unwrap_or(gpui::transparent_black());
        window.paint_quad(quad(at, corners, fill, line, edge, gpui::BorderStyle::Solid));
        window.paint_inset_shadows(at, corners, &faded);
    }
}

impl Icon {
    fn paint(self, origin: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
        let at = bounds(origin, self.at);
        let turn = match self.turn {
            0.0 => TransformationMatrix::unit(),
            degrees => {
                let (middle, scale) = (at.center(), window.scale_factor());
                TransformationMatrix::unit()
                    .translate(middle.scale(scale))
                    .rotate(Radians(degrees.to_radians()))
                    .translate(middle.scale(-scale))
            }
        };
        // The atlas knows it by its bytes' place: they are the program's own.
        let name = SharedString::from(format!("stage:{:p}:{}", self.data, self.data.len()));
        let _ = window.paint_svg(at, name, Some(self.data), turn, self.colour, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a spring is sent elsewhere on its way THEN it goes on from where it is, as fast as it
    /// is, and gets there.
    #[test]
    fn a_spring_goes_on_from_where_it_is() {
        for pull in [GLIDE, MORPH, KNOB, LIFT, FADE, SOFT, HELD, SHUT] {
            let mut s = Spring::new(0.0, pull);
            s.to = 100.0;
            s.run(0.05);
            let (at, speed) = (s.now, s.speed);
            assert!(at > 1.0 && at < 100.0 && speed > 0.0, "{pull:?} {at}");
            s.to = -20.0;
            assert_eq!((s.now, s.speed), (at, speed));
            // A slow frame is no jump.
            (0..60).for_each(|_| s.run(0.05));
            assert!(s.rests() && s.now == -20.0, "{pull:?} {}", s.now);
            // It rests in a room of thousands too.
            s.set(9000.0);
            s.to = 2134.7;
            (0..60).for_each(|_| s.run(0.05));
            assert!(s.rests(), "{pull:?} {}", s.now);
        }
    }

    #[test]
    fn a_stage_keeps_what_it_is_asked_for() {
        let mut stage = Stage::default();
        stage.pass(0.0);
        assert_eq!(stage.go("a", 1.0, GLIDE, from(0.0).after(50.0)), 0.0);
        assert!(stage.end());
        stage.pass(0.04);
        assert_eq!(stage.go("a", 1.0, GLIDE, from(0.0)), 0.0);
        stage.end();
        stage.pass(0.05);
        let on = stage.go("a", 1.0, GLIDE, from(0.0));
        assert!(on > 0.0 && on < 1.0, "{on}");
        stage.end();
        stage.pass(0.05);
        // Not asked for in a frame, it begins anew.
        stage.end();
        assert_eq!(stage.go("a", 5.0, GLIDE, How::default()), 5.0);
    }

    /// WHEN nothing may move THEN everything is where it goes, and no frame is asked for.
    #[test]
    fn a_still_stage_is_at_its_end() {
        let mut stage = Stage { still: true, ..Stage::default() };
        stage.pass(0.0);
        assert_eq!(stage.go("a", 1.0, SOFT, from(0.0).after(500.0)), 1.0);
        assert!(!stage.end());
    }

    #[test]
    fn what_lies_higher_is_found_first() {
        let mut sheet: Sheet<&str> = Sheet::default();
        sheet.hit((0.0, 0.0, 10.0, 10.0), 5, "top");
        sheet.hit((0.0, 0.0, 100.0, 100.0), 1, "ground");
        (sheet.by, sheet.clip) = ((50.0, 0.0), Some((0.0, 0.0, 60.0, 60.0)));
        sheet.hit((0.0, 0.0, 50.0, 50.0), 1, "cut");
        let places = sheet.places();
        let at = |x: f32, y: f32| found(&places, (x, y)).copied();
        assert_eq!((at(5.0, 5.0), at(20.0, 5.0)), (Some("top"), Some("ground")));
        assert_eq!((at(55.0, 5.0), at(65.0, 5.0)), (Some("cut"), Some("ground")));
        assert_eq!(at(200.0, 5.0), None);
    }

    #[test]
    fn every_theme_reads_on_its_plates() {
        for id in trunkr_core::palette::ThemeId::ALL {
            let p = Paints::of(id.chrome());
            let ratio = |a: Ink, b: Ink| {
                let light = |c: Ink| {
                    let c = c.rgba();
                    let rgb = trunkr_core::palette::Rgb { r: c.r, g: c.g, b: c.b };
                    trunkr_core::contrast::relative_luminance(rgb)
                };
                let (a, b) = (light(a), light(b));
                (a.max(b) + 0.05) / (a.min(b) + 0.05)
            };
            assert!(ratio(p.text, p.plate.0) >= 4.4, "{id:?}: text");
            assert!(ratio(p.faint, p.ground) >= 4.4, "{id:?}: faint");
        }
    }
}
