//! What the app tells the user, UI-free: the messages at the top right ([`Stack`]) and the bell's
//! news ([`Bell`]), what somebody missed while they looked elsewhere. In memory only: never saved,
//! never synced, no log. Who needs the user right now is no news but the panes' own state, which the
//! app reads when the bell opens ([`tip`], [`crate::state`]).
//!
//! Times are milliseconds on the caller's clock (`trunkr_ui::mono_ms`).

use trunkr_core::timers::HoldClock;

use crate::wait::waited_label;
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

/// The bell's tooltip: who needs the user, and for how long the one that has waited longest has.
pub fn tip(needs_you: usize, longest_wait_ms: Option<u64>) -> String {
    match (needs_you, longest_wait_ms) {
        (0, _) => "Messages".into(),
        (1, _) => "1 agent needs you".into(),
        (n, Some(ms)) if ms >= 60_000 => {
            format!("{n} agents need you, longest {}", waited_label(ms as i64))
        }
        (n, _) => format!("{n} agents need you"),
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
    pub why: Option<&'static str>,
    pub action: Option<(String, A)>,
    /// Shows until [`Stack::drop_key`] or its ×: what it says still holds.
    pub key: Option<String>,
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
        let by_pane = false;
        Card { id: 0, kind, target, title, by_pane, line, why, action, key, entry, at: 0, clock }
    }

    fn said(&self) -> Said<'_> {
        (self.kind, &self.target, &self.title, &self.line)
    }

    /// How long it shows; `None`: until it is over or closed.
    fn stay_ms(&self) -> Option<u64> {
        match self.kind {
            _ if self.key.is_some() => None,
            _ if self.action.is_some() => Some(12_000),
            Kind::Failed => Some(12_000),
            Kind::NeedsYou | Kind::Done => Some(6_000),
            Kind::News => {
                let words = format!("{} {}", self.title, self.line);
                Some(HoldClock::reading_ms(&words).max(6_000))
            }
        }
    }

    fn start(&mut self, now: u64) {
        match self.stay_ms() {
            Some(ms) => self.clock.show_for(now, ms),
            None => self.clock.stay(),
        }
    }
}

/// The messages, newest first. Only the first [`Stack::VISIBLE`] show; the others wait behind a
/// `+n` and have their whole time once they show.
pub struct Stack<A> {
    cards: Vec<Card<A>>,
    held: bool,
    next: u64,
}

impl<A> Default for Stack<A> {
    fn default() -> Self {
        Stack { cards: Vec::new(), held: false, next: 0 }
    }
}

impl<A> Stack<A> {
    pub const VISIBLE: usize = 3;

