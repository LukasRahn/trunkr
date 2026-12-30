//! How the picker is painted: a card that is pulled out of the chip in the field and goes back into
//! it, with every part of it where its spring is in this frame. Here are the card itself, its first
//! row and its last one; between them stand the [models](super::models) and the
//! [effort](super::effort).

use std::collections::HashMap;

use gpui::{Hsla, SharedString, TextAlign, Window};
use trunkr_chat::families;
use trunkr_chat::model::Model;
use trunkr_core::agents::AgentDef;
use trunkr_core::chrome::ChromeTheme;

use super::effort::Column;
use super::models::Scene;
use super::{Click, Facts, MANY, Picker, Row};
use crate::chat_pane::stage::{
    FADE, GLIDE, How, Ink, LIFT, Look, MORPH, Paints, Pull, Rect, SHUT, SOFT, Sheet, Stage, Text,
    from, lerp, mix, part, shape, text, wide,
};
use crate::icons;

/// What goes at once.
pub(super) const OUT: Pull = (3200.0, 113.0);
/// What comes in, one part after the other.
pub(super) const COMES: Pull = (420.0, 38.0);
/// The key of Ultracode.
pub(super) const KEY: (f32, f32) = (148.0, 65.0);
pub(super) const NEVER: f64 = -1e9;

const FIND: &str = "Type to find";
pub(super) const CODE: &str = "Ultracode";

pub(super) fn on(yes: bool) -> f32 {
    f32::from(u8::from(yes))
}

// ---- where everything stands ---------------------------------------------------------------------

/// Where the parts of the card stand. In a low pane the models give the height away.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    pub(super) wide: f32,
    pub(super) high: f32,
    pub(super) narrow: bool,
    pub(super) pad: f32,
    pub(super) agents: f32,
    /// y and height, as the next ones.
    pub(super) stage: (f32, f32),
    pub(super) strokes: (f32, f32),
    pub(super) levels: f32,
    pub(super) line: f32,
    pub(super) modes: (f32, f32),
}

impl Plan {
    /// A card `wide` and no higher than `room`, as far as that goes.
    pub(super) fn of(wide: f32, room: f32) -> Plan {
        let narrow = wide < 500.0;
        let (full, least) = if narrow { (340.0, 310.0) } else { (328.0, 264.0) };
        let high = room.clamp(least, full);
        let less = full - high;
        let down = |y: f32| y - less;
        if narrow {
            Plan {
                wide,
                high,
                narrow,
                pad: 10.0,
                agents: 8.0,
                stage: (46.0, 130.0 - less),
                strokes: (down(212.0), 36.0),
                levels: down(253.0),
                line: down(276.0),
                modes: (down(281.0), 26.0),
            }
        } else {
            Plan {
                wide,
                high,
                narrow,
                pad: 12.0,
                agents: 9.0,
                stage: (49.0, 142.0 - less),
                strokes: (down(207.0), 41.0),
                levels: down(253.0),
                line: down(283.0),
                modes: (down(291.0), 28.0),
            }
        }
    }

    /// Between the margins.
    pub(super) fn room(&self) -> f32 {
        self.wide - 2.0 * self.pad
    }

    /// The key of Ultracode; `word`: how wide its name is where it is small.
    pub(super) fn key(&self, word: f32) -> Rect {
        if self.narrow {
            let wide = 43.0 + word.ceil();
            (self.wide - self.pad - wide, self.strokes.0 - 32.0, wide, 25.0)
        } else {
            (self.wide - self.pad - KEY.0, self.strokes.0 - 2.0, KEY.0, KEY.1)
        }
    }
}

/// How wide the names of the modes stand beside each other in `room`: the room at both sides of a
/// name gives way first, then the names, all by the same share.
fn cells(names: &[f32], room: f32, pad: f32) -> (f32, Vec<f32>) {
    const GAP: f32 = 2.0;
    let n = names.len().max(1) as f32;
    let (all, room) = (names.iter().sum::<f32>(), room - (n - 1.0) * GAP);
    let pad = ((room - all) / n / 2.0).clamp(3.0, pad);
    let share = ((room - 2.0 * pad * n) / all.max(1.0)).clamp(0.1, 1.0);
    (pad, names.iter().map(|name| name * share).collect())
}

/// A model's name as what stays and what turns: `Opus` and `5.6`. All of it is in front where its
/// version is not at its end.
pub(super) fn halves(model: &Model) -> (&str, &str) {
    let version = families::version(model);
    let head = model.name.strip_suffix(version.as_str()).and_then(|head| head.strip_suffix(' '));
    match head {
        Some(head) if !head.is_empty() => (head, &model.name[head.len() + 1..]),
        _ => (&model.name, ""),
    }
}

