//! The models of the picker: a card for each family with a sign written in the strokes the whole
//! chat is drawn with, its versions in a drawer beside it; a card each where there are few, and
//! cells in rows where there are many.

use std::cmp::Ordering;

use gpui::{Hsla, TextAlign};
use trunkr_chat::model::Model;

use super::draw::{COMES, NEVER, Named, OUT, Scenery, halves, mark, name, on};
use super::{Click, Picker, Row, Shows, columns, served, shows};
use crate::chat_pane::stage::{
    FADE, GLIDE, How, Ink, KNOB, LIFT, Look, Paints, Pull, Rect, Sheet, arrives, dice, from, lerp,
    mix, part, shape, text, wide,
};

const ENTERS: Pull = (360.0, 36.0);

/// The families beside each other: closed cards, and one with its drawer.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Decks {
    card: f32,
    drawer: f32,
    gap: f32,
    /// Between a card and its drawer's rows.
    lead: f32,
    /// How far the older ones of each closed family look out behind its card.
    edges: Vec<f32>,
}

/// How the families with so many versions each fill `room`, the one at `open` with its drawer. They
/// end at the margin whichever is open. `None`: they have no room.
pub(super) fn decks(room: f32, counts: &[usize], open: usize, narrow: bool) -> Option<Decks> {
    let n = counts.len() as f32;
    let own = *counts.get(open)?;
    let (gap, lead) = if narrow { (5.0, 4.0) } else { (8.0, 6.0) };
    if counts.len() == 1 {
        let card = if narrow { 120.0 } else { 200.0 };
        let drawer = room - card - lead;
        return (own > 0 && drawer > 120.0).then(|| Decks {
            card,
            drawer,
            gap,
            lead,
            edges: vec![0.0],
        });
    }
    let edge = |count: usize| behind(count, narrow) as f32 * if narrow { 2.0 } else { 3.0 };
    let edges: Vec<f32> = counts.iter().map(|count| edge(*count)).collect();
    let closed = edges.iter().sum::<f32>() - edge(own);
    let left = room - (n - 1.0) * gap - closed - lead;
    let (most, least) = if narrow { (59.0, 84.0) } else { (114.0, 120.0) };
    let card = ((left - least) / n).min(most);
    (card >= 58.0).then_some(Decks { card, drawer: left - n * card, gap, lead, edges })
}

/// How many of a family's older versions look out behind its card.
fn behind(count: usize, narrow: bool) -> usize {
    count.saturating_sub(1).min(if narrow { 3 } else { 4 })
}

/// What a card has room to say of its model: not its price, which the last line has.
fn line_of(about: &str) -> String {
    let parts: Vec<&str> = about.split(" \u{b7} ").filter(|part| !part.contains('$')).collect();
    parts.join(", ")
}

// ---- signs ---------------------------------------------------------------------------------------

/// A stroke of a sign, in a field of 64 x 37; `true`: the large letter at its beginning.
type Mark = (f32, f32, f32, bool);

/// The sign of a family: what its name means, written in strokes. Any other name is lines of code
/// whose indents and lengths come from its letters.
fn sign(family: &str) -> Vec<Mark> {
    let rows = |x: f32, y: f32, all: &[f32]| -> Vec<Mark> {
        all.iter().enumerate().map(|(i, wide)| (x, y + i as f32 * 4.0, *wide, false)).collect()
    };
    match family {
        // A great work: three full columns.
        "Opus" => (0..3)
            .flat_map(|column| {
                let last = if column == 2 { 9.0 } else { 18.0 };
                let all = [18.0, 18.0, 15.0, 18.0, 18.0, 17.0, 18.0, last];
                let at = move |(i, wide): (usize, f32)| {
                    (column as f32 * 23.0, i as f32 * 5.0, wide, false)
                };
                all.into_iter().enumerate().map(at)
            })
            .collect(),
        // A tale: a large first letter, the story, the moral set apart.
        "Fable" => vec![
            (0.0, 0.0, 10.0, true),
            (14.0, 0.0, 50.0, false),
            (14.0, 5.0, 46.0, false),
            (0.0, 10.0, 64.0, false),
            (0.0, 15.0, 60.0, false),
            (0.0, 20.0, 64.0, false),
            (0.0, 25.0, 38.0, false),
            (14.0, 35.0, 36.0, false),
        ],
        // Fourteen lines, and lines that rhyme are equally long.
        "Sonnet" => [
            rows(0.0, 0.0, &[29.0, 20.0, 20.0, 29.0]),
            rows(0.0, 20.0, &[29.0, 20.0, 20.0, 29.0]),
            rows(35.0, 0.0, &[27.0, 17.0, 22.0]),
            rows(35.0, 20.0, &[27.0, 17.0, 22.0]),
        ]
        .concat(),
        // Three lines of five, seven and five syllables.
        "Haiku" => [5, 7, 5]
            .into_iter()
            .enumerate()
            .flat_map(|(row, n)| {
                let left = (64.0 - n as f32 * 9.0 + 4.0) / 2.0;
                (0..n).map(move |i| (left + i as f32 * 9.0, 5.0 + row as f32 * 12.5, 5.0, false))
            })
            .collect(),
        other => code(other),
    }
}

