//! What the app tells the user, UI-free: the messages ([`Stack`]) and the bell's
//! news ([`Bell`]), what somebody missed while they looked elsewhere. In memory only: never saved,
//! never synced, no log. Who needs the user right now is no news but the panes' own state, which
//! the app reads when the bell opens ([`tip`], [`crate::state`]).
//!
//! Times are milliseconds on the caller's clock (`trunkr_ui::mono_ms`).

use trunkr_core::timers::HoldClock;

use crate::{clamp_str, strippable};

/// What an entry or a message is about: its mark, its colour and how long it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An agent waits for the user. Never news: the bell reads it from the panes.
    NeedsYou,
    Done,
    Failed,
    News,
}

/// Where a click goes: only what the app itself made, never something a text named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    None,
    /// A pane, by its leaf id.
    Pane(String),
    /// A page of Settings, by its name.
    Page(&'static str),
    /// The About of a project or a saved tab, by its entry's id.
    About(String),
    /// The card of the update that is ready.
    Update,
    /// The pull request of a checkout, by its folder.
    Pull(String),
}

/// The longest title and line shown, in UTF-16 units; the views cut to what fits.
const MAX_TITLE: usize = 120;
const MAX_LINE: usize = 200;

/// `s` on one line, without what changes how a line renders, at most `max` long.
fn clean(s: &str, max: usize) -> String {
    let words = s.split(|c: char| c.is_whitespace()).map(|w| w.replace(strippable, ""));
    let words: Vec<String> = words.filter(|w| !w.is_empty()).collect();
    clamp_str(&words.join(" "), max)
}

/// One piece of news in the bell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub kind: Kind,
    pub target: Target,
    pub title: String,
    /// The title is the pane's name: it goes by the one it has now.
    pub by_pane: bool,
    /// Where the pane is (`shop · fix/header`); empty for news about no pane.
    pub place: String,
    pub line: String,
    pub at: u64,
    pub read: bool,
}

/// The bell's news, newest first.
#[derive(Default)]
pub struct Bell {
    news: Vec<Entry>,
    next: u64,
}

impl Bell {
    pub const CAP: usize = 50;

    /// Adds news and returns its id. A pane has one row, its newest, and one of news that what its
    /// agent did since leaves there ([`replaces`]); news about no pane one per title and line. Past
    /// [`Bell::CAP`] the oldest read row goes, else the oldest.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        kind: Kind,
        target: Target,
        title: &str,
        place: &str,
        line: &str,
        read: bool,
        now: u64,
    ) -> u64 {
        debug_assert!(kind != Kind::NeedsYou, "who needs the user is live, not news");
        let (title, line) = (clean(title, MAX_TITLE), clean(line, MAX_LINE));
        let new = (kind, &target, title.as_str(), line.as_str());
        self.news.retain(|e| !replaces(new, (e.kind, &e.target, &e.title, &e.line)));
        self.next += 1;
        let (id, place) = (self.next, clean(place, MAX_TITLE));
        let entry = Entry { id, kind, target, title, by_pane: false, place, line, at: now, read };
        self.news.insert(0, entry);
        if self.news.len() > Self::CAP {
            let goes = self.news.iter().rposition(|e| e.read).unwrap_or(self.news.len() - 1);
            self.news.remove(goes);
        }
        id
    }

    pub fn news(&self) -> &[Entry] {
        &self.news
    }

    pub fn unread(&self) -> usize {
        self.news.iter().filter(|e| !e.read).count()
    }

    pub fn read(&mut self, id: u64) {
        if let Some(entry) = self.news.iter_mut().find(|e| e.id == id) {
            entry.read = true;
        }
    }

    /// The title of news `id` is its pane's name.
    pub fn goes_by_pane(&mut self, id: u64) {
        if let Some(entry) = self.news.iter_mut().find(|e| e.id == id) {
            entry.by_pane = true;
        }
    }

    /// The user has been in the pane: its rows are read. Whether that changed anything.
    pub fn read_pane(&mut self, leaf: &str) -> bool {
        let before = self.unread();
        self.news.iter_mut().filter(|e| is_pane(&e.target, leaf)).for_each(|e| e.read = true);
        self.unread() != before
    }

    pub fn read_all(&mut self) {
        self.news.iter_mut().for_each(|e| e.read = true);
    }

    /// The pane closed: its rows go. A failure stays, leading nowhere.
    pub fn forget_pane(&mut self, leaf: &str) {
        self.news.retain(|e| e.kind == Kind::Failed || !is_pane(&e.target, leaf));
        if let Some(entry) = self.news.iter_mut().find(|e| is_pane(&e.target, leaf)) {
            entry.target = Target::None;
        }
    }

    pub fn clear(&mut self) {
        self.news.clear();
    }
}

fn is_pane(target: &Target, leaf: &str) -> bool {
    matches!(target, Target::Pane(pane) if pane == leaf)
}

/// What a message says: its kind, where it leads, its title and its line.
type Said<'a> = (Kind, &'a Target, &'a str, &'a str);

/// Whether `new` takes the place of `old`: about the same pane, or saying the same. News about a
/// pane (it went on under another account) stays when its agent is done: that says nothing of it.
fn replaces(new: Said, old: Said) -> bool {
    match (new.1, old.1) {
        (Target::Pane(a), Target::Pane(b)) => {
            a == b && (old.0 != Kind::News || new.0 == Kind::News)
        }
        (Target::Pane(_), _) | (_, Target::Pane(_)) => false,
        _ => (new.2, new.3) == (old.2, old.3),
    }
}