// ---- what is kept between two frames -------------------------------------------------------------

/// The sentence in the last line, and the one it takes the place of.
#[derive(Default)]
struct Sentence {
    now: (SharedString, bool),
    /// Where it stands: x and width.
    at: (f32, f32),
    was: Option<((SharedString, bool), (f32, f32))>,
    since: f64,
}

pub(super) struct Memory {
    pub(super) secs: f32,
    /// Something moves that no spring moves.
    pub(super) busy: bool,
    /// What is painted can be clicked.
    pub(super) live: bool,
    pub(super) opened: f64,
    /// When Ultracode went on, and off.
    pub(super) lit_at: f64,
    pub(super) dark_at: f64,
    pub(super) ultra: bool,
    /// Whose state that is.
    looked: &'static str,
    pub(super) now: Option<usize>,
    /// The model came from below: it is newer than the one before.
    pub(super) newer: bool,
    pub(super) scenes: Vec<Scene>,
    pub(super) made: u32,
    pub(super) columns: Vec<Column>,
    /// Since when a sign is written, or not any more.
    pub(super) signs: HashMap<(u32, usize), (bool, f64)>,
    /// Where the pointer was last, for what fades there.
    pub(super) kept: HashMap<(&'static str, u32), Rect>,
    /// The version that was last in use in each drawer.
    pub(super) used: HashMap<(u32, usize), usize>,
    /// The family whose drawer is open.
    pub(super) family: Option<usize>,
    /// The levels seen, each with where it stood.
    pub(super) levels: Vec<(String, f32)>,
    pub(super) knob: Option<f32>,
    sentence: Sentence,
    /// What stands on the button: `true` turns the freest mode on.
    pub(super) button: Option<(SharedString, bool)>,
    pub(super) lamp: f32,
    pub(super) warm: f32,
    pub(super) pulse: f32,
    /// How far the knob is pushed on behind the last level.
    pub(super) beyond: f32,
    /// The models whose names were cut.
    pub(super) cut: Vec<usize>,
}

impl Memory {
    pub(super) fn of(f: &Facts) -> Memory {
        Memory {
            secs: 0.0,
            busy: false,
            live: true,
            opened: 0.0,
            lit_at: NEVER,
            dark_at: NEVER,
            ultra: f.ultra,
            looked: f.own.id,
            now: f.now,
            newer: true,
            scenes: Vec::new(),
            made: 0,
            columns: Vec::new(),
            signs: HashMap::new(),
            kept: HashMap::new(),
            used: HashMap::new(),
            family: None,
            levels: Vec::new(),
            knob: None,
            sentence: Sentence::default(),
            button: None,
            lamp: 0.0,
            warm: 0.0,
            pulse: 0.0,
            beyond: 0.0,
            cut: Vec::new(),
        }
    }

    pub(super) fn opens(&mut self, now: f64) {
        self.opened = now;
        self.scenes.clear();
        self.family = None;
    }
}

/// What a frame is painted from.
pub(super) struct Scenery<'a> {
    pub facts: &'a Facts<'a>,
    pub p: Paints,
    pub t: &'a ChromeTheme,
    pub plan: Plan,
    pub window: &'a Window,
    /// Where the chip begins and how wide it is: the card comes out of it.
    pub chip: (f32, f32),
    /// The card hangs under the field.
    pub below: bool,
}

/// An agent's mark, or its letters in a box where none is drawn.
pub(super) fn mark<K>(
    sheet: &mut Sheet<K>,
    def: &AgentDef,
    (x, y, size): (f32, f32, f32),
    colour: Hsla,
    fade: f32,
) {
    let at = (x, y, size, size);
    match icons::drawn_mark(def.id) {
        Some(data) => sheet.icon(data, at, colour, fade, 0.0, 4),
        None => {
            sheet.shape(shape(at).round(size * 0.25).edge(colour).fade(fade).z(4));
            let letters = text(def.mark, (x, y), (size * 0.5, size), colour).bold();
            sheet.text(letters.wide(size).align(TextAlign::Center).fade(fade));
        }
    }
}

/// How a name of two halves is written.
pub(super) struct Named {
    pub at: (f32, f32),
    pub size: (f32, f32),
    pub colours: (Hsla, Hsla),
    pub bold: bool,
    /// Longer than this it is cut.
    pub room: f32,
    /// What is new comes from below.
    pub up: bool,
}

