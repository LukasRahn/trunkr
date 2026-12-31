//! The way through a conversation beside its scroll bar: a stroke for each of the user's own
//! prompts, which under the pointer opens into what they asked and what came of it. Typing finds
//! words in all of it, the user's own first. How it moves and looks is [`super::reel`]'s.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AppContext as _, Bounds, ClickEvent, Context, DispatchPhase, Entity, Focusable,
    FollowMode, HitboxBehavior, InteractiveElement, IntoElement, ListOffset, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    ScrollWheelEvent, StatefulInteractiveElement, Styled, Subscription, Task, Window, canvas, div,
    point, px, relative, size,
};
use trunkr_chat::model::{Chat, Kind};
use trunkr_chat::page;
use trunkr_chat::rows::{Row, took_words};
use trunkr_chat::trail::{self, Part, Stop};
use trunkr_chat::when;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_ui::{FieldLook, TextField, TextFieldEvent, TextFieldOptions, Tip, hsla, motion};

use super::down::Down;
use super::marks::{Mood, length};
use super::reel::{self, Mark, Over, Reel, STRIP, thumb_of};
use super::stage::{self, Beat, MORPH, Paints, SOFT, Sheet, Spring, lerp};
use super::stills::ABOUT_HIGH;
use super::{COLUMN, ChatView, OVERDRAW};

/// The lane beside the text: wider where the text leaves room for it.
const LANE: f32 = 16.0;
const WIDE_LANE: f32 = 24.0;
const THUMB: f32 = 32.0;
const OPENS: Duration = Duration::from_millis(120);
const CLOSES: Duration = Duration::from_millis(250);
/// It opens by the pointer only so long after a key in the field: no word goes astray.
const TYPES: Duration = Duration::from_millis(1500);
/// Words that were found stay marked so long after the way to them.
const MARKED: Duration = Duration::from_secs(5);
/// Over a message that was come to.
const HEAD: f32 = 24.0;
/// How far down the chat something in a long message stands once it was gone to.
const SEEN: f32 = 0.3;
/// How high a line of an answer is.
const LINE: f32 = 22.0;

#[derive(Default)]
pub(super) struct Rail {
    stops: Rc<Vec<Stop>>,
    /// The state of the conversation they are of, and how often they changed.
    of: Option<u64>,
    turned: u64,
    /// What the reel was told last: the stops, the pins, the hour.
    told: Option<(u64, u64, u64)>,
    /// How high each row was when it was drawn last.
    heights: HashMap<(u8, u64), f32>,
    /// What the agent's words not drawn yet are about as high as, by their length and the room.
    guesses: HashMap<(u8, u64), (usize, f32, f32)>,
    pub reel: Reel,
    seek: Option<Seek>,
    /// Until it opens, or closes.
    wait: Option<Task<()>>,
    /// The pointer opened it, and closes it.
    by_pointer: bool,
    /// The pointer is at the strokes, or on the scroll bar.
    near: Option<(f32, f32)>,
    /// There is a scroll bar.
    bar: bool,
    /// After a jump it opens again only once the pointer has left the strokes.
    latch: bool,
    /// What the wheel has not used yet.
    wheel: f32,
    lane: Rc<Cell<Bounds<Pixels>>>,
    held: Option<Held>,
    /// The last key in the message field.
    pub typed: Option<Instant>,
    /// Words that were found and gone to.
    marked: Option<(String, Task<()>)>,
    glide: Option<Glide>,
    /// How far the end is below what is in view.
    pub below: f32,
    pub down: Down,
    /// How clear the conversation is: a long way goes through the dark.
    dip: Option<Spring>,
    beat: Beat,
    /// How far the glide still has to go, and where the messages drawn stood then.
    pub left: Rc<Cell<f32>>,
    pub bubbles: Rc<RefCell<Bubbles>>,
    /// Where the list was left by a jump: the message that was gone to stays the one read.
    stays: Option<(ListOffset, u8)>,
}

/// The field words are looked for in.
struct Seek {
    field: Entity<TextField>,
    _sub: Subscription,
}

/// Where the user's messages stand, for the plate that flies to one.
#[derive(Default)]
pub(super) struct Bubbles {
    /// The conversation's width they were drawn in.
    wide: f32,
    /// Left, width and height of each that is only words.
    known: HashMap<u64, (f32, f32, f32)>,
    /// The one flown to, and how far the list had still to go then.
    goal: Option<(Bounds<Pixels>, f32)>,
}

impl Bubbles {
    pub(super) fn stands(&mut self, id: u64, at: Bounds<Pixels>, bare: bool, goal: Option<f32>) {
        if bare {
            let of = |v: Pixels| f32::from(v);
            self.known.insert(id, (of(at.left()), of(at.size.width), of(at.size.height)));
        }
        if let Some(left) = goal {
            self.goal = Some((at, left));
        }
    }
}

/// The lane under a pressed button.
#[derive(Clone, Copy)]
struct Held {
    from: f32,
    /// From the thumb's top to the pointer.
    grab: f32,
    moves: bool,
    /// It was the strokes that were pressed, not the bar.
    strip: bool,
}

/// The list on its way.
struct Glide {
    /// An entry, and which part of a long one; `None`: the end.
    to: Option<(u64, f32)>,
    /// How far it still has to scroll.
    left: Spring,
    /// Frames until it begins: the rows there have to be measured first.
    waits: u8,
}