fn is_drawn(family: &str) -> bool {
    matches!(family, "Opus" | "Fable" | "Sonnet" | "Haiku")
}

fn code(name: &str) -> Vec<Mark> {
    let seed = name.chars().fold(7_u32, |h, c| (h * 31 + u32::from(c) % 9973) % 9973);
    let mut indent = 0_i32;
    let mut all = Vec::new();
    for line in 0..7_u32 {
        if line > 0 {
            let step = [1, 0, -1, 1, 0][((seed + line * 7) % 5) as usize];
            indent = if line == 6 { 0 } else { (indent + step).clamp(0, 2) };
        }
        let (x, y) = (indent as f32 * 8.0, line as f32 * 5.8);
        let first = 9.0 + (dice((seed * 3 + line) as f32) * 24.0).floor();
        let second = 7.0 + (dice((seed + line * 3 + 1) as f32) * 26.0).floor();
        all.push((x, y, first, false));
        if line != 0 && line != 6 {
            all.push((x + first + 4.0, y, second.min(60.0 - x - first), false));
        }
    }
    all
}

// ---- painting ------------------------------------------------------------------------------------

/// One way the models stood on the stage: the newest is there, the ones before it leave.
pub(super) struct Scene {
    number: u32,
    /// Whose models, how they stand, and whether they were looked for.
    of: (&'static str, u8, bool),
    shows: Shows,
    /// From which side it comes and to which it goes.
    comes: f32,
    goes: f32,
    /// It came with the card.
    first: bool,
}

/// What of a scene its parts have to know.
#[derive(Clone, Copy)]
struct Cue {
    number: u32,
    /// Its parts come one after the other.
    fresh: bool,
    /// It is the one there, not one that leaves.
    now: bool,
}

/// A model's card.
struct Front<'a> {
    at: Rect,
    /// It is the one in use, from 0 to 1.
    on: f32,
    over: bool,
    /// It has room for a larger sign.
    large: bool,
    /// Whose sign is on it.
    sign: &'a str,
    hit: bool,
}

impl Picker {
    pub(super) fn draw_stage(&mut self, sheet: &mut Sheet<Click>, s: &Scenery) {
        let (plan, f) = (&s.plan, s.facts);
        // The last line is painted first and has read them already.
        self.memory.cut.clear();
        let now = shows(f, self.look, plan.room(), plan.narrow, self.lead);
        let kind = match now {
            Shows::Decks => 0,
            Shows::Tiles(_) => 1,
            Shows::Grid(_) => 2,
            Shows::Words(_) => 3,
        };
        let of = (self.look.id, kind, !f.find.trim().is_empty());
        match self.memory.scenes.last_mut() {
            Some(last) if last.of == of => last.shows = now,
            last => {
                let place = |id: &str| f.agents.iter().position(|def| def.id == id);
                let way = last.map(|last| {
                    last.goes = match place(of.0).cmp(&place(last.of.0)) {
                        Ordering::Greater => 1.0,
                        Ordering::Equal => 0.0,
                        Ordering::Less => -1.0,
                    };
                    last.goes
                });
                self.memory.made += 1;
                self.memory.family = None;
                self.memory.scenes.push(Scene {
                    number: self.memory.made,
                    of,
                    shows: now,
                    comes: way.unwrap_or(0.0),
                    goes: 0.0,
                    first: way.is_none(),
                });
            }
        }
        let scenes = std::mem::take(&mut self.memory.scenes);
        let last = scenes.len() - 1;
        let (by, fade, live) = (sheet.by, sheet.fade, self.memory.live);
        for (i, scene) in scenes.into_iter().enumerate() {
            let now = i == last;
            let how = from(on(scene.first)).after(45.0 * on(now && !scene.first));
            let pull = if now { ENTERS } else { OUT };
            let there = self.stage.go(("scene", scene.number), on(now), pull, how);
            if !now && there < 0.02 {
                self.memory.signs.retain(|(number, _), _| *number != scene.number);
                self.memory.used.retain(|(number, _), _| *number != scene.number);
                self.memory.kept.retain(|(_, number), _| *number != scene.number);
                continue;
            }
            let way = if now { scene.comes } else { -scene.goes };
            sheet.by = (by.0 + (1.0 - there) * 26.0 * way, by.1);
            sheet.fade = fade * part(there);
            self.memory.live = live && now;
            let cue = Cue { number: scene.number, fresh: now && !scene.first, now };
            match &scene.shows {
                Shows::Decks => self.draw_decks(sheet, s, cue),
                Shows::Tiles(all) => self.draw_tiles(sheet, s, cue, all, scene.of.2),
                Shows::Grid(all) => self.draw_grid(sheet, s, cue, all, scene.of.2),
                Shows::Words(words) => {
                    // In the middle of all that is not known, under the agent's mark.
                    let y = (plan.stage.0 + plan.line) / 2.0 + 16.0;
                    if let Some(def) = trunkr_core::agents::find(scene.of.0) {
                        let at = (plan.wide / 2.0 - 20.0, y - 56.0, 40.0);
                        mark(sheet, def, at, s.p.agent(def.id, s.t).a(1.0), 0.55);
                    }
                    let words = text(words.clone(), (plan.pad, y), (13.0, 18.0), s.p.dim.a(1.0));
                    sheet.text(words.wide(plan.room()).align(TextAlign::Center));
                }
            }
            self.memory.scenes.push(scene);
        }
        (sheet.by, sheet.fade, self.memory.live) = (by, fade, live);
    }

