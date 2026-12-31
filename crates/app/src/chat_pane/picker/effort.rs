//! How hard the model thinks, as a field of strokes with a knob on it, and Ultracode, which splits
//! each stroke into the many that work at once.

use gpui::{TextAlign, px};

use super::draw::{CODE, KEY, OUT, Plan, Scenery, letters, on};
use super::{Click, Picker, Row, effort_words};
use crate::chat_pane::stage::{
    FADE, How, KNOB, LIFT, Paints, Pull, Rect, Sheet, Spring, dice, from, lerp, mix, part, shape,
    smooth, text, wide,
};

/// The knob while the pointer has it: a little behind, so it pushes a wave.
const DRAGGED: Pull = (1400.0, 70.0);
/// From one stroke of the effort to the next.
const PITCH: f32 = 6.0;
/// The pieces of a stroke under Ultracode, the gap between them, and how fast a light runs through
/// each row of them, in px a millisecond.
const LANES: usize = 5;
const LANE_GAP: f32 = 4.0;
const LANE_SPEED: [f32; LANES] = [0.082, 0.121, 0.064, 0.146, 0.097];
/// How fast the wave of Ultracode goes through the strokes, and how fast it goes back.
const WAVE: f32 = 1.55;
const EBB: f32 = 2.6;
const NO_LEVELS: &str = "No effort levels for this model";

/// Where the `n` levels stand in a field from `left`, `wide`; `ends`: half of the first and of the
/// last name, which stand under them.
fn stops(left: f32, wide: f32, n: usize, ends: (f32, f32)) -> Vec<f32> {
    let (first, last) = (ends.0.max(12.0), (ends.1 + 1.0).max(12.0));
    let step = (wide - first - last).max(0.0) / n.saturating_sub(1).max(1) as f32;
    (0..n).map(|i| left + first + i as f32 * step).collect()
}

/// A stroke of the effort.
pub(super) struct Column {
    high: Spring,
    /// How far it is split into its pieces.
    split: Spring,
    /// How much it still glows from the wave.
    heat: f32,
    hit: bool,
}

impl Picker {
    pub(super) fn draw_effort(&mut self, sheet: &mut Sheet<Click>, s: &Scenery) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        let home = self.stage.fade("home", f.known);
        if home < 0.01 || f.families.is_empty() {
            return;
        }
        sheet.fade *= home;
        let (ultra, n, quick) = (f.ultra, f.levels.len(), self.comes_out());
        let (top, tall) = plan.strokes;
        let key = plan.key(wide(CODE, 12.0, true, s.window));
        let offers = self.stage.glide("key room", on(f.offers));
        let beside = if plan.narrow { 0.0 } else { offers * (KEY.0 + 18.0) };
        let (left, field) = (plan.pad, plan.room() - beside);
        let half = |at: usize| {
            let name = f.levels.get(at).map(|level| effort_words(level)).unwrap_or_default();
            wide(&name, 12.0, false, s.window) / 2.0
        };
        let all = stops(left, field, n, (half(0), half(n.saturating_sub(1))));
        let first = all.first().copied().unwrap_or(left + 12.0);
        let last = all.last().copied().unwrap_or(first);

        // The knob: at its level, or a little behind the pointer that has it.
        let pointer = self.pointer.unwrap_or(first);
        let held = !ultra && self.drag.as_ref().is_some_and(|drag| drag.moved);
        self.memory.beyond = match held && f.can {
            true => smooth(0.0, super::CATCHES, pointer - last),
            false => 0.0,
        };
        let goal = match f.level.and_then(|at| all.get(at)) {
            _ if held && n > 0 => pointer.max(first).min(last) + self.memory.beyond * 9.0,
            Some(stop) => *stop,
            None => self.memory.knob.unwrap_or(first),
        };
        self.memory.knob = Some(goal);
        let how = from(first).after(if quick { 70.0 } else { 0.0 });
        let knob = self.stage.go("knob", goal, if held { DRAGGED } else { KNOB }, how);
        let speed = self.stage.at("knob").map_or(0.0, |(_, speed)| speed);
        let known = self.stage.fade("levels", f.level.is_some());
        if n > 0 {
            let over = if plan.narrow { 2.0 } else { 6.0 };
            let at = (left - 4.0, top - over, field + 8.0, plan.levels + 18.0 - top + over);
            self.hit(sheet, at, 5, Click::Efforts);
        }
        self.stops = all;

