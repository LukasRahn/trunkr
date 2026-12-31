//! The light of a project that comes into the list, painted over the window: strokes that the wave
//! through the row sets up, two lights that draw the box around it, sparks that fly off where they
//! pass, the glow of the neighbours as the wave rolls through them, and at last the tab and its pane,
//! which take the colour up. It begins in the theme's accent and ends in the project's own colour.

use gpui::{Canvas, Hsla};

use super::*;
use crate::chat_pane::stage::light::{Edge, Spark};
use crate::chat_pane::stage::{
    Ink, Paints, Rect, Shape, Sheet, arrives, dice, mix, part, shape, text,
};

/// From one stroke of the row to the next, and how fast the wave goes through them, in px a ms.
const PITCH: f32 = 6.0;
const WAVE: f32 = 1.5;
/// How far the colour behind it takes to come up.
const SOFT: f32 = 46.0;
/// When the two lights set out around the box, and how long they run.
const RUNS_AT: f32 = 180.0;
const RUNS: f32 = 400.0;
/// How many sparks they strike.
const SPARKS: u8 = 40;
/// And how many as they meet.
const MEET: u8 = 16;
/// When the tab takes the colour up: once the box stands, or at once where the list is not shown.
const REACHES: f32 = 470.0;
const REACHES_ALONE: f32 = 60.0;
/// How fast that goes along the tabs, and along the pane under them.
const SWEEP: f32 = 2.4;
const SWEEPS: f32 = 720.0;

/// The strokes in the row, each on a spring of its own.
pub(super) struct Strokes(Vec<Stroke>);

struct Stroke {
    high: Spring,
    heat: f32,
    hit: bool,
}

impl Strokes {
    pub(super) fn new(wide: f32) -> Strokes {
        let stroke = |_| Stroke { high: Spring::new(0.0, (460.0, 27.0)), heat: 0.0, hit: false };
        Strokes((0..(wide / PITCH) as usize).map(stroke).collect())
    }

    /// `time` ms after the wave began at the left.
    pub(super) fn step(&mut self, time: f32, secs: f32) {
        for (i, stroke) in self.0.iter_mut().enumerate() {
            let x = i as f32 * PITCH;
            if !stroke.hit && time >= x / WAVE {
                (stroke.hit, stroke.heat) = (true, 1.0);
                stroke.high.speed += 300.0;
            }
            // Once the box stands they sink back, from the left as they came.
            let up = stroke.hit && time < LANDS - 90.0 + x / WAVE / 2.0;
            stroke.high.to = if up { 5.0 + 9.0 * dice(i as f32) } else { 0.0 };
            stroke.high.run(secs);
            stroke.heat *= (-secs / 0.24).exp();
        }
    }
}

/// The colour on its way along the tabs and the pane.
pub(super) struct Ripple {
    project: String,
    own: trunkr_core::chrome::Rgba,
    waits: f32,
    beat: Beat,
    time: f32,
}

impl Ripple {
    /// For `project`; `seen`: it comes out of the list, where its box stands first.
    pub(super) fn new(project: &Project, seen: bool) -> Ripple {
        let waits = if seen { REACHES } else { REACHES_ALONE };
        let own = project_picture::tile(&project.name).0;
        Ripple { project: project.id.clone(), own, waits, beat: Beat::default(), time: 0.0 }
    }
}

/// What the light is painted with: the theme's materials, and the project's own colour.
struct Lamp {
    p: Paints,
    own: Ink,
}

impl Lamp {
    fn of(own: trunkr_core::chrome::Rgba, t: &ChromeTheme) -> Lamp {
        Lamp { p: Paints::of(t), own: own.visible_on(t.bg).into() }
    }

    /// From the accent to the project's own colour.
    fn on_the_way(&self, p: f32) -> Ink {
        mix(self.p.accent, self.own, p)
    }
}