/// A name whose version turns over when another one is taken. At rest it is one text.
pub(super) fn name<K>(
    stage: &mut Stage,
    sheet: &mut Sheet<K>,
    key: (&'static str, u32, usize),
    (head, tail): (&str, &str),
    how: &Named,
    window: &Window,
) {
    let looks = |len: usize, colour: Hsla, bold: bool| Look { len, colour, bold, under: None };
    let first = text(head.to_owned(), how.at, how.size, how.colours.0)
        .looks(vec![looks(head.len(), how.colours.0, how.bold)])
        .z(5);
    let second = text(tail.to_owned(), how.at, how.size, how.colours.1).z(5);
    let turns = [stage.turns((key, "head"), &first), stage.turns((key, "tail"), &second)];
    // A version that stays glides on to where the new name ends.
    let gap = wide(&format!("{head} "), how.size.0, how.bold, window);
    let gap = stage.glide((key, "gap"), gap);
    if turns.contains(&true) {
        stage.turn((key, "head"), first, 11.0, how.up, sheet);
        let at = (how.at.0 + gap, how.at.1);
        return stage.turn((key, "tail"), Text { at, ..second }, 11.0, how.up, sheet);
    }
    if tail.is_empty() {
        return sheet.text(first.wide(how.room));
    }
    let whole = text(format!("{head} {tail}"), how.at, how.size, how.colours.0).looks(vec![
        looks(head.len() + 1, how.colours.0, how.bold),
        looks(tail.len(), how.colours.1, false),
    ]);
    sheet.text(whole.wide(how.room).z(5));
}

/// The letters of Ultracode, each in the colour `at` gives it.
pub(super) fn letters(at: impl Fn(f32) -> Hsla, bold: bool) -> Vec<Look> {
    let look = |i: usize| Look { len: 1, colour: at(i as f32), bold, under: None };
    (0..CODE.len()).map(look).collect()
}

impl Picker {
    pub(super) fn begin(&mut self, still: bool) {
        self.memory.secs = self.stage.begin(still, self.memory.busy);
    }

    /// Whether it needs another frame.
    pub(super) fn ends(&mut self) -> bool {
        self.stage.end() | (self.memory.busy && !self.stage.still)
    }

    /// Milliseconds since `then`. Until `lasts` of them are over, frames are asked for.
    pub(super) fn since(&mut self, then: f64, lasts: f64) -> f32 {
        let ago = self.stage.time - then;
        self.memory.busy |= ago < lasts;
        ago as f32
    }

    /// The card is just coming out of the chip.
    pub(super) fn comes_out(&self) -> bool {
        self.stage.time - self.memory.opened < 200.0
    }

    pub(super) fn at_home(&self, f: &Facts) -> bool {
        self.look.id == f.own.id
    }

    /// What of the agent's state is another one than in the last frame.
    fn notices(&mut self, f: &Facts) {
        let time = self.stage.time;
        if self.memory.looked != self.look.id {
            // Another agent's state is no change of this one's.
            self.memory.looked = self.look.id;
            (self.memory.ultra, self.memory.now) = (f.ultra, f.now);
            (self.memory.lit_at, self.memory.dark_at) = (NEVER, NEVER);
        }
        if self.memory.ultra != f.ultra {
            self.memory.ultra = f.ultra;
            *(if f.ultra { &mut self.memory.lit_at } else { &mut self.memory.dark_at }) = time;
        }
        if self.memory.now != f.now {
            // An agent lists its newest first.
            self.memory.newer = self.memory.now.zip(f.now).is_none_or(|(was, now)| now < was);
            self.memory.now = f.now;
        }
    }

    /// Everything of this frame; `None`: nothing is left to see of it.
    pub(super) fn draw(&mut self, s: &Scenery) -> Option<Sheet<Click>> {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        (self.memory.busy, self.memory.live) = (false, self.open);
        self.notices(f);
        let pull = if self.open { MORPH } else { SHUT };
        let out = self.stage.go("open", on(self.open), pull, from(0.0));
        if !self.open && out < 0.012 {
            return None;
        }
        let ultra = f.ultra && f.known;
        self.memory.busy |= ultra && self.open;
        let ago = self.since(self.memory.lit_at, 1300.0);
        self.memory.pulse = match ultra && ago > 0.0 && !self.stage.still {
            true => (-ago / 480.0).exp() * (1.0 - (-ago / 70.0).exp()),
            false => 0.0,
        };
        self.memory.warm = self.stage.go("warm", on(ultra), SOFT, How::default());
        let lamp = self.pointer.unwrap_or(plan.wide * 0.30);
        self.memory.lamp = self.stage.go("lamp", lamp, SOFT, How::default());

        let across = 1.0 - (1.0 - part(out)).powf(1.9);
        let left = lerp(s.chip.0, 0.0, across);
        let size = lerp(s.chip.1, plan.wide, if out > 1.0 { out } else { across });
        let high = lerp(26.0, plan.high, out);
        let card = (left, if s.below { 0.0 } else { plan.high - high }, size, high);
        let mut sheet = Sheet::default();
        let fade = part(if self.open { out * 5.0 } else { out * 1.6 });
        sheet.fade = fade;
        let (warm, pulse) = (self.memory.warm, self.memory.pulse);
        let mut shadows = p.under_card();
        if warm > 0.01 || pulse > 0.01 {
            let glow = if p.dark { 0.05 } else { 0.03 } * warm + 0.26 * pulse;
            shadows.push(Paints::glow(p.accent, glow, 34.0 + 40.0 * pulse));
        }
        let ground = shape(card).round(12.0).flat(p.ground.a(1.0)).edge(p.line).shadows(shadows);
        sheet.shape(ground.z(-1));
        sheet.clip = Some((card.0 + 1.0, card.1 + 1.0, card.2 - 2.0, card.3 - 2.0));

        let parts: [fn(&mut Picker, &mut Sheet<Click>, &Scenery); 4] =
            [Picker::draw_modes, Picker::draw_effort, Picker::draw_stage, Picker::draw_agents];
        for (i, draw) in parts.into_iter().enumerate() {
            // They come from below, the lowest first.
            let late = if self.open { i as f32 * 22.0 } else { 0.0 };
            let there = self.stage.go(("part", i), on(self.open), COMES, from(0.0).after(late));
            let far = if self.open { 18.0 } else { 4.0 };
            sheet.by = (left, (1.0 - there) * far);
            sheet.fade = fade * part(there * 1.2);
            draw(self, &mut sheet, s);
        }
        (sheet.by, sheet.fade) = ((left, 0.0), fade);
        self.draw_light(&mut sheet, s);
        Some(sheet)
    }

    // ---- what several parts are made of ----------------------------------------------------------

    pub(super) fn hit(&self, sheet: &mut Sheet<Click>, at: Rect, z: i16, click: Click) {
        if self.memory.live {
            sheet.hit(at, z, click);
        }
    }

    /// `at` on its way there.
    pub(super) fn moved(
        &mut self,
        key: (&'static str, u32),
        at: Rect,
        pull: Pull,
        snap: bool,
    ) -> Rect {
        let how = How::default().snaps(snap);
        let mut go = |side: u8, to: f32| self.stage.go((key, side), to, pull, how);
        (go(0, at.0), go(1, at.1), go(2, at.2), go(3, at.3))
    }

    /// The light on a plate's upper edge, brightest under the pointer: one lamp for the whole card.
    pub(super) fn lamp(
        &self,
        sheet: &mut Sheet<Click>,
        p: &Paints,
        (x, y, w, _): Rect,
        light: f32,
        (round, z): (f32, i16),
        colour: Ink,
    ) {
        let light = p.lamp() * light;
        if light < 0.01 || w < 2.0 * round + 16.0 {
            return;
        }
        let (left, right) = (x + round - 2.0, x + w - round + 2.0);
        let peak = self.memory.lamp.clamp(left + 6.0, right - 6.0);
        let far = (self.memory.lamp - peak) / 170.0;
        let light = light * (0.42 + 0.58 * (-far * far).exp());
        let (dark, bright) = (colour.a(0.0), colour.a(light));
        sheet.shape(shape((left, y, peak - left, 1.0)).along(dark, bright).z(z));
        sheet.shape(shape((peak, y, right - peak, 1.0)).along(bright, dark).z(z));
    }

    /// The raised plate under what is chosen.
    pub(super) fn plate(
        &self,
        sheet: &mut Sheet<Click>,
        p: &Paints,
        at: Rect,
        fade: f32,
        (round, z): (f32, i16),
    ) {
        let plate = shape(at).round(round).down(p.plate.0.a(1.0), p.plate.1.a(1.0));
        sheet.shape(plate.shadows(p.under_key()).fade(fade).z(z));
        self.lamp(sheet, p, at, fade, (round, z), p.ink);
    }

    /// What is pointed at, on a veil that follows the pointer.
    pub(super) fn veil(
        &mut self,
        sheet: &mut Sheet<Click>,
        p: &Paints,
        key: (&'static str, u32),
        at: Option<Rect>,
        fade: f32,
        (round, z): (f32, i16),
    ) {
        let seen = self.stage.go((key, "seen"), on(at.is_some()), FADE, from(0.0));
        if let Some(at) = at {
            self.memory.kept.insert(key, at);
        }
        let Some(kept) = self.memory.kept.get(&key).copied().filter(|_| seen > 0.01) else {
            return;
        };
        let at = self.moved(key, kept, LIFT, seen < 0.08);
        let veil = shape(at).round(round).flat(p.ink.a(if p.dark { 0.05 } else { 0.045 }));
        sheet.shape(veil.fade(seen * fade).z(z));
    }

    /// The ring around what the keys are at, seen only after a key.
    pub(super) fn ring(
        &mut self,
        sheet: &mut Sheet<Click>,
        p: &Paints,
        (x, y, w, h): Rect,
        round: f32,
    ) {
        if self.by_keys && self.memory.live {
            let at = (x - 2.0, y - 2.0, w + 4.0, h + 4.0);
            let at = self.moved(("ring", 0), at, GLIDE, false);
            sheet.shape(shape(at).round(round + 2.0).edge(p.strong.a(1.0)).z(6));
        }
    }

    // ---- the agents and the finder ---------------------------------------------------------------

    fn draw_agents(&mut self, sheet: &mut Sheet<Click>, s: &Scenery) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let (home, y, n) = (self.at_home(f), plan.agents, f.agents.len());
        let (chosen, room) = (f.agents.iter().position(|d| d.id == self.look.id), plan.room());
        let chosen = chosen.unwrap_or(0);
        let named = |def: &AgentDef| 43.0 + wide(def.name, 13.0, false, s.window);

        // The finder at the right, and what it leaves the agents.
        let count = families::search(f.models, "").len();
        let finds = f.known && (self.finds || count > MANY);
        let small = plan.narrow && (n > 5 || f.account.is_some());
        let rest = if small { 30.0 } else { 31.0 + wide(FIND, 12.0, false, s.window) };
        let finder = if !finds {
            rest
        } else if plan.narrow {
            148.0
        } else {
            220.0
        };
        let account = f.account.as_ref().filter(|_| home && !(plan.narrow && self.finds));
        let taken = finder + 12.0 + if account.is_some() { 84.0 } else { 0.0 };
        let all: f32 = f.agents.iter().map(|def| named(def) + 4.0).sum();
        // Without room for all the names, only the chosen one shows its own.
        let bare = plan.narrow || n > 5 || all + taken > room;
        let most = (room - taken - 43.0).max(24.0);
        let long = (named(self.look) - 43.0).min(most);
        let free = room - taken - 43.0 - long;
        let tight = match bare && n > 1 {
            true => (free / (n - 1) as f32 - 4.0).clamp(22.0, 34.0),
            false => 34.0,
        };
        let gap = if tight < 30.0 { 3.0 } else { 4.0 };
        // More than there is room for: those around the chosen one, so that each can be reached.
        let fits = if bare { (free / (tight + gap)).max(0.0) as usize + 1 } else { n };
        let fits = fits.min(n);
        let first = chosen.saturating_sub(fits / 2).min(n - fits);

        let mut x = plan.pad;
        let (mut plate, mut pointed) = (None, None);
        for (i, def) in f.agents.iter().enumerate().skip(first).take(fits) {
            let chosen = i == chosen;
            let over = self.over == Some(Click::Agent(i)) && !chosen;
            let word = if chosen { long } else { named(def) - 43.0 };
            let open = self.stage.glide(("agent name", def.id), on(!bare || chosen));
            let inset = lerp((tight - 16.0) / 2.0, 9.0, open);
            let at = (x, y, lerp(tight, 43.0 + word, open), 30.0);
            if chosen {
                plate = Some((x, y, 43.0 + word, 30.0));
            }
            if over {
                pointed = Some(at);
            }
            let lit = if chosen { 1.0 } else { 0.8 * on(over) };
            let lit = self.stage.go(("agent lit", def.id), lit, FADE, How::default());
            self.hit(sheet, at, 5, Click::Agent(i));
            let colour = p.agent(def.id, s.t).a(1.0);
            mark(sheet, def, (x + inset, y + 7.0, 16.0), colour, lerp(0.72, 1.0, lit));
            let colour = mix(p.dim, p.text, lit).a(1.0);
            let words = text(def.name, (x + 32.0, y + 6.0), (13.0, 18.0), colour);
            sheet.text(words.wide(word + 1.0).fade(open * 2.0 - 1.0));
            // Still at work here, while another one is only looked at.
            let works = self.stage.glide(("agent works", def.id), on(!home && def.id == f.own.id));
            let stroke = (x + inset + 8.0 - 8.0 * works, y + 28.0, 16.0 * works, 2.0);
            sheet.stroke(stroke, p.accent.a(works), 5);
            x += at.2 + gap;
        }
        let looks = self.stage.fade("elsewhere", !home);
        self.veil(sheet, p, ("agent over", 0), pointed, 1.0, (8.0, 1));
        if let Some(goal) = plate {
            let at = self.moved(("agent plate", 0), goal, GLIDE, false);
            self.plate(sheet, p, at, 1.0 - looks, (8.0, 1));
            let only = shape(at).round(8.0).flat(p.rest.a(1.0)).edge(p.strong.a(0.8));
            sheet.shape(only.fade(looks));
            if self.row == Row::Agent {
                self.ring(sheet, p, goal, 8.0);
            }
        }

        let open = self.stage.glide("finder open", on(finds));
        let size = self.stage.glide("finder", finder);
        let left = plan.wide - plan.pad - size;
        let seen = self.stage.fade("finder seen", f.known && count > 0);
        self.draw_account(sheet, s, account, (x, left));
        if seen > 0.01 {
            self.draw_finder(sheet, s, (left, y, size, 30.0), (open, seen), count);
        }
    }

    /// The finder is always in its place, and grows when it is used.
    fn draw_finder(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        at: Rect,
        (open, seen): (f32, f32),
        count: usize,
    ) {
        let (p, f) = (&s.p, s.facts);
        let ((x, y, w, _), words) = (at, !f.find.is_empty());
        let edge = match self.finds {
            true => p.strong,
            false => mix(p.ground, p.ink, 0.13),
        };
        let well = shape(at).round(8.0).flat(p.well.a(open)).edge(edge.a(open));
        sheet.shape(well.fade(seen).z(6));
        let colour = if words { p.text } else { p.faint };
        sheet.icon(icons::SEARCH, (x + 9.0, y + 8.5, 13.0, 13.0), colour.a(1.0), seen, 0.0, 7);
        if !words && w > 60.0 {
            let hint = text(FIND, (x + 29.0, y + 7.0), (12.0, 16.0), p.faint.a(1.0));
            sheet.text(hint.fade(seen).z(7));
        }
        let all = match words {
            true => format!("{} of {count}", families::search(f.models, &f.find).len()),
            false => count.to_string(),
        };
        let taken = wide(&all, 12.0, false, s.window);
        if words || count > MANY {
            let at = (x + w - 10.0 - taken, y + 7.0);
            let all = text(all, at, (12.0, 16.0), p.faint.a(1.0));
            sheet.text(all.fade((open * 2.0 - 1.0) * seen).z(7));
        }
        self.finder = (x + 29.0, y + 6.0, (w - 29.0 - 18.0 - taken).max(1.0), 18.0);
        self.hit(sheet, at, 5, Click::Find);
    }

    /// The account this chat is on, where the agent has others: they hang off it.
    fn draw_account(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        account: Option<&SharedString>,
        (from, to): (f32, f32),
    ) {
        let (p, y) = (&s.p, s.plan.agents + 2.0);
        self.account = None;
        let over = self.over == Some(Click::Account);
        let lit = self.stage.fade("account over", over);
        let Some(name) = account else {
            return self.veil(sheet, p, ("account", 0), None, 1.0, (7.0, 1));
        };
        let long = wide(name, 12.0, false, s.window).min(110.0).min(to - from - 40.0);
        if long < 20.0 {
            return;
        }
        let at = (from + 4.0, y, long + 29.0, 26.0);
        self.veil(sheet, p, ("account", 0), over.then_some(at), 1.0, (7.0, 1));
        let colour = mix(p.faint, p.text, lit * 0.8).a(1.0);
        let words = text(name.clone(), (at.0 + 8.0, y + 5.0), (12.0, 16.0), colour);
        sheet.text(words.wide(long + 1.0));
        sheet.icon(icons::CHEVRON, (at.0 + long + 13.0, y + 8.5, 10.0, 10.0), colour, 1.0, 0.0, 4);
        self.hit(sheet, at, 5, Click::Account);
        if self.memory.live {
            self.account = Some(at);
        }
    }

    // ---- what the agent may do, and the last line ------------------------------------------------

    fn draw_modes(&mut self, sheet: &mut Sheet<Click>, s: &Scenery) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let ((y, high), home) = (plan.modes, self.at_home(f));
        sheet.shape(shape((0.0, plan.line, plan.wide, 1.0)).flat(p.line));
        let seen = self.stage.fade("modes", home);
        // A sentence keeps some room beside them.
        let room = if plan.narrow { plan.room() } else { plan.room() - 150.0 };
        let names: Vec<f32> =
            f.modes.iter().map(|mode| wide(&mode.name, 12.0, false, s.window)).collect();
        let (pad, sizes) = cells(&names, room, if plan.narrow { 11.0 } else { 10.0 });
        let waits = self.full.as_ref().and_then(|id| f.modes.iter().position(|m| m.id == *id));
        let (mut chosen, mut pointed, mut asked) = (None, None, None);
        let mut x = plan.pad - 2.0;
        for (i, (mode, size)) in f.modes.iter().zip(&sizes).enumerate() {
            let at = (x, y, size + 2.0 * pad, high);
            x += at.2 + 2.0;
            if seen < 0.02 {
                continue;
            }
            let (taken, over) = (f.mode == Some(i), self.over == Some(Click::Mode(i)));
            if taken {
                chosen = Some((at, mode.full));
            } else if waits == Some(i) {
                asked = Some(at);
            } else if over {
                pointed = Some(at);
            }
            let lit = if taken { 1.0 } else { 0.85 * on(over || waits == Some(i)) };
            let lit = self.stage.go(("mode lit", i), lit, FADE, How::default());
            let colour = match mode.full {
                true => mix(mix(p.dim, p.danger, 0.75), p.danger, lit),
                false => mix(p.dim, p.text, lit),
            };
            let words = (at.0 + pad, y + high / 2.0 - 8.0);
            let words = text(mode.name.clone(), words, (12.0, 16.0), colour.a(1.0));
            sheet.text(words.wide(size + 1.0).fade(seen));
            if home {
                self.hit(sheet, at, 5, Click::Mode(i));
            }
        }
        self.veil(sheet, p, ("mode over", 0), pointed, seen, (7.0, 1));
        if let Some((goal, full)) = chosen {
            let at = self.moved(("mode plate", 0), goal, GLIDE, false);
            if full {
                let red = mix(p.ground, p.danger, 0.2).a(1.0);
                let plate = shape(at).round(7.0).flat(red).shadows(p.under_key());
                sheet.shape(plate.fade(seen));
            } else {
                self.plate(sheet, p, at, seen, (7.0, 1));
            }
        }
        let asks = self.stage.fade("mode asks", asked.is_some());
        if let Some(at) = asked {
            self.memory.kept.insert(("mode asks", 0), at);
        }
        if let Some(at) = self.memory.kept.get(&("mode asks", 0)).filter(|_| asks > 0.02) {
            let ring = shape(*at).round(7.0).flat(p.danger.a(0.10)).edge(p.danger.a(0.55));
            sheet.shape(ring.fade(asks * seen));
        }
        self.draw_last(sheet, s, (x, pad));
    }

    /// What stands at the end of the last line: the sentence, and the button of what only a click
    /// does.
    fn draw_last(&mut self, sheet: &mut Sheet<Click>, s: &Scenery, (x, pad): (f32, f32)) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let (y, high) = match plan.narrow {
            true => (plan.modes.0 + 27.0, 26.0),
            false => (plan.modes.0 - 1.0, 30.0),
        };
        let right = plan.wide - plan.pad;
        let button = match (self.at_home(f), self.full.is_some()) {
            (false, _) => Some((format!("Start {}", self.look.name).into(), false)),
            (true, true) => Some(("Turn on".into(), true)),
            (true, false) => None,
        };
        let needed = button.is_some();
        if needed {
            self.memory.button = button;
        }
        let there = self.stage.glide("button", on(needed));
        let over = matches!(self.over, Some(Click::Start | Click::TurnOn));
        let over = self.stage.go("button over", on(over), LIFT, How::default());
        let mut end = right;
        if let Some((words, red)) = self.memory.button.clone().filter(|_| there > 0.02) {
            let size = wide(&words, 13.0, false, s.window) + 26.0;
            if needed {
                end = right - size - 12.0;
            }
            let at = (right - size + (1.0 - there) * 18.0, y, size, high);
            let fade = there * 1.4 - 0.3;
            let (shown, colour) = match red {
                true => {
                    let ring = shape(at).flat(p.danger.a(0.12 * over)).edge(p.danger.a(1.0));
                    (ring, p.danger)
                }
                false => {
                    let glow = Paints::glow(p.accent, 0.35 * over, 16.0 * over);
                    let fill = shape(at).flat(mix(p.accent, p.ink, 0.10 * over).a(1.0));
                    (fill.shadows(vec![glow]), p.on_accent)
                }
            };
            sheet.shape(shown.round(7.0).fade(fade).z(5));
            let words =
                text(words, (at.0 + 13.0, y + high / 2.0 - 9.0), (13.0, 18.0), colour.a(1.0));
            sheet.text(words.fade(fade).z(6));
            if needed {
                let click = if red { Click::TurnOn } else { Click::Start };
                self.hit(sheet, (right - size, y, size, high), 5, click);
            }
        }

        // The old sentence goes where it stands, the new one comes.
        let left = match (plan.narrow, self.at_home(f)) {
            (true, _) => plan.pad + pad - 2.0,
            (false, true) => x + 12.0,
            (false, false) => plan.pad,
        };
        let size = end - left;
        let says = self.says(f);
        let time = self.stage.time;
        let sentence = &mut self.memory.sentence;
        if sentence.now != says {
            let was = std::mem::replace(&mut sentence.now, says.clone());
            sentence.was = Some((was, sentence.at)).filter(|((was, _), _)| !was.is_empty());
            sentence.since = time;
        }
        sentence.at = (left, size);
        let (was, since) = (sentence.was.clone(), sentence.since);
        let done = match self.stage.still {
            true => 1.0,
            false => part(self.since(since, 170.0) / 170.0),
        };
        if done >= 1.0 {
            self.memory.sentence.was = None;
        }
        let down = if plan.narrow { 5.0 } else { 7.0 };
        let align = if plan.narrow { TextAlign::Left } else { TextAlign::Right };
        let mut say = |(words, red): (SharedString, bool), (x, size): (f32, f32), fade: f32| {
            if size <= 40.0 {
                return;
            }
            let colour = if red { p.danger } else { p.dim }.a(1.0);
            let mut line = |words: SharedString, down: f32, high: f32| {
                let words = text(words, (x, y + down), (12.0, high), colour);
                sheet.text(words.wide(size).align(align).fade(fade));
            };
            // All of what warns can be read: what does not fit beside the button takes two lines.
            let two = red && wide(&words, 12.0, false, s.window) > size;
            match words.split_once("; ").filter(|_| two) {
                Some((first, then)) => {
                    let top = high / 2.0 - 15.0;
                    line(first.to_owned().into(), top, 15.0);
                    line(then.replacen("the", "The", 1).into(), top + 15.0, 15.0);
                }
                None => line(words, down, 16.0),
            }
        };
        if let Some((words, at)) = was.filter(|_| done < 1.0) {
            say(words, at, 1.0 - done * 3.0);
        }
        say(says, (left, size), (done - 0.3) / 0.7);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN the pane is low THEN the models give the height, and nothing else moves together.
    #[test]
    fn a_low_card_keeps_its_lines() {
        let (full, low) = (Plan::of(660.0, 900.0), Plan::of(660.0, 280.0));
        assert_eq!((full.high, low.high), (328.0, 280.0));
        assert_eq!(full.stage.1 - low.stage.1, 48.0);
        assert_eq!(full.modes.0 - low.modes.0, 48.0);
        assert_eq!(low.agents, full.agents);
        assert_eq!(Plan::of(660.0, 10.0).high, 264.0);
        assert!(Plan::of(420.0, 900.0).narrow);
    }

    /// WHEN an agent has many modes with long names THEN all of them still stand in the row.
    #[test]
    fn many_modes_share_the_row() {
        let names = [50.0, 66.0, 24.0, 25.0, 62.0];
        assert_eq!(cells(&names, 486.0, 10.0), (10.0, names.to_vec()));
        let (pad, sizes) = cells(&[120.0; 8], 486.0, 10.0);
        let all: f32 = sizes.iter().map(|size| size + 2.0 * pad).sum::<f32>() + 14.0;
        assert!((all - 486.0).abs() < 0.01 && pad == 3.0, "{all}");
        assert!(cells(&[], 486.0, 10.0).1.is_empty());
    }

    #[test]
    fn a_name_turns_where_its_version_is_at_its_end() {
        let model = |name: &str| Model {
            id: String::new(),
            resolved: String::new(),
            name: name.to_owned(),
            about: String::new(),
            efforts: Vec::new(),
        };
        assert_eq!(halves(&model("Opus 5.6")), ("Opus", "5.6"));
        assert_eq!(halves(&model("GPT-5.4 mini")), ("GPT-5.4 mini", ""));
        assert_eq!(halves(&model("Kimi")), ("Kimi", ""));
    }
}