    /// Part `i` of a new scene comes from a little below, after the one before it.
    fn comes(&mut self, sheet: &mut Sheet<Click>, cue: Cue, i: usize) {
        if cue.fresh {
            let how = from(0.0).after(45.0 + i as f32 * 30.0);
            let there = self.stage.go(("comes", cue.number, i), 1.0, COMES, how);
            sheet.by.1 += (1.0 - there) * 12.0;
            sheet.fade *= part(there * 1.3);
        }
    }

    fn draw_decks(&mut self, sheet: &mut Sheet<Click>, s: &Scenery, cue: Cue) {
        let (plan, f) = (&s.plan, s.facts);
        let counts: Vec<usize> = f.families.iter().map(|family| family.models.len()).collect();
        let used = f.now.and_then(|now| f.families.iter().position(|x| x.models.contains(&now)));
        let open = used.unwrap_or(0);
        let Some(d) = decks(plan.room(), &counts, open, plan.narrow) else { return };
        let ((y, high), (by, fade)) = (plan.stage, (sheet.by, sheet.fade));
        let mut x = plan.pad;
        for (i, family) in f.families.iter().enumerate() {
            (sheet.by, sheet.fade) = (by, fade);
            self.comes(sheet, cue, i);
            let taken = used == Some(i);
            let shown = f.now.filter(|_| taken).unwrap_or(family.models[0]);
            let over = self.over == Some(Click::Model(shown)) && i != open && cue.now;
            let out = self.stage.glide(("drawer", cue.number, i), on(i == open));
            self.draw_drawer(sheet, s, cue, (&d, i, x), (i == open, over, out));
            let at = (x, y, d.card, high);
            let chosen = self.stage.glide(("chosen", cue.number, i), on(taken));
            let front = Front {
                at,
                on: chosen,
                over,
                large: counts.len() == 1,
                sign: &family.name,
                hit: !taken,
            };
            self.draw_front(sheet, s, (cue.number, i), shown, &front);
            if taken && self.row == Row::Model && cue.now {
                self.ring(sheet, &s.p, at, 10.0);
            }
            x += d.card + d.gap + lerp(d.edges[i], d.lead + d.drawer, out);
        }
        (sheet.by, sheet.fade) = (by, fade);
    }