impl Workspace {
    /// One frame further with a project that comes, and the light of it over the window; it asks for
    /// the next frame.
    pub(in crate::workspace) fn arrival_light(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let waits = self.step_arrival(cx);
        let drawn = &self.sidebar.arrivals;
        let (mut on_list, mut sheet): (Sheet<()>, Sheet<()>) = Default::default();
        let t = chrome(cx);
        if let Some(arrival) = drawn.now.borrow().as_ref() {
            self.light_box((&mut on_list, &mut sheet), arrival, t);
        }
        if !waits {
            self.light_tab(&mut sheet, t, cx);
        }
        if drawn.now.borrow().is_none() && drawn.ripple.borrow().is_none() {
            return None;
        }
        let next = |_: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            window.request_animation_frame()
        };
        let next = (!waits).then(|| gpui::canvas(|_, _, _| (), next).absolute().size_0());
        let over = div().absolute().top_0().left_0().size_full();
        // The list is laid out after this: it is shorter by a few px in each frame, and scrolled to its
        // end it moves by as much.
        let shown = rect(self.sidebar.scroll.bounds());
        let on_list = on_list.paint_on(drawn.list.clone(), shown).absolute().top_0().left_0();
        Some(over.child(on_list.size_full()).child(sheet.paint().size_full()).children(next))
    }

    /// The light of the box that comes, which goes with the list, and the sparks that fly off it.
    fn light_box(
        &self,
        (sheet, free): (&mut Sheet<()>, &mut Sheet<()>),
        arrival: &Arrival,
        t: &ChromeTheme,
    ) {
        let list = self.sidebar.arrivals.list.get();
        let shown = rect(self.sidebar.scroll.bounds());
        let lamp = Lamp::of(project_picture::tile(&arrival.name).0, t);
        let (x, y) = (f32::from(list.left()), f32::from(list.top()));
        let Some(goal) = arrival.goal(1, list) else { return };
        let own = arrival.from.as_ref().and_then(|from| {
            let index = self.tab_index_of_pane(from.first)?;
            self.panes_in_tab(index).iter().position(|&id| id == from.first)
        });
        let own_y = own_y(own.unwrap_or(0));
        let (at, top) = arrival.now(goal, own_y);
        let card = At { y: at.y - RISE * arrival.lift.now.clamp(0.0, 1.0), ..at };
        let top = top + card.y - at.y;
        (sheet.by, sheet.clip) = ((x, y), Some(shown));
        light_edge(sheet, arrival, &lamp, card);
        if let Some(from) = &arrival.from {
            fly_name(sheet, arrival, &lamp, t, (from.row, goal), top, own_y);
        }
        // The sparks fly over whatever is beside the list.
        free.by = (x, y);
        throw_sparks(free, arrival, &lamp, card);
        free.by = (0.0, 0.0);
    }

    /// The tab in front and the top of its pane, as the colour gets there.
    fn light_tab(&self, sheet: &mut Sheet<()>, t: &ChromeTheme, cx: &App) {
        let mut ripple = self.sidebar.arrivals.ripple.borrow_mut();
        let Some(now) = ripple.as_mut() else { return };
        let pace = motion::ms(cx, 1000) as f32 / 1000.0;
        if pace == 0.0 {
            return drop(ripple.take());
        }
        now.time += now.beat.passed(true) / pace * 1000.0;
        let run = now.time - now.waits;
        // It dies away as it goes.
        let left = 1.0 - smooth(0.35, 1.0, run / SWEEPS);
        if left <= 0.0 {
            return drop(ripple.take());
        }
        let project = |(at, _): (usize, usize)| self.projects.built.get(at);
        let front = self.spot_of_tab(self.tabs.active_index()).and_then(project);
        let front = front.is_some_and(|project| project.id == now.project);
        if run < 0.0 || !front || self.on_empty_place() || self.page.is_some() {
            return;
        }
        let lamp = Lamp::of(now.own, t);
        let bright = if lamp.p.dark { mix(lamp.own, lamp.p.ink, 0.6) } else { lamp.own };
        let strip = rect(self.strip_at.get());
        let far = run * SWEEP;
        if let Some((x, wide)) = self.front_chip() {
            let (x, tall) = (strip.0 + x, tokens::SIDE_ROW_H);
            let y = strip.1 + (strip.3 - tall) / 2.0;
            let at = |x: f32| {
                let p = part(x / wide);
                mix(lamp.own, lamp.p.accent, p).a(lerp(0.34, 0.24, p) * left)
            };
            flood(sheet, (x, y, wide, tall), tokens::RADIUS_SM, strip.0 + far - x, at, 3);
        }
        let card = self.drags.pane_bounds.get(&self.active).map(|spot| rect(spot.bounds.get()));
        let Some((x, y, wide, _)) = card else { return };
        const TAIL: f32 = 320.0;
        const FRONT: f32 = 70.0;
        let peak = far - (strip.2 * 0.05).min(60.0) - FRONT;
        let tall = crate::theme::frame(cx).header_h;
        let deep = if lamp.p.dark { 0.30 } else { 0.20 } * left;
        let clip = sheet.clip.replace((x, y, wide, tall));
        for (from, long, rises) in [(peak - TAIL, TAIL, true), (peak, FRONT, false)] {
            let at = |high: f32| shape((x + from, y, long, high));
            let light = |shape: Shape, colour: Ink, deep: f32| match rises {
                true => shape.along(colour.a(0.0), colour.a(deep)),
                false => shape.along(colour.a(deep), colour.a(0.0)),
            };
            sheet.shape(light(at(tall), lamp.own, deep).z(3));
            sheet.shape(light(at(2.0), bright, left).z(4));
        }
        sheet.clip = clip;
    }
}

