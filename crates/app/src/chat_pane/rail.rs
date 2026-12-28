//! The way through a conversation beside its scroll bar: a stroke for each of the user's own
//! messages where it stands, and under the pointer a lens that says what they asked and what came
//! of it. Typing finds words in all of it, the user's own first.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Focusable, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, ScrollWheelEvent, StatefulInteractiveElement, Styled, StyledText,
    Subscription, Task, UnderlineStyle, Window, canvas, div, point, px, size,
};
use trunkr_chat::model::{Chat, Kind, prefix};
use trunkr_chat::rows::{Row, took_words};
use trunkr_chat::trail::{self, Hit, Part, Stop};
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{FieldLook, TextField, TextFieldEvent, TextFieldOptions, hsla};

use super::entry::counts;
use super::marks::{Mood, length};
use super::{COLUMN, ChatView};
use crate::icons;

/// The lane beside the text.
pub(super) const LANE: f32 = 16.0;
/// Over and under the first and the last place.
const AIR: f32 = 8.0;
/// The part of the open lens whose height chooses.
const TOUCH: f32 = 46.0;
/// Where the strokes end, from the right.
const EDGE: f32 = 14.0;
/// The head of the lens, with its field.
const HEAD: f32 = 38.0;
/// The card of the one pointed at.
const CARD: f32 = 74.0;
const ROW: f32 = 50.0;
const PART: f32 = 30.0;
const THUMB: f32 = 32.0;
const OPENS: Duration = Duration::from_millis(120);
const CLOSES: Duration = Duration::from_millis(250);
/// The lens opens by the pointer only so long after a key in the field: no word goes astray.
const TYPES: Duration = Duration::from_millis(1500);

/// The rooms outwards from the one pointed at.
const ROOMS: [f32; 9] = [56.0, 25.0, 23.0, 22.0, 20.0, 13.0, 9.0, 6.0, 4.0];
/// How clear the words of a neighbour are, by how far off it is.
const CLEAR: [f32; 6] = [1.0, 1.0, 0.88, 0.78, 0.7, 0.64];

#[derive(Default)]
pub(super) struct Rail {
    stops: Rc<Vec<Stop>>,
    /// The state of the conversation they are of.
    of: Option<u64>,
    /// How high each row was when it was drawn last.
    heights: HashMap<(u8, u64), f32>,
    /// What the agent's words not drawn yet are about as high as, by their length and the room.
    guesses: HashMap<(u8, u64), (usize, f32, f32)>,
    lens: Option<Lens>,
    wait: Option<Task<()>>,
    /// The pointer in the lane.
    pointer: f32,
    lane: Rc<Cell<Bounds<Pixels>>>,
    held: Option<Held>,
    /// The last key in the message field.
    pub typed: Option<Instant>,
}

struct Lens {
    field: Entity<TextField>,
    /// Which stop is chosen.
    at: usize,
    hits: Vec<Hit>,
    hit: usize,
    /// Where the stops stand, 0 to 1; kept while it is open, so nothing moves under the pointer.
    places: Vec<f32>,
    here: usize,
    /// What the wheel has not used yet.
    wheel: f32,
    /// The pointer opened it, and closes it.
    by_pointer: bool,
    _sub: Subscription,
}

/// The lane under a pressed button.
#[derive(Clone, Copy)]
struct Held {
    from: f32,
    /// From the thumb's top to the pointer.
    grab: f32,
    moves: bool,
}

/// How far down each row begins, the whole height at the end.
fn tops(heights: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut at = 0.0;
    let mut all = vec![0.0];
    all.extend(heights.map(|high| {
        at += high;
        at
    }));
    all
}

/// A stop's place in a lane of `high`.
fn at_place(place: f32, high: f32) -> f32 {
    AIR + place * (high - 2.0 * AIR)
}

/// Where the strokes stand while the lens is on `at`: room for words around it, each neighbour at
/// its true place where that is farther off, and the rest in what is left. Whether all have words.
fn spread(places: &[f32], at: usize, high: f32) -> (Vec<f32>, bool) {
    let base: Vec<f32> = places.iter().map(|p| at_place(*p, high)).collect();
    let (n, mut ys) = (base.len(), base.clone());
    if n == 0 {
        return (ys, true);
    }
    let few = (n - 1) as f32 * 23.0 + 128.0 <= high;
    if few {
        let room = |i: usize| if i == at || i + 1 == at { 56.0 } else { 23.0 };
        let mut low = vec![if at == 0 { HEAD + 48.0 } else { HEAD + 16.0 }; n];
        (1..n).for_each(|i| low[i] = low[i - 1] + room(i - 1));
        let mut most = vec![if at == n - 1 { high - 46.0 } else { high - 16.0 }; n];
        (0..n - 1).rev().for_each(|i| most[i] = most[i + 1] - room(i));
        ys[at] = base[at].min(most[at]).max(low[at]);
        for i in (0..at).rev() {
            ys[i] = base[i].min(ys[i + 1] - room(i)).max(low[i]);
        }
        for i in at + 1..n {
            ys[i] = base[i].max(ys[i - 1] + room(i - 1)).min(most[i]);
        }
        return (ys, true);
    }
    let (up, down) = (at.min(9), (n - 1 - at).min(9));
    let need = |k: usize| ROOMS[..k].iter().sum::<f32>();
    let top = HEAD + 20.0 + need(up).max(if at == 0 { 28.0 } else { 0.0 });
    let end = high - need(down) - if down == 0 { 48.0 } else { 14.0 };
    let centre = base[at].min(end).max(top);
    ys[at] = centre;
    // At its true place, but never so near the lane's end that the next ones have no room there.
    for k in 1..=up {
        ys[at - k] = base[at - k].min(ys[at - k + 1] - ROOMS[k - 1]).max(top - need(k));
    }
    for k in 1..=down {
        let least = ys[at + k - 1] + ROOMS[k - 1];
        ys[at + k] = base[at + k].min(end + need(k)).max(least);
    }
    let (first, last) = (at - up, at + down);
    let part = |of: f32, all: f32| if all > 0.0 { of / all } else { 0.0 };
    for i in 0..first {
        ys[i] = AIR + (ys[first] - AIR) * part(base[i] - AIR, base[first] - AIR);
    }
    let foot = high - AIR;
    for i in last + 1..n {
        ys[i] = foot - (foot - ys[last]) * part(foot - base[i], foot - base[last]);
    }
    // In a pane too low for all the words the outer ones lie on its edge.
    ys.iter_mut().for_each(|y| *y = y.min(foot).max(AIR));
    (ys, false)
}