/// The bell's tooltip: how many agents need the user, and how much news (`new`) they have not
/// seen, which the bell itself shows as a dot only.
pub fn tip(needs_you: usize, new: usize) -> String {
    let needs = match needs_you {
        0 => String::new(),
        1 => "1 needs you".into(),
        n => format!("{n} need you"),
    };
    match (needs.is_empty(), new) {
        (true, 0) => "Messages".into(),
        (true, 1) => "1 new message".into(),
        (true, n) => format!("{n} new messages"),
        (false, 0) => needs,
        (false, n) => format!("{needs}, {n} new"),
    }
}

/// One message on screen. `A`: what its button runs (the app's closure, `()` in tests).
#[derive(Debug)]
pub struct Card<A> {
    pub id: u64,
    pub kind: Kind,
    pub target: Target,
    pub title: String,
    /// The title is the pane's name: it goes by the one it has now.
    pub by_pane: bool,
    pub line: String,
    /// What more there is to say, on hover.
    pub why: Option<String>,
    /// It happened by itself and needs nothing: a look is enough.
    pub brief: bool,
    pub action: Option<(String, A)>,
    /// Further, quieter buttons beside it.
    pub or: Vec<(String, A)>,
    /// Shows until [`Stack::drop_key`] or its ×: what it says still holds.
    pub key: Option<String>,
    /// It asks for the user's word on something that is under way in its pane: nobody is done with it by
    /// a look at that, or at the bell. Only its button, its × and its key end it.
    pub asks: bool,
    /// The icon of what it is about, if it has one of its own.
    pub sign: Option<&'static [u8]>,
    /// Its row in the bell.
    pub entry: Option<u64>,
    /// When it came up: its entrance starts then.
    pub at: u64,
    clock: HoldClock,
}

impl<A> Card<A> {
    pub fn new(kind: Kind, target: Target, title: &str, line: &str) -> Self {
        let (title, line) = (clean(title, MAX_TITLE), clean(line, MAX_LINE));
        let clock = HoldClock::default();
        let (why, action, key, entry) = (None, None, None, None);
        let (by_pane, brief, or) = (false, false, Vec::new());
        Card {
            id: 0,
            kind,
            target,
            title,
            by_pane,
            line,
            why,
            brief,
            action,
            or,
            key,
            asks: false,
            sign: None,
            entry,
            at: 0,
            clock,
        }
    }

    fn said(&self) -> Said<'_> {
        (self.kind, &self.target, &self.title, &self.line)
    }

    /// How long it shows; `None`: until it is over, seen or closed.
    fn stay_ms(&self) -> Option<u64> {
        match self.kind {
            _ if self.stays() => None,
            _ if self.action.is_some() => Some(12_000),
            _ if self.brief => Some(3_000),
            Kind::NeedsYou | Kind::Done => Some(6_000),
            // The bell keeps it marked from there on.
            Kind::Failed => Some(10_000),
            Kind::News => {
                let words = format!("{} {}", self.title, self.line);
                Some(HoldClock::reading_ms(&words).max(6_000))
            }
        }
    }

    /// It does not go by itself.
    pub fn stays(&self) -> bool {
        self.key.is_some()
    }

    /// Another one in its place takes nothing away: the bell has it. Not so with a button, or with
    /// what still holds.
    fn gives_way(&self) -> bool {
        self.weight() < 2
    }

    /// What is lost when another one takes its place: nothing for news the bell keeps, the button
    /// of the one, the state another holds.
    fn weight(&self) -> u8 {
        match () {
            _ if self.key.is_some() => 3,
            _ if self.action.is_some() => 2,
            _ if self.kind == Kind::Failed => 1,
            _ => 0,
        }
    }

    fn start(&mut self, now: u64) {
        match self.stay_ms() {
            Some(ms) => self.clock.show_for(now, ms),
            None => self.clock.stay(),
        }
    }
}

/// Where messages can stand now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// In their column, so many at most.
    Column(usize),
    /// As the one line in the title bar: the newest, plain news after everything else.
    Line,
    /// Nowhere: the bell alone has them.
    None,
}

/// The messages, oldest first: a new one comes in at the end and moves no other. On screen are
/// never more than there is room for ([`Room`]); of the others only what the bell does not have
/// waits here for its turn, its time standing.
pub struct Stack<A> {
    cards: Vec<Card<A>>,
    /// Those on screen.
    shown: Vec<u64>,
    held: bool,
    /// They lie on each other: only the newest can be read.
    piled: bool,
    next: u64,
    room: Room,
}

impl<A> Default for Stack<A> {
    fn default() -> Self {
        let room = Room::Column(Self::ROOM);
        Stack { cards: Vec::new(), shown: Vec::new(), held: false, piled: false, next: 0, room }
    }
}

impl<A> Stack<A> {
    /// The most at once, with the questions that stand in the same column.
    pub const ROOM: usize = 3;

    /// Shows `card` at the end. It replaces the one with its key, about its pane or saying the same,
    /// and there while the pointer is on any: what somebody reads or is about to press does not
    /// jump away. Returns its id.
    pub fn show(&mut self, mut card: Card<A>, now: u64) -> u64 {
        let goes = |old: &Card<A>, new: &Card<A>| match (&old.key, &new.key) {
            (None, None) => replaces(new.said(), old.said()),
            (a, b) => a == b,
        };
        let replaced = self.cards.iter().position(|c| goes(c, &card));
        let pointed = self.cards.iter().any(|c| c.clock.hovered());
        let mut place = self.cards.len();
        card.at = now;
        match replaced {
            Some(old) => {
                let was = self.cards.remove(old);
                (card.id, card.clock) = (was.id, was.clock);
                place = old;
                if pointed {
                    card.at = was.at;
                } else {
                    place = self.cards.len();
                }
                // News about a pane takes the place of two.
                self.cards.retain(|c| !goes(c, &card));
                place = place.min(self.cards.len());
            }
            None => {
                self.next += 1;
                card.id = self.next;
            }
        }
        card.start(now);
        let id = card.id;
        self.cards.insert(place, card);
        self.settle(now);
        id
    }

