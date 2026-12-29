//! The way through a conversation as it moves: a strip of strokes on a drum, one for each message
//! of the user's, and the plate that the one looked at opens into, its neighbours on a roll behind
//! it. Looked for, both unroll into a list. Here are the numbers and what is drawn from them; the
//! conversation, the pointer's events and the keys are [`super::rail`]'s.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};
use std::ops::Range;

use gpui::{Hsla, SharedString, TextAlign};
use trunkr_chat::trail::Part;

use super::marks::Mood;
use super::stage::{
    Beat, FADE, GLIDE, HELD, Ink, KNOB, LIFT, Look, MORPH, Paints, Pull, Rect, SHUT, SOFT, Shape,
    Sheet, Spring, Text, lerp, mix, part, shape, smooth, steps, text,
};
use crate::icons;

/// Where the strokes end, from the right.
const RIGHT: f32 = 8.0;
/// From stroke to stroke, and more before a new day.
const PITCH: f32 = 7.0;
const DAY: f32 = 6.0;
/// The drum's radius at most, and the stroke's length at the crest of the wave.
const DRUM: f32 = 124.0;
const CREST: f32 = 30.0;
/// The column of the strokes, whose height chooses.
pub(super) const STRIP: f32 = 46.0;
/// The scroll bar's room at the edge.
const BAR: f32 = 6.0;
const PLATE: f32 = 356.0;
/// A row on the roll and in the list, a day's line, the roll's radius.
const ROW: f32 = 26.0;
const FLAT: f32 = 28.0;
const HEAD: f32 = 24.0;
const ROLL: f32 = 92.0;
/// The list at most, and the field over it.
const LIST: f32 = 354.0;
const FIELD: f32 = 42.0;
/// The plate's padding at the sides, and the room of the pin.
const PAD: f32 = 22.0;
const PIN: f32 = 20.0;

/// How many lines the words take: the words, whether they are bold, the room, the most.
pub(super) type Lines<'a> = &'a dyn Fn(&str, bool, f32, usize) -> usize;

/// One message of the user's, as it shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mark {
    pub entry: u64,
    pub words: String,
    pub answer: String,
    pub mood: Mood,
    /// Its stroke's length.
    pub long: f32,
    pub pinned: bool,
    /// The day that begins with it, where there are several.
    pub day: Option<String>,
    /// Its day where that is not today, else its time.
    pub on: String,
    pub clock: String,
    pub when: String,
    pub took: Option<String>,
    pub files: Option<(String, usize, usize)>,
}

/// A row of the list: a message, or words found in what came of it.
#[derive(Clone, Debug)]
pub(super) struct Row {
    pub part: Part,
    pub mark: usize,
    pub entry: u64,
    /// The words around what was looked for, and where in them it is.
    pub found: Option<(String, Range<usize>)>,
    /// How much of it is there: before the last change, and after it. The same for its headline.
    was: f32,
    to: f32,
    head: (f32, f32),
}

impl Default for Reel {
    fn default() -> Reel {
        Reel::new()
    }
}

impl Row {
    pub(super) fn new(part: Part, mark: usize, entry: u64) -> Row {
        Row { part, mark, entry, found: None, was: 1.0, to: 1.0, head: (0.0, 0.0) }
    }

    fn is(&self, other: &Row) -> bool {
        (self.part, self.entry) == (other.part, other.entry)
    }
}

/// What stands on the plate; on their way through it, one follows the other on a tape.
struct Slide {
    place: f32,
    mark: usize,
    words: (String, Range<usize>),
    under: (String, Range<usize>),
    lines: (usize, usize),
    high: f32,
}

/// The plate on its way to the message it becomes.
struct Flight {
    mark: usize,
    go: Spring,
    from: Rect,
    /// It is the plate, not a row of the list.
    own: bool,
    /// Where the message will stand, and where it stands now.
    to: Option<(Rect, f32)>,
    waited: f32,
}

/// The head of a pin on its way to its stroke.
struct Head {
    mark: usize,
    go: Spring,
    landed: bool,
}

struct Springs {
    /// The crest, in strokes; the row looked at; the plate's tape; the strip's place.
    at: Spring,
    row: Spring,
    tape: Spring,
    strip: Spring,
    /// The plate's middle and height, the height of the card with the list.
    card: Spring,
    high: Spring,
    list: Spring,
    /// How much the wave is up, the plate open, the list unrolled.
    wave: Spring,
    open: Spring,
    find: Spring,
    /// From the rows before the last change to those after it; whether there are any.
    sift: Spring,
    any: Spring,
    /// A push the stroke gets, the place of "here", the light on the plate and where it is
    /// brightest, the line under what is found, the stroke of the row pointed at.
    push: Spring,
    here: Spring,
    lamp: Spring,
    peak: Spring,
    under: Spring,
    lean: Spring,
}

impl Springs {
    fn new() -> Springs {
        let s = Spring::new;
        Springs {
            at: s(0.0, GLIDE),
            row: s(0.0, GLIDE),
            tape: s(0.0, GLIDE),
            strip: s(0.0, GLIDE),
            card: s(0.0, GLIDE),
            high: s(89.0, GLIDE),
            list: s(300.0, GLIDE),
            wave: s(0.0, KNOB),
            open: s(0.0, MORPH),
            find: s(0.0, MORPH),
            sift: s(1.0, MORPH),
            any: s(1.0, GLIDE),
            push: s(0.0, KNOB),
            here: s(0.0, SOFT),
            lamp: s(1.0, SOFT),
            peak: s(0.5, SOFT),
            under: s(1.0, LIFT),
            lean: s(0.0, LIFT),
        }
    }

    fn all(&mut self) -> [&mut Spring; 18] {
        [
            &mut self.at,
            &mut self.row,
            &mut self.tape,
            &mut self.strip,
            &mut self.card,
            &mut self.high,
            &mut self.list,
            &mut self.wave,
            &mut self.open,
            &mut self.find,
            &mut self.sift,
            &mut self.any,
            &mut self.push,
            &mut self.here,
            &mut self.lamp,
            &mut self.peak,
            &mut self.under,
            &mut self.lean,
        ]
    }
}

/// What the pointer is at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Over {
    #[default]
    Nothing,
    Strip,
    Row(usize),
    Pin,
    Find,
    Back,
}

pub(super) struct Reel {
    marks: Vec<Mark>,
    rows: Vec<Row>,
    /// Where each stroke stands on the unrolled strip.
    places: Vec<f32>,
    /// Whether each stroke is of a hit: before the last change, and after it.
    near: Vec<(f32, f32)>,
    /// Width and height of the conversation's room, and the most its text is wide.
    size: (f32, f32),
    column: f32,
    s: Springs,
    pub open: bool,
    pub find: bool,
    sought: String,
    /// The message the reader is at.
    here: usize,
    /// The row looked at, and the message a search began from.
    at: usize,
    from: Option<usize>,
    /// How far the list is scrolled.
    slid: f32,
    tape: Vec<Slide>,
    over: Over,
    leaned: usize,
    /// Rows in view with their upper and lower end, the reel's ends, the button's place.
    hits: Vec<(usize, f32, f32)>,
    ends: (f32, f32),
    button: f32,
    /// Where the field stands and how clear it is.
    pub field: Option<(Rect, f32)>,
    pointer: Option<(f32, f32)>,
    drift: f32,
    flight: Option<Flight>,
    head: Option<Head>,
    /// Heads that go, by their stroke.
    gone: HashMap<usize, Spring>,
    /// The message that was come to, how long ago, and whether its time comes with it.
    pub lit: Option<(u64, f32, bool)>,
    beat: Beat,
    moves: bool,
    still: bool,
}

/// `x` from `low` to `high`, `low` where they are crossed.
fn within(x: f32, low: f32, high: f32) -> f32 {
    x.min(high).max(low)
}

/// Where `find` (lower case) stands in `words`.
fn place_of(words: &str, find: &str) -> Option<Range<usize>> {
    let low = words.to_lowercase();
    let at = low.find(find).filter(|_| !find.is_empty() && low.len() == words.len())?;
    let to = at + find.len();
    (words.is_char_boundary(at) && words.is_char_boundary(to)).then_some(at..to)
}

/// The words around `at`, short enough to show them whatever is cut at the end.
fn near(words: &str, at: Range<usize>, before: usize) -> (String, Range<usize>) {
    let Some(head) = words.get(..at.start) else { return (words.to_owned(), 0..0) };
    let Some((cut, _)) = head.char_indices().rev().nth(before) else {
        return (words.to_owned(), at);
    };
    // A whole word begins it where one does.
    let cut = head[cut..].find(' ').map_or(cut, |i| cut + i + 1);
    let short = format!("\u{2026}{}", &words[cut..]);
    let moved = |i: usize| i - cut + '\u{2026}'.len_utf8();
    (short, moved(at.start)..moved(at.end))
}

/// Where each row begins, the whole height at the end: `there` is how much of each is there.
fn tops(there: &[(f32, f32)], high: f32) -> Vec<f32> {
    let mut at = 0.0;
    let mut all = Vec::with_capacity(there.len() + 1);
    for (row, head) in there {
        at += HEAD * head * row;
        all.push(at);
        at += high * row;
    }
    all.push(at);
    all
}