/// The room to the nearer neighbour.
fn alone(ys: &[f32], i: usize) -> f32 {
    let before = i.checked_sub(1).map_or(99.0, |b| ys[i] - ys[b]);
    before.min(ys.get(i + 1).map_or(99.0, |next| next - ys[i]))
}

/// The words around `at`, short enough to show them whatever is cut at the end.
fn near(words: &str, at: std::ops::Range<usize>) -> (String, std::ops::Range<usize>) {
    const BEFORE: usize = 18;
    let Some(before) = words.get(..at.start) else { return (words.to_owned(), 0..0) };
    let Some((cut, _)) = before.char_indices().rev().nth(BEFORE) else {
        return (words.to_owned(), at);
    };
    // A whole word begins it where one does.
    let cut = before[cut..].find(' ').map_or(cut, |i| cut + i + 1);
    let short = format!("\u{2026}{}", &words[cut..]);
    let moved = |i: usize| i - cut + '\u{2026}'.len_utf8();
    (short, moved(at.start)..moved(at.end))
}

/// Which of `n` rows show where `room` fit and `at` is chosen.
fn window_of(n: usize, at: usize, room: usize) -> std::ops::Range<usize> {
    let room = room.max(1);
    let from = at.saturating_sub(room / 2).min(n.saturating_sub(room));
    from..(from + room).min(n)
}

fn mood(stop: &Stop) -> Mood {
    Mood::of(stop.outcome, stop.waited, !stop.changed.is_empty())
}

impl ChatView {
    /// The user's messages with what came of them.
    fn stops(&mut self) -> Rc<Vec<Stop>> {
        let now = self.chat().revision;
        if self.rail.of != Some(now) {
            // Those whose row is not here have no place.
            self.rail.stops = Rc::new(trail::stops(self.talk.chat()));
            self.rail.of = Some(now);
        }
        self.rail.stops.clone()
    }

    /// What a row not drawn yet is about as high as.
    fn guess(chat: &Chat, row: &Row, wide: f32) -> f32 {
        let letters = (wide / 7.4).max(20.0);
        let words = |id: &u64| match chat.thread.entry(*id).map(|e| &e.kind) {
            Some(Kind::User { text, images, .. }) => {
                (text.len().min(1800), if images.is_empty() { 0.0 } else { 140.0 })
            }
            Some(Kind::Text { text, .. }) => {
                (text.len() + text.matches('\n').count() * letters as usize / 2, 0.0)
            }
            _ => (0, 0.0),
        };
        match row {
            Row::User(id) => {
                let (len, more) = words(id);
                64.0 + more + (len as f32 / letters).floor() * 22.0
            }
            Row::Text(id) => 12.0 + (words(id).0 as f32 / letters).ceil() * 22.0,
            Row::Day(_) => 58.0,
            _ => 34.0,
        }
    }

    /// Where each row begins, as far as it was drawn; the rest is about right.
    fn row_tops(&mut self) -> Vec<f32> {
        let from = self.list.logical_scroll_top().item_ix;
        let foot = self.list.viewport_bounds().bottom();
        for (i, (row, _)) in self.shown.iter().enumerate().skip(from) {
            let Some(b) = self.list.bounds_for_item(i) else { break };
            self.rail.heights.insert(row.key(), f32::from(b.size.height));
            if b.top() > foot {
                break;
            }
        }
        let wide = f32::from(self.list.viewport_bounds().size.width).min(COLUMN);
        let (chat, known) = (self.talk.chat(), &self.rail.heights);
        let guesses = &mut self.rail.guesses;
        tops(self.shown.iter().map(|(row, _)| {
            if let Some(high) = known.get(&row.key()) {
                return *high;
            }
            // Its line breaks are counted once, not in every frame.
            let Row::Text(id) = row else { return Self::guess(chat, row, wide) };
            let len = match chat.thread.entry(*id).map(|e| &e.kind) {
                Some(Kind::Text { text, .. }) => text.len(),
                _ => 0,
            };
            let guess = guesses.entry(row.key()).or_insert((usize::MAX, 0.0, 0.0));
            if (guess.0, guess.1) != (len, wide) {
                *guess = (len, wide, Self::guess(chat, row, wide));
            }
            guess.2
        }))
    }

    /// The stops' places, 0 to 1, and which one the reader is at.
    fn places(&self, stops: &[Stop], tops: &[f32]) -> (Vec<f32>, usize) {
        let all = tops.last().copied().unwrap_or_default().max(1.0);
        let mut row_of: HashMap<u64, f32> = HashMap::new();
        for (i, (row, _)) in self.shown.iter().enumerate() {
            if let Row::User(id) = row {
                row_of.insert(*id, tops[i]);
            }
        }
        let mut last = 0.0;
        let tops_of: Vec<f32> = stops
            .iter()
            .map(|s| {
                last = row_of.get(&s.id).copied().unwrap_or(last);
                last
            })
            .collect();
        let middle = self.scrolled(tops) + f32::from(self.list.viewport_bounds().size.height) / 2.0;
        let here = tops_of.partition_point(|top| *top <= middle).saturating_sub(1);
        (tops_of.into_iter().map(|top| top / all).collect(), here)
    }