/// What a long way shows of itself: no more than the list knows the rows of.
fn last_bit(room: f32) -> f32 {
    (0.7 * room).min(OVERDRAW)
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

/// Where the eyes are in a room of `high` that is scrolled `at` of `most`: near its top, and at the
/// end of the conversation near its foot.
fn read_at(at: f32, most: f32, high: f32) -> f32 {
    let part = if most > 0.0 { (at / most).clamp(0.0, 1.0) } else { 1.0 };
    at + lerp(130.0_f32.min(high / 2.0), high - 40.0, part.powi(8))
}

fn mood(stop: &Stop) -> Mood {
    Mood::of(stop.outcome, stop.waited, !stop.changed.is_empty())
}

/// What a prompt is called: its words, or its pictures.
fn words_of(stop: &Stop) -> String {
    match (stop.text.is_empty(), stop.pictures) {
        (true, 1) => "A picture".to_owned(),
        (true, n) if n > 1 => format!("{n} pictures"),
        _ => stop.text.clone(),
    }
}

/// The stops as they show at `now`; `pinned` tells which are.
fn marks(stops: &[Stop], now: u64, pinned: impl Fn(&Stop) -> bool) -> Vec<Mark> {
    let mut days = stops.iter().filter_map(|stop| stop.at);
    let first = days.next();
    let several = first.is_some_and(|first| days.any(|at| !when::same_day(first, at)));
    let mut day = None;
    let mark = |stop: &Stop| {
        let begins = stop.at.is_some_and(|at| {
            day.replace(at).is_none_or(|day| !when::same_day(day, at)) && several
        });
        let clock = stop.at.and_then(when::clock).unwrap_or_default();
        let day_of = stop.at.and_then(|at| when::day_short(at, now));
        let today = stop.at.is_some_and(|at| when::same_day(at, now));
        let sum = stop.changed.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let files = match stop.changed.len() {
            0 => None,
            1 => Some("1 file".to_owned()),
            n => Some(format!("{n} files")),
        };
        Mark {
            entry: stop.id,
            words: words_of(stop),
            answer: match (stop.answer.is_empty(), stop.outcome) {
                (true, None) => "Works on it".to_owned(),
                (true, _) => "No answer".to_owned(),
                _ => stop.answer.clone(),
            },
            mood: mood(stop),
            long: length(stop.ms),
            pinned: pinned(stop),
            day: day_of.clone().filter(|_| begins),
            on: day_of.filter(|_| !today).unwrap_or_else(|| clock.clone()),
            clock,
            when: stop.at.and_then(|at| when::short(at, now)).unwrap_or_default(),
            took: stop.ms.filter(|ms| *ms >= 1000).map(took_words),
            files: files.map(|files| (files, sum.0, sum.1)),
        }
    };
    stops.iter().map(mark).collect()
}

/// How many letters go into a line of a chat so wide.
fn letters(wide: f32) -> f32 {
    (wide / 7.4).max(20.0)
}

/// How many letters' room `text` takes with its line breaks, `letters` to a line.
fn takes(text: &str, letters: f32) -> usize {
    text.len() + text.matches('\n').count() * letters as usize / 2
}

/// Tells how many lines the plate's words take.
fn measure(window: &Window) -> impl Fn(&str, bool, f32, usize) -> usize + '_ {
    |words, bold, room, most| {
        stage::lines(words, if bold { 14.0 } else { 13.0 }, bold, room, most, window)
    }
}

impl ChatView {
    /// The user's prompts with what came of them.
    fn stops(&mut self) -> Rc<Vec<Stop>> {
        let now = self.chat().revision;
        if self.rail.of != Some(now) {
            let stops = trail::stops(self.talk.chat());
            if *self.rail.stops != stops {
                self.rail.stops = Rc::new(stops);
                self.rail.turned += 1;
            }
            self.rail.of = Some(now);
        }
        self.rail.stops.clone()
    }