impl Reel {
    pub(super) fn new() -> Reel {
        Reel {
            marks: Vec::new(),
            rows: Vec::new(),
            places: Vec::new(),
            near: Vec::new(),
            size: (0.0, 0.0),
            column: 0.0,
            s: Springs::new(),
            open: false,
            find: false,
            sought: String::new(),
            here: 0,
            at: 0,
            from: None,
            slid: 0.0,
            tape: Vec::new(),
            over: Over::Nothing,
            leaned: 0,
            hits: Vec::new(),
            ends: (0.0, 0.0),
            button: 0.0,
            field: None,
            pointer: None,
            drift: 0.0,
            flight: None,
            head: None,
            gone: HashMap::new(),
            lit: None,
            beat: Beat::default(),
            moves: false,
            still: false,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// Whether something of it lies over the chat.
    pub(super) fn shows(&self) -> bool {
        self.open || self.s.open.now > 0.004 || self.flight.is_some()
    }

    /// The row looked at.
    pub(super) fn chosen(&self) -> Option<&Row> {
        self.rows.get(self.at).filter(|_| self.s.any.to > 0.0)
    }

    pub(super) fn row(&self, i: usize) -> Option<&Row> {
        self.rows.get(i).filter(|row| row.to > 0.0)
    }

    /// Which row is looked at.
    pub(super) fn at(&self) -> usize {
        self.at
    }

    #[cfg(test)]
    pub(super) fn here(&self) -> usize {
        self.here
    }

    /// The message a flight goes to.
    pub(super) fn flies_to(&self) -> Option<u64> {
        self.flight.as_ref().and_then(|f| self.marks.get(f.mark)).map(|m| m.entry)
    }

    // ---- what it shows -------------------------------------------------------------------------

    /// The messages as they are now, in a room of `size` with text of at most `column`.
    pub(super) fn follow(&mut self, marks: Vec<Mark>, lines: Lines) {
        let (first, was) = (self.marks.is_empty(), self.marks.len());
        // New ones come at the end; anything else is another conversation.
        let goes_on =
            marks.len() >= was && self.marks.iter().zip(&marks).all(|(a, b)| a.entry == b.entry);
        let same = goes_on && marks.len() == was;
        self.marks = marks;
        let mut at = 0.0;
        self.places = (0..self.marks.len())
            .map(|i| {
                if i > 0 {
                    at += PITCH + if self.marks[i].day.is_some() { DAY } else { 0.0 };
                }
                at
            })
            .collect();
        self.here = self.here.min(self.marks.len().saturating_sub(1));
        if self.marks.is_empty() {
            (self.rows, self.near, self.tape) = (Vec::new(), Vec::new(), Vec::new());
            (self.flight, self.head, self.at) = (None, None, 0);
            self.hits.clear();
            self.sought.clear();
            return;
        }
        if !same {
            (self.flight, self.head) = (None, None);
            self.gone.clear();
            if goes_on && !self.sought.is_empty() {
                self.near.resize(self.marks.len(), (0.0, 0.0));
            } else if goes_on && self.open {
                self.near.resize(self.marks.len(), (1.0, 1.0));
                self.rows_become(self.plain());
            } else {
                self.lies_plain();
            }
        }
        if first {
            self.at = self.here;
        } else if self.open {
            self.write(lines);
        }
        if !self.open {
            self.s.strip.to = self.rest();
            if first {
                self.s.strip.set(self.rest());
            }
        }
    }

    /// The room it is in.
    pub(super) fn stands_in(&mut self, size: (f32, f32), column: f32) {
        self.column = column;
        if self.size == size || self.marks.is_empty() {
            return;
        }
        let first = self.size.1 < 1.0;
        self.size = size;
        if !self.open {
            self.s.strip.to = self.rest();
        } else if self.find {
            self.aim(false);
        } else {
            self.s.card.to = self.seat(self.rows[self.at].mark);
        }
        if first {
            self.s.strip.set(self.s.strip.to);
        }
    }

    /// The reader is at message `here`.
    pub(super) fn reads(&mut self, here: usize) {
        let here = here.min(self.marks.len().saturating_sub(1));
        if self.here != here {
            self.here = here;
            self.s.here.to = here as f32;
            if !self.open {
                self.s.strip.to = self.rest();
            }
        }
    }

    /// All rows as they are while nothing is looked for, at once.
    fn lies_plain(&mut self) {
        self.sought.clear();
        // What else the tape has may be of messages that are gone.
        let last = self.tape.pop().filter(|_| self.open);
        self.tape = last.into_iter().collect();
        self.near = vec![(1.0, 1.0); self.marks.len()];
        self.rows.clear();
        self.rows_become(self.plain());
        self.rows.iter_mut().for_each(|row| (row.was, row.head.0) = (row.to, row.head.1));
        self.s.sift.set(1.0);
        self.at = self.at.min(self.rows.len() - 1);
        self.s.row.set(self.at as f32);
    }

    fn plain(&self) -> Vec<Row> {
        let marks = self.marks.iter().enumerate();
        marks.map(|(i, m)| Row::new(Part::Prompt, i, m.entry)).collect()
    }

    // ---- where things are ----------------------------------------------------------------------

    fn mid(&self) -> f32 {
        self.size.1 / 2.0
    }

    fn radius(&self) -> f32 {
        within(self.mid() - 60.0, 48.0, DRUM)
    }

    fn plate_wide(&self) -> f32 {
        PLATE.min(self.size.0 - STRIP - 10.0).max(120.0)
    }

    /// The place on the unrolled strip of `x`, which may lie between two strokes.
    fn unrolled(&self, x: f32) -> f32 {
        let last = self.places.len() - 1;
        if x < 0.0 {
            return x * PITCH;
        }
        if x > last as f32 {
            return self.places[last] + (x - last as f32) * PITCH;
        }
        let i = x as usize;
        lerp(self.places[i], self.places[(i + 1).min(last)], x - i as f32)
    }

    /// A place `f` from the middle of the strip, bent by `k`.
    fn bend(&self, f: f32, k: f32) -> f32 {
        if k < 1e-5 {
            return self.mid() + f;
        }
        self.mid() + (f * k).clamp(-FRAC_PI_2, FRAC_PI_2).sin() / k
    }

    /// Where the strip rests: whole where it fits on the drum, else round where the reader is.
    fn rest(&self) -> f32 {
        let (long, mid) = (self.places.last().copied().unwrap_or_default(), self.mid());
        let r = self.radius() * 0.98;
        if long <= 2.0 * r {
            return mid - long / 2.0;
        }
        within(mid - self.places[self.here], mid + r - long, mid - r)
    }

    fn edge(&self) -> f32 {
        self.mid().min(64.0)
    }

    /// The plate's middle for message `mark`.
    fn seat(&self, mark: usize) -> f32 {
        let mid = self.mid();
        let on = self.bend(self.s.strip.to + self.places[mark] - mid, 1.0 / self.radius());
        within(lerp(mid, on, 0.78), self.edge(), self.size.1 - self.edge())
    }

    /// The upper and lower end of the strip on the drum.
    fn span(&self) -> (f32, f32) {
        let (mid, r) = (self.mid(), self.radius());
        let end = 1.4 * r;
        let long = self.places.last().copied().unwrap_or_default();
        let top = (self.s.strip.to - mid).max(-end);
        let foot = (self.s.strip.to + long - mid).min(end);
        (self.bend(top, 1.0 / r), self.bend(foot, 1.0 / r))
    }

    /// Whether the pointer is at the strokes: beside the text, not on the scroll bar.
    pub(super) fn in_strip(&self, (x, y): (f32, f32)) -> bool {
        if self.marks.is_empty() {
            return false;
        }
        let (top, foot) = self.span();
        let wide = self.size.0;
        x > wide - 24.0 && x < wide - BAR && y > top - 12.0 && y < foot + 12.0
    }

    /// Whether it opens for the pointer: at the strokes, and all along the scroll bar where there
    /// is one.
    pub(super) fn opens_at(&self, (x, y): (f32, f32), bar: bool) -> bool {
        let (wide, high) = self.size;
        let on = x >= wide - BAR && x < wide && y >= 0.0 && y < high;
        self.in_strip((x, y)) || bar && on && !self.marks.is_empty()
    }

    /// The message whose stroke is nearest to `y`.
    pub(super) fn nearest(&self, y: f32) -> usize {
        let (mid, r) = (self.mid(), self.radius());
        let k = if self.find { 0.0 } else { 1.0 / r };
        let far = |i: usize| {
            let f = self.s.strip.to + self.places[i] - mid;
            let hidden = k > 0.0 && f.abs() > r * 1.4;
            if hidden { f32::MAX } else { (self.bend(f, k) - y).abs() }
        };
        (0..self.places.len()).min_by(|a, b| far(*a).total_cmp(&far(*b))).unwrap_or(0)
    }

    /// The card's box: x, upper and lower end.
    pub(super) fn card(&self) -> (f32, f32, f32) {
        let x = self.size.0 - STRIP - self.plate_wide();
        let (top, foot) = match self.find {
            true => (self.list_top(), self.list_top() + self.s.list.to),
            false => self.ends,
        };
        (x, top - 10.0, foot + 10.0)
    }

    fn list_top(&self) -> f32 {
        (((self.size.1 - FIELD - LIST) / 2.0).round() - 6.0).max(12.0)
    }

    // ---- which one -----------------------------------------------------------------------------

    /// Looks at row `row`; `points`: the pointer is at its stroke, so nothing lags behind it.
    fn focus(&mut self, row: usize, points: bool, lines: Lines) {
        self.s.at.pull = if points { HELD } else { GLIDE };
        let pull: Pull = if points { FADE } else { GLIDE };
        for spring in [&mut self.s.card, &mut self.s.row, &mut self.s.tape] {
            spring.pull = pull;
        }
        if row == self.at && !self.tape.is_empty() {
            return;
        }
        let (was, now) = (self.rows[self.at].mark, self.rows[row].mark);
        let way = if row < self.at { -1.0 } else { 1.0 };
        self.at = row;
        self.s.row.to = row as f32;
        self.s.at.to = now as f32;
        self.advance_tape(way, lines);
        if self.find {
            return self.aim(false);
        }
        if !points {
            // The crest stays, and the drum turns under it.
            self.s.strip.to -= self.places[now] - self.places[was];
        }
        self.s.card.to = self.seat(now);
    }

    fn slide(&self, place: f32, lines: Lines) -> Slide {
        let row = &self.rows[self.at];
        let mark = &self.marks[row.mark];
        let room = self.plate_wide() - 2.0 * PAD;
        let found = row.found.clone();
        let (words, under) = match (row.part, found) {
            (Part::Prompt, found) => {
                let at = place_of(&mark.words, &self.sought);
                let words = match (at, found) {
                    (Some(at), _) => near(&mark.words, at, 60),
                    (None, Some(found)) => found,
                    (None, None) => (mark.words.clone(), 0..0),
                };
                (words, (mark.answer.clone(), 0..0))
            }
            (_, found) => ((mark.words.clone(), 0..0), found.unwrap_or_default()),
        };
        let most = if row.part == Part::Prompt { 1 } else { 2 };
        let count = (lines(&words.0, true, room - PIN, 2), lines(&under.0, false, room, most));
        let high = 51.0 + 20.0 * count.0 as f32 + 18.0 * count.1 as f32;
        Slide { place, mark: row.mark, words, under, lines: count, high }
    }

    fn advance_tape(&mut self, way: f32, lines: Lines) {
        let now = self.s.tape.now;
        let place = match self.tape.last().map(|slide| slide.place) {
            // Still more than one away, the coming one is replaced: the tape never runs behind.
            Some(last) if (last - now).abs() > 1.06 => last,
            Some(last) => last + way,
            None => now,
        };
        self.tape.retain(|slide| slide.place != place && (slide.place - now).abs() < 8.0);
        let slide = self.slide(place, lines);
        (self.s.tape.to, self.s.high.to) = (place, slide.high);
        self.tape.push(slide);
    }

    /// What is on the plate is written anew, in its place.
    fn write(&mut self, lines: Lines) {
        let Some(place) = self.tape.pop().map(|slide| slide.place) else { return };
        let slide = self.slide(place, lines);
        self.s.high.to = slide.high;
        self.tape.push(slide);
    }

    /// The rows become `new`, in the order of the list: those that go fold in, those that come
    /// fold out. Where none would be left, the one looked at stays, folded.
    fn rows_become(&mut self, mut new: Vec<Row>) {
        // Where they were drawn is of the rows before.
        self.hits.clear();
        let p = part(self.s.sift.now);
        let several = self.marks.iter().any(|m| m.day.is_some());
        let mut before = None;
        for row in &mut new {
            let begins = match row.part {
                Part::Prompt => !self.find && several && self.marks[row.mark].day.is_some(),
                other => before != Some(other),
            };
            before = Some(row.part);
            (row.was, row.to) = (0.0, 1.0);
            row.head = (0.0, f32::from(u8::from(begins)));
        }
        let mut old = std::mem::take(&mut self.rows);
        for row in &mut old {
            (row.was, row.to) = (lerp(row.was, row.to, p), 0.0);
            row.head = (lerp(row.head.0, row.head.1, p), 0.0);
        }
        let (row_now, row_to) = (self.s.row.now, self.s.row.to);
        let looked_at = old.get(self.at).cloned();
        let order = |row: &Row| (row.part, row.entry);
        let mut all: Vec<Row> = Vec::with_capacity(old.len().max(new.len()));
        // Where each old row, and the end after them, is now.
        let mut moved = Vec::with_capacity(old.len() + 1);
        let mut next = new.into_iter().peekable();
        for row in old {
            while let Some(first) = next.next_if(|n| order(n) < order(&row)) {
                all.push(first);
            }
            moved.push(all.len());
            if let Some(mut same) = next.next_if(|n| n.is(&row)) {
                (same.was, same.head.0) = (row.was, row.head.0);
                all.push(same);
            } else if row.was > 0.01 {
                all.push(row);
            }
        }
        moved.push(all.len());
        all.extend(next);
        if all.is_empty() {
            all.extend(looked_at);
        }
        let last = all.len().saturating_sub(1);
        let place = |x: f32| {
            let i = (x.max(0.0) as usize).min(moved.len() - 1);
            let after = moved[(i + 1).min(moved.len() - 1)];
            lerp(moved[i] as f32, after as f32, part(x - i as f32)).min(last as f32)
        };
        (self.s.row.now, self.s.row.to) = (place(row_now), place(row_to));
        self.at = place(self.at as f32) as usize;
        self.rows = all;
        self.s.sift.now = 0.0;
        (self.s.sift.speed, self.s.sift.to) = (0.0, 1.0);
    }

    /// Only what holds `find` is left: `hits` of it, or everything while nothing is looked for.
    pub(super) fn sift(&mut self, find: &str, hits: Vec<Row>, lines: Lines) {
        if self.marks.is_empty() {
            return;
        }
        let p = part(self.s.sift.now);
        let grown = !self.sought.is_empty() && find.len() > self.sought.len();
        self.s.under.set(if grown { self.sought.len() as f32 / find.len() as f32 } else { 0.0 });
        self.s.under.to = 1.0;
        self.sought = find.to_owned();
        let none = find.is_empty();
        let mut near = vec![none; self.marks.len()];
        hits.iter().for_each(|row| near[row.mark] = true);
        for (was, is) in self.near.iter_mut().zip(near) {
            *was = (lerp(was.0, was.1, p), f32::from(u8::from(is)));
        }
        let new = if none { self.plain() } else { hits };
        let before = self.rows.get(self.at).cloned();
        self.rows_become(new);
        let any = self.rows.iter().any(|row| row.to > 0.0);
        self.s.any.to = f32::from(u8::from(any));
        if !any {
            return self.aim(false);
        }
        // The nearest one to where the search began, the user's own words first.
        let from = self.from.or(before.as_ref().map(|row| row.mark)).unwrap_or(self.here);
        let there = self.rows.iter().enumerate().filter(|(_, row)| row.to > 0.0);
        let best = there
            .min_by_key(|(i, row)| {
                (row.part != Part::Prompt, row.mark.abs_diff(from), std::cmp::Reverse(*i))
            })
            .map_or(0, |(i, _)| i);
        let same = before.is_some_and(|row| row.is(&self.rows[best]));
        let way = if best < self.at { -1.0 } else { 1.0 };
        self.at = best;
        self.s.row.to = best as f32;
        self.s.at.to = self.rows[best].mark as f32;
        if same {
            self.write(lines);
        } else {
            self.advance_tape(way, lines);
        }
        if self.find {
            self.aim(true);
        }
    }

    /// How many rows there are of the user's own words, of answers and of the work.
    pub(super) fn counts(&self) -> [usize; 3] {
        let of = |part| self.rows.iter().filter(|r| r.to > 0.0 && r.part == part).count();
        [of(Part::Prompt), of(Part::Answer), of(Part::Work)]
    }

    /// Brings the list to the row looked at; `keep`: the plate stays where it is, if it can.
    fn aim(&mut self, keep: bool) {
        /// What stays in view beyond the plate.
        const BEYOND: f32 = 44.0;
        if self.s.any.to == 0.0 {
            self.s.list.to = FIELD + 48.0;
            return;
        }
        let top = self.list_top() + FIELD;
        let there: Vec<(f32, f32)> = self.rows.iter().map(|r| (r.to, r.head.1)).collect();
        let tops = tops(&there, FLAT);
        let (high, row) = (self.s.high.to, tops[self.at]);
        let all = tops[tops.len() - 1] - FLAT + high + 22.0;
        let view = LIST.min(self.size.1 - 24.0 - FIELD).max(high + 14.0).min(all);
        let most = all - view;
        self.s.list.to = FIELD + view;
        if keep {
            self.slid = within(top + 11.0 + row + high / 2.0 - self.s.card.now, 0.0, most);
        }
        let low = row + high + 22.0 + BEYOND.min(all - (row + high + 22.0)) - view;
        let up = row + 7.0 - BEYOND.min(row + 7.0);
        self.slid = within(within(self.slid, low, up.max(low)), 0.0, most);
        self.s.card.to = top + 11.0 + row + high / 2.0 - self.slid;
        self.s.strip.to = self.s.card.to - self.places[self.rows[self.at].mark];
    }

    // ---- open, look for, back, close -----------------------------------------------------------

    /// Opens at message `mark`, or goes on from where it was closing.
    pub(super) fn show(&mut self, mark: usize, lines: Lines) {
        if self.marks.is_empty() || self.open {
            return;
        }
        self.land();
        let fresh = self.s.open.now < 0.03;
        (self.open, self.find, self.over) = (true, false, Over::Nothing);
        self.from = None;
        if !self.sought.is_empty() || fresh {
            self.near.iter_mut().for_each(|near| *near = (near.1, 1.0));
            self.sought.clear();
            let plain = self.plain();
            self.rows_become(plain);
        }
        self.s.any.to = 1.0;
        self.s.find.to = 0.0;
        if fresh {
            self.s.find.set(0.0);
            self.s.sift.set(1.0);
            self.s.any.set(1.0);
            self.rows.retain(|row| row.to > 0.0);
            let mark = mark.min(self.rows.len() - 1);
            self.at = mark;
            self.tape.clear();
            self.s.tape.set(0.0);
            self.s.row.set(mark as f32);
            self.s.at.set(mark as f32);
            self.advance_tape(1.0, lines);
            self.s.high.set(self.s.high.to);
            let seat = self.seat(mark);
            self.s.card.set(seat);
            self.s.peak.set(0.5);
        }
        (self.s.open.pull, self.s.open.to, self.s.wave.to) = (MORPH, 1.0, 1.0);
        if self.still {
            self.stop();
        }
    }

    /// Opens the field over the list.
    pub(super) fn look(&mut self, lines: Lines) {
        if self.find || self.marks.is_empty() {
            return;
        }
        let fresh = self.s.open.now < 0.03;
        if !self.open {
            self.show(self.here, lines);
        }
        self.find = true;
        self.from = Some(self.rows[self.at].mark);
        (self.s.find.to, self.slid) = (1.0, 0.0);
        self.rows_become(self.plain());
        self.aim(true);
        if fresh {
            self.s.find.set(1.0);
            for spring in [&mut self.s.card, &mut self.s.list, &mut self.s.strip] {
                spring.set(spring.to);
            }
        } else {
            self.s.list.set(self.s.list.to);
        }
    }

    /// From the list back to the roll, round the message found.
    pub(super) fn back(&mut self, lines: Lines) {
        let Some(mark) = self.rows.get(self.at).map(|row| row.mark) else { return };
        self.find = false;
        self.from = Some(mark);
        self.s.find.to = 0.0;
        self.sift("", Vec::new(), lines);
        self.from = None;
        self.s.strip.to = self.rest();
        self.s.card.to = self.seat(self.rows[self.at].mark);
    }

    pub(super) fn close(&mut self) {
        if !self.open && self.s.wave.to == 0.0 {
            return;
        }
        (self.open, self.find, self.over) = (false, false, Over::Nothing);
        (self.s.open.pull, self.s.open.to, self.s.wave.to) = (SHUT, 0.0, 0.0);
        self.s.lean.to = 0.0;
        self.s.strip.to = self.rest();
    }

    /// The pointer is at the strokes and will open them: they rise already.
    pub(super) fn rise(&mut self, mark: Option<usize>) {
        if self.open {
            return;
        }
        let Some(mark) = mark else {
            self.s.wave.to = 0.0;
            return;
        };
        if self.s.wave.now < 0.05 {
            self.s.at.set(mark as f32);
        }
        self.s.at.pull = HELD;
        (self.s.at.to, self.s.wave.to) = (mark as f32, 0.62);
    }

    /// Goes one row further.
    pub(super) fn go(&mut self, by: isize, lines: Lines) {
        let there = |row: &Row| row.to > 0.0;
        let to = match by < 0 {
            true => self.rows[..self.at].iter().rposition(there),
            false => {
                let after = self.rows.iter().skip(self.at + 1).position(there);
                after.map(|i| self.at + 1 + i)
            }
        };
        match to {
            Some(row) => self.focus(row, false, lines),
            // The end is felt.
            None => self.s.card.speed += if by < 0 { 160.0 } else { -160.0 },
        }
    }

    /// Goes to the first message of the day before or after.
    pub(super) fn go_day(&mut self, by: isize, lines: Lines) {
        let Some(mark) = self.rows.get(self.at).map(|row| row.mark) else { return };
        let begins = |i: &usize| *i == 0 || self.marks[*i].day.is_some();
        let to = match by < 0 {
            true => (0..mark).rev().find(begins),
            false => (mark + 1..self.marks.len()).find(begins),
        };
        let of = |mark: usize| {
            let is = |r: &Row| r.to > 0.0 && r.part == Part::Prompt && r.mark == mark;
            self.rows.iter().position(is)
        };
        if let Some(row) = to.and_then(of) {
            self.focus(row, false, lines);
        }
    }

    /// Row `row` is chosen: it flies to its message, unless nothing may move or it is not there.
    pub(super) fn fly(&mut self, row: usize) {
        self.land();
        let Row { mark, part, .. } = self.rows[row];
        let plate = self.plate_wide();
        let own = row == self.at;
        let high = self.s.high.now;
        let x = self.size.0 - STRIP - plate;
        let seen = self.hits.iter().find(|(j, ..)| *j == row);
        let from = match seen {
            _ if own => (x, self.s.card.now - high / 2.0, plate, high),
            Some((_, top, foot)) => (x + 10.0, *top, plate - 20.0, foot - top),
            None => (0.0, 0.0, 0.0, 0.0),
        };
        self.here = mark;
        self.s.here.set(mark as f32);
        // Words found elsewhere are lit themselves.
        if part != Part::Prompt {
        } else if self.open && self.s.open.now > 0.5 && !self.still && from.2 > 0.0 {
            let mut go = Spring::new(0.0, MORPH);
            go.to = 1.0;
            self.flight = Some(Flight { mark, go, from, own, to: None, waited: 0.0 });
        } else {
            self.lit = Some((self.marks[mark].entry, 0.0, false));
        }
        self.close();
    }

    /// Where the message of the flight will stand (`None`: where it was said to before), and how
    /// far below that it is now.
    pub(super) fn lands_at(&mut self, at: Option<Rect>, off: f32) {
        if let Some(flight) = &mut self.flight {
            let at = at.or(flight.to.map(|(at, _)| at));
            flight.to = at.map(|at| (at, off));
        }
    }

    fn land(&mut self) {
        if let Some(flight) = self.flight.take() {
            self.lit = Some((self.marks[flight.mark].entry, 0.0, true));
            self.s.push.speed = 90.0;
        }
    }

    /// The pin of the message looked at went on or off.
    pub(super) fn pinned(&mut self, on: bool) {
        let Some(mark) = self.rows.get(self.at).map(|row| row.mark) else { return };
        self.marks[mark].pinned = on;
        if self.still {
            return;
        }
        let mut go = Spring::new(if on { 0.0 } else { 1.0 }, if on { SOFT } else { GLIDE });
        go.to = 1.0 - go.now;
        if on {
            self.gone.remove(&mark);
            self.head = Some(Head { mark, go, landed: false });
        } else {
            self.head = None;
            self.gone.insert(mark, go);
        }
    }

    // ---- the pointer ---------------------------------------------------------------------------

    /// The pointer is at `(x, y)` while it is open; whether that is on it.
    pub(super) fn points(&mut self, (x, y): (f32, f32), lines: Lines) -> bool {
        self.pointer = Some((x, y));
        let strip = self.size.0 - STRIP;
        let on = self.holds((x, y));
        self.over = Over::Nothing;
        let plate = self.plate_wide();
        self.s.peak.to = match on && x < strip {
            true => ((x - strip + plate) / plate).clamp(0.06, 0.94),
            false => 0.5,
        };
        if !on {
            self.s.lean.to = 0.0;
            return false;
        }
        let head = self.list_top();
        if self.find && x >= self.size.0 - 34.0 && y > head + 6.0 && y < head + 38.0 {
            self.over = Over::Back;
        } else if x >= strip && !self.find {
            if self.marks.len() > 2 && y < self.button + 27.0 && y > self.button - 4.0 {
                self.over = Over::Find;
            } else {
                self.over = Over::Strip;
                let row = self.nearest(y);
                if row < self.rows.len() {
                    self.focus(row, true, lines);
                }
            }
        } else {
            let half = self.s.high.now / 2.0;
            let (top, foot) = (self.s.card.now - half, self.s.card.now + half);
            let row = self.hits.iter().find(|(_, a, b)| y >= *a && y < *b).map(|(j, ..)| *j);
            self.over = match row {
                _ if self.s.any.to == 0.0 => Over::Nothing,
                _ if y >= top && y <= foot => {
                    let pin = x > strip - 46.0 && x < strip && y < top + 40.0;
                    if pin { Over::Pin } else { Over::Row(self.at) }
                }
                Some(row) => Over::Row(row),
                None => Over::Nothing,
            };
        }
        match self.over {
            Over::Row(row) if row != self.at => {
                if let Some(row) = self.rows.get(row) {
                    (self.leaned, self.s.lean.to) = (row.mark, 1.0);
                }
            }
            _ => self.s.lean.to = 0.0,
        }
        true
    }

    /// Whether `(x, y)` is on it.
    pub(super) fn holds(&self, (x, y): (f32, f32)) -> bool {
        let (left, top, foot) = self.card();
        let strip = self.size.0 - STRIP;
        (x >= left && y >= top && y <= foot || x >= strip) && x < self.size.0
    }

    /// What has a tooltip, and what it does.
    pub(super) fn tips(&self) -> Vec<(Rect, &'static str)> {
        let Some(mark) = self.chosen().and_then(|row| self.marks.get(row.mark)) else {
            return Vec::new();
        };
        let pin = (self.size.0 - STRIP - 38.0, self.s.card.to - self.s.high.to / 2.0 + 7.0);
        let mut all = vec![((pin.0, pin.1, 26.0, 26.0), if mark.pinned { "Unpin" } else { "Pin" })];
        if !self.find && self.marks.len() > 2 {
            all.push(((self.size.0 - 28.0, self.button, 26.0, 26.0), "Find"));
        }
        all
    }

    pub(super) fn over(&self) -> Over {
        self.over
    }

    /// The pointer went elsewhere.
    pub(super) fn left(&mut self) {
        (self.pointer, self.over, self.s.lean.to) = (None, Over::Nothing, 0.0);
    }

    /// Which way the drum goes on by itself: the pointer is held at its end, and more lies beyond.
    fn drifts(&self) -> isize {
        let Some((x, y)) = self.pointer else { return 0 };
        if !self.open || self.find || self.over != Over::Strip || x < self.size.0 - STRIP {
            return 0;
        }
        let (mid, r) = (self.mid(), self.radius());
        let long = self.places.last().copied().unwrap_or_default();
        let (from, end, y) = (self.s.strip.to - mid, 1.05 * r, y - mid);
        if y < -0.84 * r && from < -end {
            -1
        } else if y > 0.84 * r && from + long > end {
            1
        } else {
            0
        }
    }

    // ---- time ----------------------------------------------------------------------------------

    /// Goes on by the time since the last frame. Whether it moves on after this one.
    pub(super) fn pass(&mut self, still: bool, lines: Lines) -> bool {
        self.still = still;
        let secs = self.beat.passed(self.moves);
        self.run(secs, lines);
        self.moves
    }

    /// Everything is where it goes.
    fn stop(&mut self) {
        self.s.all().into_iter().for_each(|spring| spring.set(spring.to));
        (self.flight, self.head) = (None, None);
        self.gone.clear();
    }

    fn run(&mut self, secs: f32, lines: Lines) {
        if self.still {
            self.stop();
            self.lit = None;
        }
        let drifts = if self.still { 0 } else { self.drifts() };
        if drifts == 0 {
            // A while passes before the first step.
            self.drift = -0.2;
        } else {
            self.drift += secs;
            if self.drift > 0.07 {
                self.drift = 0.0;
                self.go(drifts, lines);
            }
        }
        let fast = self.open && self.s.tape.speed.abs() > 1.2;
        self.s.lamp.to = if fast { 0.25 } else { 1.0 };
        for dt in steps(secs) {
            self.s.all().into_iter().for_each(|spring| spring.run(dt));
        }
        if let Some(flight) = &mut self.flight {
            flight.waited += secs;
            if flight.to.is_some() {
                flight.go.run(secs);
            }
            // A message that never shows is no reason to wait.
            if flight.go.now > 0.985 || flight.to.is_none() && flight.waited > 0.25 {
                self.land();
            }
        }
        if let Some(head) = &mut self.head {
            head.go.run(secs);
            if !head.landed && head.go.now > 0.93 {
                head.landed = true;
                self.s.push.speed = 150.0;
            }
        }
        self.head.take_if(|head| head.go.rests());
        self.gone.retain(|_, spring| {
            spring.run(secs);
            !spring.rests()
        });
        if let Some(lit) = &mut self.lit {
            lit.1 += secs;
        }
        self.lit.take_if(|lit| lit.1 > 1.5);
        if !self.open && self.s.open.now < 0.004 && self.s.open.to == 0.0 {
            self.folds_away();
        }
        self.moves = !self.still
            && (self.s.all().into_iter().any(|spring| !spring.rests())
                || self.flight.is_some()
                || self.head.is_some()
                || !self.gone.is_empty()
                || self.lit.is_some()
                || self.drifts() != 0);
    }

    /// Closed, nothing of a search is left.
    fn folds_away(&mut self) {
        self.s.find.set(0.0);
        self.s.any.set(1.0);
        self.s.sift.set(1.0);
        self.field = None;
        self.tape.clear();
        if !self.marks.is_empty()
            && (!self.sought.is_empty() || self.rows.len() != self.marks.len())
        {
            self.lies_plain();
        }
    }

    // ---- drawing -------------------------------------------------------------------------------

    /// Draws it. `wide` measures words at 12 px; `thumb` is the scroll bar's place and colour.
    pub(super) fn draw(
        &mut self,
        p: &Paints,
        thumb: Option<(f32, f32, Hsla)>,
        body: f32,
        wide: &dyn Fn(&str) -> f32,
    ) -> Sheet<()> {
        let mut sheet = Sheet::default();
        let wave = self.s.wave.now * part(self.s.any.now);
        sheet.shape(thumb_of(self.size.0, thumb).fade(lerp(1.0, 0.35, part(wave))));
        if self.marks.is_empty() || self.size.1 < 1.0 {
            return sheet;
        }
        let g = Geometry::of(self, wave);
        self.draw_strokes(&g, p, &mut sheet);
        if self.shows() {
            self.draw_reel(&g, p, &mut sheet);
            self.draw_plate(&g, p, body, wide, &mut sheet);
            self.draw_field(&g, p, &mut sheet);
            // The count stands beside what is typed.
            let count = wide(&self.count_words()) + 12.0;
            if let Some((at, _)) = self.field.as_mut().filter(|_| !self.sought.is_empty()) {
                at.2 = (at.2 - count).max(60.0);
            }
        }
        sheet
    }

    fn colour(&self, i: usize, p: &Paints) -> Ink {
        let mark = &self.marks[i];
        match mark.mood {
            Mood::Failed => p.danger,
            Mood::Waited => p.warn,
            Mood::Changed => p.text,
            Mood::Plain if mark.pinned => p.text,
            Mood::Plain => p.faint,
        }
    }

    /// A stroke: its length, colour, how clear it is, and how much of the wave it has.
    fn stroke(&self, i: usize, g: &Geometry, p: &Paints) -> (f32, Ink, f32, f32) {
        let (mark, looked) = (&self.marks[i], !self.sought.is_empty());
        let there = lerp(self.near[i].0, self.near[i].1, part(self.s.sift.now));
        let mut b = (g.bell(i as f32 - g.at) * g.wave).clamp(0.0, 1.15) * there;
        if i == self.leaned {
            b = b.max(0.62 * self.s.lean.now);
        }
        let deep = g.deep(self, i as f32);
        let long = if mark.pinned { 2.5 } else { 5.5 } * (mark.long - 4.0) / 24.0 + 3.0;
        let long = long * (1.0 + 0.5 * b) * lerp(0.6 + 0.4 * deep, 1.0, b);
        let long = lerp(long, CREST, b.min(1.1)) + if looked { 2.0 * there } else { 0.0 };
        let mut long = lerp(2.5, long, there);
        if self.rows.get(self.at).is_some_and(|row| row.mark == i) {
            long += self.s.push.now;
        }
        let strong = mark.mood != Mood::Plain || mark.pinned;
        let mut colour = self.colour(i, p);
        if !strong {
            colour = mix(colour, p.text, b.max(if looked { there } else { 0.0 }));
        }
        let mut clear = match mark.mood {
            Mood::Failed | Mood::Waited => 0.80,
            _ if strong => {
                if p.dark {
                    0.58
                } else {
                    0.66
                }
            }
            _ if p.dark => 0.42,
            _ => 0.50,
        };
        if looked {
            clear = lerp(clear, 0.92, there);
        }
        clear *= lerp(smooth(0.08, 0.86, deep), 1.0, b);
        (long, colour, lerp(clear, 1.0, (b * 1.15).min(1.0)) * lerp(0.24, 1.0, there), b)
    }

    fn draw_strokes(&mut self, g: &Geometry, p: &Paints, sheet: &mut Sheet<()>) {
        let (wide, high) = self.size;
        let glow = |x: f32| if p.dark { x } else { x * 0.45 };
        let snap = |v: f32| if g.calm { v.round() } else { v };
        // The strokes leave room for the way back beside the field.
        let back = self.list_top() + FIELD / 2.0;
        let apart = |y: f32| lerp(1.0, smooth(9.0, 17.0, (y - back).abs()), g.find);
        for i in 0..self.marks.len() {
            let x = i as f32;
            let y = g.y(self, x);
            let deep = g.deep(self, x);
            let seen = if deep <= 0.0 { 0.0 } else { lerp(1.0, g.ends(y), g.find) * apart(y) };
            if seen <= 0.002 {
                continue;
            }
            let (long, colour, clear, b) = self.stroke(i, g, p);
            // The one "here" stands on gives way to it.
            let beside = part((x - self.s.here.now).abs() * 1.6);
            let (thick, clear) = (2.0 + b.powi(3), clear * seen);
            let at = (snap(wide - RIGHT - long), snap(y - thick / 2.0), snap(long), snap(thick));
            let mut line = shape(at).round(2.0).flat(colour.a(clear * beside)).z(2);
            if b > 0.35 {
                let alpha = glow(0.5) * b.powi(3) * clear * beside;
                line = line.shadows(vec![Paints::glow(colour, alpha, 12.0 * b)]);
            }
            sheet.shape(line);
            let flies = self.head.as_ref().is_some_and(|head| head.mark == i && !head.landed);
            let head = match self.gone.get(&i) {
                Some(spring) => spring.now,
                None => f32::from(u8::from(self.marks[i].pinned && !flies)),
            };
            if head > 0.0 {
                let size = (3.6 + 2.4 * b.min(1.0)) * head;
                let there = lerp(self.near[i].0, self.near[i].1, part(self.s.sift.now));
                let depth = lerp(smooth(0.08, 0.86, deep), 1.0, b);
                let clear = seen * clear.max(0.75 * depth) * lerp(0.35, 1.0, there);
                let colour = if i == self.here { mix(p.accent, p.text, beside) } else { p.text };
                let at = (wide - RIGHT - long - size + 1.0, y - size / 2.0, size, size);
                sheet.shape(shape(at).round(size / 2.0).flat(colour.a(clear)).z(2));
            }
        }
        // Here: on its way it streaks, and out of sight it waits at the drum's edge.
        let x = self.s.here.now;
        let run = self.s.here.speed.abs() * PITCH;
        let b = part(g.bell(x - g.at) * g.wave);
        let turned = (self.s.strip.now + self.unrolled(x) - self.mid()) * g.bent;
        let mut y = g.y(self, x);
        if turned.abs() > 1.25 {
            y = self.bend(turned.signum() * 1.25 / g.bent, g.bent) + g.shift;
        }
        if g.crowded && g.find > 0.0 {
            y = lerp(y, within(y, 16.0, high - 20.0), g.find);
        }
        let chosen = self.rows.get(self.at).map(|row| row.mark);
        let push = if chosen == Some(x.round() as usize) { self.s.push.now } else { 0.0 };
        let long = (lerp(9.0, CREST, b) + push) * (1.0 - (run * 0.0005).min(0.55));
        let thick = 2.0 + b.powi(3) + (run * 0.016).min(18.0);
        let at = (snap(wide - RIGHT - long), snap(y - thick / 2.0), snap(long), snap(thick));
        let light = Paints::glow(p.accent, glow(0.42) * (0.45 + 0.55 * b), 8.0 + 6.0 * b);
        let line = shape(at).round(2.0).flat(p.accent.a(1.0)).shadows(vec![light]);
        sheet.shape(line.fade(apart(y)).z(2));
    }

    /// The colour of the crest: the strokes' under it, "here" in its own.
    fn crest(&self, at: f32, p: &Paints) -> Ink {
        let last = self.marks.len() - 1;
        let i = (at.max(0.0) as usize).min(last);
        let of = |i: usize| match self.marks[i].mood {
            _ if i == self.here => p.accent,
            Mood::Failed | Mood::Waited => self.colour(i, p),
            _ => p.text,
        };
        mix(of(i), of((i + 1).min(last)), at - i as f32)
    }

    fn draw_reel(&mut self, g: &Geometry, p: &Paints, sheet: &mut Sheet<()>) {
        let (wide, high) = self.size;
        let (n, mid, r) = (self.marks.len(), self.mid(), self.radius());
        let find = g.find;
        // The counts and the button over the strip.
        let end = |i: usize, side: f32| match g.deep(self, i as f32) {
            deep if deep <= 0.0 => mid + side * r,
            _ => g.y(self, i as f32),
        };
        let above = (end(0, -1.0) - 10.0).max(54.0);
        let below = (end(n - 1, 1.0) + 9.0).min(high - 24.0);
        self.button = above - 46.0;
        let clear =
            part(self.s.wave.now) * smooth(0.4, 1.0, g.open) * (1.0 - smooth(0.0, 0.5, find));
        let clear = if n > 1 { clear } else { 0.0 };
        let at = (g.at.round().max(0.0) as usize).min(n - 1);
        let mut count = |k: usize, y: f32| {
            if k > 0 {
                let words =
                    text(k.to_string(), (wide - RIGHT - 40.0, y), (12.0, 16.0), p.faint.a(1.0));
                sheet.text(words.wide(40.0).align(TextAlign::Right).fade(clear).z(4));
            }
        };
        count(at, above - 18.0);
        count(n - 1 - at, below);

        let plate = self.plate_wide();
        let (x, rw) = (wide - STRIP - plate + 10.0, plate - 20.0);
        let high_of = lerp(ROW, FLAT, find);
        let p_sift = part(self.s.sift.now);
        let there: Vec<(f32, f32)> = self
            .rows
            .iter()
            .map(|r| (lerp(r.was, r.to, p_sift), lerp(r.head.0, r.head.1, p_sift)))
            .collect();
        let tops = tops(&there, high_of);
        let last = self.rows.len() - 1;
        let f = self.s.row.now.clamp(0.0, last as f32);
        let (i, k) = (f as usize, f - (f as usize) as f32);
        let j = (i + 1).min(last);
        let from = lerp(tops[i], tops[j], k);
        let to = lerp(tops[i] + high_of * there[i].0, tops[j] + high_of * there[j].0, k);
        let all = tops[last + 1];
        let roll = |d: f32| lerp(ROLL * (d / ROLL).clamp(-FRAC_PI_2, FRAC_PI_2).sin(), d, find);
        let depth = |d: f32| {
            let a = d.abs() / ROLL;
            lerp(part(1.0 - a * a * 1.1), 1.0, find)
        };
        let e = smooth(0.5, 1.0, g.open);
        let (card, py) = (self.s.high.now, self.s.card.now);
        let shown = card * part(self.s.any.now);
        let beyond = |d: f32| {
            if d <= 0.0 {
                return -8.0;
            }
            lerp(-8.0, ROLL * ((d + 6.0) / ROLL).min(0.98).sin() + 5.0, part(d / 20.0))
        };
        let mut top = py - card / 2.0 - beyond(from) * e + 8.0 * (1.0 - e);
        let mut foot = py + card / 2.0 + beyond((all - to).max(0.0)) * e - 8.0 * (1.0 - e);
        let flat_top = self.list_top();
        let flat_foot = flat_top + self.s.list.now * lerp(0.6, 1.0, e);
        top = lerp(top.max(6.0), flat_top, find);
        foot = lerp(foot.min(high - 6.0), flat_foot, find);
        // Where the text reaches under the strip, the card lies under all of it.
        let under = (wide - self.column) / 2.0 < STRIP + 4.0;
        if under && n > 2 {
            let up = lerp(top.min(self.button - 5.0), flat_top, find);
            let down = lerp(foot.max((high - 6.0).min(below + 22.0)), flat_foot, find);
            (top, foot) = (lerp(top, up, e), lerp(foot, down, e));
        }
        self.ends = (top, foot);
        let whole = if under { wide - 4.0 - x } else { rw };
        let clear = smooth(0.42, 0.66, g.open);
        let clear = if self.rows.len() > 1 || find > 0.0 { clear } else { 0.0 };
        let ground = shape((x, top, whole, (foot - top).max(0.0)));
        sheet.shape(
            ground
                .round(12.0)
                .flat(p.ground.a(1.0))
                .edge(p.line)
                .shadows(p.under_card())
                .fade(clear)
                .z(1),
        );
        let (ct, cb) = (top + 1.0 + find * (FIELD - 1.0), foot - 1.0);
        let place = Roll { x: x + 1.0, wide: rw - 2.0, clear: clear * e };
        sheet.clip = Some((place.x, ct, place.wide, (cb - ct).max(0.0)));
        self.hits.clear();
        let shut = g.open < 0.004;
        for (j, there) in there.iter().enumerate() {
            let up = j as f32 <= f;
            let d = if up { from - tops[j] } else { tops[j] - to + high_of } - high_of / 2.0 + 4.0;
            let side = if up { -1.0 } else { 1.0 };
            let at = |d: f32| py + side * (shown / 2.0 + roll(d));
            let inset =
                |d: f32| (1.0 - find) * 14.0 * (1.0 - (d.abs() / ROLL).clamp(0.0, 1.5).cos());
            let y = at(d) - high_of / 2.0;
            let seen = there.0 >= 0.01 && y <= cb + 30.0 && y + high_of >= ct - 30.0 && !shut;
            if seen {
                let end = part(1.0 + (y - ct).min(cb - y - high_of) / 9.0);
                let clear = depth(d) * lerp(end, 1.0, find);
                let high = high_of * there.0;
                self.draw_row(
                    j,
                    y,
                    high,
                    inset(d),
                    smooth(0.35, 1.0, there.0) * clear,
                    &place,
                    p,
                    sheet,
                );
                if there.0 > 0.9 && clear > 0.1 {
                    self.hits.push((j, y.max(ct), (y + high_of).min(cb)));
                }
            }
            let head = there.1 * there.0;
            let dh =
                if up { d + high_of / 2.0 + HEAD / 2.0 } else { d - high_of / 2.0 - HEAD / 2.0 };
            let y = at(dh);
            if head > 0.01 && !shut && y > ct - 20.0 && y < cb + 20.0 {
                let words = match self.rows[j].part {
                    Part::Prompt => self.marks[self.rows[j].mark].day.clone().unwrap_or_default(),
                    Part::Answer => "In answers".to_owned(),
                    Part::Work => "In its work".to_owned(),
                };
                let clear = smooth(0.5, 1.0, head) * depth(dh) * place.clear;
                let from = place.x + 12.0 + inset(dh);
                let to = place.x + place.wide - 12.0 - inset(dh);
                let line = from + words.chars().count() as f32 * 6.3 + 12.0;
                let words = text(words, (from, y - HEAD / 2.0), (12.0, HEAD), p.faint.a(1.0));
                sheet.text(words.fade(clear).z(4));
                sheet.shape(shape((line, y, to - line, 1.0)).flat(p.line).fade(clear).z(4));
            }
        }
        sheet.clip = None;
        // More lies beyond the ends of the list.
        let more = |d: f32| part(d / 26.0) * find * place.clear * part(self.s.any.now);
        let long = ((cb - ct) / 2.0).clamp(0.0, 32.0);
        let (solid, none) = (p.ground.a(1.0), p.ground.a(0.0));
        let head = shape((place.x, ct, place.wide, long)).down(solid, none);
        sheet.shape(head.fade(more(ct - (py - shown / 2.0 - 4.0 - from))).z(5));
        let end = shape((place.x, cb - long, place.wide, long)).round(11.0).down(none, solid);
        sheet.shape(end.fade(more(py + shown / 2.0 + 4.0 + (all - to) - cb)).z(5));
        self.field = None;
        let written = smooth(0.6, 1.0, find) * clear;
        if find > 0.0 {
            let line = shape((x + 1.0, top + FIELD - 1.0, whole - 2.0, 1.0)).flat(p.line);
            sheet.shape(line.fade(written).z(5));
            let at = (x + 38.0 + (1.0 - find) * 10.0, top + 11.0, rw - 52.0, 20.0);
            self.field = Some((at, written));
            let none =
                text("Nothing found", (x + 12.0, top + FIELD + 13.0), (13.0, 20.0), p.faint.a(1.0));
            if !self.sought.is_empty() {
                sheet.text(none.fade(written * (1.0 - part(self.s.any.now))));
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "one row of a list")]
    fn draw_row(
        &self,
        j: usize,
        y: f32,
        high: f32,
        inset: f32,
        clear: f32,
        place: &Roll,
        p: &Paints,
        sheet: &mut Sheet<()>,
    ) {
        let row = &self.rows[j];
        let mark = &self.marks[row.mark];
        let clear = clear * place.clear;
        let (x, wide) = (place.x + inset, place.wide - 2.0 * inset);
        let hot = self.over == Over::Row(j) && j != self.at;
        if hot {
            let at = (x + 5.0, y, wide - 10.0, high);
            sheet.shape(shape(at).round(6.0).flat(p.text.a(0.06)).fade(clear).z(3));
        }
        let looked = !self.sought.is_empty();
        if mark.pinned && row.part == Part::Prompt {
            let at = (x + 4.0, y + high / 2.0 - 2.0, 4.0, 4.0);
            sheet.shape(shape(at).round(2.0).flat(p.text.a(1.0)).fade(clear).z(4));
        }
        let (words, at) = match &row.found {
            Some((words, at)) => near(words, at.clone(), 18),
            None => (mark.words.clone(), 0..0),
        };
        let colour = if hot { p.text } else { p.dim };
        let room = wide - 12.0 - if looked { 84.0 } else { 62.0 };
        let line = (13.0, high);
        let words =
            marked(text(words, (x + 12.0, y), line, colour.a(1.0)), at, p, self.s.under.now);
        sheet.text(words.wide(room.max(20.0)).fade(clear));
        let (side, tone) = match row.mark {
            i if i == self.here => ("here".to_owned(), p.accent),
            _ if looked => (mark.on.clone(), p.faint),
            _ => (mark.clock.clone(), p.faint),
        };
        let side = text(side, (x + wide - 12.0 - 72.0, y), (12.0, high), tone.a(1.0));
        sheet.text(side.wide(72.0).align(TextAlign::Right).fade(clear));
    }

    fn draw_plate(
        &mut self,
        g: &Geometry,
        p: &Paints,
        body: f32,
        wide: &dyn Fn(&str) -> f32,
        sheet: &mut Sheet<()>,
    ) {
        let (right, plate) = (self.size.0, self.plate_wide());
        let home = right - STRIP - plate;
        let any = part(self.s.any.now);
        let (py, high) = (self.s.card.now, self.s.high.now);
        let crest = self.crest(g.at, p);
        // Out of the stroke: first long, then high.
        let (gx, gh) = (smooth(0.0, 0.62, g.open), smooth(0.14, 0.86, g.open));
        let mut x = lerp(right - RIGHT - CREST, home, gx);
        let mut w = lerp(right - RIGHT, home + plate, gx) - x;
        let mut h = lerp(3.0, high * any, gh).max(0.0);
        let mut y = lerp(g.y_of(self, g.at) + g.shift, py, gh) - h / 2.0;
        let mut clear = smooth(0.01, 0.06, g.open) * smooth(0.1, 0.7, any);
        let mut round = lerp(1.5, 10.0, smooth(0.0, 0.5, gh));
        let mut said = smooth(0.4, 0.86, g.open) * clear;
        let hot = 1.0 - smooth(3.0, 13.0, h);
        let mut fill = (mix(p.plate.0, crest, hot), mix(p.plate.1, crest, hot));
        let mut lamp = self.s.lamp.now * smooth(0.7, 1.0, g.open) * clear;
        let mut shadows = p.under_plate();
        let mut middle = py;
        if let Some(flight) = &self.flight {
            let u = part(flight.go.now);
            let from = flight.from;
            let (goal, off) = flight.to.unwrap_or((from, 0.0));
            let to = lerp(goal.1, goal.1 + off, smooth(0.9, 1.0, u));
            (x, w) = (lerp(from.0, goal.0, u), lerp(from.2, goal.2, u));
            (h, y) = (lerp(from.3, goal.3, u), lerp(from.1, to, u));
            (clear, round) = (1.0, lerp(10.0, trunkr_core::chrome::tokens::RADIUS_LG, u));
            said = if flight.own { 1.0 - smooth(0.0, 0.3, u) } else { 0.0 };
            let q = smooth(0.0, 1.0, u);
            fill = (mix(p.plate.0, p.active, q), mix(p.plate.1, p.active, q));
            lamp = 1.0 - smooth(0.0, 0.5, u);
            shadows.iter_mut().for_each(|s| s.color = s.color.opacity(1.0 - u));
            middle = from.1 + from.3 / 2.0 + (y - from.1);
            // The message's own words, where they will stand.
            let come = match goal.2 > from.2 + 8.0 {
                true => smooth(0.55, 0.95, u),
                false => smooth(0.2, 0.6, u),
            };
            sheet.clip = Some((x, y, w, h));
            let line = (body, (body * 1.55).round());
            let lines = ((goal.3 - 19.0) / line.1).round().max(1.0) as usize;
            let words = text(
                self.marks[flight.mark].words.clone(),
                (x + 14.0, y + 9.0),
                line,
                p.text.a(1.0),
            );
            sheet.text(words.wide((goal.2 - 28.0).max(20.0) + 1.0).lines(lines).fade(come).z(7));
            sheet.clip = None;
        }
        let flies = self.flight.is_some();
        let ground = shape((x, y, w, h)).round(round).down(fill.0.a(1.0), fill.1.a(1.0));
        sheet.shape(ground.shadows(shadows).fade(clear).z(6));
        // Two in: a cut goes out to the next whole pixel.
        sheet.clip = Some((x, y + 2.0, w, (h - 4.0).max(0.0)));
        for slide in &self.tape {
            let d = slide.place - self.s.tape.now;
            if d.abs() > 1.05 || said <= 0.0 {
                continue;
            }
            let top = middle + d * (high + 4.0) - slide.high / 2.0;
            let clear = said * (1.0 - 0.55 * d.abs().min(1.0));
            self.draw_slide(slide, (if flies { x } else { home }, top), clear, p, wide, sheet);
        }
        sheet.clip = None;
        // While the words roll they fade in at both ends.
        let rolls = part((self.s.tape.now - self.s.tape.now.round()).abs() * 6.0) * said;
        let (a, b) = p.plate;
        let end = |y: f32| shape((x + 1.0, y, w - 2.0, 16.0)).round(9.0).z(8).fade(rolls);
        sheet.shape(end(y + 1.0).down(a.a(1.0), a.a(0.0)));
        sheet.shape(end(y + h - 17.0).down(b.a(0.0), b.a(1.0)));
        if !flies {
            let tint = shape((x + w - 44.0, y + 1.0, 43.0, h - 2.0)).round(9.0).z(8);
            let strong = if p.dark { 0.07 } else { 0.06 };
            sheet.shape(tint.along(crest.a(0.0), crest.a(strong)).fade(said));
        }
        // The light on the upper edge.
        let (from, to) = (x + 8.0, x + w - 8.0);
        let peak = lerp(from, to, self.s.peak.now);
        let colour = mix(p.ink, crest, 0.25);
        let light = |x: f32, w: f32| shape((x, y, w, 1.0)).z(8).fade(p.lamp() * lamp);
        sheet.shape(light(from, peak - from).along(colour.a(0.0), colour.a(1.0)));
        sheet.shape(light(peak, to - peak).along(colour.a(1.0), colour.a(0.0)));
        // A pin's head on its way.
        if let Some(head) = self.head.as_ref().filter(|head| !head.landed) {
            let u = part(head.go.now / 0.93);
            let (long, ..) = self.stroke(head.mark, g, p);
            let to = (right - RIGHT - long - 3.0, g.y(self, head.mark as f32));
            let arc = 16.0 * (PI * u).sin() * (1.0 - 0.4 * u);
            let (hx, hy) = (lerp(x + w - 25.0, to.0, u), lerp(y + 20.0, to.1, u * u) - arc);
            let dot = shape((hx - 3.0, hy - 3.0, 6.0, 6.0)).round(3.0).flat(p.text.a(1.0));
            sheet.shape(dot.shadows(vec![Paints::glow(p.text, 0.5, 10.0)]).z(10));
        }
    }

    /// What was asked, what came of it, and the facts, on the plate with its upper left at `at`.
    fn draw_slide(
        &self,
        slide: &Slide,
        (x, y): (f32, f32),
        clear: f32,
        p: &Paints,
        wide: &dyn Fn(&str) -> f32,
        sheet: &mut Sheet<()>,
    ) {
        let mark = &self.marks[slide.mark];
        let plate = self.plate_wide();
        let room = plate - 2.0 * PAD;
        let (left, right) = (x + PAD, x + plate - PAD);
        let tone = |much: f32| mix(p.plate.0, p.text, much);
        let words =
            text(slide.words.0.clone(), (left, y + 12.0), (14.0, 20.0), p.text.a(1.0)).bold();
        let words = marked(words, slide.words.1.clone(), p, self.s.under.now);
        sheet.text(words.wide(room - PIN).lines(slide.lines.0).fade(clear).z(7));
        let under = y + 15.0 + 20.0 * slide.lines.0 as f32;
        let said = text(slide.under.0.clone(), (left, under), (13.0, 18.0), tone(0.72).a(1.0));
        let said = marked(said, slide.under.1.clone(), p, self.s.under.now);
        sheet.text(said.wide(room).lines(slide.lines.1).fade(clear).z(7));

        let y = under + 18.0 * slide.lines.1 as f32 + 8.0;
        let quiet = tone(0.55);
        let here = slide.mark == self.here && self.flight.is_none();
        let end = right - if here { wide("here") + 8.0 } else { 0.0 };
        let mut x = left;
        // What finds no room is left out whole.
        let mut say = |words: &str, colour: Ink, gap: f32, sheet: &mut Sheet<()>| {
            let w = wide(words);
            if x + gap + w > end {
                x = end;
                return;
            }
            let at = (x + gap, y);
            sheet.text(text(words.to_owned(), at, (12.0, 16.0), colour.a(1.0)).fade(clear).z(7));
            x += gap + w;
        };
        say(&mark.when, quiet, 0.0, sheet);
        if let Some(took) = &mark.took {
            say(took, quiet, 16.0 + mark.long, sheet);
            let from = left + wide(&mark.when) + 8.0;
            let colour = if here { p.accent } else { self.colour(slide.mark, p) };
            let strong = here || mark.mood != Mood::Plain || mark.pinned;
            let colour = colour.a(if strong { 1.0 } else { 0.6 });
            sheet.shape(
                shape((from, y + 7.5, mark.long, 2.0)).round(1.0).flat(colour).fade(clear).z(7),
            );
        }
        if let Some((files, added, removed)) = &mark.files {
            say(files, quiet, 12.0, sheet);
            if *added > 0 {
                say(&format!("+{added}"), p.added, 4.0, sheet);
            }
            if *removed > 0 {
                say(&format!("\u{2212}{removed}"), p.danger, 4.0, sheet);
            }
        }
        match mark.mood {
            Mood::Failed => say("failed", p.danger, 12.0, sheet),
            Mood::Waited => say("waited", p.warn, 12.0, sheet),
            _ => {}
        }
        if here {
            let words = text("here", (right - 40.0, y), (12.0, 16.0), p.accent.a(1.0));
            sheet.text(words.wide(40.0).align(TextAlign::Right).fade(clear).z(7));
        }
        let top = under - 20.0 * slide.lines.0 as f32 - 2.0;
        let come = match &self.head {
            Some(head) if head.mark == slide.mark => part(head.go.now * 1.6),
            _ => 1.0,
        };
        let at = (right + PAD - 32.0, top, 14.0, 14.0);
        if mark.pinned {
            let at = (at.0, at.1 - 7.0 * (1.0 - come), at.2, at.3);
            sheet.icon(icons::PINNED, at, p.text.a(1.0), clear, 30.0 * (1.0 - come), 7);
        } else {
            let clear = clear * if self.over == Over::Pin { 1.0 } else { 0.5 };
            sheet.icon(icons::PIN, at, p.text.a(1.0), clear, 30.0, 7);
        }
    }

    /// The button that becomes the field, the count in it, and the way back.
    fn draw_field(&self, g: &Geometry, p: &Paints, sheet: &mut Sheet<()>) {
        let wide = self.size.0;
        let find = g.find;
        let x = wide - STRIP - self.plate_wide() + 10.0;
        let top = self.ends.0;
        let there = self.marks.len() > 2 || find > 0.0;
        let clear = part(self.s.wave.now) * smooth(0.4, 1.0, g.open) * f32::from(u8::from(there));
        let from = (wide - RIGHT - 14.0, self.button + 6.0);
        if self.over == Over::Find {
            let at = (from.0 - 6.0, self.button, 26.0, 26.0);
            let clear = clear * (1.0 - smooth(0.0, 0.4, find));
            sheet.shape(shape(at).round(8.0).flat(p.active.a(1.0)).fade(clear).z(3));
        }
        let ix = lerp(from.0, x + 14.0, smooth(0.0, 0.7, find));
        let iy = lerp(from.1, top + 14.0, smooth(0.0, 0.8, find));
        let strong = self.over == Over::Find || find > 0.5;
        let colour = if strong { p.text } else { p.dim };
        sheet.icon(icons::SEARCH, (ix, iy, 14.0, 14.0), colour.a(1.0), clear, 0.0, 9);
        if find <= 0.0 {
            return;
        }
        let at = (wide - RIGHT - 14.0, top + 14.0, 14.0, 14.0);
        let colour = if self.over == Over::Back { p.text } else { p.dim };
        let turn = -90.0 * (1.0 - smooth(0.3, 1.0, find));
        sheet.icon(icons::CLOSE, at, colour.a(1.0), smooth(0.45, 1.0, find) * clear, turn, 9);
        if self.sought.is_empty() {
            return;
        }
        let count = text(self.count_words(), (at.0, top + 11.0), (12.0, 20.0), p.faint.a(1.0));
        let right = x + self.plate_wide() - 20.0 - 13.0;
        let count = Text { at: (right - 160.0, top + 11.0), ..count };
        let clear = smooth(0.6, 1.0, find) * smooth(0.42, 0.66, g.open);
        sheet.text(count.wide(160.0).align(TextAlign::Right).fade(clear).z(9));
    }

    /// `2 prompts, 5 answers`; what its work says counts among the others.
    fn count_words(&self) -> String {
        let [own, answers, work] = self.counts();
        let s = |n: usize| if n == 1 { "" } else { "s" };
        let own = (own > 0).then(|| format!("{own} prompt{}", s(own)));
        let rest = match (answers, work) {
            (0, 0) => None,
            (n, 0) => Some(format!("{n} answer{}", s(n))),
            (n, m) => Some(format!("{} other{}", n + m, s(n + m))),
        };
        own.into_iter().chain(rest).collect::<Vec<_>>().join(", ")
    }
}

/// The scroll bar's thumb in a room `wide`: its top, its length and its colour.
pub(super) fn thumb_of(wide: f32, thumb: Option<(f32, f32, Hsla)>) -> Shape {
    let (top, long, colour) = thumb.unwrap_or((0.0, 0.0, gpui::transparent_black()));
    shape((wide - BAR, top + 2.0, 4.0, long - 4.0)).round(2.0).flat(colour).z(0)
}

/// Where the rows stand.
struct Roll {
    x: f32,
    wide: f32,
    clear: f32,
}

/// What everything of a frame is measured by.
struct Geometry {
    at: f32,
    wave: f32,
    open: f32,
    find: f32,
    /// How bent the strip is.
    bent: f32,
    /// How fast the crest runs, -1 to 1.
    wake: f32,
    /// In the list the crest stands beside the plate.
    shift: f32,
    /// More strokes than the flat strip has room for.
    crowded: bool,
    calm: bool,
    high: f32,
}

impl Geometry {
    fn of(reel: &Reel, wave: f32) -> Geometry {
        let s = &reel.s;
        let find = part(s.find.now);
        let mut g = Geometry {
            at: s.at.now,
            wave,
            open: part(s.open.now),
            find,
            bent: (1.0 - find) / reel.radius(),
            wake: (s.at.speed / 26.0).tanh(),
            shift: 0.0,
            crowded: reel.places.last().is_some_and(|long| *long > reel.size.1 - 120.0),
            calm: s.at.rests() && s.strip.rests() && s.wave.rests(),
            high: reel.size.1,
        };
        g.shift = find * part(s.wave.now) * (s.card.now - g.y_of(reel, g.at));
        g
    }

    /// How much of the wave is `d` strokes from its crest: it trails behind where it comes from.
    fn bell(&self, d: f32) -> f32 {
        let lean = if d * self.wake < 0.0 { 0.9 } else { -0.2 };
        let wide = 2.5 * (1.0 + lean * self.wake.abs());
        (1.0 + d * d / (wide * wide)).powf(-1.45)
    }

    fn y_of(&self, reel: &Reel, x: f32) -> f32 {
        reel.bend(reel.s.strip.now + reel.unrolled(x) - reel.mid(), self.bent)
    }

    /// The same with the room the wave makes.
    fn y(&self, reel: &Reel, x: f32) -> f32 {
        self.y_of(reel, x) + 4.0 * ((x - self.at) / 2.2).tanh() * self.wave + self.shift
    }

    /// How near to the front of the drum it is, 0 behind its edge.
    fn deep(&self, reel: &Reel, x: f32) -> f32 {
        let turned = ((reel.s.strip.now + reel.unrolled(x) - reel.mid()) * self.bent).abs();
        if turned > FRAC_PI_2 { 0.0 } else { turned.cos() }
    }

    /// Strokes fade towards the ends of a flat strip that goes on beyond them.
    fn ends(&self, y: f32) -> f32 {
        if !self.crowded {
            return 1.0;
        }
        smooth(8.0, 54.0, y) * (1.0 - smooth(self.high - 62.0, self.high - 16.0, y))
    }
}

/// `words` with what is found in them bold and underlined; the line comes up as `under` does.
fn marked(words: Text, at: Range<usize>, p: &Paints, under: f32) -> Text {
    let all: &SharedString = &words.words;
    let fits =
        at.end <= all.len() && all.is_char_boundary(at.start) && all.is_char_boundary(at.end);
    if at.is_empty() || !fits {
        return words;
    }
    let base = words.looks[0];
    let hit = Look {
        len: at.len(),
        colour: p.text.a(1.0),
        bold: true,
        under: Some(p.text.a(0.45 * part(under))),
    };
    let looks = [Look { len: at.start, ..base }, hit, Look { len: all.len() - at.end, ..base }];
    words.looks(looks.into_iter().filter(|look| look.len > 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINES: Lines = &|words, _, _, most| (words.len() / 40 + 1).min(most);

    fn marks(n: usize) -> Vec<Mark> {
        let mark = |i: usize| Mark {
            entry: i as u64 * 10,
            words: format!("prompt {i}"),
            answer: "It is done.".into(),
            mood: Mood::Plain,
            long: 12.0,
            pinned: false,
            day: i.is_multiple_of(12).then(|| format!("Day {}", i / 12)),
            on: "Yesterday".into(),
            clock: "09:30".into(),
            when: "Yesterday 09:30".into(),
            took: Some("2m".into()),
            files: Some(("2 files".into(), 3, 1)),
        };
        (0..n).map(mark).collect()
    }

    fn reel(n: usize, high: f32) -> Reel {
        let mut reel = Reel::new();
        reel.follow(marks(n), LINES);
        reel.stands_in((980.0, high), 780.0);
        reel.reads(n - 1);
        settle(&mut reel);
        reel
    }

    fn settle(reel: &mut Reel) {
        (0..200).for_each(|_| reel.run(0.05, LINES));
        assert!(!reel.moves, "it rests");
    }

    fn frame(reel: &mut Reel) -> Sheet<()> {
        let p = Paints::of(&trunkr_core::chrome::ChromeTheme::GRAPHITE);
        reel.draw(&p, None, 14.0, &|words| words.len() as f32 * 6.0)
    }

    /// WHEN the strip rests THEN its strokes keep their order inside the room, and the one of where
    /// the reader is can be seen.
    #[test]
    fn strokes_keep_their_order_in_every_room() {
        for (n, high) in [(1, 500.0), (3, 300.0), (34, 700.0), (300, 640.0), (60, 200.0)] {
            for here in [0, n / 2, n - 1] {
                let mut reel = reel(n, high);
                reel.reads(here);
                settle(&mut reel);
                let g = Geometry::of(&reel, 0.0);
                let ys: Vec<f32> = (0..n).map(|i| g.y(&reel, i as f32)).collect();
                assert!(ys.windows(2).all(|w| w[0] <= w[1] + 0.01), "{n} {here}");
                assert!(ys[0] >= 0.0 && ys[n - 1] <= high, "{n} {here} {}", ys[n - 1]);
                assert!(g.deep(&reel, here as f32) > 0.15, "{n} {here}");
                assert_eq!(reel.nearest(ys[here]), here, "{n}");
            }
        }
    }

    /// WHEN the pointer goes to the scroll bar THEN it opens there too, wherever the bar's thumb
    /// is, and a press there that did not wait for it still means the bar.
    #[test]
    fn it_opens_at_the_scroll_bar_too() {
        let reel = reel(3, 700.0);
        for y in [2.0, 350.0, 698.0] {
            assert!(reel.opens_at((977.0, y), true) && !reel.in_strip((977.0, y)));
        }
        assert!(!reel.opens_at((977.0, 350.0), false), "nothing to scroll");
        assert!(reel.opens_at((965.0, 350.0), false) && !reel.opens_at((965.0, 20.0), true));
        assert!(!reel.opens_at((980.0, 350.0), true) && !reel.opens_at((977.0, 700.0), true));
        assert!(!Reel::new().opens_at((977.0, 350.0), true));
    }

    /// WHEN another message is looked at before the last one stands THEN the plate goes on from
    /// where it is, and never runs through all between.
    #[test]
    fn a_fast_run_keeps_one_step_ahead() {
        let mut reel = reel(34, 700.0);
        reel.show(20, LINES);
        for _ in 0..10 {
            reel.go(-1, LINES);
            reel.run(0.01, LINES);
            assert!((reel.s.tape.to - reel.s.tape.now).abs() < 2.1);
        }
        assert_eq!(reel.chosen().map(|row| row.mark), Some(10));
        settle(&mut reel);
        assert_eq!(reel.tape.last().map(|slide| slide.mark), Some(10));
        // At an end it stays.
        (0..40).for_each(|_| reel.go(-1, LINES));
        assert_eq!(reel.chosen().map(|row| row.mark), Some(0));
    }

    /// WHEN words are looked for THEN the nearest message with them is chosen, the user's own
    /// first; and back out of it the one found stays chosen among all.
    #[test]
    fn a_search_folds_the_rest_and_comes_back_to_what_it_found() {
        let mut reel = reel(34, 700.0);
        reel.look(LINES);
        let hit = |part, mark: usize, entry| Row {
            found: Some(("a cart here".into(), 2..6)),
            ..Row::new(part, mark, entry)
        };
        let hits = vec![
            hit(Part::Prompt, 4, 40),
            hit(Part::Prompt, 20, 200),
            hit(Part::Answer, 32, 321),
            hit(Part::Work, 33, 334),
        ];
        reel.sift("cart", hits, LINES);
        assert_eq!(reel.counts(), [2, 1, 1]);
        assert_eq!(reel.count_words(), "2 prompts, 2 others");
        assert_eq!(reel.chosen().map(|row| row.entry), Some(200));
        // While the others fold in, the row looked at keeps its place among them.
        reel.run(0.05, LINES);
        frame(&mut reel);
        reel.go(1, LINES);
        assert_eq!(reel.chosen().map(|row| (row.part, row.entry)), Some((Part::Answer, 321)));
        settle(&mut reel);
        frame(&mut reel);
        assert_eq!(reel.hits.len(), 4);
        reel.sift("cartx", Vec::new(), LINES);
        assert!(reel.chosen().is_none());
        reel.back(LINES);
        assert!(reel.open && !reel.find);
        assert_eq!(reel.counts(), [34, 0, 0]);
        settle(&mut reel);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(32));
    }

    /// WHEN it is closed THEN nothing of a search is left, and no frame is asked for.
    #[test]
    fn closed_it_is_as_before() {
        let mut reel = reel(34, 700.0);
        reel.look(LINES);
        reel.sift("cart", vec![Row::new(Part::Prompt, 4, 40)], LINES);
        reel.run(0.05, LINES);
        reel.close();
        settle(&mut reel);
        assert!(!reel.shows() && reel.sought.is_empty());
        assert_eq!((reel.rows.len(), reel.counts()), (34, [34, 0, 0]));
        reel.show(4, LINES);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(4));
    }

    /// WHEN letter after letter finds nothing THEN it says so, and the way back is as before.
    #[test]
    fn nothing_found_again_and_again() {
        for step in [0.0, 0.05, 1.0] {
            let mut reel = reel(34, 700.0);
            reel.show(7, LINES);
            reel.look(LINES);
            let mut words = String::new();
            for _ in 0..12 {
                words.push('z');
                reel.sift(&words, Vec::new(), LINES);
                frame(&mut reel);
                (0..20).for_each(|_| reel.run(step / 20.0, LINES));
                reel.go_day(1, LINES);
                reel.go(-1, LINES);
                frame(&mut reel);
                assert!(reel.chosen().is_none() && reel.counts() == [0, 0, 0]);
            }
            reel.back(LINES);
            settle(&mut reel);
            assert_eq!(reel.counts(), [34, 0, 0]);
            assert_eq!(reel.chosen().map(|row| row.mark), Some(7));
        }
    }

    /// Whatever comes in whatever order: it draws, and comes to rest.
    #[test]
    fn it_stands_any_order_of_things() {
        let mut seed = 7u64;
        let mut any = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as usize
        };
        let sizes = [(980.0, 700.0), (320.0, 90.0), (60.0, 20.0), (1.0, 1.0), (700.0, 2400.0)];
        for _ in 0..60 {
            let mut reel = reel(1 + any(40), 700.0);
            reel.still = any(4) == 0;
            for _ in 0..120 {
                let at = (any(1000) as f32, any(720) as f32);
                match any(16) {
                    0 => {
                        let mut marks = marks(any(40));
                        let other = any(3) as u64;
                        marks.iter_mut().for_each(|mark| mark.entry += other);
                        reel.follow(marks, LINES);
                    }
                    1 => reel.stands_in(sizes[any(sizes.len())], 780.0),
                    2 => reel.reads(any(50)),
                    3 => reel.show(any(50), LINES),
                    4 => reel.look(LINES),
                    5..=7 if reel.find => {
                        let mut hits = Vec::new();
                        for (i, mark) in reel.marks.iter().enumerate() {
                            if any(9) == 0 {
                                hits.push(Row::new(Part::Prompt, i, mark.entry));
                            }
                        }
                        reel.sift(&"zzzzzz"[..1 + any(6)], hits, LINES);
                    }
                    5 => reel.go(-1, LINES),
                    6 => reel.go(1, LINES),
                    7 => reel.go_day(any(3) as isize - 1, LINES),
                    8 if reel.find => reel.back(LINES),
                    8 => reel.close(),
                    9 if reel.open && reel.row(reel.at()).is_some() => reel.fly(reel.at()),
                    10 => reel.pinned(any(2) == 0),
                    11 => reel.lands_at((any(2) == 0).then_some((500.0, 24.0, 300.0, 41.0)), 9.0),
                    12 => reel.rise((any(2) == 0 && !reel.marks.is_empty()).then_some(0)),
                    13 if reel.open => {
                        reel.points(at, LINES);
                    }
                    _ => (0..any(9)).for_each(|_| reel.run(0.03, LINES)),
                }
                if any(3) > 0 {
                    frame(&mut reel);
                }
            }
            reel.close();
            (0..400).for_each(|_| reel.run(0.05, LINES));
            assert!(!reel.moves, "it rests");
        }
    }

    #[test]
    fn a_message_chosen_flies_to_its_place_and_lights_up() {
        let mut reel = reel(34, 700.0);
        reel.show(4, LINES);
        settle(&mut reel);
        reel.fly(4);
        assert_eq!((reel.flies_to(), reel.here(), reel.open), (Some(40), 4, false));
        reel.lands_at(Some((500.0, 24.0, 300.0, 41.0)), 0.0);
        (0..12).for_each(|_| reel.run(0.05, LINES));
        assert_eq!(reel.flies_to(), None);
        assert!(reel.lit.is_some_and(|(entry, ..)| entry == 40));
        settle(&mut reel);
        assert!(reel.lit.is_none());
        // One that never shows is not waited for.
        reel.show(9, LINES);
        settle(&mut reel);
        reel.fly(9);
        (0..6).for_each(|_| reel.run(0.05, LINES));
        assert_eq!(reel.flies_to(), None);
    }

    #[test]
    fn nothing_moves_where_nothing_may() {
        let mut reel = reel(34, 700.0);
        reel.still = true;
        reel.show(4, LINES);
        reel.run(0.0, LINES);
        assert!(!reel.moves && reel.s.open.now == 1.0);
        reel.look(LINES);
        reel.sift("cart", vec![Row::new(Part::Prompt, 9, 90)], LINES);
        reel.run(0.0, LINES);
        assert!(!reel.moves && reel.s.find.now == 1.0);
        reel.fly(reel.at);
        reel.run(0.0, LINES);
        assert!(!reel.moves && reel.flies_to().is_none());
    }

    /// WHEN new messages come while it is open THEN the one looked at stays.
    #[test]
    fn a_new_message_moves_nothing_away() {
        let mut reel = reel(20, 700.0);
        reel.show(7, LINES);
        settle(&mut reel);
        reel.follow(marks(21), LINES);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(7));
        reel.go(1, LINES);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(8));
        settle(&mut reel);
        frame(&mut reel);
        reel.go_day(1, LINES);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(12));
        reel.go_day(-1, LINES);
        assert_eq!(reel.chosen().map(|row| row.mark), Some(0));
        reel.follow(Vec::new(), LINES);
        assert!(reel.is_empty() && reel.chosen().is_none());
        frame(&mut reel);
    }

    #[test]
    fn a_hit_far_into_its_line_shows() {
        let words = "The long way there goes on and on until the cart is right";
        let at = words.find("cart").unwrap();
        let (short, range) = near(words, at..at + 4, 18);
        assert_eq!(&short[range], "cart");
        assert!(short.starts_with('\u{2026}') && short.len() < words.len());
        assert_eq!(near("a cart", 2..6, 18), ("a cart".into(), 2..6));
        assert_eq!(place_of("Größe der CART", "cart"), Some(12..16));
        assert_eq!(place_of("a cart", ""), None);
    }

    /// WHEN the pointer is at a row, the pin or beside the card THEN that is what it is at.
    #[test]
    fn the_pointer_finds_what_it_is_at() {
        let mut reel = reel(34, 700.0);
        reel.show(20, LINES);
        settle(&mut reel);
        frame(&mut reel);
        let plate = (980.0 - STRIP - 100.0, reel.s.card.now);
        assert!(reel.points(plate, LINES));
        assert_eq!(reel.over(), Over::Row(20));
        assert!(reel.points((980.0 - STRIP - 20.0, reel.s.card.now - 30.0), LINES));
        assert_eq!(reel.over(), Over::Pin);
        let (row, top, _) = *reel.hits.iter().find(|(j, ..)| *j == 21).unwrap();
        assert!(reel.points((plate.0, top + 12.0), LINES));
        assert_eq!(reel.over(), Over::Row(row));
        assert!(reel.points((970.0, reel.button + 10.0), LINES));
        assert_eq!(reel.over(), Over::Find);
        assert!(!reel.points((200.0, 300.0), LINES));
        assert_eq!(reel.chosen().map(|row| row.mark), Some(20));
    }
}