    fn scrolled(&self, tops: &[f32]) -> f32 {
        let top = self.list.logical_scroll_top();
        let row = tops.get(top.item_ix).or(tops.last()).copied().unwrap_or_default();
        row + f32::from(top.offset_in_item)
    }

    /// Opens the lens ready to type, `find` in it.
    pub(crate) fn open_rail(
        &mut self,
        find: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.place.is_some() || self.card.is_some() || self.viewer.is_some() {
            return;
        }
        self.show_lens(None, window, cx);
        if let Some((lens, find)) = self.rail.lens.as_ref().zip(find) {
            lens.field.update(cx, |field, cx| field.set_text(find, cx));
            self.look_for(cx);
        }
    }

    fn show_lens(&mut self, pointer: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.stops();
        if stops.is_empty() {
            return;
        }
        self.rail.wait = None;
        // The pointer alone takes the keys from nothing but the message field.
        let keys = pointer.is_none() || self.composer.focus_handle(cx).contains_focused(window, cx);
        let tops = self.row_tops();
        let (places, here) = self.places(&stops, &tops);
        let high = f32::from(self.list.viewport_bounds().size.height);
        let at = pointer.map_or(here, |y| nearest(&places, y, high));
        if let Some(lens) = &mut self.rail.lens {
            lens.by_pointer &= pointer.is_some();
            if keys {
                window.focus(&lens.field.focus_handle(cx), cx);
            }
            return;
        }
        let field = cx.new(|cx| {
            let options =
                TextFieldOptions { placeholder: "Type to find".into(), ..Default::default() };
            TextField::new(options, cx).look(FieldLook::Find)
        });
        let sub =
            cx.subscribe_in(&field, window, |this, _, e: &TextFieldEvent, window, cx| match e {
                TextFieldEvent::Changed => this.look_for(cx),
                TextFieldEvent::Submit => this.take_stop(window, cx),
            });
        if keys {
            window.focus(&field.focus_handle(cx), cx);
        }
        self.popup = None;
        self.rail.lens = Some(Lens {
            field,
            at,
            hits: Vec::new(),
            hit: 0,
            places,
            here,
            wheel: 0.0,
            by_pointer: pointer.is_some(),
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn close_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rail.wait = None;
        if let Some(lens) = self.rail.lens.take() {
            // Whoever took the keys meanwhile keeps them.
            if lens.field.focus_handle(cx).contains_focused(window, cx) {
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            cx.notify();
        }
    }

    /// It goes without taking the keys anywhere: another pane is taking them.
    pub(crate) fn drop_rail(&mut self, cx: &mut Context<Self>) {
        self.rail.wait = None;
        if self.rail.lens.take().is_some() {
            cx.notify();
        }
    }

    /// The words looked for, lower case.
    pub(super) fn looks_for(&self, cx: &gpui::App) -> Option<String> {
        let lens = self.rail.lens.as_ref()?;
        let find = lens.field.read(cx).text(cx).trim().to_lowercase();
        (!find.is_empty()).then_some(find)
    }

    fn look_for(&mut self, cx: &mut Context<Self>) {
        let stops = self.stops();
        let find = self.looks_for(cx).unwrap_or_default();
        let hits = trail::search(self.chat(), &stops, &find);
        if let Some(lens) = &mut self.rail.lens {
            (lens.hits, lens.hit) = (hits, 0);
        }
        cx.notify();
    }

    fn step_stop(&mut self, by: isize, cx: &mut Context<Self>) {
        let searches = self.looks_for(cx).is_some();
        let Some(lens) = &mut self.rail.lens else { return };
        let (at, n) = match searches {
            true => (&mut lens.hit, lens.hits.len()),
            false => (&mut lens.at, lens.places.len()),
        };
        *at = at.saturating_add_signed(by).min(n.saturating_sub(1));
        cx.notify();
    }

    /// Goes to what is chosen, and closes.
    fn take_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let searches = self.looks_for(cx).is_some();
        let Some(lens) = &self.rail.lens else { return };
        let entry = match searches {
            true => lens.hits.get(lens.hit).map(|hit| hit.entry),
            false => self.rail.stops.get(lens.at).map(|stop| stop.id),
        };
        let Some(entry) = entry else { return };
        self.close_rail(window, cx);
        self.reveal(entry);
        cx.notify();
    }

    /// The keys while the lens is open. Whether this one was its.
    pub(super) fn rail_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(lens) = &self.rail.lens else { return false };
        let field = lens.field.clone();
        if field.read(cx).is_composing(cx) {
            return false;
        }
        match key {
            "escape" if self.looks_for(cx).is_some() => {
                field.update(cx, |field, cx| field.set_text("", cx));
                self.look_for(cx);
            }
            "escape" => self.close_rail(window, cx),
            "up" => self.step_stop(-1, cx),
            "down" => self.step_stop(1, cx),
            _ => return false,
        }
        true
    }

    /// From pin to pin, by the first row in view.
    pub(super) fn jump_pin(&mut self, back: bool, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let place = |id: &u64| {
            self.shown
                .iter()
                .position(|(row, _)| matches!(row, Row::User(e) | Row::Text(e) if e == id))
        };
        let all: Vec<usize> = self.pins.entries(self.chat()).iter().filter_map(place).collect();
        let to = match back {
            true => all.iter().rfind(|i| **i < top),
            false => all.iter().find(|i| **i > top),
        };
        if let Some(index) = to.copied() {
            self.list.pause_following_tail();
            self.list.scroll_to(gpui::ListOffset { item_ix: index, offset_in_item: px(0.0) });
            cx.notify();
        }
    }

    // ---- the pointer ---------------------------------------------------------------------------

    fn lane_moves(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let y = f32::from(e.position.y - self.rail.lane.get().top());
        self.rail.pointer = y;
        if self.rail.held.is_some() || self.rail.lens.is_some() || self.rail.wait.is_some() {
            return;
        }
        let typing = self.rail.typed.is_some_and(|at| at.elapsed() < TYPES)
            || self.composer.read(cx).is_composing(cx);
        if typing || e.pressed_button.is_some() || self.card.is_some() {
            return;
        }
        self.rail.wait = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(OPENS).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.rail.wait = None;
                if this.rail.held.is_none() {
                    this.show_lens(Some(this.rail.pointer), window, cx);
                }
            });
        }));
    }

    fn lens_hover(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.rail.wait = None;
        let by_pointer = self.rail.lens.as_ref().is_some_and(|lens| lens.by_pointer);
        if over || !by_pointer || self.looks_for(cx).is_some() {
            return;
        }
        self.rail.wait = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CLOSES).await;
            let _ = this.update_in(cx, |this, window, cx| this.close_rail(window, cx));
        }));
    }

    fn lens_moves(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let lane = self.rail.lane.get();
        if e.position.x < lane.right() - px(TOUCH) || self.looks_for(cx).is_some() {
            return;
        }
        let y = f32::from(e.position.y - lane.top());
        let high = f32::from(lane.size.height);
        if let Some(lens) = &mut self.rail.lens {
            let at = nearest(&lens.places, y, high);
            if at != lens.at {
                lens.at = at;
                cx.notify();
            }
        }
    }

    fn lens_wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(lens) = &mut self.rail.lens else { return };
        let by = match e.delta {
            gpui::ScrollDelta::Lines(lines) => lines.y.signum() * 40.0,
            gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
        };
        lens.wheel -= by;
        let steps = (lens.wheel / 40.0).trunc();
        lens.wheel -= steps * 40.0;
        if steps != 0.0 {
            self.step_stop(steps as isize, cx);
        }
    }

    /// The thumb's top and length, and how high all of it is; `None`: nothing to scroll.
    fn thumb(&self, tops: &[f32]) -> Option<(f32, f32, f32)> {
        let high = f32::from(self.list.viewport_bounds().size.height);
        let all = tops.last().copied().unwrap_or_default();
        if high < 1.0 || all <= high + 1.0 {
            return None;
        }
        let long = (high * high / all).clamp(THUMB.min(high), high);
        let part = match self.list.is_scrolled_to_end() {
            Some(true) => 1.0,
            _ => (self.scrolled(tops) / (all - high)).clamp(0.0, 1.0),
        };
        Some((part * (high - long), long, all))
    }

    fn lane_down(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.rail.wait = None;
        let from = f32::from(e.position.y - self.rail.lane.get().top());
        let tops = self.row_tops();
        let Some((top, long, _)) = self.thumb(&tops) else { return };
        let on = (top..=top + long).contains(&from);
        let grab = if on { from - top } else { long / 2.0 };
        self.rail.held = Some(Held { from, grab, moves: false });
        cx.notify();
    }

    fn lane_drag(&mut self, y: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut held) = self.rail.held else { return };
        if !held.moves && (y - held.from).abs() < 4.0 {
            return;
        }
        if !held.moves {
            held.moves = true;
            self.rail.held = Some(held);
            self.close_rail(window, cx);
            self.list.pause_following_tail();
        }
        let tops = self.row_tops();
        let Some((_, long, all)) = self.thumb(&tops) else { return };
        let high = f32::from(self.list.viewport_bounds().size.height);
        let part = ((y - held.grab) / (high - long).max(1.0)).clamp(0.0, 1.0);
        if part >= 1.0 {
            return self.go_to_end(cx);
        }
        let to = part * (all - high);
        let row = tops.partition_point(|top| *top <= to).saturating_sub(1);
        let offset = px(to - tops[row]);
        self.list.scroll_to(gpui::ListOffset { item_ix: row, offset_in_item: offset });
        cx.notify();
    }

    /// The button comes up: a press that did not move goes to the prompt there.
    fn lane_up(&mut self, y: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.rail.held.take() else { return };
        if !held.moves {
            if self.rail.lens.is_none() {
                self.show_lens(Some(y), window, cx);
            }
            self.take_stop(window, cx);
        }
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------------------------

    pub(super) fn render_rail(
        &mut self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let stops = self.stops();
        let tops = self.row_tops();
        let thumb = self.thumb(&tops);
        if thumb.is_none() && self.rail.lens.is_none() {
            return None;
        }
        let (places, here) = self.places(&stops, &tops);
        let high = f32::from(self.list.viewport_bounds().size.height);
        let open = self.rail.lens.is_some();
        let ticks = if open { Vec::new() } else { self.ticks(&stops, &places, here, high, t) };
        let thumb = thumb.filter(|_| !open);
        let held = self.rail.held.is_some();
        let cell = self.rail.lane.clone();
        let this = cx.weak_entity();
        let (scroll, strong) = (t.scroll, t.scroll_hover);
        // Moves are the window's while the lane is held: the pointer may leave the narrow lane.
        let lane = canvas(
            move |b, _, _| cell.set(b),
            move |b, _, window, _| {
                for (x, y, w, h, colour) in &ticks {
                    quad(b, (*x, *y, *w, *h), 0.0, *colour, window);
                }
                if let Some((top, long, _)) = thumb {
                    let colour = if held { strong } else { scroll };
                    let wide = f32::from(b.size.width);
                    quad(b, (wide - 6.0, top + 2.0, 4.0, long - 4.0), 2.0, colour, window);
                }
                if held {
                    let (moves, ends) = (this.clone(), this);
                    window.on_mouse_event(move |e: &MouseMoveEvent, _, window, cx| {
                        let y = f32::from(e.position.y - b.top());
                        let _ = moves.update(cx, |this, cx| match e.pressed_button {
                            Some(MouseButton::Left) => this.lane_drag(y, window, cx),
                            _ => this.rail.held = None,
                        });
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase.capture() {
                            let y = f32::from(e.position.y - b.top());
                            let _ = ends.update(cx, |this, cx| this.lane_up(y, window, cx));
                        }
                    });
                }
            },
        );
        let lane = div()
            .id("chat-rail")
            .debug_selector(|| "chat-rail".into())
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(px(LANE))
            .cursor_default()
            .child(lane.size_full())
            .on_mouse_move(cx.listener(Self::lane_moves))
            .on_hover(cx.listener(|this, over: &bool, _, _| {
                if !over && this.rail.lens.is_none() {
                    this.rail.wait = None;
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::lane_down));
        let lens = self.render_lens(&stops, high, t, cx);
        Some(div().absolute().inset_0().child(lane).children(lens).into_any_element())
    }

    /// The strokes beside the text at rest: those too near to each other are one.
    fn ticks(
        &self,
        stops: &[Stop],
        places: &[f32],
        here: usize,
        high: f32,
        t: &ChromeTheme,
    ) -> Vec<(f32, f32, f32, f32, Rgba)> {
        let long = |stop: &Stop| match stop.ms.unwrap_or_default() {
            0..60_000 => 3.0,
            60_000..600_000 => 4.5,
            _ => 6.0_f32,
        };
        let chat = self.chat();
        let mut out = Vec::new();
        let mut i = 0;
        while i < stops.len() {
            let slot = (at_place(places[i], high) / 3.0).round();
            let same = |j: &usize| (at_place(places[*j], high) / 3.0).round() == slot;
            let to = (i..stops.len()).take_while(same).last().unwrap_or(i) + 1;
            let group = &stops[i..to];
            let is_here = (i..to).contains(&here);
            let pin = group.iter().any(|s| self.pinned(chat, s));
            let worst = group.iter().map(mood).min().unwrap_or(Mood::Plain);
            let strong = is_here || pin;
            let wide = if strong { 6.0 } else { group.iter().map(long).fold(3.0, f32::max) };
            let colour = match worst {
                _ if is_here => t.accent,
                _ if pin => t.text,
                Mood::Changed => t.text_dim,
                Mood::Plain => t.text_faint.with_alpha(0.55),
                worst => worst.colour(t),
            };
            let thick = if strong { 2.0 } else { 1.0 };
            // Left of the thumb.
            out.push((LANE - 8.0 - wide, slot * 3.0 - thick / 2.0, wide, thick, colour));
            i = to;
        }
        out
    }

    /// Whether the message or its answer is pinned.
    fn pinned(&self, chat: &Chat, stop: &Stop) -> bool {
        self.pins.has(chat, stop.id) || stop.answered.is_some_and(|id| self.pins.has(chat, id))
    }

    /// `Yesterday 09:33 · 21m · 14 files +203 −167 · waited`.
    fn quiet(&self, stop: &Stop, t: &ChromeTheme) -> gpui::Div {
        let dot = || div().flex_none().child("\u{b7}");
        let files = match stop.changed.len() {
            0 => None,
            1 => Some("1 file".to_owned()),
            n => Some(format!("{n} files")),
        };
        let sum = stop.changed.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let state = match mood(stop) {
            Mood::Failed => Some(("failed", t.danger.readable_on(t.bg))),
            Mood::Waited => Some(("waited", t.warning.readable_on(t.bg))),
            _ => None,
        };
        let mut parts: Vec<AnyElement> = Vec::new();
        parts.extend(
            stop.at
                .and_then(|at| when::short(at, epoch_now_ms()))
                .map(|at| div().flex_none().child(at).into_any_element()),
        );
        parts.extend(
            stop.ms
                .filter(|ms| *ms >= 1000)
                .map(|ms| div().flex_none().child(took_words(ms)).into_any_element()),
        );
        parts.extend(files.map(|files| {
            div()
                .flex()
                .flex_none()
                .gap(px(5.0))
                .child(files)
                .child(counts(sum.0, sum.1, t))
                .into_any_element()
        }));
        parts.extend(state.map(|(word, colour)| {
            div().flex_none().text_color(hsla(colour)).child(word).into_any_element()
        }));
        let line = div()
            .flex()
            .justify_end()
            .gap(px(5.0))
            .overflow_hidden()
            .text_size(px(tokens::UI_FONT_XS))
            .line_height(px(17.0))
            .text_color(hsla(t.text_faint));
        parts
            .into_iter()
            .enumerate()
            .fold(line, |line, (i, part)| line.when(i > 0, |d| d.child(dot())).child(part))
    }

    fn render_lens(
        &self,
        stops: &[Stop],
        high: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let lens = self.rail.lens.as_ref()?;
        let pane = f32::from(self.list.viewport_bounds().size.width);
        let wide = (pane - 56.0).min(372.0);
        // One that came while it is open has no place in it yet.
        let stops = &stops[..stops.len().min(lens.places.len())];
        let find = self.looks_for(cx);
        let mut strokes = Strokes { all: Vec::new(), curve: None, right: wide - EDGE };
        let body = match &find {
            Some(_) => self.found(lens, stops, high, &mut strokes, t, cx),
            None => self.around(lens, stops, high, &mut strokes, t, cx),
        };
        let count = find.is_some().then(|| {
            let own = lens.hits.iter().filter(|h| h.part == Part::Prompt).count();
            let rest = lens.hits.len() - own;
            let s = |n: usize| if n == 1 { "" } else { "s" };
            format!("{own} prompt{}, {rest} other{}", s(own), s(rest))
        });
        let curve_colour = t.text_dim;
        let art = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                if let Some((from, to)) = strokes.curve {
                    let at = |(x, y): (f32, f32)| b.origin + point(px(x), px(y));
                    let mut path = gpui::PathBuilder::stroke(px(1.0));
                    path.move_to(at(from));
                    path.cubic_bezier_to(
                        at(to),
                        at((from.0 + 18.0, from.1)),
                        at((to.0 - 18.0, to.1)),
                    );
                    if let Ok(path) = path.build() {
                        window.paint_path(path, hsla(curve_colour));
                    }
                }
                for (rect, colour) in strokes.all {
                    let round = if rect.3 > 1.5 && rect.2 != rect.3 { 1.0 } else { 0.0 };
                    quad(b, rect, round, colour, window);
                }
            },
        );
        Some(
            div()
                .id("chat-lens")
                .debug_selector(|| "chat-lens".into())
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(wide))
                .occlude()
                .cursor_default()
                .overflow_hidden()
                .bg(hsla(t.bg))
                .border_l_1()
                .border_color(hsla(t.border))
                .line_height(gpui::relative(tokens::LINE_HEIGHT))
                .on_hover(
                    cx.listener(|this, over: &bool, window, cx| this.lens_hover(*over, window, cx)),
                )
                .on_mouse_move(cx.listener(Self::lens_moves))
                .on_scroll_wheel(cx.listener(Self::lens_wheel))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if e.position.x >= this.rail.lane.get().right() - px(TOUCH) {
                            this.lane_down(e, window, cx);
                        }
                    }),
                )
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(art.absolute().inset_0())
                .children(body)
                .child(
                    div()
                        .absolute()
                        .top(px(4.0))
                        .left(px(tokens::SPACE_SM))
                        .right(px(TOUCH))
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_SM))
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint))
                        .child(icons::icon(icons::SEARCH, 13.0).flex_none())
                        .child(div().flex_1().min_w(px(0.0)).child(lens.field.clone()))
                        .children(count.map(|count| div().flex_none().child(count))),
                )
                .into_any_element(),
        )
    }

    /// The prompts around the one chosen.
    fn around(
        &self,
        lens: &Lens,
        stops: &[Stop],
        high: f32,
        strokes: &mut Strokes,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (n, at) = (stops.len(), lens.at.min(stops.len().saturating_sub(1)));
        let (ys, few) = spread(&lens.places[..n], at, high);
        let chat = self.chat();
        let mut out = Vec::new();
        for (i, stop) in stops.iter().enumerate().filter(|(i, _)| *i != at) {
            let far = i.abs_diff(at);
            let room = alone(&ys, i);
            if room < 17.5 || ys[i] < HEAD + 10.0 || !few && far > 5 {
                continue;
            }
            // Where few stand there is room for what came of each.
            let two = room >= 44.0 && n < 12 && !(i + 1 == at && ys[at] - ys[i] < 74.0);
            let clear = if n < 6 { 1.0 } else { CLEAR[far.min(5)] };
            out.push(
                div()
                    .id(("rail-stop", i))
                    .debug_selector(move || format!("rail-stop-{i}"))
                    .absolute()
                    .top(px(ys[i] - 10.0))
                    .left(px(if few && n > 4 { 90.0 } else { tokens::SPACE_LG }))
                    .right(px(54.0))
                    .opacity(clear)
                    .cursor_pointer()
                    .text_size(px(tokens::UI_FONT_SM))
                    .line_height(px(20.0))
                    .text_right()
                    .text_color(hsla(t.text))
                    .hover(|s| s.opacity(1.0))
                    .child(div().truncate().child(words_of(stop)))
                    .when(two, |d| d.child(self.quiet(stop, t)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(lens) = &mut this.rail.lens {
                            lens.at = i;
                        }
                        this.take_stop(window, cx);
                    }))
                    .into_any_element(),
            );
        }
        self.days(stops, &ys, at, few, high, t, &mut out);
        if let Some(stop) = stops.get(at) {
            out.push(self.render_stop(stop, ys[at], t, cx));
        }
        // The strokes: those with no room of their own are pooled.
        let mut i = 0;
        while i < n {
            if i == lens.here && i != at {
                i += 1;
                continue;
            }
            if alone(&ys, i) >= 3.5 || i == at {
                let colour = match mood(&stops[i]) {
                    _ if i == lens.here => t.accent,
                    Mood::Plain if i == at => t.text,
                    mood => mood.colour(t),
                };
                let long = length(stops[i].ms).max(if i == lens.here { 14.0 } else { 0.0 });
                strokes.line(ys[i], long, if i == at { 3.0 } else { 2.0 }, colour);
                if self.pinned(chat, &stops[i]) {
                    strokes.pin(ys[i], t.text);
                }
                i += 1;
                continue;
            }
            let slot = (ys[i] / 3.0).round();
            let same = |j: &usize| {
                (ys[*j] / 3.0).round() == slot
                    && alone(&ys, *j) < 3.5
                    && *j != at
                    && *j != lens.here
            };
            let to = (i..n).take_while(same).last().unwrap_or(i) + 1;
            let group = &stops[i..to];
            let worst = group.iter().map(mood).min().unwrap_or(Mood::Plain);
            let colour = if worst == Mood::Changed { t.text_dim } else { worst.colour(t) };
            let long = group.iter().map(|s| length(s.ms)).fold(4.0, f32::max);
            strokes.line(slot * 3.0, long, 1.0, colour);
            if group.iter().any(|s| self.pinned(chat, s)) {
                strokes.pin(slot * 3.0, t.text);
            }
            i = to;
        }
        if lens.here != at
            && let Some(stop) = stops.get(lens.here)
        {
            let y = ys[lens.here];
            let right = strokes.right;
            strokes.all.push(((right - 29.0, y - 4.0, 29.0, 8.0), t.bg));
            strokes.line(y, length(stop.ms).max(14.0), 3.0, t.accent);
        }
        out
    }

    /// The day's name where the first prompt of a day stands.
    #[expect(clippy::too_many_arguments, reason = "what the lens is drawn from")]
    fn days(
        &self,
        stops: &[Stop],
        ys: &[f32],
        at: usize,
        few: bool,
        high: f32,
        t: &ChromeTheme,
        out: &mut Vec<AnyElement>,
    ) {
        let now = epoch_now_ms();
        let (mut day, mut last) = (None, HEAD);
        for (i, stop) in stops.iter().enumerate().filter(|_| stops.len() > 4) {
            let Some(when) = stop.at else { continue };
            if day.replace(when).is_some_and(|day| when::same_day(day, when)) {
                continue;
            }
            let clear = (ys[i] - ys[at]).abs() > if few { 50.0 } else { 150.0 };
            if !clear || ys[i] - last <= 18.0 || ys[i] > high - AIR {
                continue;
            }
            last = ys[i];
            out.push(
                div()
                    .absolute()
                    .top(px(ys[i] - 8.0))
                    .left(px(tokens::SPACE_LG))
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(px(16.0))
                    .text_color(hsla(t.text_faint))
                    .children(when::day_short(when, now))
                    .into_any_element(),
            );
        }
    }

    /// The card of the prompt pointed at.
    fn render_stop(
        &self,
        stop: &Stop,
        y: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("rail-card")
            .debug_selector(|| "rail-card".into())
            .absolute()
            .top(px(y - CARD / 2.0))
            .left(px(EDGE))
            .right(px(46.0))
            .px(px(11.0))
            .pt(px(8.0))
            .pb(px(9.0))
            .bg(hsla(t.bg_elev))
            .border(trunkr_ui::line())
            .border_color(hsla(t.border))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .cursor_pointer()
            .text_right()
            .text_color(hsla(t.text))
            .child(
                div()
                    .truncate()
                    .text_size(px(tokens::UI_FONT_MD))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(words_of(stop)),
            )
            .child(
                div()
                    .truncate()
                    .h(px(17.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .line_height(px(17.0))
                    .text_color(hsla(t.text_dim))
                    .child(match (stop.answer.is_empty(), stop.outcome) {
                        (true, None) => "Works on it".to_owned(),
                        (true, _) => "No answer".to_owned(),
                        _ => stop.answer.clone(),
                    }),
            )
            .child(self.quiet(stop, t))
            .on_click(cx.listener(|this, _, window, cx| this.take_stop(window, cx)))
            .into_any_element()
    }

    /// The places where the words looked for stand.
    fn found(
        &self,
        lens: &Lens,
        stops: &[Stop],
        high: f32,
        strokes: &mut Strokes,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let note = |y: f32, words: &'static str| {
            div()
                .absolute()
                .top(px(y))
                .right(px(74.0))
                .text_size(px(tokens::UI_FONT_XS))
                .line_height(px(16.0))
                .text_color(hsla(t.text_faint))
                .child(words)
                .into_any_element()
        };
        if lens.hits.is_empty() {
            out.push(note(HEAD + 16.0, "Nothing found"));
        }
        let place = |i: usize| at_place(lens.places.get(i).copied().unwrap_or_default(), high);
        let mut hit: Vec<bool> = vec![false; stops.len()];
        lens.hits.iter().for_each(|h| {
            if let Some(hit) = hit.get_mut(h.stop) {
                *hit = true;
            }
        });
        let chosen = lens.hits.get(lens.hit).map(|h| h.stop);
        for (i, stop) in stops.iter().enumerate() {
            let (thick, colour) = match hit[i] {
                true => (if chosen == Some(i) { 3.0 } else { 2.0 }, t.text),
                false => (1.0, mood(stop).colour(t).with_alpha(0.35)),
            };
            strokes.line(place(i), length(stop.ms), thick, colour);
        }
        let room = ((high - HEAD - 6.0 - 2.0 * PART) / ROW).floor().max(1.0) as usize;
        let shown = window_of(lens.hits.len(), lens.hit, room);
        let mut y = HEAD + 6.0;
        let mut part = Part::Prompt;
        for k in shown {
            let hit = &lens.hits[k];
            if hit.part != part {
                part = hit.part;
                let words = if part == Part::Answer { "In answers" } else { "In its work" };
                out.push(note(y + 8.0, words));
                y += PART;
            }
            let is = k == lens.hit;
            if let Some(stop) = stops.get(hit.stop) {
                out.push(found_row(k, hit, stop, y, is, self.quiet(stop, t), t, cx));
                if is {
                    let to = strokes.right - length(stop.ms) - 3.0;
                    let middle = y + (ROW - 2.0) / 2.0;
                    strokes.curve = Some(((strokes.right - 49.0, middle), (to, place(hit.stop))));
                }
            }
            y += ROW;
        }
        out
    }
}