    /// Shows `card` on top, or right under the one the pointer is on: what somebody reads or is
    /// about to press does not jump away. It replaces the one with its key, about its pane or
    /// saying the same, in place while the pointer is on any. Returns its id.
    pub fn show(&mut self, mut card: Card<A>, now: u64) -> u64 {
        let goes = |old: &Card<A>, new: &Card<A>| match (&old.key, &new.key) {
            (None, None) => replaces(new.said(), old.said()),
            (a, b) => a == b,
        };
        let replaced = self.cards.iter().position(|c| goes(c, &card));
        let pointed = self.cards.iter().position(|c| c.clock.hovered());
        let mut place = pointed.map_or(0, |at| at + 1);
        card.at = now;
        match replaced {
            Some(old) => {
                let was = self.cards.remove(old);
                (card.id, card.clock) = (was.id, was.clock);
                if pointed.is_some() {
                    (place, card.at) = (old, was.at);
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

    /// The pane is gone: so is what was said about it, except a failure, which leads nowhere now.
    /// Whether a card went.
    pub fn forget_pane(&mut self, leaf: &str, now: u64) -> bool {
        let went = self.seen_pane(leaf, now);
        for card in self.cards.iter_mut().filter(|c| is_pane(&c.target, leaf)) {
            card.target = Target::None;
        }
        went
    }

    /// The user is in the pane: what was said about it is seen, except a failure. Whether a card
    /// went.
    pub fn seen_pane(&mut self, leaf: &str, now: u64) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.kind == Kind::Failed || !is_pane(&c.target, leaf));
        self.settle(now);
        self.cards.len() != before
    }

    /// The bell's list is open and says the same: what it lists goes, and what only a card has (a
    /// button, a state that holds) stays. Whether a card went.
    pub fn listed(&mut self, now: u64) -> bool {
        let before = self.cards.len();
        self.cards.retain(|c| c.key.is_some() || c.action.is_some());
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

    /// Takes the cards whose time is up.
    pub fn expire(&mut self, now: u64) -> Vec<Card<A>> {
        let gone: Vec<_> = self.cards.extract_if(.., |c| !c.clock.visible(now)).collect();
        self.settle(now);
        gone
    }

    /// The cards on screen, newest first.
    pub fn visible(&self) -> &[Card<A>] {
        &self.cards[..self.cards.len().min(Self::VISIBLE)]
    }

    /// How many wait behind the `+n`.
    pub fn waiting(&self) -> usize {
        self.cards.len().saturating_sub(Self::VISIBLE)
    }

    /// When the next card goes; `None` while no time runs.
    pub fn next_deadline(&self) -> Option<u64> {
        self.cards.iter().filter_map(|c| c.clock.deadline()).min()
    }

    /// Time runs only for what is on screen, and the pointer is on nothing that is not.
    fn settle(&mut self, now: u64) {
        for (i, card) in self.cards.iter_mut().enumerate() {
            let shows = i < Self::VISIBLE;
            card.clock.hold(self.held || !shows, now);
            if !shows {
                card.clock.hover(false, now);
            }
        }
    }
}

/// Where the messages stand in their column, from the top down. One that goes leaves its room: the
/// others stay where they are, so no second click presses the next one's button. A new one on top
/// starts the column anew.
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

    /// Takes the messages on screen now, newest first. Returns how much lower the column begins
    /// for the ones gone from its top.
    pub fn settle(&mut self, ids: &[u64]) -> f32 {
        let before = std::mem::take(&mut self.spots);
        let mut rest = ids.iter().copied().peekable();
        for spot in &before {
            let gone = !ids.contains(&spot.id);
            // A newer one stands here: from here on the column is anew.
            if !gone && rest.next_if_eq(&spot.id).is_none() {
                self.drop_end();
                break;
            }
            self.spots.push(Spot { gone, ..*spot });
        }
        if self.spots.iter().all(|s| s.gone) {
            self.spots.clear();
        }
        let first = self.spots.iter().take_while(|s| s.gone).count();
        let lower = self.spots.drain(..first).map(|s| s.high + Self::GAP).sum();
        self.spots.extend(rest.map(|id| {
            let high = before.iter().find(|s| s.id == id).map_or(Self::ONE, |s| s.high);
            Spot { id, high, gone: false }
        }));
        self.drop_end();
        lower
    }

    /// The room after the last message is nobody's.
    fn drop_end(&mut self) {
        while self.spots.pop_if(|s| s.gone).is_some() {}
    }

    pub fn spots(&self) -> &[Spot] {
        &self.spots
    }

    /// From the first message's top to the last one's bottom.
    pub fn high(&self) -> f32 {
        let gaps = self.spots.len().saturating_sub(1) as f32 * Self::GAP;
        self.spots.iter().map(|s| s.high).sum::<f32>() + gaps
    }

    /// Message `id` was drawn `high`.
    pub fn drawn(&mut self, id: u64, high: f32) {
        if let Some(spot) = self.spots.iter_mut().find(|s| s.id == id) {
            spot.high = high;
        }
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
        assert_eq!(lines, ["Done in 9 s", "Now on Work"]);
        assert!(bell.read_pane("a") && bell.unread() == 0);
        bell.add(Kind::News, pane("a"), "a", "", "Now on Studio", false, 4);
        assert_eq!(bell.news().len(), 1, "newer news takes the place of all before it");
        stack.show(Card::new(Kind::News, pane("a"), "a", "Now on Studio"), 4);
        assert_eq!(stack.visible().len(), 1);
        stack.show(card(Kind::Done, "a"), 5);
        assert!(stack.seen_pane("a", 6) && stack.visible().is_empty());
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
        let min = 60_000;
        assert_eq!(tip(0, None), "Messages");
        assert_eq!(tip(1, Some(12 * min)), "1 agent needs you");
        assert_eq!(tip(3, Some(12 * min)), "3 agents need you, longest 12 min");
        assert_eq!(tip(3, Some(5)), "3 agents need you");
    }

    fn card(kind: Kind, leaf: &str) -> Card<()> {
        Card::new(kind, pane(leaf), leaf, "line")
    }

    fn shown(stack: &Stack<()>) -> Vec<&str> {
        stack.visible().iter().map(|c| c.title.as_str()).collect()
    }

    /// When the first of two goes, the second stays where it is, and one that
    /// waited comes in below. Only a new one on top starts the column anew.
    #[test]
    fn no_message_moves_up_when_another_goes() {
        let mut column = Column::default();
        let ids = |c: &Column| c.spots().iter().map(|s| (s.id, s.gone)).collect::<Vec<_>>();
        assert_eq!(column.settle(&[3, 2, 1]), 0.0);
        column.drawn(3, 50.0);
        column.drawn(2, 70.0);
        // The first goes: the column begins lower by its room, and a waiting one comes in below.
        assert_eq!(column.settle(&[2, 1, 9]), 58.0);
        assert_eq!(ids(&column), [(2, false), (1, false), (9, false)]);
        // One in the middle leaves its room, the last one none.
        assert_eq!(column.settle(&[2, 9]), 0.0);
        assert_eq!(ids(&column), [(2, false), (1, true), (9, false)]);
        assert_eq!(column.high(), 70.0 + 60.0 + 60.0 + 2.0 * Column::GAP);
        // The next top one goes: its room and the empty one under it.
        assert_eq!(column.settle(&[9]), 70.0 + 60.0 + 2.0 * Column::GAP);
        // New on top: no room is kept, a height is.
        column.drawn(9, 44.0);
        assert_eq!(column.settle(&[10, 9]), 0.0);
        assert_eq!((ids(&column), column.high()), (vec![(10, false), (9, false)], 112.0));
        // All gone: the next one begins at the top.
        assert_eq!(column.settle(&[11]), 0.0);
        assert_eq!(column.settle(&[]), 0.0);
        assert!(column.spots().is_empty());
    }

    #[test]
    fn a_new_message_comes_in_under_the_one_the_pointer_is_on() {
        let mut stack = Stack::default();
        let a = stack.show(card(Kind::Done, "a"), 1);
        stack.show(card(Kind::Done, "b"), 2);
        stack.hover(a, true, 3);
        stack.show(card(Kind::Done, "c"), 4);
        assert_eq!(shown(&stack), ["b", "a", "c"]);
        // One that was up already is told anew where it stands.
        stack.show(card(Kind::Done, "b"), 5);
        assert_eq!(shown(&stack), ["b", "a", "c"]);
        stack.hover(a, false, 6);
        stack.show(card(Kind::Done, "d"), 7);
        assert_eq!(shown(&stack), ["d", "b", "a"]);
    }

    fn expired(stack: &mut Stack<()>, now: u64) -> Vec<String> {
        stack.expire(now).into_iter().map(|c| c.title).collect()
    }

    /// Three show, newest on top. Who waits behind them has its whole time once it shows.
    #[test]
    fn three_show_and_the_others_get_their_time_later() {
        let mut stack = Stack::default();
        for (n, leaf) in ["a", "b", "c", "d"].into_iter().enumerate() {
            stack.show(card(Kind::Done, leaf), n as u64);
        }
        assert_eq!((shown(&stack), stack.waiting()), (vec!["d", "c", "b"], 1));
        assert_eq!(expired(&mut stack, 6_003), ["d", "c", "b"]);
        assert_eq!((shown(&stack), stack.waiting()), (vec!["a"], 0));
        assert_eq!(stack.next_deadline(), Some(12_003));
        assert_eq!(expired(&mut stack, 12_003), ["a"]);
        assert_eq!(stack.next_deadline(), None);
    }

    #[test]
    fn how_long_each_kind_shows() {
        let news = |line: &str| Card::<()>::new(Kind::News, Target::None, "t", line).stay_ms();
        assert_eq!(card(Kind::NeedsYou, "a").stay_ms(), Some(6_000));
        assert_eq!(card(Kind::Failed, "a").stay_ms(), Some(12_000));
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
        assert_eq!(expired(&mut stack, 906_000), ["b", "a"]);
    }

    /// One card a pane and a key. The text changes under the pointer, its time stays stopped and
    /// the card where it is.
    #[test]
    fn a_new_one_replaces_the_old() {
        let mut stack = Stack::default();
        stack.show(card(Kind::NeedsYou, "a"), 0);
        stack.show(card(Kind::Done, "b"), 0);
        stack.show(card(Kind::Done, "a"), 10);
        assert_eq!((shown(&stack), stack.visible()[0].kind), (vec!["a", "b"], Kind::Done));
        let b = stack.visible()[1].id;
        stack.hover(b, true, 20);
        stack.show(card(Kind::Failed, "b"), 30);
        assert_eq!((shown(&stack), stack.visible()[1].kind), (vec!["a", "b"], Kind::Failed));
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

    #[test]
    fn a_pane_gone_or_looked_at_takes_its_card_but_a_failure_stays() {
        let mut stack = Stack::default();
        for (kind, leaf) in [(Kind::Done, "a"), (Kind::Failed, "b"), (Kind::NeedsYou, "c")] {
            stack.show(card(kind, leaf), 0);
        }
        assert!(stack.seen_pane("c", 1) && !stack.seen_pane("b", 1));
        assert!(stack.forget_pane("a", 1) && !stack.forget_pane("b", 1));
        assert_eq!((shown(&stack), &stack.visible()[0].target), (vec!["b"], &Target::None));
    }

    #[test]
    fn what_the_open_list_shows_needs_no_card() {
        let mut stack: Stack<()> = Stack::default();
        stack.show(Card::new(Kind::NeedsYou, Target::Pane("leaf-1".into()), "api", "Asks"), 0);
        stack.show(Card::new(Kind::News, Target::None, "Account", "Switched to work"), 0);
        let mut undo = Card::new(Kind::News, Target::None, "login", "Tab closed");
        undo.action = Some(("Undo".into(), ()));
        stack.show(undo, 0);
        let mut holds = Card::new(Kind::Failed, Target::None, "Settings", "Not saved");
        holds.key = Some("save".into());
        stack.show(holds, 0);
        assert!(stack.listed(10));
        let left: Vec<&str> = stack.visible().iter().map(|c| c.title.as_str()).collect();
        assert_eq!(left, ["Settings", "login"]);
        assert!(!stack.listed(20));
    }
}