    /// What a row not drawn yet is about as high as.
    fn guess(chat: &Chat, row: &Row, wide: f32) -> f32 {
        let letters = letters(wide);
        let words = |id: &u64| match chat.thread.entry(*id).map(|e| &e.kind) {
            Some(Kind::User { text, images, .. }) => {
                (text.len().min(1800), if images.is_empty() { 0.0 } else { 140.0 })
            }
            Some(Kind::Text { text, .. }) => {
                let more = page::count(text) as f32 * ABOUT_HIGH;
                (takes(&page::without(text), letters), more)
            }
            _ => (0, 0.0),
        };
        match row {
            Row::User(id) => {
                let (len, more) = words(id);
                64.0 + more + (len as f32 / letters).floor() * LINE
            }
            Row::Text(id) => {
                let (len, more) = words(id);
                12.0 + more + (len as f32 / letters).ceil() * LINE
            }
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

    fn scrolled(&self, tops: &[f32]) -> f32 {
        let top = self.list.logical_scroll_top();
        let row = tops.get(top.item_ix).or(tops.last()).copied().unwrap_or_default();
        row + f32::from(top.offset_in_item)
    }

    /// Which message the reader is at; `None`: the one that was gone to.
    fn reads(&mut self, tops: &[f32]) -> Option<usize> {
        let top = self.list.logical_scroll_top();
        if self.rail.glide.is_some() {
            return None;
        }
        if let Some((at, fresh)) = &mut self.rail.stays {
            let same = (at.item_ix, at.offset_in_item) == (top.item_ix, top.offset_in_item);
            // The list may have to stop before it, at its own end.
            if same || *fresh > 0 {
                (*at, *fresh) = (top, fresh.saturating_sub(1));
                return None;
            }
            self.rail.stays = None;
        }
        let high = f32::from(self.list.viewport_bounds().size.height);
        let most = tops.last().copied().unwrap_or_default() - high;
        let line = read_at(self.scrolled(tops), most, high);
        let above = self.shown.iter().zip(tops).take_while(|(_, top)| **top <= line);
        let mine = above.filter_map(|((row, _), _)| match row {
            Row::User(id) => Some(*id),
            _ => None,
        });
        let id = mine.last()?;
        // At a command the reader is still at the prompt above it.
        let stops = &self.rail.stops;
        (!stops.is_empty()).then(|| stops.partition_point(|s| s.id <= id).saturating_sub(1))
    }

    /// What the reel shows is what the conversation is now.
    fn tell_reel(&mut self, window: &Window) {
        let stops = self.stops();
        let now = epoch_now_ms();
        let state = (self.rail.turned, self.pins.turned, now / 3_600_000);
        if self.rail.told != Some(state) {
            self.rail.told = Some(state);
            let chat = self.chat();
            let marks = marks(&stops, now, |stop| self.pinned(chat, stop));
            self.rail.reel.follow(marks, &measure(window));
        }
        let lane = self.rail.lane.get().size;
        self.rail.reel.stands_in((f32::from(lane.width), f32::from(lane.height)), COLUMN);
    }

    /// Whether the message or its answer is pinned.
    fn pinned(&self, chat: &Chat, stop: &Stop) -> bool {
        self.pins.has(chat, stop.id) || stop.answered.is_some_and(|id| self.pins.has(chat, id))
    }

    fn pin_chosen(&mut self, cx: &mut Context<Self>) {
        let mark = self.rail.reel.chosen().map(|row| row.mark);
        let Some(stop) = mark.and_then(|i| self.rail.stops.get(i)) else { return };
        let (id, answered) = (stop.id, stop.answered);
        let has = |id: &u64| self.pins.has(self.chat(), *id);
        let mut of: Vec<u64> = [Some(id), answered].into_iter().flatten().filter(has).collect();
        let on = of.is_empty();
        if on {
            of.push(id);
        }
        of.into_iter().for_each(|id| self.toggle_pin(id, cx));
        self.rail.reel.pinned(on);
    }

    // ---- open and close ------------------------------------------------------------------------

    /// Opens the search in it, for `find` where that is given.
    pub(crate) fn open_rail(
        &mut self,
        find: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.place.is_some() || self.covered(cx) {
            return;
        }
        self.tell_reel(window);
        if self.rail.reel.is_empty() {
            return;
        }
        let field = self.opens(false, true, window, cx);
        self.rail.reel.look(&measure(window));
        field.update(cx, |field, cx| match find {
            Some(find) => field.set_text(find, cx),
            None => field.select_all(cx),
        });
        cx.notify();
    }

    /// What comes with it when it opens: the field, which has the keys where `keys` says so.
    fn opens(
        &mut self,
        by_pointer: bool,
        keys: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextField> {
        if !self.rail.reel.open {
            self.rail.seek = None;
        }
        let seek =
            self.rail.seek.get_or_insert_with(|| {
                let placeholder = "Find in this chat".into();
                let options = TextFieldOptions { placeholder, ..Default::default() };
                let field = cx.new(|cx| TextField::new(options, cx).look(FieldLook::Bare));
                let sub =
                    cx.subscribe_in(&field, window, |this, _, e: &TextFieldEvent, window, cx| {
                        match e {
                            TextFieldEvent::Changed => this.look_for(window, cx),
                            TextFieldEvent::Submit => this.take(this.rail.reel.at(), window, cx),
                        }
                    });
                Seek { field, _sub: sub }
            });
        let field = seek.field.clone();
        if keys {
            window.focus(&field.focus_handle(cx), cx);
        }
        (self.rail.wait, self.rail.marked, self.popup) = (None, None, None);
        self.rail.by_pointer = by_pointer;
        field
    }

    pub(super) fn close_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whoever took the keys meanwhile keeps them.
        if let Some(seek) = &self.rail.seek
            && self.rail.reel.open
            && seek.field.focus_handle(cx).contains_focused(window, cx)
        {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        self.drop_rail(cx);
    }

    /// It goes without taking the keys anywhere: another pane is taking them.
    pub(crate) fn drop_rail(&mut self, cx: &mut Context<Self>) {
        self.rail.wait = None;
        if self.rail.reel.open {
            self.rail.reel.close();
            cx.notify();
        }
    }

    /// Something lies over the chat, or another page shows: it is in the way.
    pub(super) fn rail_in_the_way(&self, cx: &gpui::App) -> bool {
        let over = self.covered(cx) || self.place.is_some();
        self.rail.reel.open && over
    }

    /// The words looked for, lower case, or those that were just found.
    pub(super) fn looks_for(&self, cx: &gpui::App) -> Option<String> {
        if !self.rail.reel.open {
            return self.rail.marked.as_ref().map(|(words, _)| words.clone());
        }
        let field = &self.rail.seek.as_ref()?.field;
        let find = field.read(cx).text(cx).trim().to_lowercase();
        (!find.is_empty()).then_some(find)
    }

    fn look_for(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = self.looks_for(cx).unwrap_or_default();
        if !self.rail.reel.open || find.is_empty() && !self.rail.reel.find {
            return;
        }
        self.tell_reel(window);
        let hits = trail::search(self.chat(), &self.rail.stops, &find);
        let mut rows: Vec<reel::Row> = hits
            .into_iter()
            .map(|hit| {
                let mut row = reel::Row::new(hit.part, hit.stop, hit.entry);
                row.found = Some((hit.words, hit.at));
                row
            })
            .collect();
        rows.sort_by_key(|row| (row.part, row.entry));
        self.rail.by_pointer = false;
        self.rail.wait = None;
        let lines = measure(window);
        self.rail.reel.look(&lines);
        self.rail.reel.sift(&find, rows, &lines);
        cx.notify();
    }

    /// From the list back to the roll.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rail.reel.back(&measure(window));
        if let Some(seek) = &self.rail.seek {
            seek.field.update(cx, |field, cx| field.set_text("", cx));
        }
        cx.notify();
    }

    /// The keys while it is open. Whether this one was its.
    pub(super) fn rail_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.rail.reel.open {
            return false;
        }
        let Some(field) = self.rail.seek.as_ref().map(|seek| seek.field.clone()) else {
            return false;
        };
        if field.read(cx).is_composing(cx) {
            return false;
        }
        let typed = !field.read(cx).text(cx).is_empty();
        if !field.focus_handle(cx).contains_focused(window, cx) {
            // The keys are another field's.
            if key == "escape" {
                self.close_rail(window, cx);
            }
            return key == "escape";
        }
        let reel = &mut self.rail.reel;
        match key {
            "escape" if typed => self.go_back(window, cx),
            "escape" => self.close_rail(window, cx),
            "backspace" if !typed && reel.find => self.go_back(window, cx),
            "space" if !typed => self.pin_chosen(cx),
            "up" => reel.go(-1, &measure(window)),
            "down" => reel.go(1, &measure(window)),
            "pageup" => reel.go_day(-1, &measure(window)),
            "pagedown" => reel.go_day(1, &measure(window)),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// The same for a key that is an action of the field's.
    pub(super) fn rail_takes(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.rail_key(key, window, cx) {
            cx.stop_propagation();
        }
    }

    // ---- the way to a message ------------------------------------------------------------------

    /// Goes to what row `i` of the reel stands for, and closes.
    fn take(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((entry, part)) = self.rail.reel.row(i).map(|row| (row.entry, row.part)) else {
            return;
        };
        let find = if self.rail.reel.open { self.looks_for(cx) } else { None };
        let page = find.as_deref().and_then(|find| self.page_with(entry, find));
        let down = find.as_deref().map_or(0.0, |find| self.spot(entry, find));
        self.rail.bubbles.borrow_mut().goal = None;
        self.leave_page(cx);
        let short = match page {
            Some(page) => self.find_page(page, cx),
            None => self.travel((entry, down), cx),
        };
        let first = matches!(self.shown.first(), Some((Row::User(id), _)) if *id == entry);
        let top = short + if first { tokens::SPACE_LG } else { HEAD };
        let left = f32::from(self.rail.lane.get().left());
        let known = self.rail.bubbles.borrow().known.get(&entry).copied();
        let at = known.filter(|_| part == Part::Prompt);
        if let Some(seek) = &self.rail.seek
            && seek.field.focus_handle(cx).contains_focused(window, cx)
        {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        self.rail.reel.fly(i);
        self.rail.reel.lands_at(at.map(|(x, w, h)| (x - left, top, w, h)), self.rail.left.get());
        (self.rail.wait, self.rail.latch) = (None, true);
        self.rail.marked = find.map(|find| {
            let goes = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(MARKED).await;
                let _ = this.update(cx, |this, cx| {
                    this.rail.marked = None;
                    cx.notify();
                });
            });
            (find, goes)
        });
        cx.notify();
    }

    /// How far down entry `id` the words `find` are, 0 to 1, pages above them and all.
    pub(super) fn spot(&self, id: u64, find: &str) -> f32 {
        let Some(Kind::Text { text, .. }) = self.chat().thread.entry(id).map(|e| &e.kind) else {
            return 0.0;
        };
        let (text, pages) = page::without_at(text);
        let low = text.to_lowercase();
        let Some(at) = low.find(find) else { return 0.0 };
        let above = pages.partition_point(|page| *page <= at);
        self.part_at(id, (&low, at), above, pages.len())
    }

    /// How far down entry `id`, which says `text`, the `nth` page written in it begins.
    pub(super) fn page_part(&self, id: u64, text: &str, nth: usize) -> f32 {
        let (words, pages) = page::without_at(text);
        let at = pages.get(nth).copied().unwrap_or_default();
        self.part_at(id, (&words, at), nth, pages.len())
    }

    /// How far down entry `id` byte `at` of its `words` is, with `above` of its `pages` before it.
    fn part_at(&self, id: u64, (words, at): (&str, usize), above: usize, pages: usize) -> f32 {
        let letters = letters(f32::from(self.list.viewport_bounds().size.width).min(COLUMN));
        let high = |text: &str| takes(text, letters) as f32 / letters * LINE;
        let page = self.stills.about_high(id);
        let all = high(words) + pages as f32 * page;
        (high(words.get(..at).unwrap_or_default()) + above as f32 * page) / all.max(1.0)
    }

    /// The list stands at entry `to`, and in a long one near the place that far down it.
    fn come_to(&mut self, (id, down): (u64, f32)) {
        let Some(row) = self.reveal(id) else { return };
        let high = self.list.viewport_bounds().size.height;
        let long = self.list.bounds_for_item(row).map_or(px(0.0), |b| b.size.height);
        if long > high * 0.6 {
            let offset = (long * down - high * SEEN).max(px(0.0));
            self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: offset });
        }
    }