/// What a prompt is called: its words, or its pictures.
fn words_of(stop: &Stop) -> String {
    match (stop.text.is_empty(), stop.pictures) {
        (true, 1) => "A picture".to_owned(),
        (true, n) if n > 1 => format!("{n} pictures"),
        _ => stop.text.clone(),
    }
}

#[expect(clippy::too_many_arguments, reason = "one row of a list")]
fn found_row(
    k: usize,
    hit: &Hit,
    stop: &Stop,
    y: f32,
    is: bool,
    quiet: gpui::Div,
    t: &ChromeTheme,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let (words, at) = near(&hit.words, hit.at.clone());
    let mark = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        color: Some(hsla(t.text)),
        underline: Some(UnderlineStyle {
            thickness: px(2.0),
            color: Some(hsla(t.text)),
            wavy: false,
        }),
        ..Default::default()
    };
    let marks = (!at.is_empty()).then(|| (at.clone(), mark));
    let own = hit.part == Part::Prompt;
    div()
        .id(("rail-hit", k))
        .debug_selector(move || format!("rail-hit-{k}"))
        .absolute()
        .top(px(y))
        .left(px(tokens::SPACE_SM))
        .right(px(TOUCH + 17.0))
        .h(px(ROW - 2.0))
        .flex()
        .flex_col()
        .justify_center()
        .px(px(11.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(is, |d| d.bg(hsla(t.bg_elev)).border_color(hsla(t.border)))
        .when(!is, |d| d.hover(|s| s.bg(hsla(t.hover))))
        .cursor_pointer()
        .text_right()
        .child(
            div()
                .truncate()
                .text_size(px(tokens::UI_FONT_SM))
                .line_height(px(18.0))
                .text_color(hsla(if own { t.text } else { t.text_dim }))
                .child(StyledText::new(words).with_highlights(marks)),
        )
        .child(match own {
            true => quiet,
            false => div()
                .truncate()
                .text_size(px(tokens::UI_FONT_XS))
                .line_height(px(17.0))
                .text_color(hsla(t.text_faint))
                .child(format!("to \u{201c}{}\u{201d}", prefix(&words_of(stop), 80))),
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            if let Some(lens) = &mut this.rail.lens {
                lens.hit = k;
            }
            this.take_stop(window, cx);
        }))
        .into_any_element()
}