/// What the wave does to a box it rolls through: that lights up and cools off again. `begins` says
/// where in the window the wave begins.
pub(super) fn on_neighbour(
    arrival: &Arrival,
    near: &Near,
    begins: f32,
    t: &ChromeTheme,
) -> Option<Canvas<()>> {
    let (_, y, w, h) = rect(near.at.get());
    if !near.hit || h <= 0.0 {
        return None;
    }
    let mut sheet: Sheet<()> = Sheet::default();
    let lamp = Lamp::of(project_picture::tile(&arrival.name).0, t);
    let at = (0.0, 0.0, w, h);
    let colour = lamp.on_the_way(1.0 - near.heat);
    let glow = Paints::glow(colour, 0.30 * near.heat, 14.0);
    let line = shape(at).round(tokens::RADIUS_MD).edge(colour.a(0.85 * near.heat));
    sheet.shape(line.shadows(vec![glow]).z(1));
    // The front of the wave: a band of light, long behind it and short before it.
    let reach = arrival.reach();
    let left = (-reach.max(0.0) / FADES).exp();
    let (seen, none) = (lamp.on_the_way(0.4).a(0.30 * left), lamp.p.accent.a(0.0));
    for up in [true, false] {
        let front = if up { begins - reach } else { begins + reach } - y;
        let (behind, before) = (54.0, 12.0);
        let (over, under) = if up { (before, behind) } else { (behind, before) };
        let band = |y: f32, tall: f32| shape((0.0, y, w, tall)).z(2);
        for strip in within_corners(at) {
            sheet.clip = Some(strip);
            sheet.shape(band(front - over, over).down(none, seen));
            sheet.shape(band(front, under).down(seen, none));
        }
    }
    Some(sheet.paint())
}

/// The colour `at` each x of a box in it, behind a front that is `front` along it, and soft there.
fn flood(
    sheet: &mut Sheet<()>,
    (x, y, w, h): Rect,
    round: f32,
    front: f32,
    at: impl Fn(f32) -> Hsla,
    z: i16,
) {
    if front <= 0.0 {
        return;
    }
    let clip = sheet.clip;
    // On a whole pixel: the two would lie over each other in one.
    let whole = (front - SOFT).clamp(0.0, w).round();
    sheet.clip = Some((x, y, whole, h));
    sheet.shape(shape((x, y, w, h)).round(round).along(at(0.0), at(w)).z(z));
    sheet.clip = Some((x + whole, y, w - whole, h));
    let end = at(whole);
    let none = Hsla { a: 0.0, ..end };
    // At its beginning it has the corners of the box.
    let round = if whole < 1.0 { round.min(front / 2.0) } else { 0.0 };
    sheet.shape(shape((x + whole, y, front - whole, h)).round(round).along(end, none).z(z));
    sheet.clip = clip;
}