    /// The place in a row `long` for [`Self::travel`] that ends with `over` of the row out of sight.
    pub(super) fn down_for(&self, over: f32, long: f32) -> f32 {
        let high = f32::from(self.list.viewport_bounds().size.height);
        (over + high * SEEN) / long.max(1.0)
    }

    /// Scrolls to `to`: all of a short way, of a long one its last bit. How much too low it will
    /// stand, as the conversation ends before.
    pub(super) fn travel(&mut self, to: (u64, f32), cx: &Context<Self>) -> f32 {
        let room = f32::from(self.list.viewport_bounds().size.height);
        let (was, rows) = (self.list.logical_scroll_top(), self.shown.len());
        let before = self.row_tops();
        let from = self.scrolled(&before);
        self.come_to(to);
        let now = self.list.logical_scroll_top();
        let tops = self.row_tops();
        let whole = self.scrolled(&tops) - from;
        let most = tops.last().copied().unwrap_or_default() - room - from;
        let by = whole.min(most);
        let short = whole - by;
        self.rail.stays = Some((now, 3));
        (self.rail.glide, self.rail.dip) = (None, None);
        self.rail.left.set(0.0);
        if !motion::moving(cx) || room < 1.0 || by.abs() < 1.0 {
            return short;
        }
        let known = (rows == self.shown.len()).then(|| self.measured(was, now)).flatten();
        let mut glide = Glide { to: Some(to), left: Spring::new(0.0, MORPH), waits: 0 };
        match known.filter(|far| far.abs() <= 1.15 * room) {
            Some(far) => {
                glide.left.now = far - short;
                self.rail.left.set(glide.left.now);
            }
            None => {
                self.come_to(to);
                (glide.left.now, glide.waits) = (by.signum() * last_bit(room), 2);
                let mut dip = Spring::new(0.1, SOFT);
                dip.to = 1.0;
                self.rail.dip = Some(dip);
            }
        }
        (self.rail.glide, self.rail.beat) = (Some(glide), Beat::default());
        short
    }