/// Which place is nearest to `y`.
fn nearest(places: &[f32], y: f32, high: f32) -> usize {
    let far = |p: &f32| (at_place(*p, high) - y).abs();
    let all = places.iter().enumerate();
    all.min_by(|a, b| far(a.1).total_cmp(&far(b.1))).map_or(0, |(i, _)| i)
}

type Rect = (f32, f32, f32, f32);

/// What is painted in the lens beside its words.
struct Strokes {
    all: Vec<(Rect, Rgba)>,
    curve: Option<((f32, f32), (f32, f32))>,
    right: f32,
}

impl Strokes {
    fn line(&mut self, y: f32, long: f32, thick: f32, colour: Rgba) {
        self.all.push(((self.right - long, y - thick / 2.0, long, thick), colour));
    }

    fn pin(&mut self, y: f32, colour: Rgba) {
        self.all.push(((self.right + 4.0, y - 2.0, 4.0, 4.0), colour));
    }
}

fn quad(b: Bounds<Pixels>, (x, y, w, h): Rect, round: f32, colour: Rgba, window: &mut Window) {
    let at = b.origin + point(px(x), px(y));
    let quad = gpui::fill(Bounds::new(at, size(px(w), px(h))), hsla(colour));
    window.paint_quad(quad.corner_radii(trunkr_ui::rpx(round)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn even(n: usize) -> Vec<f32> {
        (0..n).map(|i| i as f32 / n as f32).collect()
    }

    /// WHEN the lens stands on any prompt THEN all strokes keep their order inside the lane, and
    /// the words around it never touch.
    #[test]
    fn strokes_keep_their_order_and_the_words_their_room() {
        for (n, high) in
            [(1, 500.0), (3, 300.0), (12, 700.0), (40, 700.0), (300, 640.0), (60, 240.0)]
        {
            // All of a piece at the end as well: that is how a long answer leaves them.
            let packed = |i: usize| 0.9 + i as f32 / n as f32 / 10.0;
            for places in [even(n), (0..n).map(packed).collect()] {
                for at in 0..n {
                    let (ys, few) = spread(&places, at, high);
                    let ordered = ys.windows(2).all(|w| w[0] <= w[1] + 0.01);
                    assert!(ordered, "{n} {at}: {ys:?}");
                    assert!(ys[0] >= AIR - 0.01 && ys[n - 1] <= high - AIR + 0.01, "{n} {at}");
                    let room = |i: usize| i.abs_diff(at).min(if few { 9 } else { 4 });
                    for i in (0..n).filter(|i| *i != at && (few || i.abs_diff(at) <= 5)) {
                        let to = if i < at { ys[i + 1] - ys[i] } else { ys[i] - ys[i - 1] };
                        let least = if room(i) == 1 { 55.9 } else { 19.9 };
                        assert!(to >= least || high < 300.0, "{n} {at} {i}: {to}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_stop_with_much_room_stays_where_it_is() {
        let (ys, _) = spread(&[0.1, 0.5, 0.9], 1, 800.0);
        assert_eq!(ys[1], at_place(0.5, 800.0));
        assert_eq!(nearest(&[0.1, 0.5, 0.9], 420.0, 800.0), 1);
        assert_eq!(nearest(&[], 1.0, 800.0), 0);
    }

    #[test]
    fn a_hit_far_into_its_line_shows() {
        let words = "The long way there goes on and on until the cart is right";
        let at = words.find("cart").unwrap();
        let (short, range) = near(words, at..at + 4);
        assert_eq!(&short[range], "cart");
        assert!(short.starts_with('\u{2026}') && short.len() < words.len());
        assert_eq!(near("a cart", 2..6), ("a cart".into(), 2..6));
    }

    #[test]
    fn the_rows_of_a_search_follow_the_one_chosen() {
        assert_eq!(window_of(3, 0, 8), 0..3);
        assert_eq!(window_of(20, 0, 8), 0..8);
        assert_eq!(window_of(20, 10, 8), 6..14);
        assert_eq!(window_of(20, 19, 8), 12..20);
        assert_eq!(window_of(0, 0, 8), 0..0);
        assert_eq!(tops([10.0, 5.0].into_iter()), [0.0, 10.0, 15.0]);
    }
}