/// The colour that floods the box behind the wave, and the strokes that stand in it, for a box of `w`
/// by `h`: they lie under what is written there.
pub(super) fn in_card(arrival: &Arrival, (w, h): (f32, f32), t: &ChromeTheme) -> Canvas<()> {
    let mut sheet: Sheet<()> = Sheet::default();
    let lamp = Lamp::of(project_picture::tile(&arrival.name).0, t);
    let time = arrival.time;
    let front = time * WAVE;
    let cools = 1.0 - smooth(LANDS - 40.0, OVER - 120.0, time);
    let (deep, thin) = if lamp.p.dark { (0.42, 0.14) } else { (0.30, 0.10) };
    let colour = lamp.on_the_way(arrival.flies.now);
    let at = |x: f32| colour.a(lerp(deep, thin, part(x / w.max(1.0))) * cools);
    flood(&mut sheet, (0.0, 0.0, w, h), tokens::RADIUS_MD, front, at, 2);
    for (i, stroke) in arrival.strokes.0.iter().enumerate() {
        let along = i as f32 * PITCH;
        // In the row they keep under the name.
        let high = stroke.high.now * lerp(0.6, 1.0, part(arrival.opens.now));
        if high < 0.4 {
            continue;
        }
        let colour = lamp.on_the_way(along / w.max(1.0));
        let hot = if lamp.p.dark { lamp.p.ink } else { lamp.p.accent };
        let colour = mix(colour, hot, stroke.heat * 0.7);
        let clear = part(0.62 + 0.38 * stroke.heat);
        sheet.stroke((7.0 + along, h - 1.0 - high, 2.0, high), colour.a(clear), 5);
    }
    sheet.paint()
}

/// How far around the box the lights are, and how much is left of them.
fn run_of(time: f32) -> (f32, f32) {
    let done = part((time - RUNS_AT) / RUNS);
    (done, 1.0 - smooth(RUNS_AT + RUNS + 30.0, RUNS_AT + RUNS + 260.0, time))
}

/// Where the light has been that is `head` along the way `up` around `card`, or the one down: a strip
/// for each side, in the box and around it. What is around it reaches 1 px into the box, or nothing
/// would be painted there at all, and no two of them lie over each other.
fn been(card: At, edge: &Edge, head: f32, up: bool) -> Vec<(Rect, Rect)> {
    const AROUND: f32 = 18.0;
    let (x, y) = edge.place(head, up);
    let (round, right, foot) = (edge.round, card.x + card.w, card.y + card.h);
    let from = card.y + edge.from;
    let down = |a: f32, b: f32| (a.min(b), (a - b).abs());
    // Up or down the left side, along the top or the foot, and back towards the middle of the right.
    let (corner, far) = if up { (card.y, card.y - AROUND) } else { (foot, foot + AROUND) };
    let turned = x > card.x + 0.5;
    let (top, tall) = down(from, if turned { corner } else { y });
    let (high, long) = down(from, if turned { far } else { y });
    let mut all = vec![((card.x, top, round, tall), (card.x - AROUND, high, AROUND + 1.0, long))];
    if turned {
        let (inner, outer) = if up { (card.y, far) } else { (foot - round, foot - 1.0) };
        let wide = (x.min(right - 1.0) - card.x - 1.0).max(0.0);
        let along = (card.x + 1.0, outer, wide, AROUND + 1.0);
        all.push(((card.x, inner, x - card.x, round), along));
    }
    if x > right - round {
        let ((top, tall), (high, long)) = (down(corner, y), down(far, y));
        let beside = (right - 1.0, high, AROUND + 1.0, long);
        all.push(((right - round, top, round, tall), beside));
    }
    all
}