    /// Down to the newest: all of a short way, of a long one its last bit.
    pub(super) fn glide_to_end(&mut self, cx: &mut Context<Self>) {
        let room = f32::from(self.list.viewport_bounds().size.height);
        self.scrolled_by_hand();
        if !motion::moving(cx) || room < 1.0 || self.rail.below < 1.0 {
            return self.go_to_end(cx);
        }
        let end = ListOffset { item_ix: self.shown.len(), offset_in_item: px(0.0) };
        let far = self.measured(self.list.logical_scroll_top(), end).map(|far| far - room);
        // The last row is not measured while it grows.
        let far = far.unwrap_or(self.rail.below).max(0.0);
        let mut glide = Glide { to: None, left: Spring::new(0.0, MORPH), waits: 0 };
        match far <= 1.15 * room {
            true => glide.left.now = far,
            false => {
                self.list.scroll_to_end();
                (glide.left.now, glide.waits) = (last_bit(room), 2);
                let mut dip = Spring::new(0.1, SOFT);
                dip.to = 1.0;
                self.rail.dip = Some(dip);
            }
        }
        (self.rail.glide, self.rail.beat) = (Some(glide), Beat::default());
        cx.notify();
    }

    /// The message read is the one that shows, and no more the one that was gone to.
    pub(super) fn rail_reads_on(&mut self) {
        self.rail.stays = None;
    }

    /// Whether the list is on its way anywhere.
    pub(super) fn moves(&self) -> bool {
        self.rail.glide.is_some() || self.rail.dip.is_some()
    }

    pub(super) fn glides_to_end(&self) -> bool {
        self.rail.glide.as_ref().is_some_and(|glide| glide.to.is_none())
    }

    /// How far it is from `a` to `b`, where the list knows every row between. It stands at `a`
    /// afterwards.
    fn measured(&self, a: ListOffset, b: ListOffset) -> Option<f32> {
        let down = (a.item_ix, a.offset_in_item) <= (b.item_ix, b.offset_in_item);
        let (first, last) = if down { (a, b) } else { (b, a) };
        self.list.scroll_to(first);
        let high = |i: usize| self.list.bounds_for_item(i).map(|b| f32::from(b.size.height));
        let between: Option<f32> = (first.item_ix..last.item_ix).map(high).sum();
        self.list.scroll_to(a);
        let far = between? + f32::from(last.offset_in_item - first.offset_in_item);
        Some(if down { far } else { -far })
    }