    /// Where they can stand from now on.
    pub fn set_room(&mut self, room: Room, now: u64) {
        self.room = room;
        self.settle(now);
    }

    /// Takes the card away: it was clicked or closed.
    pub fn take(&mut self, id: u64, now: u64) -> Option<Card<A>> {
        let at = self.cards.iter().position(|c| c.id == id)?;
        let card = self.cards.remove(at);
        self.settle(now);
        Some(card)
    }

    /// What the card of `key` said is over: takes it away.
    pub fn drop_key(&mut self, key: &str, now: u64) -> Option<Card<A>> {
        let id = self.cards.iter().find(|c| c.key.as_deref() == Some(key))?.id;
        self.take(id, now)
    }

    /// What the button of the card with `title` and `line` offers was done elsewhere: takes it away.
    pub fn drop_said(&mut self, title: &str, line: &str, now: u64) -> Option<Card<A>> {
        let (title, line) = (clean(title, MAX_TITLE), clean(line, MAX_LINE));
        let says = |c: &&Card<A>| c.action.is_some() && c.title == title && c.line == line;
        let id = self.cards.iter().rev().find(says)?.id;
        self.take(id, now)
    }

    /// What the keys that `stay` does not name said is over: those cards go.
    pub fn keep_keys(&mut self, stay: impl Fn(&str) -> bool, now: u64) {
        let before = self.cards.len();
        self.cards.retain(|c| c.key.as_deref().is_none_or(&stay));
        if self.cards.len() != before {
            self.settle(now);
        }
    }

    /// The pane is gone, or runs anew: so is what was said about it. Whether a card went.
    pub fn forget_pane(&mut self, leaf: &str, now: u64) -> bool {
        self.drop_of_pane(leaf, true, now)
    }

    /// The user is in the pane: what was said about it is seen, and what failed there once they
    /// `came` to it. Whether a card went.
    pub fn seen_pane(&mut self, leaf: &str, came: bool, now: u64) -> bool {
        self.drop_of_pane(leaf, came, now)
    }

    fn drop_of_pane(&mut self, leaf: &str, failed: bool, now: u64) -> bool {
        let before = self.cards.len();
        let goes = |c: &Card<A>| is_pane(&c.target, leaf) && (failed || c.kind != Kind::Failed);
        self.cards.retain(|c| c.asks || !goes(c));
        self.settle(now);
        self.cards.len() != before
    }

    /// The bell's list opened: what it shows (a row of its own, who needs the user) was seen there
    /// and does not come back. What only a card has (Undo) stays, and what asks for the user's word.
    /// Whether a card went.
    pub fn listed(&mut self, now: u64) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.asks || c.entry.is_none() && !c.gives_way());
        self.settle(now);
        self.cards.len() != before
    }

    /// The page that shows lists the pane `leaf`: that it is done or needs the user is seen there.
    /// What only a card has stays. Whether a card went.
    pub fn listed_pane(&mut self, leaf: &str, now: u64) -> bool {
        let before = self.cards.len();
        let says = |c: &Card<A>| {
            matches!(c.kind, Kind::Done | Kind::NeedsYou) && (c.entry.is_some() || c.gives_way())
        };
        self.cards.retain(|c| !(is_pane(&c.target, leaf) && says(c)));
        self.settle(now);
        self.cards.len() != before
    }

    /// The pointer came on a card or left it: its time stands meanwhile and starts anew.
    pub fn hover(&mut self, id: u64, inside: bool, now: u64) {
        if let Some(card) = self.cards.iter_mut().find(|c| c.id == id) {
            card.clock.hover(inside, now);
        }
    }

    /// Nobody can see them (`held`), so no time passes; or they can again.
    pub fn hold(&mut self, held: bool, now: u64) {
        self.held = held;
        self.settle(now);
    }

    /// They lie on each other in their column, the newest in front (`piled`), or beside each other
    /// again. The time of those behind stands: nobody can read them. Not behind one that does not go
    /// by itself: they would be there for as long as that is.
    pub fn pile(&mut self, piled: bool, now: u64) {
        if self.piled != piled {
            self.piled = piled;
            self.settle(now);
        }
    }

    /// Whether they lie on each other ([`Self::pile`]).
    pub fn piled(&self) -> bool {
        self.piled
    }

    /// Whether card `id` can be read: on screen, and behind no other.
    pub fn in_front(&self, id: u64) -> bool {
        self.shown.contains(&id) && (!self.piled || self.front().is_some_and(|c| c.id == id))
    }

    /// The newest on screen.
    fn front(&self) -> Option<&Card<A>> {
        self.cards.iter().rfind(|c| self.shown.contains(&c.id))
    }

    /// Takes the cards whose time is up.
    pub fn expire(&mut self, now: u64) -> Vec<Card<A>> {
        let gone: Vec<_> = self.cards.extract_if(.., |c| !c.clock.visible(now)).collect();
        self.settle(now);
        gone
    }

    /// The cards on screen, the newest last.
    pub fn visible(&self) -> Vec<&Card<A>> {
        self.cards.iter().filter(|c| self.shown.contains(&c.id)).collect()
    }

    /// All of them, on screen or waiting for their turn, the newest last.
    pub fn cards(&self) -> &[Card<A>] {
        &self.cards
    }

    /// The card kept as `key`, on screen or waiting for its turn.
    pub fn kept(&self, key: &str) -> Option<&Card<A>> {
        self.cards.iter().find(|c| c.key.as_deref() == Some(key))
    }

    /// When the next card goes; `None` while no time runs.
    pub fn next_deadline(&self) -> Option<u64> {
        self.cards.iter().filter_map(|c| c.clock.deadline()).min()
    }

    /// Picks who is on screen: in the column the least one gives way first ([`Card::weight`]), the
    /// oldest of those, so among three that failed plain news does not come up at all. As the one
    /// line it is the newest of what failed, holds, needs the user or has a button, and plain news
    /// only without any of those: it would take a warning away unread. The newest with a button has
    /// a place even among what holds (questions), which comes back after its time: nothing else
    /// says that there is an Undo. One under the pointer is the last to go. The others go, or wait.
    fn settle(&mut self, now: u64) {
        let (most, line) = match self.room {
            Room::Column(most) => (most, false),
            Room::Line => (1, true),
            Room::None => (0, false),
        };
        let button = self.cards.iter().rposition(|c| c.weight() == 2);
        let mut by_rank: Vec<_> = self.cards.iter().enumerate().collect();
        by_rank.sort_by_key(|&(i, c)| {
            let weight = match c.weight() {
                weight if line => u8::from(weight > 0 || c.kind == Kind::NeedsYou),
                _ if Some(i) == button => 4,
                weight => weight,
            };
            std::cmp::Reverse((c.clock.hovered(), weight, i))
        });
        self.shown = by_rank.into_iter().take(most).map(|(_, c)| c.id).collect();
        self.cards.retain(|c| self.shown.contains(&c.id) || !c.gives_way());
        let front = self.front().filter(|_| self.piled).map(|c| (c.id, c.stays()));
        for card in &mut self.cards {
            let off = !self.shown.contains(&card.id);
            let behind = front.filter(|(id, _)| *id != card.id);
            if off || behind.is_some() {
                card.clock.hover(false, now);
            }
            let waits = off || behind.is_some_and(|(_, stays)| !stays);
            card.clock.hold(self.held || waits, now);
        }
    }
}