        self.move_strokes(
            s,
            (left, field),
            (knob, speed),
            if plan.narrow { plan.wide } else { key.0 },
        );
        self.draw_strokes(sheet, s, (left, field), (knob, known));
        if known > 0.02 {
            let grab =
                if self.drag.is_some() { 1.0 } else { 0.5 * on(self.over == Some(Click::Efforts)) };
            let grab = self.stage.go("grab", grab, LIFT, How::default());
            let beyond = if plan.narrow { 2.0 } else { 4.0 };
            let (size, high) = (4.0 + 2.0 * grab, tall + 2.0 * beyond + 2.0 * grab);
            let y = top - beyond - grab + (1.0 - known) * high;
            let at = (knob + 1.0 - size / 2.0, y, size, high * known);
            let warm = self.memory.warm;
            let colour = mix(p.accent, if p.dark { p.ink } else { p.accent }, warm * 0.92);
            let glow = 0.42 + 0.2 * grab + 0.25 * warm;
            let glow = Paints::glow(p.accent, glow, 14.0 + 8.0 * grab).spread_radius(px(2.0));
            let ground = Paints::glow(p.ground, 1.0, 0.0).spread_radius(px(3.0));
            let knob = shape(at).round(3.0).flat(colour.a(1.0)).shadows(vec![glow, ground]);
            sheet.shape(knob.fade(known).z(6));
        }
        self.draw_levels(sheet, s, n);
        let none = self.stage.fade("no levels", n == 0);
        let words = text(NO_LEVELS, (left, plan.levels), (12.0, 16.0), p.faint.a(1.0));
        sheet.text(words.wide(field).fade(none * 2.0 - 1.0));
        let (y, seen) = match plan.narrow {
            true => (key.1 + 4.0, 1.0),
            false => (top - 1.0, 1.0 - self.memory.warm * 3.0),
        };
        // The knob at the first level would stand in the word: that is beside it then.
        let long = wide("Effort", 12.0, false, s.window);
        let aside = if plan.narrow { 0.0 } else { 1.0 - part((knob - first - 2.0) / 12.0) };
        let clear = if plan.narrow { 1.0 } else { part((knob - left - long + 4.0) / 8.0) };
        for (x, fade) in [(left, clear * (1.0 - aside)), (knob + 10.0, aside)] {
            let words = text("Effort", (x, y), (12.0, 16.0), p.faint.a(1.0));
            sheet.text(words.fade(seen * fade));
        }
        self.draw_ultracode(sheet, s, key, knob);
    }

    /// The names of the levels under their stops: one that another model has not goes where it is.
    fn draw_levels(&mut self, sheet: &mut Sheet<Click>, s: &Scenery, n: usize) {
        let (p, plan, f) = (&s.p, &s.plan, s.facts);
        for (level, stop) in f.levels.iter().zip(&self.stops) {
            match self.memory.levels.iter_mut().find(|(known, _)| known == level) {
                Some(known) => known.1 = *stop,
                None => self.memory.levels.push(((*level).to_owned(), *stop)),
            }
        }
        let apart = match n {
            0 | 1 => plan.room(),
            _ => self.stops[1] - self.stops[0],
        };
        for (level, x) in std::mem::take(&mut self.memory.levels) {
            let at = f.levels.iter().position(|known| *known == level);
            let there = self.stage.fade(("level", &level), at.is_some());
            let middle = self.stage.glide(("level x", &level), x);
            if at.is_none() && there < 0.02 {
                continue;
            }
            let lit = self.stage.fade(("level lit", &level), at.is_some() && at == f.level);
            let name = effort_words(&level);
            let size = (wide(&name, 12.0, false, s.window) + 6.0).min(apart.max(30.0));
            let at = (middle + 1.0 - size / 2.0, plan.levels);
            let words = text(name, at, (12.0, 16.0), mix(p.dim, p.text, lit).a(1.0));
            sheet.text(words.wide(size).align(TextAlign::Center).fade(there));
            self.memory.levels.push((level, x));
        }
    }

    /// Every stroke has a spring of its own: the knob pushes a wave before it, and Ultracode sends
    /// one through all of them from `key` on.
    fn move_strokes(
        &mut self,
        s: &Scenery,
        (left, field): (f32, f32),
        (knob, speed): (f32, f32),
        key: f32,
    ) {
        let (plan, f) = (&s.plan, s.facts);
        let (still, secs, n) = (self.stage.still, self.memory.secs, f.levels.len());
        let count = (plan.room() / PITCH).max(0.0) as usize + 1;
        let fresh = || Column {
            high: Spring::new(2.0, (460.0, 27.0)),
            split: Spring::new(on(f.ultra), (300.0, 26.0)),
            heat: 0.0,
            hit: f.ultra,
        };
        self.memory.columns.resize_with(count, fresh);
        let opened = self.since(self.memory.opened, 360.0);
        let (lit, dark) =
            (self.since(self.memory.lit_at, 0.0), self.since(self.memory.dark_at, 0.0));
        let near = if self.over == Some(Click::Efforts) || self.drag.is_some() { 4.0 } else { 1.5 };
        let mut moves = false;
        for (i, column) in self.memory.columns.iter_mut().enumerate() {
            let x = left + i as f32 * PITCH;
            let far = x - knob;
            if f.ultra && !column.hit && (still || lit >= 30.0 + (key - x).max(0.0) / WAVE) {
                (column.hit, column.heat) = (true, 1.0);
                column.high.speed += 430.0;
            } else if !f.ultra && column.hit && (still || dark >= far.abs() / EBB) {
                column.hit = false;
            }
            let (tall, along) = (plan.strokes.1, part((x - left) / field.max(1.0)));
            let goal = if !self.open || opened < 60.0 + i as f32 * 2.4 && !still {
                2.0
            } else if column.hit {
                tall
            } else if n > 0 {
                let bow = part(speed.abs() / 1400.0) * 9.0 * (-far * far / 900.0).exp();
                7.0 + (tall - 7.0) * along.powf(1.3) + near * (-far * far / 500.0).exp() + bow
            } else {
                2.0
            };
            if still {
                column.high.set(goal);
                column.split.set(on(column.hit));
                column.heat = 0.0;
                continue;
            }
            (column.high.to, column.split.to) = (goal, on(column.hit));
            column.high.run(secs);
            column.split.run(secs);
            column.heat *= (-secs / 0.24).exp();
            if column.heat < 0.004 {
                column.heat = 0.0;
            }
            moves |= !column.high.rests() || !column.split.rests() || column.heat > 0.0;
            moves |= column.hit != f.ultra;
        }
        self.memory.busy |= moves;
    }

    fn draw_strokes(
        &self,
        sheet: &mut Sheet<Click>,
        s: &Scenery,
        (left, field): (f32, f32),
        (knob, known): (f32, f32),
    ) {
        let (p, plan, still) = (&s.p, &s.plan, self.stage.still);
        let (foot, right) = (plan.strokes.0 + plan.strokes.1, left + field);
        let (warm, pulse) = (self.memory.warm, self.memory.pulse);
        if warm > 0.02 {
            let glow = if p.dark { 0.15 } else { 0.10 } * warm + 0.2 * pulse;
            let glow = Paints::glow(p.accent, glow, 46.0).spread_radius(px(16.0));
            let at = (left + 40.0, foot - 6.0, (field - 80.0).max(1.0), 1.0);
            sheet.shape(shape(at).round(1.0).shadows(vec![glow]).z(0));
        }
        let hues = [0.62, 0.48, 0.34, 0.18, 0.04].map(|part| mix(p.accent, p.warn, part));
        let span = f64::from(field) + 130.0;
        for (i, column) in self.memory.columns.iter().enumerate() {
            let x = left + i as f32 * PITCH;
            // Where the field ends the strokes do.
            let seen = part((right - x - 1.0) / 4.0);
            if seen <= 0.0 {
                continue;
            }
            let high = column.high.now.max(2.0);
            let lit = part((knob - x + 1.0) / 3.0) * known;
            let along = (x - left) / field;
            let behind = mix(p.ground, p.strong, 0.62);
            let colour = mix(behind, mix(p.dim, p.text, 0.25 + 0.75 * along), lit);
            let colour = mix(colour, p.accent, lit * (-(knob - x).max(0.0) / 30.0).exp() * 0.95);
            if column.split.now < 0.03 {
                let colour = mix(colour, mix(p.accent, p.warn, 0.35), column.heat);
                sheet.stroke((x, foot - high, 2.0, high), colour.a(seen), 5);
                continue;
            }
            let gap = LANE_GAP * column.split.now.clamp(0.0, 1.25);
            let piece = (high - gap * (LANES - 1) as f32) / LANES as f32;
            let split = part(column.split.now);
            for (lane, hue) in hues.iter().enumerate() {
                let (light, head) = if still {
                    (dice((i * 5 + lane) as f32) * 0.7, 0.0)
                } else {
                    self.light_in(lane, x - left, span)
                };
                let base = mix(p.ground, *hue, if p.dark { 0.30 } else { 0.36 });
                let bright = if p.dark { mix(p.warn, p.ink, 0.75) } else { p.accent };
                let own = mix(mix(base, *hue, light), bright, light.powi(5) * 0.8);
                let hot = match p.dark {
                    true => mix(mix(p.accent, p.warn, 0.45), p.ink, column.heat * 2.2 - 1.35),
                    false => p.accent,
                };
                let own = mix(own, hot, column.heat * 1.15);
                let y = foot - high + lane as f32 * (piece + gap);
                if head > 0.1 && split > 0.5 {
                    let wide = shape((x - 3.0, y - 3.0, 8.0, piece + 6.0)).round(4.0);
                    sheet.shape(wide.flat(hue.a(0.14 * head * seen)).z(5));
                    let close = shape((x - 1.5, y - 1.5, 5.0, piece + 3.0)).round(2.5);
                    sheet.shape(close.flat(hue.a(0.30 * head * seen)).z(5));
                }
                let more = head * 1.6 * split;
                let warmed = mix(colour, mix(p.accent, p.warn, 0.4), column.heat * 1.4);
                let at =
                    (x - more * 0.2, y - more / 2.0, 2.0 + more * 0.4, (piece + more).max(1.0));
                sheet.stroke(at, mix(warmed, own, split).a(seen), 5);
            }
        }
    }

    /// How bright the lights that run through `lane` make the piece at `x`, and how much it is the
    /// head of one.
    fn light_in(&self, lane: usize, x: f32, span: f64) -> (f32, f32) {
        let (mut light, mut head) = (0.0, 0.0);
        for run in 0..3_usize {
            let ahead = lane as f64 * 131.0
                + run as f64 * span * (0.33 + 0.045 * ((lane * 2 + run) % 3) as f64);
            let at = (self.stage.time * f64::from(LANE_SPEED[lane]) + ahead) % span;
            let far = at as f32 - 24.0 - x;
            let long = 40.0 + ((lane * 7 + run * 5) % 4) as f32 * 11.0;
            let here = if far >= 0.0 { (-far / long).exp() } else { (-far * far / 10.0).exp() };
            if here > light {
                light = here;
                head = part(1.0 - far.abs() / 6.0);
            }
        }
        (light, head)
    }

    /// The key of Ultracode: quiet until it is on, then the warmest thing on the card.
    fn draw_ultracode(&mut self, sheet: &mut Sheet<Click>, s: &Scenery, key: Rect, knob: f32) {
        let (p, plan, f, still) = (&s.p, &s.plan, s.facts, self.stage.still);
        let (ultra, narrow, n) = (f.ultra, plan.narrow, f.levels.len());
        if self.row == Row::Effort && n > 0 && !(ultra && !narrow) {
            let (top, tall) = plan.strokes;
            let over = if narrow { 4.0 } else { 6.0 };
            self.ring(sheet, p, (knob - 5.0, top - over, 12.0, tall + 2.0 * over), 4.0);
        }
        let there =
            self.stage.go("key", on(f.offers), if f.offers { FADE } else { OUT }, How::default());
        if there < 0.02 {
            return;
        }
        let off = self.stage.fade("key off", !f.can);
        let over = f.can && (self.over == Some(Click::Ultracode) || self.memory.beyond > 0.3);
        let over = self.stage.go("key over", on(over), LIFT, How::default());
        let (warm, pulse) = (part(self.memory.warm), self.memory.pulse);
        let fade = there * lerp(1.0, 0.45, off);
        let (x, w, h) = (key.0 + (1.0 - there) * 20.0, key.2, key.3);
        let y = key.1 - over * 2.0 * (1.0 - warm);

        // Once after the card opened it shows what it does.
        let hint = match !ultra && f.can && !still && self.open {
            true => part((self.since(self.memory.opened, 1420.0) - 520.0) / 900.0),
            false => 0.0,
        };
        let hint = if hint < 1.0 { hint } else { 0.0 };
        let amber = mix(p.accent, p.warn, 0.45);
        let rest = match p.dark {
            true => mix(p.rest, p.active, 0.6 * over),
            false => mix(p.rest, p.elev, over),
        };
        let (top, foot) = match p.dark {
            true => (mix(p.ground, amber, 0.25), mix(p.ground, p.accent, 0.06)),
            false => (mix(p.plate.0, p.accent, 0.05), mix(p.plate.1, amber, 0.16)),
        };
        let top = mix(mix(rest, top, warm), amber, pulse * 0.55);
        let foot = mix(mix(rest, foot, warm), p.accent, pulse * 0.55);
        let lifted = warm.max(0.45 * over);
        let mut shadows = if lifted > 0.01 { p.under_tile(lifted) } else { vec![p.rim()] };
        if warm + pulse > 0.02 {
            let (rim, glow) = if p.dark { (0.50, 0.30) } else { (0.45, 0.14) };
            shadows.push(Paints::rim_of(amber, rim * warm + 0.5 * pulse));
            let glow = glow * warm + 0.45 * pulse;
            shadows.push(Paints::glow(p.accent, glow, 22.0 + 26.0 * pulse));
        }
        let round = if narrow { 8.0 } else { 10.0 };
        let tile = shape((x, y, w, h)).round(round).down(top.a(1.0), foot.a(1.0));
        sheet.shape(tile.shadows(shadows).fade(fade).z(4));
        let light = warm.max(0.4 * over) * fade;
        self.lamp(sheet, p, (x, y, w, h), light, (10.0, 4), mix(p.ink, p.warn, 0.5 * warm));
        self.hit(sheet, key, 4, Click::Ultracode);
        if self.row == Row::Effort && ultra && !narrow {
            self.ring(sheet, p, key, 10.0);
        }

        // Four strokes, and what becomes of them: many.
        let time = self.stage.time;
        let (left, down) = if narrow { (x + 11.0, y + 6.5) } else { (x + w - 31.0, y + 13.0) };
        let split = part(warm + over * 0.6 + (std::f32::consts::PI * hint).sin().powi(2));
        let (gap, tall, step) = if narrow { (2.5, 12.0, 4.0) } else { (3.0, 16.0, 5.0) };
        let piece = (tall - gap * split * 2.0) / 3.0;
        let alive = !still && (warm > 0.5 || over > 0.1);
        self.memory.busy |= alive;
        for i in 0..4_u8 {
            for j in 0..3_u8 {
                let (i, j) = (f32::from(i), f32::from(j));
                let turn = if alive { (time * 0.006 % std::f64::consts::TAU) as f32 } else { 0.0 };
                let wave = (turn + i * 1.3 + j * 2.1).sin() * 0.5 + 0.5;
                let quiet = mix(p.warn, p.accent, i / 3.0);
                let quiet = mix(p.dim, quiet, if p.dark { 0.8 } else { 0.9 });
                let own = mix(p.warn, p.accent, j / 2.0);
                let own = mix(own, if p.dark { p.ink } else { own }, wave * 0.45);
                let clear = if split > 0.05 { lerp(1.0, 0.45 + 0.55 * wave, split) } else { 1.0 };
                let at = (left + i * step, down + j * (piece + gap * split), 2.0, piece);
                sheet.stroke(at, mix(quiet, own, split).a(clear * fade), 5);
            }
        }
        let lit = ((time - self.memory.lit_at) / 40.0) as f32;
        let looks = letters(
            |i| {
                let shine = match still {
                    true => 0.0,
                    false => {
                        ((time * 0.0022 - f64::from(i) * 0.42).sin() * 0.5 + 0.5).powi(3) as f32
                    }
                };
                let front = lit - i * 1.1;
                let flash = (-front * front / 6.0).exp() * on(ultra && !still && p.dark);
                let place = hint * 16.0 - 3.0 - i * 1.1;
                let hint = (-place * place / 5.0).exp() * on(hint > 0.0);
                let tint = if p.dark { 0.15 + i / 10.0 } else { i / 8.0 };
                let own = mix(mix(p.accent, p.warn, tint), p.ink, if p.dark { 0.12 } else { 0.0 });
                let colour = mix(p.text, own, (0.92 * warm).max(0.35 * over).max(hint));
                let colour = mix(colour, if p.dark { p.ink } else { p.accent }, shine * warm * 0.6);
                mix(colour, p.ink, flash).a(1.0)
            },
            true,
        );
        let (at, size) = match narrow {
            true => ((x + 31.0, y + 4.0), (12.0, 16.0)),
            false => ((x + 13.0, y + 11.0), (14.0, 20.0)),
        };
        sheet.text(text(CODE, at, size, p.text.a(1.0)).looks(looks).fade(fade).z(5));
        if !narrow {
            let words = if ultra { "On, many agents" } else { "Many agents at once" };
            let colour = mix(p.dim, if p.dark { mix(p.warn, p.text, 0.45) } else { p.text }, warm);
            let words = text(words, (x + 13.0, y + 35.0), (12.0, 16.0), colour.a(1.0));
            self.stage.turn("key says", words.fade(fade).z(5), 8.0, ultra, sheet);
        }
    }

    /// What Ultracode sets off when it goes on: sparks from the strokes the wave runs through, and
    /// two lights from its key around the card's edge. And the light the card opens with.
    pub(super) fn draw_light(&mut self, sheet: &mut Sheet<Click>, s: &Scenery) {
        if self.stage.still {
            return;
        }
        let (p, plan) = (&s.p, &s.plan);
        let ago = self.since(self.memory.lit_at, 1300.0);
        let opened = self.since(self.memory.opened, 700.0);
        let key = plan.key(wide(CODE, 12.0, true, s.window));
        if s.facts.ultra && s.facts.known && ago < 1300.0 {
            self.draw_sparks(sheet, s, ago, if plan.narrow { plan.wide } else { key.0 });
            let middle = key.1 + if plan.narrow { 12.0 } else { 32.0 };
            draw_edge(sheet, p, plan, ago, middle);
        }
        let done = (opened - 60.0) / 620.0;
        if p.dark && self.open && done > 0.0 && done < 1.0 {
            const LONG: f32 = 200.0;
            let x = (1.0 - done) * (plan.wide + LONG * 2.0) - LONG;
            let light = 0.42 * (std::f32::consts::PI * done).sin();
            let (dark, bright) = (p.ink.a(0.0), p.ink.a(light));
            let tail = shape((x - LONG * 0.35, 0.0, LONG * 0.35, 1.0)).along(dark, bright);
            sheet.shape(tail.z(6));
            sheet.shape(shape((x, 0.0, LONG, 1.0)).along(bright, dark).z(6));
        }
    }

    fn draw_sparks(&self, sheet: &mut Sheet<Click>, s: &Scenery, ago: f32, key: f32) {
        let (p, plan) = (&s.p, &s.plan);
        let models = plan.stage.0 + plan.stage.1 - 12.0;
        let right = self.stops.last().copied().unwrap_or(plan.pad) + 12.0;
        for i in (0..self.memory.columns.len()).filter(|i| dice(*i as f32) <= 0.55) {
            let i = i as f32;
            let x = plan.pad + i * PITCH;
            let begins = 30.0 + (key - x).max(0.0) / WAVE + dice(i + 9.0) * 60.0;
            let (secs, lasts) = ((ago - begins) / 1000.0, 0.30 + dice(i + 3.0) * 0.34);
            if x > right || secs < 0.0 || secs > lasts {
                continue;
            }
            let y =
                plan.strokes.0 - 4.0 - (60.0 + dice(i + 5.0) * 90.0) * secs + 90.0 * secs * secs;
            let clear = (1.0 - secs / lasts) * part((y - models) / 12.0);
            let colour = mix(p.accent, p.warn, dice(i + 2.0));
            let colour = mix(colour, if p.dark { p.ink } else { p.accent }, clear * clear * 0.5);
            let at = (x + (dice(i + 7.0) - 0.6) * 70.0 * secs, y, 2.0, 3.0 + 5.0 * dice(i + 1.0));
            sheet.stroke(at, colour.a(clear * 0.95), 5);
        }
    }
}