    /// The list goes on its way. Whether it does so after this frame too.
    fn glides(&mut self) -> bool {
        let moving = self.rail.glide.is_some() || self.rail.dip.is_some();
        let secs = self.rail.beat.passed(moving);
        let Some(mut glide) = self.rail.glide.take() else {
            if let Some(dip) = &mut self.rail.dip {
                dip.run(secs);
            }
            self.rail.dip.take_if(|dip| dip.rests());
            return moving;
        };
        if glide.waits > 0 {
            glide.waits -= 1;
            if glide.waits == 0 {
                self.list.scroll_by(px(-glide.left.now));
                self.rail.left.set(glide.left.now);
            }
            self.rail.glide = Some(glide);
            return true;
        }
        if let Some(dip) = &mut self.rail.dip {
            dip.run(secs);
        }
        let was = glide.left.now;
        glide.left.run(secs);
        if glide.left.now.abs() < 0.5 && glide.left.speed.abs() < 40.0 {
            self.rail.left.set(0.0);
            match glide.to {
                Some(to) => {
                    self.come_to(to);
                    self.rail.stays = Some((self.list.logical_scroll_top(), 3));
                }
                None => {
                    self.list.set_follow_mode(FollowMode::Tail);
                    self.list.scroll_to_end();
                }
            }
        } else {
            self.list.scroll_by(px(was - glide.left.now));
            self.rail.left.set(glide.left.now);
            self.rail.glide = Some(glide);
        }
        true
    }

    /// How clear the conversation is.
    pub(super) fn dip(&self) -> f32 {
        self.rail.dip.map_or(1.0, |dip| dip.now)
    }

    /// The user scrolls: nothing else does.
    pub(super) fn scrolled_by_hand(&mut self) {
        (self.rail.glide, self.rail.dip, self.rail.stays) = (None, None, None);
        self.rail.left.set(0.0);
    }

    // ---- the pointer ---------------------------------------------------------------------------

    /// Whether the pointer may not open it now.
    fn busy(&self, cx: &Context<Self>) -> bool {
        self.rail.typed.is_some_and(|at| at.elapsed() < TYPES)
            || self.composer.read(cx).is_composing(cx)
            || self.covered(cx)
            || self.place.is_some()
    }