/// Where the messages stand in their column, from the top down. While the pointer is over them one
/// that goes leaves its room, so no second click presses the next one's button, until a new one
/// takes it at the end; else the others close up.
#[derive(Default)]
pub struct Column {
    spots: Vec<Spot>,
}

/// A message's room in the [`Column`].
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub id: u64,
    /// How high it was drawn last; about one before that.
    pub high: f32,
    /// Its message went: the room stays empty.
    pub gone: bool,
}

impl Column {
    /// Between two messages.
    pub const GAP: f32 = 8.0;
    /// About how high one is.
    const ONE: f32 = 60.0;

    /// Takes the messages on screen now, from the top down. `pointed`: the pointer is over them.
    pub fn settle(&mut self, ids: &[u64], pointed: bool) {
        let before = std::mem::take(&mut self.spots);
        if pointed && !ids.is_empty() {
            let gone = |s: &Spot| !ids.contains(&s.id);
            self.spots = before.iter().map(|s| Spot { gone: gone(s), ..*s }).collect();
        }
        for &id in ids {
            if !self.spots.iter().any(|s| s.id == id) {
                if let Some(last) = self.spots.iter().rposition(|s| !s.gone) {
                    self.spots.truncate(last + 1);
                }
                let high = before.iter().find(|s| s.id == id).map_or(Self::ONE, |s| s.high);
                self.spots.push(Spot { id, high, gone: false });
            }
        }
    }

    pub fn spots(&self) -> &[Spot] {
        &self.spots
    }

    /// Whether one that went left its room.
    pub fn holds_room(&self) -> bool {
        self.spots.iter().any(|s| s.gone)
    }

    /// From the first message's top to the last one's bottom.
    pub fn high(&self) -> f32 {
        let gaps = self.spots.len().saturating_sub(1) as f32 * Self::GAP;
        self.spots.iter().map(|s| s.high).sum::<f32>() + gaps
    }