fn edge_of(arrival: &Arrival, card: At) -> Edge {
    let open = arrival.flies.now.clamp(0.0, 1.0);
    let from = lerp(PANE_H / 2.0, EDGE + HEAD_H / 2.0, open).min(card.h - 8.0);
    let round = lerp(tokens::RADIUS_SM, tokens::RADIUS_MD, open);
    Edge { at: (card.x, card.y, card.w - 1.0, card.h - 1.0), round, from, left: true }
}

/// In how many steps the glow of the box comes up behind the lights.
const FRONTS: u8 = 5;

/// The two lights that draw the box: its line is in the project's colour where they were.
fn light_edge(sheet: &mut Sheet<()>, arrival: &Arrival, lamp: &Lamp, card: At) {
    let (done, fade) = run_of(arrival.time);
    if done <= 0.0 {
        return;
    }
    let edge = edge_of(arrival, card);
    let cools = 1.0 - smooth(LANDS + 40.0, OVER, arrival.time);
    let clip = sheet.clip;
    let line = shape((card.x, card.y, card.w, card.h)).round(edge.round);
    let glow = Paints::glow(lamp.own, 0.50 * cools / f32::from(FRONTS), 11.0);
    let head = smooth(0.0, 1.0, done) * edge.half();
    let mut within = |at: Rect, line: Shape| {
        sheet.clip = clip.and_then(|clip| both(clip, whole(moved(at, sheet.by))));
        if sheet.clip.is_some() {
            sheet.shape(line.z(5));
        }
    };
    for up in [true, false] {
        for (inner, _) in been(card, &edge, head, up) {
            within(inner, line.clone().edge(lamp.own.a(cools)));
        }
        // Its glow is only around the box, as it would lie over what is in there like a veil, and
        // comes up softly behind the light: once more every few px.
        for n in 0..FRONTS {
            let head = head - 9.0 * f32::from(n);
            for (_, outer) in been(card, &edge, head.max(0.0), up) {
                within(outer, line.clone().shadows(vec![glow.clone()]));
            }
        }
    }
    sheet.clip = clip;
    if fade > 0.0 {
        let hot = lamp.on_the_way(0.0);
        edge.lights(sheet, &lamp.p, (lamp.own, hot), (done, fade), 120.0);
    }
    // Around the picture as it pops in.
    let ring = (arrival.time - POPS - 60.0) / 380.0;
    if (0.0..1.0).contains(&ring) {
        let side = TILE * (1.0 + 1.2 * arrives(ring));
        let middle = (card.x + EDGE + 6.0 + TILE / 2.0, card.y + EDGE + HEAD_H / 2.0);
        let at = (middle.0 - side / 2.0, middle.1 - side / 2.0, side, side);
        let line = shape(at).round(tokens::RADIUS_XS + 4.0 * ring);
        sheet.shape(line.edge(lamp.own.a((1.0 - ring).powi(2))).z(5));
    }
}

/// The sparks that the lights strike on their way around the box.
fn throw_sparks(sheet: &mut Sheet<()>, arrival: &Arrival, lamp: &Lamp, card: At) {
    let edge = edge_of(arrival, card);
    let middle = (card.x + card.w / 2.0, card.y + card.h / 2.0);
    for n in (0..SPARKS).map(f32::from) {
        let (along, up) = (dice(n + 11.0), dice(n + 17.0) < 0.5);
        // When the light is there: `smooth` the other way round.
        let there = 0.5 - ((1.0 - 2.0 * along).clamp(-1.0, 1.0).asin() / 3.0).sin();
        let secs = (arrival.time - RUNS_AT - RUNS * there) / 1000.0;
        let Some(spark) = Spark::fly(n, secs) else { continue };
        let (x, y) = edge.place(along * edge.half(), up);
        // Away from the box, up and down more than aside.
        let way = ((x - middle.0) / card.w, (y - middle.1) / card.h.max(1.0));
        let long = way.0.hypot(way.1).max(0.01);
        let far = spark.thrown(190.0);
        let falls = 110.0 * secs * secs;
        let at = (x + way.0 / long * far + spark.by().0 * 0.4, y + way.1 / long * far + falls);
        spark.draw(sheet, &lamp.p, (lamp.p.accent, lamp.own), at, spark.clear());
    }
    // And those of the two lights as they meet: a fan away from the box.
    let met = edge.place(edge.half(), true);
    let secs = (arrival.time - RUNS_AT - RUNS) / 1000.0;
    for n in (0..MEET).map(|n| f32::from(n) + 60.0) {
        let Some(spark) = Spark::fly(n, secs) else { continue };
        let turn = (dice(n + 23.0) - 0.5) * 2.4;
        let far = spark.thrown(330.0);
        let at = (met.0 + turn.cos() * far, met.1 + turn.sin() * far + 90.0 * secs * secs);
        spark.draw(sheet, &lamp.p, (lamp.p.accent, lamp.own), at, spark.clear());
    }
}