/// Two lights that leave the key at `middle` and run around the card's edge, one up, one down,
/// until they meet at its left. `ago`: how long Ultracode is on.
fn draw_edge(sheet: &mut Sheet<Click>, p: &Paints, plan: &Plan, ago: f32, middle: f32) {
    if !(40.0..1050.0).contains(&ago) {
        return;
    }
    const ROUND: f32 = 12.0;
    const TAIL: f32 = 170.0;
    let (w, h) = (plan.wide - 1.0, plan.high - 1.0);
    let arc = ROUND * std::f32::consts::FRAC_PI_2;
    let half = w + h - 4.0 * ROUND + 2.0 * arc;
    // A place on the edge, `far` along it from the middle of the key.
    let place = |mut far: f32, up: bool| {
        let first = if up { middle } else { h - middle } - ROUND;
        let y = |y: f32| if up { y } else { h - y };
        if far <= first {
            return (w, if up { middle - far } else { middle + far });
        }
        far -= first;
        if far < arc {
            let turn = far / ROUND;
            return (w - ROUND + ROUND * turn.cos(), y(ROUND - ROUND * turn.sin()));
        }
        far -= arc;
        if far < w - 2.0 * ROUND {
            return (w - ROUND - far, y(0.0));
        }
        far -= w - 2.0 * ROUND;
        if far < arc {
            let turn = far / ROUND;
            return (ROUND - ROUND * turn.sin(), y(ROUND - ROUND * turn.cos()));
        }
        (0.0, y(ROUND + far - arc))
    };
    let bright = if p.dark { p.ink } else { p.accent };
    let done = part((ago - 40.0) / 820.0);
    let (head, fade) = (smooth(0.0, 1.0, done) * half, 1.0 - smooth(860.0, 1050.0, ago));
    for up in [true, false] {
        if done < 1.0 {
            let (x, y) = place(head, up);
            let glow = Paints::glow(p.accent, 0.75, 16.0).spread_radius(px(4.0));
            let light = shape((x - 1.5, y - 1.5, 3.0, 3.0)).round(2.0);
            let light = light.flat(mix(p.warn, bright, 0.6).a(1.0)).shadows(vec![glow]);
            sheet.shape(light.fade(fade).z(6));
        }
        for i in 0..(TAIL / 2.0) as u16 {
            let back = f32::from(i) * 2.0;
            if back > head {
                break;
            }
            let (x, y) = place(head - back, up);
            let left = 1.0 - back / TAIL;
            let colour = mix(p.accent, p.warn, 0.45 + 0.4 * left);
            let colour = mix(colour, bright, 0.7 * part(1.0 - f32::from(i) / 8.0));
            sheet.stroke((x - 1.0, y - 1.0, 2.0, 2.0), colour.a(left.powf(1.6) * fade), 6);
        }
    }
    if done >= 1.0 {
        let (x, y) = place(half, true);
        let glow = Paints::glow(p.accent, 0.7 * fade, 22.0).spread_radius(px(4.0));
        let light = shape((x - 1.0, y - 14.0, 3.0, 28.0)).round(2.0);
        let light = light.flat(mix(p.warn, bright, 0.4).a(1.0)).shadows(vec![glow]);
        sheet.shape(light.fade(fade).z(6));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_levels_stand_over_their_names() {
        let all = stops(12.0, 470.0, 5, (11.0, 12.0));
        assert_eq!((all[0], all[4]), (24.0, 469.0));
        assert_eq!(all.len(), 5);
        assert!(stops(12.0, 470.0, 0, (0.0, 0.0)).is_empty());
        assert_eq!(stops(12.0, 470.0, 1, (0.0, 0.0)), [24.0]);
    }
}