    /// Message `id` was drawn `high`. Whether it was another height before.
    pub fn drawn(&mut self, id: u64, high: f32) -> bool {
        let spot = self.spots.iter_mut().find(|s| s.id == id);
        spot.is_some_and(|spot| std::mem::replace(&mut spot.high, high) != high)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(leaf: &str) -> Target {
        Target::Pane(leaf.into())
    }

    fn done(bell: &mut Bell, leaf: &str, read: bool, now: u64) -> u64 {
        bell.add(Kind::Done, pane(leaf), leaf, "", "Done", read, now)
    }

    fn titles(bell: &Bell) -> Vec<&str> {
        bell.news().iter().map(|e| e.title.as_str()).collect()
    }

    #[test]
    fn a_pane_has_one_row_and_other_news_one_per_text() {
        let mut bell = Bell::default();
        done(&mut bell, "a", false, 1);
        done(&mut bell, "b", false, 2);
        bell.add(Kind::Failed, pane("a"), "a", "shop", "Stopped with an error", false, 3);
        assert_eq!(titles(&bell), ["a", "b"], "its newest, on top");
        assert_eq!((bell.news()[0].kind, bell.news()[0].at), (Kind::Failed, 3));
        let forward = |bell: &mut Bell, line: &str| {
            bell.add(Kind::Failed, Target::Page("Port forwards"), "db", "", line, false, 4)
        };
        forward(&mut bell, "refused");
        forward(&mut bell, "timed out");
        forward(&mut bell, "refused");
        let lines: Vec<&str> = bell.news().iter().map(|e| e.line.as_str()).collect();
        assert_eq!(lines, ["refused", "timed out", "Stopped with an error", "Done"]);
    }

    /// A pane that went on under another account and is done: both are told, in the bell and on
    /// screen, and seen with one look.
    #[test]
    fn news_about_a_pane_stays_beside_what_its_agent_did_since() {
        let (mut bell, mut stack) = (Bell::default(), Stack::<()>::default());
        let mut say = |kind, line: &str, now| {
            bell.add(kind, pane("a"), "a", "", line, false, now);
            stack.show(Card::new(kind, pane("a"), "a", line), now);
        };
        say(Kind::News, "Now on Work", 1);
        say(Kind::Done, "Done in 5 s", 2);
        say(Kind::Done, "Done in 9 s", 3);
        let lines: Vec<&str> = bell.news().iter().map(|e| e.line.as_str()).collect();
        assert_eq!(lines, ["Done in 9 s", "Now on Work"]);
        let lines: Vec<&str> = stack.visible().iter().map(|c| c.line.as_str()).collect();
        assert_eq!(lines, ["Now on Work", "Done in 9 s"], "the newest last");
        assert!(bell.read_pane("a") && bell.unread() == 0);
        bell.add(Kind::News, pane("a"), "a", "", "Now on Studio", false, 4);
        assert_eq!(bell.news().len(), 1, "newer news takes the place of all before it");
        stack.show(Card::new(Kind::News, pane("a"), "a", "Now on Studio"), 4);
        assert_eq!(stack.visible().len(), 1);
        stack.show(card(Kind::Done, "a"), 5);
        assert!(stack.seen_pane("a", false, 6) && stack.visible().is_empty());
    }

    #[test]
    fn the_number_counts_what_was_not_read() {
        let mut bell = Bell::default();
        let a = done(&mut bell, "a", false, 1);
        done(&mut bell, "b", false, 2);
        done(&mut bell, "c", true, 3);
        assert_eq!(bell.unread(), 2);
        bell.read(a);
        assert!(bell.read_pane("b"));
        assert!(!bell.read_pane("b"), "read twice");
        assert_eq!(bell.unread(), 0);
        done(&mut bell, "a", false, 4);
        bell.read_all();
        assert_eq!((bell.unread(), bell.news().len()), (0, 3));
        bell.clear();
        assert!(bell.news().is_empty());
    }

    #[test]
    fn past_the_cap_read_rows_go_first_then_the_oldest() {
        let mut bell = Bell::default();
        for n in 0..Bell::CAP {
            done(&mut bell, &format!("p{n}"), n == 7, n as u64);
        }
        done(&mut bell, "new", false, 100);
        assert_eq!(bell.news().len(), Bell::CAP);
        assert!(!titles(&bell).contains(&"p7"), "the read one goes");
        assert!(titles(&bell).contains(&"p0"));
        done(&mut bell, "newer", false, 101);
        assert!(!titles(&bell).contains(&"p0"), "then the oldest");
    }

    #[test]
    fn a_closed_pane_takes_its_row_along_but_a_failure_stays() {
        let mut bell = Bell::default();
        done(&mut bell, "a", false, 1);
        bell.add(Kind::Failed, pane("b"), "b", "", "Connection lost", false, 2);
        bell.forget_pane("a");
        bell.forget_pane("b");
        assert_eq!(titles(&bell), ["b"]);
        assert_eq!(bell.news()[0].target, Target::None);
    }

    /// A pane's name or an error can carry anything a program printed.
    #[test]
    fn texts_are_cleaned_and_cut() {
        let mut bell = Bell::default();
        let long = "x".repeat(500);
        bell.add(Kind::Failed, Target::None, "a\u{202e}b\n\tc", &long, &long, false, 1);
        let entry = &bell.news()[0];
        assert_eq!(entry.title, "ab c");
        assert_eq!((entry.place.len(), entry.line.len()), (120, 200));
        let card = Card::<()>::new(Kind::Failed, Target::None, &long, "one\r\ntwo\u{1b}[0m");
        assert_eq!((card.title.len(), card.line.as_str()), (120, "one two[0m"));
    }

    #[test]
    fn the_tooltip_says_who_needs_the_user() {
        assert_eq!(tip(0, 0), "Messages");
        assert_eq!((tip(0, 1), tip(0, 4)), ("1 new message".into(), "4 new messages".into()));
        assert_eq!((tip(1, 0), tip(4, 1)), ("1 needs you".into(), "4 need you, 1 new".into()));
    }

    fn card(kind: Kind, leaf: &str) -> Card<()> {
        Card::new(kind, pane(leaf), leaf, "line")
    }

    fn shown(stack: &Stack<()>) -> Vec<&str> {
        stack.visible().iter().map(|c| c.title.as_str()).collect()
    }

    /// The others close up, but not under the pointer.
    #[test]
    fn the_messages_close_up_once_the_pointer_is_not_over_them() {
        let mut column = Column::default();
        let ids = |c: &Column| c.spots().iter().map(|s| (s.id, s.gone)).collect::<Vec<_>>();
        column.settle(&[1, 2, 3], false);
        column.drawn(1, 50.0);
        column.drawn(2, 70.0);
        // The pointer is over them: the rooms of the ones gone stay, and a new one comes in below.
        column.settle(&[3], true);
        assert_eq!(ids(&column), [(1, true), (2, true), (3, false)]);
        column.settle(&[3, 4], true);
        assert_eq!(ids(&column), [(1, true), (2, true), (3, false), (4, false)]);
        assert_eq!(column.high(), 50.0 + 70.0 + 60.0 + 60.0 + 3.0 * Column::GAP);
        assert!(column.holds_room());
        // It left them: they close up, and keep their heights.
        column.drawn(4, 44.0);
        column.settle(&[3, 4], false);
        assert_eq!((ids(&column), column.high()), (vec![(3, false), (4, false)], 112.0));
        assert!(!column.holds_room());
        // All gone: nothing keeps a room.
        column.settle(&[], true);
        assert!(column.spots().is_empty());
    }

    /// WHEN messages come and go below one the pointer rests on THEN they do not wander down and out
    /// of the window: a new one takes the room at the end.
    #[test]
    fn a_new_message_takes_the_empty_room_at_the_end() {
        let mut column = Column::default();
        column.settle(&[1, 2], false);
        for new in 3..20 {
            column.settle(&[1], true);
            assert!(column.holds_room());
            column.settle(&[1, new], true);
            assert_eq!(column.spots().len(), 2, "it stands below an empty room");
        }
        // The only one went as the next one came: that one is not where the pointer is.
        column.settle(&[20], true);
        assert_eq!(column.spots().len(), 3);
    }

    #[test]
    fn a_new_message_comes_in_at_the_end() {
        let mut stack = Stack::default();
        let a = stack.show(card(Kind::Done, "a"), 1);
        stack.show(card(Kind::Done, "b"), 2);
        assert_eq!(shown(&stack), ["a", "b"]);
        // One that was up already is told anew where it stands while the pointer is on any.
        stack.hover(a, true, 3);
        stack.show(card(Kind::Done, "a"), 4);
        assert_eq!(shown(&stack), ["a", "b"]);
        stack.hover(a, false, 5);
        stack.show(card(Kind::Done, "a"), 6);
        assert_eq!(shown(&stack), ["b", "a"]);
    }

    fn expired(stack: &mut Stack<()>, now: u64) -> Vec<String> {
        stack.expire(now).into_iter().map(|c| c.title).collect()
    }

    /// WHEN several lie on each other THEN only the front one's time runs, and each of the others has
    /// all of its own once it is in front.
    #[test]
    fn behind_another_a_messages_time_stands() {
        let mut stack = Stack::default();
        stack.show(card(Kind::Done, "a"), 0);
        stack.pile(true, 0);
        stack.show(card(Kind::Done, "b"), 1_000);
        assert_eq!(stack.next_deadline(), Some(7_000), "b's, 6 s from its start");
        assert_eq!(expired(&mut stack, 7_000), ["b"]);
        assert_eq!(shown(&stack), ["a"]);
        assert_eq!(stack.next_deadline(), Some(13_000), "a has its 6 s from now on");
        // Side by side both run.
        stack.show(card(Kind::Done, "c"), 8_000);
        stack.pile(false, 9_000);
        assert_eq!(expired(&mut stack, 30_000), ["a", "c"]);
    }

    /// WHEN one that does not go by itself (a question) lies in front THEN the time of those behind it
    /// goes on, and an older question whose place an Undo has comes back after that.
    #[test]
    fn behind_one_that_stays_a_messages_time_goes_on() {
        let question = |leaf: &str| Card { key: Some(leaf.into()), ..card(Kind::NeedsYou, leaf) };
        let mut stack = Stack::default();
        stack.pile(true, 0);
        stack.show(question("a"), 0);
        stack.show(question("b"), 0);
        let undo =
            stack.show(Card { action: Some(("Undo".into(), ())), ..card(Kind::News, "c") }, 0);
        assert!(stack.in_front(undo));
        stack.show(question("d"), 2_000);
        assert_eq!(shown(&stack), ["b", "c", "d"]);
        assert!(!stack.in_front(undo));
        assert_eq!(stack.next_deadline(), Some(12_000), "the Undo's time stands");
        assert_eq!(expired(&mut stack, 12_000), ["c"]);
        assert_eq!(shown(&stack), ["a", "b", "d"]);
    }

    /// Three at once: the oldest makes room, the others are in the bell alone. What failed or has
    /// a button gives way to no plain news.
    #[test]
    fn three_show_at_once_and_what_only_a_card_has_goes_last() {
        let mut stack = Stack::default();
        for (n, leaf) in ["a", "b", "c", "d"].into_iter().enumerate() {
            stack.show(card(Kind::Done, leaf), n as u64);
        }
        assert_eq!(shown(&stack), ["b", "c", "d"]);
        stack.show(card(Kind::Failed, "e"), 10);
        stack.show(card(Kind::Failed, "f"), 11);
        let undo = Card { action: Some(("Undo".into(), ())), ..card(Kind::News, "g") };
        stack.show(undo, 12);
        assert_eq!(shown(&stack), ["e", "f", "g"]);
        stack.show(card(Kind::Done, "h"), 13);
        assert_eq!(shown(&stack), ["e", "f", "g"], "plain news is in the bell");
        stack.show(card(Kind::Failed, "i"), 14);
        assert_eq!(shown(&stack), ["f", "g", "i"], "the oldest that failed");
        // Questions stand in the same column: less room.
        stack.set_room(Room::Column(1), 15);
        assert_eq!(shown(&stack), ["g"]);
    }

    /// WHEN questions of three panes that are not on screen fill the column and the user removes
    /// something THEN its Undo takes the oldest one's place for its time, and a second Undo the
    /// first one's, not one more question's.
    #[test]
    fn an_undo_has_a_place_among_questions_that_stay() {
        let mut stack = Stack::default();
        for leaf in ["a", "b", "c"] {
            stack.show(Card { key: Some(leaf.into()), ..card(Kind::NeedsYou, leaf) }, 0);
        }
        let undo = |title: &str| Card::<()> {
            action: Some(("Undo".into(), ())),
            ..Card::new(Kind::News, Target::None, title, "Removed")
        };
        stack.show(undo("one"), 1_000);
        assert_eq!(shown(&stack), ["b", "c", "one"]);
        stack.show(undo("two"), 2_000);
        assert_eq!(shown(&stack), ["b", "c", "two"]);
        assert_eq!(expired(&mut stack, 14_000), ["two"]);
        assert_eq!(shown(&stack), ["b", "c", "one"], "it had not shown for all of its time");
        assert_eq!(expired(&mut stack, 26_000), ["one"]);
        assert_eq!(shown(&stack), ["a", "b", "c"]);
    }

    /// The one line in the title bar: the newest shows, what the bell has gives way for good, and
    /// what only the message has comes back after it, with all of its time.
    #[test]
    fn as_a_line_only_the_newest_shows_and_an_undo_waits_for_its_turn() {
        let undo = || Card { action: Some(("Undo".into(), ())), ..card(Kind::News, "undo") };
        let mut stack = Stack::default();
        stack.show(card(Kind::Failed, "a"), 0);
        stack.show(undo(), 0);
        stack.show(card(Kind::Failed, "b"), 1);
        stack.set_room(Room::Line, 2);
        assert_eq!(shown(&stack), ["b"]);
        assert_eq!(expired(&mut stack, 50_000), ["b"]);
        assert_eq!(shown(&stack), ["undo"], "a is in the bell alone");
        assert_eq!(stack.next_deadline(), Some(62_000));
        // The pointer on the line keeps it there.
        let id = stack.visible()[0].id;
        stack.hover(id, true, 51_000);
        stack.show(card(Kind::Done, "c"), 52_000);
        assert_eq!(shown(&stack), ["undo"]);
        // No room at all: nothing shows, nothing is lost.
        stack.set_room(Room::None, 53_000);
        stack.show(card(Kind::Done, "d"), 54_000);
        assert!(shown(&stack).is_empty() && expired(&mut stack, 900_000).is_empty());
        stack.set_room(Room::Column(3), 900_000);
        assert_eq!((shown(&stack), stack.next_deadline()), (vec!["undo"], Some(912_000)));
    }

    /// WHEN a warning stands as the one line and plain news follows THEN the warning stays: the
    /// start's news (terminals that are back) took it away unread. What needs the user still comes
    /// up over it, and what holds is there again afterwards.
    #[test]
    fn as_a_line_plain_news_takes_no_warning_away() {
        let mut stack = Stack::default();
        stack.set_room(Room::Line, 0);
        stack.show(card(Kind::Failed, "damaged"), 0);
        stack.show(card(Kind::News, "back"), 1);
        assert_eq!(shown(&stack), ["damaged"]);
        assert_eq!(expired(&mut stack, 10_000), ["damaged"], "after all of its time");
        assert!(shown(&stack).is_empty(), "the news is in the bell");
        stack.show(card(Kind::News, "one"), 10_001);
        stack.show(card(Kind::Done, "two"), 10_002);
        assert_eq!(shown(&stack), ["two"], "among plain news the newest");

        let holds = Card { key: Some("config".into()), ..card(Kind::Failed, "not saving") };
        stack.show(holds, 20_000);
        stack.show(card(Kind::Done, "three"), 20_001);
        assert_eq!(shown(&stack), ["not saving"]);
        stack.show(card(Kind::NeedsYou, "asks"), 20_002);
        assert_eq!(shown(&stack), ["asks"]);
        assert_eq!(expired(&mut stack, 26_002), ["asks"]);
        assert_eq!(shown(&stack), ["not saving"]);
    }

    #[test]
    fn how_long_each_kind_shows() {
        let news = |line: &str| Card::<()>::new(Kind::News, Target::None, "t", line).stay_ms();
        assert_eq!(card(Kind::NeedsYou, "a").stay_ms(), Some(6_000));
        assert_eq!(card(Kind::Failed, "a").stay_ms(), Some(10_000), "the bell keeps it marked");
        assert_eq!(Card { brief: true, ..card(Kind::News, "a") }.stay_ms(), Some(3_000));
        assert_eq!((news("short"), news(&"x".repeat(150))), (Some(6_000), Some(8_000)));
        let undo = Card { action: Some(("Undo".into(), ())), ..card(Kind::News, "a") };
        assert_eq!(undo.stay_ms(), Some(12_000));
        let stays = Card { key: Some("save".into()), ..undo };
        assert_eq!(stays.stay_ms(), None);
    }

    #[test]
    fn hover_and_hold_stop_the_time_and_it_starts_anew() {
        let mut stack = Stack::default();
        stack.show(card(Kind::Done, "a"), 0);
        let id = stack.visible()[0].id;
        stack.hover(id, true, 1_000);
        assert!(stack.expire(100_000).is_empty());
        stack.hover(id, false, 100_000);
        assert_eq!(stack.next_deadline(), Some(106_000));
        stack.hold(true, 101_000);
        stack.show(card(Kind::Done, "b"), 102_000);
        assert!(stack.next_deadline().is_none() && stack.expire(900_000).is_empty());
        stack.hold(false, 900_000);
        assert_eq!(expired(&mut stack, 906_000), ["a", "b"]);
    }

    /// One card a pane and a key. The text changes under the pointer, its time stays stopped and
    /// the card where it is.
    #[test]
    fn a_new_one_replaces_the_old() {
        let mut stack = Stack::default();
        stack.show(card(Kind::NeedsYou, "a"), 0);
        stack.show(card(Kind::Done, "b"), 0);
        stack.show(card(Kind::Done, "a"), 10);
        assert_eq!((shown(&stack), stack.visible()[1].kind), (vec!["b", "a"], Kind::Done));
        let b = stack.visible()[0].id;
        stack.hover(b, true, 20);
        stack.show(card(Kind::Failed, "b"), 30);
        assert_eq!((shown(&stack), stack.visible()[0].kind), (vec!["b", "a"], Kind::Failed));
        assert_eq!(expired(&mut stack, 99_000), ["a"]);
    }

    #[test]
    fn a_kept_card_stays_until_it_is_over_or_closed() {
        let mut stack = Stack::default();
        let kept = |line: &str| Card::<()> {
            key: Some("save".into()),
            ..Card::new(Kind::Failed, Target::None, "Settings", line)
        };
        stack.show(kept("one"), 0);
        stack.show(kept("two"), 5);
        assert_eq!(stack.visible().len(), 1);
        assert!(stack.expire(u64::MAX - 20_000).is_empty());
        assert!(stack.drop_key("other", 10).is_none());
        assert_eq!(stack.drop_key("save", 10).unwrap().line, "two");
        assert!(stack.drop_key("save", 10).is_none());
        stack.show(kept("again"), 20);
        let id = stack.visible()[0].id;
        assert_eq!(stack.take(id, 30).unwrap().line, "again");
        assert!(stack.take(id, 30).is_none());
    }

    /// WHEN what a card's button offers was done without it, THEN that card goes, and no other.
    #[test]
    fn an_offer_taken_elsewhere_goes() {
        let mut stack = Stack::default();
        let long = "a name ".repeat(80);
        for title in ["Deleted a", "Deleted b", long.as_str()] {
            let mut card = Card::new(Kind::News, Target::None, title, "In the bin");
            card.action = Some(("Undo".into(), ()));
            stack.show(card, 0);
        }
        stack.show(Card::new(Kind::News, Target::None, "Deleted c", "In the bin"), 0);
        assert!(stack.drop_said("Deleted b", "In the bin", 1).is_some());
        assert!(stack.drop_said("Deleted b", "In the bin", 1).is_none());
        assert!(stack.drop_said("Deleted c", "In the bin", 1).is_none());
        assert!(stack.drop_said(&long, "In the bin", 1).is_some());
        assert_eq!(stack.cards()[0].title, "Deleted a");
    }

    /// Typing in a pane is no word on what failed there; coming to it is.
    #[test]
    fn a_pane_gone_or_looked_at_takes_its_card() {
        let mut stack = Stack::default();
        for (kind, leaf) in [(Kind::Done, "a"), (Kind::Failed, "b"), (Kind::NeedsYou, "c")] {
            stack.show(card(kind, leaf), 0);
        }
        assert!(stack.seen_pane("c", false, 1) && !stack.seen_pane("b", false, 1));
        assert_eq!(shown(&stack), ["a", "b"]);
        assert!(stack.seen_pane("b", true, 1));
        stack.show(card(Kind::Failed, "b"), 2);
        assert!(stack.forget_pane("a", 3) && stack.forget_pane("b", 3));
        assert!(stack.visible().is_empty());
    }

    /// It has the only button there is for what it asks about: it stands until that, its × or its key.
    #[test]
    fn what_asks_for_a_word_waits_for_it() {
        let mut stack: Stack<()> = Stack::default();
        let mut asks = Card::new(Kind::News, pane("a"), "a", "Has not taken over yet");
        (asks.key, asks.entry, asks.asks) = (Some("offer".into()), Some(1), true);
        let id = stack.show(asks, 0);
        stack.show(card(Kind::Done, "a"), 0);
        assert!(stack.seen_pane("a", true, 1), "the other one is seen");
        assert!(!stack.forget_pane("a", 2) && !stack.listed(3));
        assert!(stack.expire(1_000_000).is_empty());
        assert_eq!(stack.visible()[0].id, id);
        assert!(stack.drop_key("offer", 4).is_some() && stack.visible().is_empty());
    }

    #[test]
    fn what_the_open_list_shows_needs_no_card() {
        let mut stack: Stack<()> = Stack::default();
        stack.show(Card::new(Kind::NeedsYou, Target::Pane("leaf-1".into()), "api", "Asks"), 0);
        stack.show(Card::new(Kind::News, Target::None, "Account", "Switched to work"), 0);
        let mut undo = Card::new(Kind::News, Target::None, "login", "Tab closed");
        undo.action = Some(("Undo".into(), ()));
        stack.show(undo, 0);
        // It still holds, and has a row in the list.
        let mut holds = Card::new(Kind::Failed, Target::None, "Settings", "Not saved");
        (holds.key, holds.entry) = (Some("save".into()), Some(3));
        stack.show(holds, 0);
        assert!(stack.listed(10));
        assert_eq!(shown(&stack), ["login"]);
        assert!(!stack.listed(20));
    }
}