/// The name that was typed over the row, on its way up to the head of the box, and the folder beside
/// it, which the picture takes the place of.
fn fly_name(
    sheet: &mut Sheet<()>,
    arrival: &Arrival,
    lamp: &Lamp,
    t: &ChromeTheme,
    (row, goal): (At, At),
    top: f32,
    own_y: f32,
) {
    let p = arrival.flies.now;
    if arrival.name_flies() {
        let size = lerp(tokens::UI_FONT_MD, HEAD_FONT, p);
        let line = size * tokens::LINE_HEIGHT;
        let head = goal.x + EDGE + 6.0 + TILE + GAP;
        let x = lerp(row.x + 8.0 + tokens::ICON + GAP, head, p);
        // Beside the row it came from at first, then beside the head of the box.
        let y = lerp(top + own_y + PANE_H / 2.0, top + EDGE + HEAD_H / 2.0, p) - line / 2.0;
        // As far as the row goes at first, then as far as the head has room for it.
        let end = lerp(row.x + row.w - 8.0, goal.x + goal.w - EDGE - BEHIND, p);
        let colour = mix(lamp.p.text, lamp.own, 0.35 * (std::f32::consts::PI * part(p)).sin());
        sheet.text(
            text(arrival.name.clone(), (x, y), (size, line), colour.a(1.0))
                .bold()
                .wide(end - x)
                .z(6),
        );
    }
    let leaves = 1.0 - smooth(0.35, 0.8, p);
    if leaves > 0.0 {
        let size = tokens::ICON;
        let tile = goal.x + EDGE + 6.0 + TILE / 2.0;
        let x = lerp(row.x + 8.0 + size / 2.0, tile, p) - size / 2.0;
        let y = lerp(top + own_y + PANE_H / 2.0, top + EDGE + HEAD_H / 2.0, p) - size / 2.0;
        sheet.icon(icons::FOLDER_NEW, (x, y, size, size), hsla(t.accent), leaves, 0.0, 6);
    }
}

fn rect(b: Bounds<Pixels>) -> Rect {
    let (at, size) = (b.origin, b.size);
    (at.x.into(), at.y.into(), size.width.into(), size.height.into())
}

fn moved((x, y, w, h): Rect, by: (f32, f32)) -> Rect {
    (x + by.0, y + by.1, w, h)
}

/// `at` in strips that keep clear of its round corners.
fn within_corners((x, y, w, h): Rect) -> [Rect; 5] {
    let strip = |from: f32, to: f32, by: f32| (x + by, y + from, w - 2.0 * by, to - from);
    [
        strip(0.0, 1.0, 5.0),
        strip(1.0, 3.0, 2.0),
        strip(3.0, h - 3.0, 0.0),
        strip(h - 3.0, h - 1.0, 2.0),
        strip(h - 1.0, h, 5.0),
    ]
}

/// From whole pixel to whole pixel: what lies beside it neither overlaps nor leaves a gap.
fn whole((x, y, w, h): Rect) -> Rect {
    let (left, top) = (x.round(), y.round());
    (left, top, (x + w).round() - left, (y + h).round() - top)
}

/// What `a` and `b` share.
fn both(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.0.max(b.0), a.1.max(b.1));
    let (right, foot) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (right > x && foot > y).then_some((x, y, right - x, foot - y))
}