    /// The versions of family `i`, whose card stands at `x`. Closed, they look out behind it; its
    /// drawer open, each of these edges grows to its row.
    fn draw_drawer(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        cue: Cue,
        (d, i, x): (&Decks, usize, f32),
        (open, over, out): (bool, bool, f32),
    ) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let (key, (y, high), narrow) = ((cue.number, i), plan.stage, plan.narrow);
        let models = &f.families[i].models;
        let (n, one) = (models.len(), f.families.len() == 1);
        // Six rows fill it; up to four stand with more air.
        let (dense, airy) = if narrow { (20.0, 24.0) } else { (22.0, 26.0) };
        let most = (((high - 8.0) / dense) as usize).clamp(2, 6);
        let beside = if one && !narrow { n.div_ceil(most).clamp(1, 3) } else { 1 };
        let rows = n.div_ceil(beside);
        let few = rows <= 4 && rows as f32 * (airy + 3.0) - 3.0 <= high - 8.0;
        let (tall, pitch) = match few {
            true => (airy, airy + 3.0),
            false => (dense, (high - 8.0 - dense) / (most - 1) as f32),
        };
        let size = (d.drawer - (beside - 1) as f32 * 4.0) / beside as f32;
        let more = rows.saturating_sub(most);
        let top = ((high - (rows.min(most) - 1) as f32 * pitch - tall) / 2.0).max(4.0);
        let used = models.iter().position(|m| Some(*m) == f.now);
        if open && cue.now && self.memory.live {
            let row = used.unwrap_or(0) % rows;
            let first = (row + 1).saturating_sub(most);
            if self.memory.family.replace(i) != Some(i) {
                self.scroll = first;
            } else if self.by_keys {
                self.scroll = self.scroll.clamp(first, row);
            }
            (self.scrolls, self.rows) = (more, most);
        }
        let scroll = if open { self.scroll.min(more) as f32 } else { 0.0 };
        let scroll = self.stage.glide(("scroll", key), scroll);
        let apart = self.stage.go(("apart", key), on(over), LIFT, How::default());
        if out > 0.02 {
            let well = (x + d.card - 14.0, y + 1.0, lerp(14.0, d.lead + d.drawer + 14.0, out));
            let well = shape((well.0, well.1, well.2, high - 2.0)).round(10.0).flat(p.well.a(1.0));
            sheet.shape(well.shadows(p.in_well()).fade(out * 3.0));
        }
        let row_over = |m: usize| open && cue.now && self.over == Some(Click::Model(m));
        let over_row = models.iter().position(|m| row_over(*m));
        let near = self.stage.fade(("near", key), over_row.is_some());
        let goal = over_row.map_or_else(
            || self.stage.at(("nearest", key)).map_or(0.0, |(at, _)| at),
            |row| row as f32,
        );
        let how = How::default().snaps(near < 0.05);
        let nearest = self.stage.go(("nearest", key), goal, LIFT, how);
        if let (true, Some(used)) = (open, used) {
            self.memory.used.insert(key, used);
        }
        let lit_row = self.memory.used.get(&key).copied();
        let first = if self.comes_out() { 90.0 } else { 30.0 };
        let (mut plate, mut pointed) = (None, None);
        for (r, m) in models.iter().enumerate() {
            let (column, row) = ((r / rows) as f32, (r % rows) as f32);
            let (chosen, over) = (open && Some(*m) == f.now, over_row == Some(r));
            let late = match open {
                true => first + r as f32 * 20.0,
                false => (n - 1 - r) as f32 * 7.0,
            };
            let pull = if open { GLIDE } else { LIFT };
            let grown = self.stage.go(("row", key, r), on(open), pull, from(0.0).after(late));
            let deep = r.min(behind(usize::MAX, narrow)) as f32;
            let step = if narrow { 2.0 } else { 3.0 } + apart * 0.7;
            let edge = (x + d.card - 40.0 + deep * step, y + deep * 7.0, 40.0, high - deep * 14.0);
            let place = (
                x + d.card + d.lead - 2.0 + column * (size + 4.0),
                y + top + (row - scroll) * pitch,
                size - 2.0,
                tall,
            );
            let at = (
                lerp(edge.0, place.0, grown),
                lerp(edge.1, place.1, grown),
                lerp(edge.2, place.2, grown),
                lerp(edge.3, place.3, grown),
            );
            let hidden = (scroll - row).max(row - scroll - (most - 1) as f32).max(0.0);
            let clear = part(1.0 - hidden / 0.8);
            let looks_out = on(r > 0 && r <= behind(usize::MAX, narrow) && !one);
            let seen = lerp(looks_out, 1.0, part(grown * 1.6)) * clear;
            if seen < 0.02 {
                continue;
            }
            let edges = 1.0 - part(grown * 1.35 - 0.2);
            let fill = mix(p.rest, p.ground, 0.12 + deep * 0.17).a(edges);
            let mut strip = shape(at).round(lerp(10.0, 7.0, part(grown))).flat(fill).z(2);
            if edges > 0.02 {
                let rim = if p.dark { 0.05 } else { 0.08 } * edges;
                strip = strip.shadows(vec![Paints::rim_of(p.ink, rim)]);
            }
            sheet.shape(strip.fade(seen));
            if open && grown > 0.6 && clear > 0.5 {
                self.hit(sheet, at, 2, Click::Model(*m));
            }
            // Where the plate lies, also while its drawer closes.
            let lies = if open { chosen } else { lit_row == Some(r) && grown > 0.5 };
            if lies {
                plate = Some((if open { place } else { at }, part(grown * 2.0 - 1.0)));
            }
            if over && !chosen {
                pointed = Some(place);
            }
            if grown <= 0.4 {
                continue;
            }
            let lit = if chosen { 1.0 } else { 0.85 * on(over) };
            let lit = self.stage.go(("row lit", key, r), lit, FADE, How::default());
            let taken = self.stage.go(("row on", key, r), on(chosen), KNOB, How::default());
            let taken = part(taken);
            let shown = part(grown * 2.6 - 1.6) * clear;
            // The newer, the longer; the one in use is lit, as the place in the rail is.
            let swell = (-(r as f32 - nearest).powi(2) / 1.3).exp() * near;
            let short = if narrow { 7.0 } else { 9.0 } - r.min(5) as f32 * 0.9;
            let long = lerp(short, if narrow { 11.0 } else { 15.0 }, taken)
                + if narrow { 2.0 } else { 3.0 } * swell * (1.0 - taken);
            let left = at.0 + if narrow { 7.0 } else { 10.0 };
            let colour = mix(mix(p.faint, p.text, 0.7 * swell), p.accent, taken);
            let mut stroke =
                shape((left, at.1 + tall / 2.0 - 1.0, long * part(grown * 2.0 - 1.0), 2.0))
                    .round(1.0)
                    .flat(colour.a(1.0))
                    .z(4);
            if taken > 0.02 {
                let glow = if p.dark { 0.5 } else { 0.25 } * taken;
                stroke = stroke.shadows(vec![Paints::glow(colour, glow, 8.0)]);
            }
            let dim = if p.dark { 0.55 } else { 0.7 };
            sheet.shape(stroke.fade(shown * lerp(dim, 1.0, swell.max(taken))));
            let (inset, font) = if narrow { (23.0, 12.0) } else { (36.0, 13.0) };
            let words = (at.0 + inset, at.1 + (tall - 16.0) / 2.0);
            let name = &f.models[*m].name;
            let room = at.2 - inset - 4.0;
            // A row says the line of its model too, where it has the room.
            let tells = one && size > 240.0;
            let room = if tells { room.min(130.0) } else { room };
            self.notes_cut(*m, wide(name, font, false, s.window) > room);
            let colour = mix(p.dim, p.text, lit).a(1.0);
            let name = text(name.clone(), words, (font, 16.0), colour).wide(room);
            sheet.text(name.fade(shown).z(3));
            if tells {
                let line = line_of(&f.models[*m].about);
                let at = (at.0 + inset + 138.0, words.1);
                let line = text(line, at, (12.0, 16.0), p.faint.a(1.0));
                let line = line.wide(size - inset - 152.0).align(TextAlign::Right);
                sheet.text(line.fade(shown).z(3));
            }
        }
        let grown = plate.map_or(0.0, |(_, grown)| grown);
        self.veil(sheet, p, ("row over", cue.number * 64 + i as u32), pointed, grown, (7.0, 2));
        if let Some((at, grown)) = plate {
            let how = How::default().snaps(!open);
            let down = self.stage.go(("row plate", key), at.1 - y, GLIDE, how);
            self.plate(sheet, p, (at.0, y + down, at.2, at.3), grown, (7.0, 2));
        }
    }

    fn notes_cut(&mut self, model: usize, cut: bool) {
        if cut {
            self.memory.cut.push(model);
        }
    }

    /// The card of model `m`: its sign, its name and what it is for.
    fn draw_front(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        key: (u32, usize),
        m: usize,
        front: &Front,
    ) {
        let (p, model) = (&s.p, &s.facts.models[m]);
        let (x, y, w, h) = front.at;
        let chosen = part(front.on);
        let over = self.stage.go(("front over", key), on(front.over), LIFT, How::default());
        let y = y - over * 2.0 * (1.0 - chosen);
        let rest = match p.dark {
            true => mix(p.rest, p.active, 0.6 * over),
            false => mix(p.rest, p.elev, over),
        };
        let lifted = chosen.max(0.45 * over);
        let shadows = if lifted > 0.01 { p.under_tile(lifted) } else { vec![p.rim()] };
        let (top, foot) = (mix(rest, p.plate.0, chosen), mix(rest, p.plate.1, chosen));
        let card = shape((x, y, w, h)).round(10.0).down(top.a(1.0), foot.a(1.0));
        sheet.shape(card.shadows(shadows).z(4));
        self.lamp(sheet, p, (x, y, w, h), chosen.max(0.4 * over), (10.0, 4), p.ink);
        if front.hit {
            self.hit(sheet, front.at, 4, Click::Model(m));
        }

        let slim = w < 96.0;
        let large = front.large && w >= 150.0 && h >= 130.0;
        let pad = if slim { 9.0 } else { 12.0 };
        let (across, down) = match (slim, large) {
            (true, _) => (((w - 2.0 * pad) / 64.0).min(1.0), 1.0),
            (_, true) => (1.4, 1.4),
            _ => (1.0, 1.0),
        };
        let from = (x + pad, y + if slim { 13.0 } else { 12.0 } + 3.0 * on(large));
        self.draw_sign(sheet, s, key, (front.sign, from, (across, down)), (chosen, over, rest));

        let bright = mix(mix(p.dim, p.text, 0.55 + 0.35 * over), p.text, chosen).a(1.0);
        let version = mix(p.dim, p.text, chosen * 0.75).a(1.0);
        let (head, tail) = halves(model);
        let up = self.memory.newer;
        let room = w - pad - 4.0;
        if slim {
            let y = y + h - 46.0;
            self.notes_cut(m, wide(head, 13.0, true, s.window) > room);
            let name = text(head.to_owned(), (x + pad, y), (13.0, 18.0), bright).bold();
            sheet.text(name.wide(room).z(5));
            let version = text(tail.to_owned(), (x + pad, y + 18.0), (13.0, 18.0), version).z(5);
            return self.stage.turn(("version", key), version, 9.0, up, sheet);
        }
        let y = y + if large { 78.0 } else { 53.0 };
        let whole = wide(&model.name, 15.0, true, s.window);
        self.notes_cut(m, whole > room + 6.0);
        let how = Named {
            at: (x + pad, y),
            size: (15.0, 20.0),
            colours: (bright, version),
            bold: true,
            room,
            up,
        };
        let key_of_name = ("front", key.0, key.1);
        name(&mut self.stage, sheet, key_of_name, (head, tail), &how, s.window);
        let (line, most) = if large { (16.0, 2.0) } else { (15.0, 4.0) };
        let left = ((front.at.1 + h - y - 22.0 - 5.0) / line).floor().min(most);
        if left >= 1.0 {
            let colour = mix(p.faint, mix(p.dim, p.text, 0.25), chosen).a(1.0);
            let words = text(line_of(&model.about), (x + pad, y + 22.0), (12.0, line), colour);
            let words = words.wide(w - 2.0 * pad + 4.0).lines(left as usize).z(5);
            self.stage.turn(("line", key), words, 5.0, up, sheet);
        }
    }

    /// The sign writes itself, stroke after stroke, when its family is taken.
    fn draw_sign(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        key: (u32, usize),
        (family, (x, y), (across, down)): (&str, (f32, f32), (f32, f32)),
        (chosen, over, rest): (f32, f32, Ink),
    ) {
        let (p, still, time) = (&s.p, self.stage.still, self.stage.time);
        let taken = chosen > 0.5;
        let written = self.memory.signs.entry(key).or_insert((!taken, NEVER));
        if written.0 != taken {
            *written = (taken, time);
        }
        let since = written.1;
        let ago = if taken { self.since(since, 470.0) } else { 0.0 };
        let marks = sign(family);
        let n = marks.len() as f32;
        let warm = if still { 0.0 } else { self.memory.warm * chosen };
        let own = mix(p.agent(self.look.id, s.t), p.text, if p.dark { 0.10 } else { 0.0 });
        let plain = mix(rest, p.faint, if p.dark { 0.50 } else { 0.55 } + 0.35 * over);
        let put = |sheet: &mut Sheet<Click>, (mx, my, long, block): Mark, p: f32, colour: Hsla| {
            let (x, y, wide) = (x + mx * across, y + my * down, long * across);
            match block {
                true => sheet.stroke((x, y, wide, 7.0 * p * down), colour, 5),
                false => sheet.stroke((x, y, wide * p, 2.0), colour, 5),
            }
        };
        for (i, stroke) in marks.into_iter().enumerate() {
            let i = i as f32;
            let done = match (still, taken) {
                (false, true) => arrives((ago - 10.0 - i / n * 280.0) / 170.0),
                _ => chosen,
            };
            if done < 1.0 {
                put(sheet, stroke, 1.0, plain.a(1.0 - chosen * 0.6));
            }
            if done <= 0.0 {
                continue;
            }
            let (mut colour, mut clear) = (own, 1.0 - 0.35 * i / n);
            if taken && done < 1.0 {
                // Bright where it is being written.
                colour = mix(colour, if p.dark { p.ink } else { p.text }, 0.55 * (1.0 - done));
            }
            if warm > 0.02 {
                // Under Ultracode a light runs down through it, every three seconds.
                let front = ((time * 0.05 + 40.0) % 150.0) as f32 - 20.0;
                let far = front - (stroke.0 * 0.6 + stroke.1);
                let light = (-far * far / 160.0).exp();
                colour = mix(colour, mix(p.warn, p.text, 0.5), light * warm * 0.9);
                clear = lerp(clear, 1.0, light);
            }
            match taken || still {
                true => put(sheet, stroke, done, colour.a(clear)),
                false => put(sheet, stroke, 1.0, colour.a(clear * chosen)),
            }
        }
    }

    /// A card for each model of `all`.
    fn draw_tiles(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        cue: Cue,
        all: &[usize],
        finds: bool,
    ) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let ((y, high), (by, fade)) = (plan.stage, (sheet.by, sheet.fade));
        let gap = if plan.narrow { 6.0 } else { 8.0 };
        let n = all.len() as f32;
        let size = ((plan.room() - (n - 1.0) * gap) / n).min(240.0);
        if cue.now && self.memory.live {
            (self.scrolls, self.rows) = (0, 1);
        }
        for (i, m) in all.iter().enumerate() {
            let Some(model) = f.models.get(*m) else { continue };
            (sheet.by, sheet.fade) = (by, fade);
            self.comes(sheet, cue, i);
            let taken = f.now == Some(*m);
            // What Enter would take has the ring.
            let next = finds && cue.now && i == self.cursor;
            let over = (self.over == Some(Click::Model(*m)) || next) && !taken;
            let chosen = self.stage.glide(("chosen", cue.number, *m), on(taken));
            let at = (plan.pad + i as f32 * (size + gap), y, size, high);
            let family = halves(model).0;
            let front = Front {
                at,
                on: chosen,
                over: over && cue.now,
                large: true,
                sign: if is_drawn(family) { family } else { &model.name },
                hit: true,
            };
            self.draw_front(sheet, s, (cue.number, *m), *m, &front);
            if next {
                let up = 2.0 * on(over);
                let at = (at.0 - 3.0, y - 3.0 - up, size + 6.0, high + 6.0 + up);
                let at = self.moved(("next", cue.number), at, GLIDE, false);
                sheet.shape(shape(at).round(12.0).edge(p.strong.a(1.0)).z(6));
            } else if taken && !finds && cue.now && self.row == Row::Model {
                self.ring(sheet, p, at, 9.0);
            }
        }
        (sheet.by, sheet.fade) = (by, fade);
    }

    /// The models of `all` as cells in rows.
    fn draw_grid(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        cue: Cue,
        all: &[usize],
        finds: bool,
    ) {
        const GAP: f32 = 6.0;
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let ((y, high), beside) = (plan.stage, columns(plan.narrow));
        if all.is_empty() {
            let at = (plan.pad, y + high / 2.0 - 9.0);
            let words = text("Nothing found", at, (13.0, 18.0), p.faint.a(1.0));
            return sheet.text(words.wide(plan.room()).align(TextAlign::Center));
        }
        // Few have room for a line of their own.
        let two = all.len() <= beside * 2;
        let low = if plan.narrow { 29.0 } else { 32.0 };
        let goal = if two { (high - GAP) / 2.0 } else { low };
        let tall = self.stage.glide(("cell high", cue.number), goal);
        let fit = if two { 2 } else { ((high + 5.0) / (low + 4.6)) as usize }.max(2);
        let pitch = if two { tall + GAP } else { (high - tall) / (fit - 1) as f32 };
        let rows = all.len().div_ceil(beside);
        let bar = if rows > fit { 8.0 } else { 0.0 };
        let size = (plan.room() - (beside - 1) as f32 * GAP - bar) / beside as f32;
        if cue.now && self.memory.live {
            (self.scrolls, self.rows) = (rows.saturating_sub(fit), fit);
            self.scroll = self.scroll.min(self.scrolls);
        }
        let scroll = self.stage.glide(("cells", cue.number), self.scroll as f32);
        let from_row = (scroll - 1.0).max(0.0) as usize;
        let to_row = (scroll + fit as f32 + 1.0).ceil() as usize;
        let shown = from_row * beside..(to_row * beside).min(all.len());
        let find = f.find.split_whitespace().next().unwrap_or_default().to_lowercase();
        let (mut plate, mut pointed, mut next) = (None, None, None);
        for i in shown.clone() {
            let (m, row) = (all[i], (i / beside) as f32);
            let Some(model) = f.models.get(m) else { continue };
            let key = (cue.number, m);
            let x = plan.pad + (i % beside) as f32 * (size + GAP);
            let x = self.stage.glide(("cell x", key), x);
            let down = self.stage.glide(("cell y", key), row * pitch);
            let hidden = (scroll - row).max(row - scroll - (fit - 1) as f32).max(0.0);
            let late = (i - shown.start).min(11) as f32 * 9.0;
            let there = self.stage.go(("cell", key), 1.0, FADE, from(0.0).after(late));
            let seen = part(1.0 - hidden / 0.75) * there;
            if seen < 0.02 {
                continue;
            }
            let at = (x, y + down - scroll * pitch, size, tall);
            let taken = f.now == Some(m);
            let over = cue.now && self.over == Some(Click::Model(m));
            let ringed = cue.now && i == self.cursor && (finds || self.by_keys);
            if taken {
                plate = Some(at);
            } else if over {
                pointed = Some(at);
            }
            if ringed {
                next = Some(at);
            }
            let rim = Paints::rim_of(p.ink, if p.dark { 0.03 } else { 0.06 });
            let cell = shape(at).round(8.0).flat(p.rest.a(1.0)).shadows(vec![rim]);
            sheet.shape(cell.fade(seen));
            if seen > 0.6 {
                self.hit(sheet, at, 1, Click::Model(m));
            }
            self.draw_cell(sheet, s, (m, model), at, (taken || over || ringed, seen), &find);
        }
        self.veil(sheet, p, ("cell over", cue.number), pointed, 1.0, (7.0, 2));
        if let Some(goal) = plate {
            let at = self.moved(("cell plate", cue.number), goal, GLIDE, false);
            let past = (y - at.1).max(at.1 - y - (fit - 1) as f32 * pitch).max(0.0);
            self.plate(sheet, p, at, part(1.0 - past / pitch * 1.4), (7.0, 2));
        }
        if let Some(goal) = next {
            let at = self.moved(("next", cue.number), goal, GLIDE, false);
            sheet.shape(shape(at).round(7.0).edge(p.strong.a(1.0)).z(3));
        }
        if rows > fit {
            let thumb = (high * fit as f32 / rows as f32).max(22.0);
            let down = (high - thumb) * part(scroll / (rows - fit) as f32);
            let at = (plan.wide - plan.pad - 3.0, y + down, 3.0, thumb);
            sheet.shape(shape(at).round(1.5).flat(p.strong.a(0.8)).z(5));
        }
    }

    /// What a cell says: the name with the letters that were found, who serves it, or its line.
    fn draw_cell(
        &mut self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        (m, model): (usize, &Model),
        (x, y, w, h): Rect,
        (lit, seen): (bool, f32),
        find: &str,
    ) {
        let (p, f) = (&s.p, s.facts);
        let (name, from) = served(model);
        let leads = || f.families.iter().any(|x| x.models.len() > 1 && x.models[0] == m);
        let from = match from {
            None if leads() => "newest",
            from => from.unwrap_or_default(),
        };
        let tag = wide(from, 11.0, false, s.window).min(w * 0.4);
        let line = part((h - 44.0) / 20.0) * on(!model.about.is_empty());
        let up = 9.0 * line;
        if line > 0.02 {
            let colour = if lit { p.dim } else { p.faint };
            let at = (x + 11.0, y + h / 2.0 + 3.0);
            let words = text(line_of(&model.about), at, (12.0, 16.0), colour.a(1.0));
            sheet.text(words.wide(w - 20.0).fade(seen * line));
        }
        let colour = if lit { p.text } else { mix(p.dim, p.text, 0.35) }.a(1.0);
        let look = |len: usize, colour: Hsla, bold: bool| Look { len, colour, bold, under: None };
        // Letters whose small form is longer than they are would move the place.
        let place = name.to_lowercase().find(find).filter(|_| !find.is_empty() && name.is_ascii());
        let looks = match place {
            Some(at) => vec![
                look(at, colour, false),
                look(find.len(), p.text.a(1.0), true),
                look(name.len() - at - find.len(), colour, false),
            ],
            None => vec![look(name.len(), colour, false)],
        };
        let looks = looks.into_iter().filter(|look| look.len > 0).collect();
        let room = w - 24.0 - if from.is_empty() { 0.0 } else { tag + 8.0 };
        self.notes_cut(m, wide(name, 13.0, false, s.window) > room);
        let at = (x + 11.0, y + h / 2.0 - 9.0 - up);
        let words = text(name.to_owned(), at, (13.0, 18.0), colour).looks(looks);
        sheet.text(words.wide(room).fade(seen));
        if !from.is_empty() {
            let at = (x + w - 11.0 - tag, y + h / 2.0 - 7.5 - up);
            let from = text(from.to_owned(), at, (11.0, 16.0), p.faint.a(1.0));
            sheet.text(from.wide(tag + 1.0).fade(seen));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN another family is opened THEN the cards and the drawer still end at the margin, in a
    /// card of any width; without room for them they are cells.
    #[test]
    fn the_families_always_fill_the_row() {
        let counts = [6, 3, 3, 2];
        for (room, narrow) in [(636.0, false), (500.0, false), (376.0, true)] {
            for open in 0..counts.len() {
                let d = decks(room, &counts, open, narrow).unwrap();
                let closed: f32 = d.edges.iter().sum::<f32>() - d.edges[open];
                let all = 4.0 * d.card + 3.0 * d.gap + closed + d.lead + d.drawer;
                assert!((all - room).abs() < 0.01, "{room} {open}: {all}");
                assert!(d.drawer >= 84.0, "{d:?}");
            }
        }
        assert_eq!(decks(636.0, &counts, 0, false).unwrap().card, 114.0);
        assert_eq!(decks(280.0, &counts, 0, true), None);
        assert_eq!(decks(636.0, &[], 0, false), None);
        assert_eq!(decks(636.0, &[7], 0, false).unwrap().card, 200.0);
    }

    /// WHEN a model's line has its price THEN the card leaves that to the last line.
    #[test]
    fn a_card_says_no_price() {
        let about = "For complex work \u{b7} $5/$25 per Mtok";
        assert_eq!(line_of(about), "For complex work");
        assert_eq!(line_of("Fast \u{b7} Small"), "Fast, Small");
    }

    #[test]
    fn every_sign_fits_its_field() {
        for family in ["Opus", "Fable", "Sonnet", "Haiku", "GPT mini", "Kimi K3", "o3"] {
            let all = sign(family);
            assert!(all.len() >= 8, "{family}");
            for (x, y, wide, _) in all {
                let fits = x >= 0.0 && wide > 0.0 && x + wide <= 64.5 && y <= 36.0;
                assert!(fits, "{family} {x} {y} {wide}");
            }
        }
    }
}