    /// The pointer is at `at` of the lane, or gone; `on`: nothing lies over it there.
    fn pointer_at(
        &mut self,
        at: Option<(f32, f32)>,
        on: bool,
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rail.held.is_some() {
            return;
        }
        let rail = &mut self.rail;
        let strokes = at.filter(|at| on && rail.reel.opens_at(*at, rail.bar));
        if rail.latch && strokes.is_some() {
            return;
        }
        rail.latch = false;
        if rail.reel.open {
            return self.points_open(at, window, cx);
        }
        let near = strokes.filter(|_| !pressed && !self.busy(cx));
        let rail = &mut self.rail;
        if near.is_none() && rail.near.is_none() {
            return;
        }
        rail.near = near;
        let mark = near.map(|(_, y)| rail.reel.nearest(y));
        rail.reel.rise(mark);
        if near.is_none() {
            rail.wait = None;
        } else if rail.wait.is_none() {
            rail.wait = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(OPENS).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.rail.wait = None;
                    this.open_by_pointer(window, cx);
                });
            }));
        }
        cx.notify();
    }

    fn open_by_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, y)) = self.rail.near.filter(|_| self.rail.held.is_none()) else { return };
        self.tell_reel(window);
        // The pointer takes the keys from nothing but the message field.
        let keys = self.composer.focus_handle(cx).contains_focused(window, cx);
        self.opens(true, keys, window, cx);
        let mark = self.rail.reel.nearest(y);
        self.rail.reel.show(mark, &measure(window));
        cx.notify();
    }

    fn points_open(&mut self, at: Option<(f32, f32)>, window: &mut Window, cx: &mut Context<Self>) {
        let on = match at {
            Some(at) => self.rail.reel.points(at, &measure(window)),
            None => {
                self.rail.reel.left();
                false
            }
        };
        let composes = self.rail.seek.as_ref().is_some_and(|s| s.field.read(cx).is_composing(cx));
        let rail = &mut self.rail;
        let was = rail.near.is_some();
        rail.near = at.filter(|_| on);
        if on || rail.reel.find || !rail.by_pointer || composes {
            rail.wait = None;
        } else if rail.wait.is_none() {
            rail.wait = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(CLOSES).await;
                let _ = this.update_in(cx, |this, window, cx| this.close_rail(window, cx));
            }));
        }
        if on || was {
            cx.notify();
        }
    }

    fn rail_wheel(&mut self, e: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        const STEP: f32 = 40.0;
        cx.stop_propagation();
        let rail = &mut self.rail;
        rail.wheel -= match e.delta {
            gpui::ScrollDelta::Lines(lines) => lines.y.signum() * STEP,
            gpui::ScrollDelta::Pixels(p) => f32::from(p.y),
        };
        let steps = (rail.wheel / STEP).trunc();
        rail.wheel -= steps * STEP;
        for _ in 0..steps.abs().min(20.0) as usize {
            rail.reel.go(steps.signum() as isize, &measure(window));
        }
        cx.notify();
    }

    /// What lies at `at` was clicked.
    fn press_rail(&mut self, at: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        if !self.rail.reel.open {
            return;
        }
        self.rail.reel.points(at, &measure(window));
        match self.rail.reel.over() {
            Over::Nothing => {}
            Over::Strip => self.take(self.rail.reel.at(), window, cx),
            Over::Row(row) => self.take(row, window, cx),
            Over::Pin => self.pin_chosen(cx),
            Over::Find => self.open_rail(None, window, cx),
            Over::Back => self.go_back(window, cx),
        }
    }

    fn in_lane(&self, at: gpui::Point<Pixels>) -> (f32, f32) {
        let at = at - self.rail.lane.get().origin;
        (f32::from(at.x), f32::from(at.y))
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
        let at = self.in_lane(e.position);
        let tops = self.row_tops();
        let thumb = self.thumb(&tops);
        let strip = self.rail.reel.open || self.place.is_none() && self.rail.reel.in_strip(at);
        let (top, long, _) = thumb.unwrap_or((0.0, 0.0, 0.0));
        if thumb.is_none() && !strip {
            return;
        }
        let on = (top..=top + long).contains(&at.1);
        let grab = if on { at.1 - top } else { long / 2.0 };
        self.rail.wait = None;
        self.rail.held = Some(Held { from: at.1, grab, moves: false, strip });
        cx.notify();
    }

    /// The bar's thumb goes under the pointer.
    fn thumb_to(&mut self, held: Held, y: f32, cx: &mut Context<Self>) {
        let tops = self.row_tops();
        let Some((_, long, all)) = self.thumb(&tops) else { return };
        let high = f32::from(self.list.viewport_bounds().size.height);
        let part = ((y - held.grab) / (high - long).max(1.0)).clamp(0.0, 1.0);
        self.scrolled_by_hand();
        if part >= 1.0 {
            return self.go_to_end(cx);
        }
        self.list.pause_following_tail();
        let to = part * (all - high);
        let row = tops.partition_point(|top| *top <= to).saturating_sub(1);
        let offset = px(to - tops[row]);
        self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: offset });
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
            self.rail.reel.rise(None);
        }
        self.thumb_to(held, y, cx);
    }

    /// The button comes up: a press that did not move goes to the message there, or on the bar to
    /// that place.
    fn lane_up(&mut self, at: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.rail.held.take() else { return };
        self.rail.latch = true;
        if held.moves {
        } else if held.strip && self.rail.reel.open {
            self.press_rail(at, window, cx);
        } else if held.strip {
            self.tell_reel(window);
            self.take(self.rail.reel.nearest(at.1), window, cx);
        } else {
            self.thumb_to(held, at.1, cx);
        }
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------------------------

    pub(super) fn render_rail(
        &mut self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut moves = self.glides();
        let tops = self.row_tops();
        let thumb = self.thumb(&tops);
        let high = f32::from(self.list.viewport_bounds().size.height);
        self.rail.below = tops.last().map_or(0.0, |all| all - high - self.scrolled(&tops));
        let colour = hsla(if self.rail.held.is_some() { t.scroll_hover } else { t.scroll });
        let bar = thumb.map(|(top, long, _)| (top, long, colour));
        self.rail.bar = bar.is_some();
        let lane = self.rail.lane.get();
        let wide = f32::from(lane.size.width);
        let mut sheet = Sheet::default();
        if self.place.is_none() && (thumb.is_some() || self.rail.reel.shows()) {
            self.tell_reel(window);
            if self.rail.reel.is_empty() {
                self.close_rail(window, cx);
            }
            if let Some(here) = self.reads(&tops) {
                self.rail.reel.reads(here);
            }
            {
                let mut bubbles = self.rail.bubbles.borrow_mut();
                if bubbles.wide != wide {
                    *bubbles = Bubbles { wide, ..Bubbles::default() };
                }
                let goal = bubbles.goal.map(|(at, left)| {
                    let (from, size) = (at.origin - lane.origin, at.size);
                    let of = |v: Pixels| f32::from(v);
                    (of(from.x), of(from.y) - left, of(size.width), of(size.height))
                });
                self.rail.reel.lands_at(goal, self.rail.left.get());
            }
            moves |= self.rail.reel.pass(!motion::moving(cx), &measure(window));
            let words = |words: &str| stage::wide(words, 12.0, false, window);
            sheet = self.rail.reel.draw(&Paints::of(t), bar, self.size, &words);
        } else {
            sheet.shape(thumb_of(wide, bar));
        }
        if !self.rail.reel.shows() {
            self.rail.seek = None;
        }
        if moves {
            window.request_animation_frame();
        }
        let press = match thumb.is_some() && !self.rail.reel.open {
            true => {
                let roomy = (wide - COLUMN) / 2.0 > WIDE_LANE;
                let lane = div().id("chat-rail").debug_selector(|| "chat-rail".into());
                let lane = lane.absolute().top_0().right_0().h_full().cursor_default();
                let lane = lane.w(px(if roomy { WIDE_LANE } else { LANE }));
                Some(lane.on_mouse_down(MouseButton::Left, cx.listener(Self::lane_down)))
            }
            false => None,
        };
        let open = if self.rail.reel.open { self.render_open(cx) } else { Vec::new() };
        let field = self.rail.seek.as_ref().map(|seek| {
            // It has the keys from the start, and shows once something is looked for.
            let ((x, y, w, h), clear) =
                self.rail.reel.field.unwrap_or(((wide - 2.0, 0.0, 1.0, 20.0), 0.0));
            let field = div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).opacity(clear);
            let field = field.text_size(px(tokens::UI_FONT_MD)).line_height(px(20.0));
            field.overflow_hidden().child(seek.field.clone())
        });
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .line_height(relative(tokens::LINE_HEIGHT))
            .child(sheet.paint().absolute().inset_0())
            .child(self.rail_events(cx).absolute().inset_0())
            .children(press)
            .children(open)
            .children(field)
            .into_any_element()
    }

    /// Where the pointer works on it while it is open: the card, and the column of the strokes.
    fn render_open(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (x, top, foot) = self.rail.reel.card();
        let hand = !matches!(self.rail.reel.over(), Over::Nothing);
        let part = |id: &'static str| {
            let part = div().id(id).debug_selector(move || id.into()).absolute().occlude();
            let part = if hand { part.cursor_pointer() } else { part.cursor_default() };
            part.on_scroll_wheel(cx.listener(Self::rail_wheel))
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        };
        let card = part("chat-rail-card")
            .left(px(x))
            .right(px(STRIP))
            .top(px(top))
            .h(px((foot - top).max(0.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let at = this.in_lane(e.position());
                this.press_rail(at, window, cx);
            }));
        let strip = part("chat-rail-strip")
            .right_0()
            .top_0()
            .h_full()
            .w(px(STRIP))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::rail_down));
        let tips = self.rail.reel.tips().into_iter().map(|((x, y, w, h), words)| {
            let place = div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h));
            let key = if words == "Find" { super::menus::FIND_KEY } else { "Space" };
            let tip = Tip::new(words, format!("{words}  {key}"), div().size_full());
            place.child(tip).into_any_element()
        });
        [card.into_any_element(), strip.into_any_element()].into_iter().chain(tips).collect()
    }

    /// Pressed in the strokes' column: the button and the way back at once, the rest as in the lane.
    fn rail_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.in_lane(e.position);
        self.rail.reel.points(at, &measure(window));
        match self.rail.reel.over() {
            Over::Find | Over::Back => {
                cx.stop_propagation();
                self.press_rail(at, window, cx);
            }
            _ => self.lane_down(e, window, cx),
        }
    }

    /// Follows the pointer: it may leave the narrow lane, or the window.
    fn rail_events(&self, cx: &Context<Self>) -> gpui::Canvas<gpui::Hitbox> {
        let (cell, this) = (self.rail.lane.clone(), cx.weak_entity());
        let (open, held) = (self.rail.reel.open, self.rail.held.is_some());
        let near = self.rail.near.is_some();
        let view = this.clone();
        canvas(
            move |b, window, _| {
                if cell.replace(b).size != b.size {
                    window.on_next_frame(move |_, cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
                let wide = px(WIDE_LANE);
                let lane = Bounds::new(point(b.right() - wide, b.top()), size(wide, b.size.height));
                window.insert_hitbox(lane, HitboxBehavior::Normal)
            },
            move |b, lane, window, _| {
                let in_it = move |at: gpui::Point<Pixels>| {
                    let at = at - b.origin;
                    (f32::from(at.x), f32::from(at.y))
                };
                let moves = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    let on = lane.is_hovered(window);
                    if phase != DispatchPhase::Bubble || !(on || open || held || near) {
                        return;
                    }
                    let at = in_it(e.position);
                    let left = e.pressed_button == Some(MouseButton::Left);
                    let _ = moves.update(cx, |this, cx| match held {
                        true if left => this.lane_drag(at.1, window, cx),
                        true => this.rail.held = None,
                        false => {
                            let pressed = e.pressed_button.is_some();
                            this.pointer_at(Some(at), on, pressed, window, cx)
                        }
                    });
                });
                let leaves = this.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && (open || near) {
                        let _ = leaves
                            .update(cx, |this, cx| this.pointer_at(None, false, false, window, cx));
                    }
                });
                if held {
                    let ends = this.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let at = in_it(e.position);
                            let _ = ends.update(cx, |this, cx| this.lane_up(at, window, cx));
                        }
                    });
                }
                if open {
                    window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            let at = in_it(e.position);
                            let _ = this.update(cx, |this, cx| {
                                if !this.rail.reel.holds(at) {
                                    this.close_rail(window, cx);
                                }
                            });
                        }
                    });
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_read_is_near_the_top_and_at_the_end_the_last() {
        assert_eq!(tops([10.0, 5.0].into_iter()), [0.0, 10.0, 15.0]);
        assert_eq!(read_at(0.0, 1000.0, 600.0), 130.0);
        assert!(read_at(500.0, 1000.0, 600.0) < 635.0);
        assert_eq!(read_at(1000.0, 1000.0, 600.0), 1560.0);
        // All of it in view.
        assert_eq!(read_at(0.0, 0.0, 600.0), 560.0);
    }

    /// WHEN messages are of several days THEN the first of each begins it, and one of today tells
    /// its time where another tells its day.
    #[test]
    fn a_mark_tells_what_came_of_a_message() {
        const DAY: u64 = 86_400_000;
        let now = epoch_now_ms();
        let stop = |id: u64, at: u64| Stop {
            id,
            turn: id,
            at: Some(at),
            text: String::new(),
            pictures: 2,
            answer: String::new(),
            answered: None,
            ms: Some(65_000),
            outcome: None,
            waited: 0,
            changed: Vec::new(),
        };
        let stops = [stop(1, now - 3 * DAY), stop(5, now - 3 * DAY), stop(9, now)];
        let all = marks(&stops, now, |stop| stop.id == 5);
        assert_eq!(all[0].words, "2 pictures");
        assert_eq!(all[0].answer, "Works on it");
        assert_eq!(all.iter().map(|m| m.day.is_some()).collect::<Vec<_>>(), [true, false, true]);
        assert_eq!(all.iter().map(|m| m.pinned).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!((all[2].on == all[2].clock, all[0].on == all[0].clock), (true, false));
        assert_eq!((all[0].took.as_deref(), &all[0].files), (Some("1m 5s"), &None));
        // All of one day: no day has to be told.
        assert!(marks(&stops[2..], now, |_| false).iter().all(|m| m.day.is_none()));
    }
}
