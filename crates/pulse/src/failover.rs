//! Which accounts are full, and until when: a hit ([`crate::limits`]) marks the account it was met
//! on. The mark ends when its time comes, or when an agent finishes a turn there without an error,
//! as after credits were bought. A hit counts once, whatever says it again: a kept terminal paints
//! its last lines anew at each start.
//!
//! And which account an agent goes on with then ([`next`]): the one with the most room. It never goes
//! back and forth between two full ones: a hit marks the account it was met on, and a marked one is
//! not chosen. A switch that is announced is kept too ([`Pending`]), so it is announced anew when the
//! app comes back before it was through. So is what the user promised an agent that waits: to go on
//! once the limit is over ([`Promise`]), and that another agent goes on where one still writes the
//! summary for it ([`HandOver`]).
//!
//! It is kept on this device alone, in a small file of the data folder. One that does not read is an
//! empty one.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_config::format::to_pretty;

use crate::account_card::time_label;
use crate::accounts::{Limit, Usage};
use crate::agent_session::Thread;
use crate::handoff::HandOver;
use crate::limits::Hit;
use crate::usage::date_parse;
use crate::usage::plan::plan_reading_fresh;

/// The file in the data folder.
pub const FILE: &str = "failover.json";
const VERSION: u64 = 1;
/// No file of ours comes near it.
const FILE_MOST: u64 = 1024 * 1024;

const MINUTE: u64 = 60_000;
/// How long an account counts as full whose reset has passed already: that was misread, or a clock is
/// wrong.
const MISREAD: u64 = 10 * MINUTE;
/// How long an account counts as full when nobody says until when.
const UNKNOWN: u64 = 60 * MINUTE;
/// No limit resets later than a week from now.
const MOST: u64 = 8 * 24 * 60 * MINUTE;
/// The hits that are remembered, the newest.
const HANDLED: usize = 200;
/// The switches that are remembered, and the promises: there is one per pane at most.
const PENDING: usize = 200;
/// A promise nobody was there to keep for this long is none any more: the user is at something else.
const STALE: u64 = 24 * 60 * MINUTE;
/// What an account counts as whose plan nobody has read (percent left).
const UNREAD: u8 = 50;
/// From here on (percent) an account has no room: the agent reads its whole conversation anew there
/// and would be cut off at once.
pub(crate) const FULL: u8 = 95;
/// The limits every model counts for. One model's own only stands in the way where it was met.
pub(crate) const METERS: [&str; 2] = ["five_hour", "seven_day"];

/// An account is full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Until when it counts as full (ms).
    pub until: u64,
    /// When it was met.
    pub set: u64,
    /// Which limit.
    pub meter: Option<String>,
    /// Nobody knows when it resets: `until` is only when to try again.
    pub guess: bool,
}

/// The full accounts, by [`crate::accounts::account_key`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks(BTreeMap<String, Mark>);

impl Marks {
    /// The mark on account `key`, while it is full at `now` (ms).
    pub fn of(&self, key: &str, now: u64) -> Option<&Mark> {
        self.0.get(key).filter(|mark| mark.until > now)
    }

    /// Account `key` met `hit` at `now`.
    fn hit(&mut self, key: &str, hit: &Hit, now: u64) {
        // A reset that is near counts to the minute: whoever waits for it goes on then.
        let until = match hit.until {
            Some(until) if until > now => until.min(now + MOST),
            Some(_) => now + MISREAD,
            None => now + UNKNOWN,
        };
        let (meter, guess) = (hit.meter.clone(), hit.until.is_none_or(|until| until <= now));
        self.0.insert(key.to_owned(), Mark { until, set: now, meter, guess });
    }
}

/// An account an agent could go on with ([`crate::accounts::candidates`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// [`crate::accounts::account_key`].
    pub key: String,
    pub signed_in: bool,
    /// "Use when another is full" is on.
    pub allowed: bool,
    /// Whose login it is, to tell the same one twice; compared alone, never kept, shown or logged.
    pub identity: Option<String>,
    /// It has a login with the provider that refused, where the agent has several.
    pub has_provider: bool,
    /// Every token is billed: it is never full, and costs what the others have paid for already.
    pub billed: bool,
    pub usage: Option<Usage>,
}

/// Where an agent goes from a full account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// To this one of the candidates.
    Switch(usize),
    /// Every one it could go to is full too. `first`: when the first has room again, if anybody
    /// knows; `until`: how long that holds at most.
    Full { first: Option<u64>, until: u64 },
    /// There is no other one it could go to.
    Alone,
}

impl Candidate {
    /// Whether the account can take over from `from` at all, room or not. The same login twice has
    /// the same limit.
    pub fn may_follow(&self, from: &Candidate) -> bool {
        let same = self.identity.is_some() && self.identity == from.identity;
        self.key != from.key && self.signed_in && self.allowed && self.has_provider && !same
    }

    /// Until when the account has no room, as [`full_until`] says it.
    fn full(&self, marks: &Marks, meter: Option<&str>, now: u64) -> Option<(u64, bool)> {
        full_until(&self.key, self.usage.as_ref(), marks, meter, now)
    }

    /// How good a place the account is for an agent at `now`, while it has room: the more is left of
    /// the limit that is closest, the better, and one that is billed is the last resort.
    fn rank(&self, meter: Option<&str>, now: u64) -> (bool, u8) {
        let read = self.usage.as_ref().and_then(|usage| {
            let fresh = plan_reading_fresh(usage.at, now as f64);
            let limits = usage.limits.iter().filter(|limit| counts(limit, meter));
            let left = limits.filter_map(|limit| match resets_at(limit) {
                // Its window began anew since.
                Some(at) if at <= now => Some(100),
                None if !fresh => None,
                _ => Some(100 - limit.pct.min(100)),
            });
            left.min()
        });
        (!self.billed, read.unwrap_or(UNREAD))
    }
}

/// When the window of `limit` resets (ms), if it says so.
pub(crate) fn resets_at(limit: &Limit) -> Option<u64> {
    date_parse(limit.resets_at.as_deref()?, &chrono::Local).map(|at| at as u64)
}

/// Whether `limit` stands in the way of an agent that met the limit `meter`, or of any.
fn counts(limit: &Limit, meter: Option<&str>) -> bool {
    METERS.contains(&limit.key.as_str()) || meter == Some(limit.key.as_str())
}

/// Until when account `key`, whose plan was read as `usage`, has no room at `now`, and whether that
/// time is known; `None` when it has some. `meter`: the limit that was met elsewhere, which counts
/// here too.
fn full_until(
    key: &str,
    usage: Option<&Usage>,
    marks: &Marks,
    meter: Option<&str>,
    now: u64,
) -> Option<(u64, bool)> {
    let mark = marks.of(key, now).map(|mark| (mark.until, !mark.guess));
    let read = usage.map_or(0, |usage| usage.at as u64);
    let limits = usage.into_iter().flat_map(|usage| &usage.limits);
    let spent = limits
        .filter(|limit| counts(limit, meter) && limit.pct >= FULL)
        .map(|limit| resets_at(limit).map_or((read + UNKNOWN, false), |at| (at, true)));
    // It has room once the last of them is over. What only guesses says nothing of a time that is
    // known.
    let ends = mark.into_iter().chain(spent).filter(|(at, _)| *at > now);
    let ends: Vec<(u64, bool)> = ends.collect();
    let known = ends.iter().filter(|(_, known)| *known).max();
    known.or_else(|| ends.iter().max()).copied()
}

/// What is left of an account's plan, for a list the user picks an account from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// Nothing, until then (ms) if anybody knows.
    Full(Option<u64>),
    /// So much of the limit that is closest, in percent.
    Left(u8),
}

impl Room {
    /// What there is to say at `now` of account `key`, whose plan was read as `usage`; `None`: nobody
    /// knows. It is full where [`next`] would pass it over; `meter` is as there.
    pub fn of(
        key: &str,
        usage: Option<&Usage>,
        marks: &Marks,
        meter: Option<&str>,
        now: u64,
    ) -> Option<Room> {
        if let Some((until, known)) = full_until(key, usage, marks, meter, now) {
            return Some(Room::Full(known.then_some(until)));
        }
        let usage = usage?;
        let fresh = plan_reading_fresh(usage.at, now as f64);
        // A window that has begun anew since says nothing any more.
        let counts = usage
            .limits
            .iter()
            .filter(|limit| counts(limit, meter) && resets_at(limit).map_or(fresh, |at| at > now));
        Some(Room::Left(100 - counts.map(|limit| limit.pct.min(100)).max()?))
    }

    /// "full until 21:10", "full" or "40% left", at `now`.
    pub fn label(self, now: u64) -> String {
        match self {
            Room::Full(until) => {
                let time = until.and_then(|at| time_label(at as f64, now as f64));
                time.map_or("full".into(), |time| format!("full until {time}"))
            }
            Room::Left(percent) => format!("{percent}% left"),
        }
    }
}

/// The one of `of` that an agent does best with; the first of those that are as good.
fn best(
    all: &[Candidate],
    of: impl Iterator<Item = usize>,
    marks: &Marks,
    meter: Option<&str>,
    now: u64,
) -> Option<usize> {
    let mut best: Option<(usize, (bool, u8))> = None;
    for i in of.filter(|&i| all[i].full(marks, meter, now).is_none()) {
        let rank = all[i].rank(meter, now);
        if best.is_none_or(|(_, held)| rank > held) {
            best = Some((i, rank));
        }
    }
    best.map(|(i, _)| i)
}

/// The one of `all` that a new agent starts on at `now` when the user leaves that to the app: the
/// one with the most room, of those that may be used; while all of them are full the one that has
/// room again first. `None`: nobody is signed in to any.
pub fn roomiest(all: &[Candidate], marks: &Marks, now: u64) -> Option<usize> {
    let may = |i: &usize| all[*i].signed_in && all[*i].allowed;
    best(all, (0..all.len()).filter(may), marks, None, now).or_else(|| {
        let ends = (0..all.len()).filter(may);
        ends.min_by_key(|&i| all[i].full(marks, None, now).map_or(0, |(until, _)| until))
    })
}

/// Where the agent on account `from` goes at `now` after it met the limit `meter`: to the one of
/// `all` with the most room that can take over; among equals the first after its own, around the end
/// of the list.
pub fn next(all: &[Candidate], from: &str, marks: &Marks, meter: Option<&str>, now: u64) -> Next {
    let Some(own) = all.iter().position(|account| account.key == from) else { return Next::Alone };
    let others = (1..all.len()).map(|step| (own + step) % all.len());
    let others: Vec<usize> = others.filter(|&i| all[i].may_follow(&all[own])).collect();
    if others.is_empty() {
        return Next::Alone;
    }
    if let Some(i) = best(all, others.iter().copied(), marks, meter, now) {
        return Next::Switch(i);
    }
    let full = |i: usize| all[i].full(marks, meter, now);
    let ends: Vec<(u64, bool)> = std::iter::once(own).chain(others).filter_map(full).collect();
    let known = ends.iter().filter(|(_, known)| *known);
    Next::Full {
        first: known.map(|(at, _)| *at).min(),
        until: ends.iter().map(|(at, _)| *at).min().unwrap_or(now),
    }
}

/// A switch that is announced and not through yet. Where it goes is found anew each time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// The conversation that goes on.
    pub thread: Thread,
    /// The key of the full account.
    pub from: String,
    /// The hit's [`Hit::event`].
    pub event: String,
    /// The hit's [`Hit::provider`].
    pub provider: Option<String>,
}

impl Pending {
    fn json(&self) -> Value {
        let Pending { thread, from, event, provider } = self;
        let mut entry = json!({
            "agent": thread.agent.name(), "sid": thread.id, "from": from, "event": event
        });
        if let Some(provider) = provider {
            entry["provider"] = json!(provider);
        }
        entry
    }

    fn parse(entry: &Value) -> Option<Pending> {
        let text = |value: &Value| value.as_str().map(str::to_owned);
        Some(Pending {
            thread: Thread::recorded(entry["agent"].as_str()?, entry["sid"].as_str()?)?,
            from: text(&entry["from"])?,
            event: text(&entry["event"])?,
            provider: text(&entry["provider"]),
        })
    }
}

/// The user told an agent that waits at its limit to go on once that is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Promise {
    /// Who waits, and where.
    pub waits: Pending,
    /// When (ms) there is room again: on its own account, or on the first of the others.
    pub at: u64,
    /// What waits in its chat goes out then.
    pub queue: bool,
    /// It hears a word where nothing waits there: the user said that it goes on, not only that this
    /// goes out. An older file does not say: then it is whichever of the two `queue` is not.
    pub word: bool,
}

/// What the app remembers of the limits its panes met.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub marks: Marks,
    /// The events of the hits that were dealt with, the oldest first.
    handled: Vec<String>,
    /// The switches under way, one for each conversation.
    pending: Vec<Pending>,
    /// The conversations that go on by themselves later, each once.
    promises: Vec<Promise>,
    /// The conversations on their way to another agent, each once.
    hand_overs: Vec<HandOver>,
}

impl Memory {
    /// Whether `hit` was dealt with before.
    pub fn knows(&self, hit: &Hit) -> bool {
        self.handled.contains(&hit.event)
    }

    /// Account `key` met `hit` at `now`: it is full, and the hit is dealt with.
    pub fn take(&mut self, key: &str, hit: &Hit, now: u64) {
        self.marks.hit(key, hit, now);
        if !self.knows(hit) {
            self.handled.push(hit.event.clone());
            let old = self.handled.len().saturating_sub(HANDLED);
            self.handled.drain(..old);
        }
    }

    pub fn pending(&self) -> &[Pending] {
        &self.pending
    }

    /// `switch` is announced, in place of an earlier one of its conversation.
    pub fn announce(&mut self, switch: Pending) {
        self.settle(&switch.thread);
        self.pending.push(switch);
        let old = self.pending.len().saturating_sub(PENDING);
        self.pending.drain(..old);
    }

    /// The switch of `thread` is through, or off: whether there was one.
    pub fn settle(&mut self, thread: &Thread) -> bool {
        let before = self.pending.len();
        self.pending.retain(|switch| switch.thread != *thread);
        self.pending.len() != before
    }

    pub fn promises(&self) -> &[Promise] {
        &self.promises
    }

    /// `promise` holds, in place of an earlier one of its conversation.
    pub fn promise(&mut self, promise: Promise) {
        self.unpromise(&promise.waits.thread);
        self.promises.push(promise);
        let old = self.promises.len().saturating_sub(PENDING);
        self.promises.drain(..old);
    }

    /// The promise to `thread` is kept, or taken back: whether there was one.
    pub fn unpromise(&mut self, thread: &Thread) -> bool {
        let before = self.promises.len();
        self.promises.retain(|promise| promise.waits.thread != *thread);
        self.promises.len() != before
    }

    pub fn hand_overs(&self) -> &[HandOver] {
        &self.hand_overs
    }

    /// `it` is under way, in place of an earlier one of its conversation.
    pub fn hand_over(&mut self, it: HandOver) {
        self.handed_over(&it.thread);
        self.hand_overs.push(it);
        let old = self.hand_overs.len().saturating_sub(PENDING);
        self.hand_overs.drain(..old);
    }

    /// Whoever goes on where `thread` was is about to, or nobody does: whether it was under way.
    pub fn handed_over(&mut self, thread: &Thread) -> bool {
        let before = self.hand_overs.len();
        self.hand_overs.retain(|it| it.thread != *thread);
        self.hand_overs.len() != before
    }

    /// An agent on account `key` finished a turn that began at `began`, without an error: whether
    /// that ended a mark.
    pub fn worked(&mut self, key: &str, began: u64) -> bool {
        let over = self.marks.0.get(key).is_some_and(|mark| began > mark.set);
        over && self.marks.0.remove(key).is_some()
    }

    /// What `file` says at `now`.
    pub fn read(file: &Path, now: u64) -> Memory {
        let small = fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.len() <= FILE_MOST);
        let text = small.then(|| fs::read_to_string(file).ok()).flatten();
        text.and_then(|text| Memory::parse(&text, now)).unwrap_or_default()
    }

    fn parse(text: &str, now: u64) -> Option<Memory> {
        let file: Value = serde_json::from_str(text).ok()?;
        if file["v"] != VERSION {
            return None;
        }
        let mark = |(key, mark): (&String, &Value)| {
            let mark = Mark {
                until: mark["until"].as_u64()?.min(now + MOST),
                set: mark["set"].as_u64()?.min(now),
                meter: mark["meter"].as_str().map(str::to_owned),
                guess: mark["guess"] == true,
            };
            (mark.until > now).then(|| (key.clone(), mark))
        };
        let marks = file["marks"].as_object().into_iter().flatten().filter_map(mark).collect();
        let handled = file["handled"].as_array().into_iter().flatten();
        let handled: Vec<String> =
            handled.filter_map(|event| event.as_str().map(str::to_owned)).collect();
        let old = handled.len().saturating_sub(HANDLED);
        let mut memory =
            Memory { marks: Marks(marks), handled: handled[old..].to_vec(), ..Memory::default() };
        let pending = file["pending"].as_array().into_iter().flatten();
        pending.filter_map(Pending::parse).for_each(|switch| memory.announce(switch));
        let promise = |entry: &Value| {
            let at = entry["at"].as_u64()?.min(now + MOST);
            let holds = at + STALE > now;
            let queue = entry["queue"] == true;
            let word = !queue || entry["word"] == true;
            holds.then_some(Promise { waits: Pending::parse(entry)?, at, queue, word })
        };
        let promises = file["promises"].as_array().into_iter().flatten();
        promises.filter_map(promise).for_each(|promise| memory.promise(promise));
        let ways = file["handOvers"].as_array().into_iter().flatten();
        ways.filter_map(|it| HandOver::parse(it, now)).for_each(|it| memory.hand_over(it));
        Some(memory)
    }

    /// Writes it to `file`, for this user alone.
    pub fn write(&self, file: &Path) -> io::Result<()> {
        let marks = self.marks.0.iter().map(|(key, mark)| {
            let mut entry = json!({"until": mark.until, "set": mark.set});
            if let Some(meter) = &mark.meter {
                entry["meter"] = json!(meter);
            }
            if mark.guess {
                entry["guess"] = json!(true);
            }
            (key.clone(), entry)
        });
        let marks: Map<String, Value> = marks.collect();
        let pending: Vec<Value> = self.pending.iter().map(Pending::json).collect();
        let promises = self.promises.iter().map(|Promise { waits, at, queue, word }| {
            let mut entry = waits.json();
            entry["at"] = json!(at);
            if *queue {
                entry["queue"] = json!(true);
                if *word {
                    entry["word"] = json!(true);
                }
            }
            entry
        });
        let promises: Vec<Value> = promises.collect();
        let hand_overs: Vec<Value> = self.hand_overs.iter().map(HandOver::json).collect();
        let text = to_pretty(&json!({
            "v": VERSION, "marks": marks, "handled": self.handled, "pending": pending,
            "promises": promises, "handOvers": hand_overs
        }));
        write_atomic(file, text.as_bytes())
    }
}

/// What is said at `now` of a limit that resets at `until`. A time that has passed tells nothing.
pub fn reset_line(until: Option<u64>, now: u64) -> String {
    let until = until.filter(|&until| until > now);
    match until.and_then(|until| time_label(until as f64, now as f64)) {
        Some(time) => format!("Resets at {time}"),
        None => "Reset time unknown".into(),
    }
}

/// What is said at `now` of an agent, called `agent`, whose accounts are all full: when the `first`
/// has room again, if anybody knows.
pub fn all_full_line(agent: &str, first: Option<u64>, now: u64) -> String {
    let all = format!("All {agent} accounts are full");
    match first.filter(|&at| at > now).and_then(|at| time_label(at as f64, now as f64)) {
        Some(time) => format!("{all}. The first has room at {time}"),
        None => all,
    }
}

impl Mark {
    /// "until 15:00", for a full account at `now`; `None` when nobody knows until when.
    pub fn until_label(&self, now: u64) -> Option<String> {
        let time = time_label(self.until as f64, now as f64).filter(|_| !self.guess)?;
        Some(format!("until {time}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agent;

    const NOW: u64 = 1_790_000_000_000;
    const HOUR: u64 = 60 * MINUTE;

    fn hit(event: &str, until: Option<u64>) -> Hit {
        Hit {
            agent: Agent::Claude,
            sid: "s".into(),
            event: event.into(),
            meter: Some("five_hour".into()),
            provider: None,
            until,
        }
    }

    #[test]
    fn a_mark_lasts_until_the_reset_within_reason() {
        let mark = |until: Option<u64>| {
            let mut memory = Memory::default();
            memory.take("work", &hit("e", until), NOW);
            memory.marks.of("work", NOW).unwrap().clone()
        };
        let after = |until: Option<u64>| (mark(until).until - NOW, mark(until).guess);
        assert_eq!(after(Some(NOW + 3 * HOUR)), (3 * HOUR, false));
        assert_eq!(after(Some(NOW + 3 * MINUTE)), (3 * MINUTE, false), "a reset that is near");
        assert_eq!(after(Some(NOW - HOUR)), (10 * MINUTE, true), "a time that has passed");
        assert_eq!(after(Some(NOW + 400 * 24 * HOUR)), (8 * 24 * HOUR, false));
        assert_eq!(after(None), (HOUR, true));

        let mut memory = Memory::default();
        memory.take("work", &hit("e", Some(NOW + HOUR)), NOW);
        assert_eq!(memory.marks.of("claude:system", NOW), None, "only the one that met it");
        assert_eq!(memory.marks.of("work", NOW + HOUR), None, "its time has come");
        assert!(!memory.worked("work", NOW - MINUTE), "a turn from before says nothing");
        assert!(memory.marks.of("work", NOW).is_some());
        assert!(memory.worked("work", NOW + MINUTE));
        assert_eq!(memory.marks.of("work", NOW), None);
    }

    /// What a list says of an account beside its name: that it is full, else how much is left of the
    /// limit that is closest, else nothing.
    #[test]
    fn a_list_says_what_an_account_has_left() {
        let limit = |key: &str, pct: u8, resets: Option<u64>| {
            let at = resets.map(|at| chrono::DateTime::from_timestamp_millis(at as i64).unwrap());
            Limit { key: key.into(), pct, resets_at: at.map(|at| at.to_rfc3339()) }
        };
        let read = |ago: u64, limits: &[Limit]| Usage {
            at: (NOW - ago) as f64,
            limits: limits.to_vec(),
            resets: Vec::new(),
        };
        let none = Marks::default();
        let room = |usage: &Usage| Room::of("work", Some(usage), &none, None, NOW);
        let (soon, week) = (NOW + HOUR, NOW + 50 * HOUR);
        let both =
            read(0, &[limit("five_hour", 60, Some(soon)), limit("seven_day", 25, Some(week))]);
        assert_eq!(room(&both), Some(Room::Left(40)));
        assert_eq!(Room::Left(40).label(NOW), "40% left");
        // One model's own limit is the account's only where an agent met it.
        let model = read(0, &[limit("seven_day_opus", 100, Some(week))]);
        assert_eq!(room(&model), None);
        let met = Room::of("work", Some(&model), &none, Some("seven_day_opus"), NOW);
        assert_eq!(met, Some(Room::Full(Some(week))));

        let full = read(2 * HOUR, &[limit("five_hour", 100, Some(soon))]);
        assert_eq!(room(&full), Some(Room::Full(Some(soon))));
        assert!(Room::Full(Some(soon)).label(NOW).starts_with("full until "));
        assert_eq!(room(&read(0, &[limit("five_hour", 100, None)])), Some(Room::Full(None)));
        assert_eq!(Room::Full(None).label(NOW), "full");

        // Its window began anew since, or it is old and does not say when.
        assert_eq!(room(&read(HOUR, &[limit("five_hour", 60, Some(NOW - MINUTE))])), None);
        assert_eq!(room(&read(HOUR, &[limit("five_hour", 60, None)])), None);
        assert_eq!(Room::of("work", None, &none, None, NOW), None);
        // A pane met its limit since it was read.
        let mut memory = Memory::default();
        memory.take("work", &hit("e", Some(week)), NOW);
        let met = Room::of("work", Some(&both), &memory.marks, None, NOW);
        assert_eq!(met, Some(Room::Full(Some(week))));
    }

    #[test]
    fn a_hit_counts_once_and_the_file_keeps_that() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        assert_eq!(Memory::read(&file, NOW), Memory::default(), "none yet");
        let mut memory = Memory::default();
        for i in 0..HANDLED + 5 {
            memory.take("claude:system", &hit(&format!("claude:{i}"), Some(NOW + HOUR)), NOW);
        }
        memory.take("work", &hit("codex:x", None), NOW);
        memory.write(&file).unwrap();
        let read = Memory::read(&file, NOW + MINUTE);
        assert_eq!(read, memory);
        assert!(read.knows(&hit("codex:x", None)) && !read.knows(&hit("claude:0", None)));
        assert_eq!(read.handled.len(), HANDLED);

        // Its time came while the app was closed; the hit stays one that was dealt with.
        let later = Memory::read(&file, NOW + 2 * HOUR);
        assert_eq!(later.marks, Marks::default());
        assert!(later.knows(&hit("codex:x", None)));
        // The clock was set back since.
        let back = Memory::read(&file, NOW - 30 * 24 * HOUR);
        assert_eq!(back.marks.of("work", 0).unwrap().until, NOW - 22 * 24 * HOUR);

        for broken in ["", "{", "[]", r#"{"v": 2, "handled": ["codex:x"]}"#] {
            fs::write(&file, broken).unwrap();
            assert_eq!(Memory::read(&file, NOW), Memory::default(), "{broken}");
        }
        fs::write(&file, r#"{"v": 1, "marks": {"a": 5, "b": {"until": -1}}, "handled": [7]}"#)
            .unwrap();
        assert_eq!(Memory::read(&file, NOW), Memory::default());
        memory.write(&file).unwrap();
        assert_eq!(Memory::read(&file, NOW), memory, "it is replaced");
    }

    fn account(key: &str) -> Candidate {
        Candidate {
            key: key.into(),
            signed_in: true,
            allowed: true,
            identity: Some(format!("{key}@example.test")),
            has_provider: true,
            billed: false,
            usage: None,
        }
    }

    /// A reading of now: `key` at `pct`, over in `hours`.
    fn used(key: &str, pct: u8, hours: Option<i64>) -> Option<Usage> {
        let resets = |hours| {
            let at = chrono::DateTime::from_timestamp_millis(NOW as i64 + hours * HOUR as i64);
            at.unwrap().to_rfc3339()
        };
        let limit = Limit { key: key.into(), pct, resets_at: hours.map(resets) };
        Some(Usage { at: NOW as f64, limits: vec![limit], resets: vec![] })
    }

    const SYSTEM: &str = "claude:system";

    /// System, "a" and "b".
    fn three() -> Vec<Candidate> {
        [SYSTEM, "a", "b"].map(account).to_vec()
    }

    #[test]
    fn the_next_account_is_one_that_may_take_over_and_has_room() {
        let all = three();
        let none = Marks::default();
        let from = |from: &str| next(&all, from, &none, None, NOW);
        assert_eq!(from(SYSTEM), Next::Switch(1));
        assert_eq!(from("a"), Next::Switch(2));
        assert_eq!(from("b"), Next::Switch(0), "around the end");
        assert_eq!(from("gone"), Next::Alone, "an account that was removed");
        assert_eq!(next(&all[..1], SYSTEM, &none, None, NOW), Next::Alone);

        let skipped = |change: &dyn Fn(&mut Candidate)| {
            let mut all = three();
            change(&mut all[1]);
            next(&all[..2], SYSTEM, &none, Some("seven_day_opus"), NOW) != Next::Switch(1)
        };
        assert!(skipped(&|a| a.signed_in = false));
        assert!(skipped(&|a| a.allowed = false));
        assert!(skipped(&|a| a.has_provider = false));
        assert!(skipped(&|a| a.identity = Some("claude:system@example.test".into())));
        assert!(skipped(&|a| a.usage = used("five_hour", 95, Some(2))));
        assert!(skipped(&|a| a.usage = used("seven_day", 100, None)));
        assert!(skipped(&|a| a.usage = used("seven_day_opus", 100, Some(2))), "the one met");
        assert!(!skipped(&|a| a.usage = used("seven_day_sonnet", 100, Some(2))), "not the one met");
        assert!(!skipped(&|a| a.usage = used("five_hour", 94, Some(2))));
        assert!(!skipped(&|a| a.usage = used("five_hour", 100, Some(-1))), "it was reset since");
        assert!(!skipped(&|a| {
            a.usage = used("five_hour", 100, None);
            a.usage.as_mut().unwrap().at -= 2.0 * HOUR as f64;
        }));
        assert!(!skipped(&|a| (a.identity, a.usage) = (None, None)), "nothing known of it");
    }

    /// Which account has the most room decides, not which comes first: the limit that is closest
    /// counts, one nobody has read is worth a try, and one that is billed is the last resort.
    #[test]
    fn the_account_with_the_most_room_takes_over() {
        let mut all = three();
        all.push(account("c"));
        let none = Marks::default();
        let to = |all: &[Candidate]| next(all, SYSTEM, &none, None, NOW);
        let start = |all: &[Candidate], marks: &Marks| roomiest(all, marks, NOW);
        all[1].usage = used("five_hour", 60, Some(2));
        all[2].usage = used("five_hour", 20, Some(2));
        all[3].usage = used("five_hour", 5, Some(2));
        all[3]
            .usage
            .as_mut()
            .unwrap()
            .limits
            .extend(used("seven_day", 90, Some(50)).unwrap().limits);
        assert_eq!(to(&all), Next::Switch(2), "the week of the last one is nearly over");
        assert_eq!(start(&all, &none), Some(2), "a new agent starts there too");
        all[3].usage = None;
        assert_eq!(to(&all), Next::Switch(2));
        all[2].usage = used("five_hour", 70, Some(2));
        assert_eq!(to(&all), Next::Switch(3), "unread");
        all[3].usage = used("five_hour", 90, Some(-1));
        assert_eq!(to(&all), Next::Switch(3), "its window began anew");
        all[3].billed = true;
        assert_eq!(to(&all), Next::Switch(1));

        // A new agent may start anywhere, on the one that is full elsewhere too.
        all[0].usage = used("five_hour", 10, Some(2));
        assert_eq!(start(&all, &none), Some(0));
        all[0].allowed = false;
        assert_eq!(start(&all, &none), Some(1));
        let mut memory = Memory::default();
        for (i, key) in ["a", "b"].into_iter().enumerate() {
            memory.take(key, &hit(key, Some(NOW + (2 - i as u64) * HOUR)), NOW);
        }
        assert_eq!(start(&all, &memory.marks), Some(3), "rather billed than full");
        all[3].signed_in = false;
        assert_eq!(start(&all, &memory.marks), Some(2), "the first that has room again");
        all.iter_mut().for_each(|account| account.signed_in = false);
        assert_eq!(start(&all, &memory.marks), None);
    }

    /// Two that nobody knows the login of are not the same one.
    #[test]
    fn an_unknown_login_is_not_the_same_as_another_unknown_one() {
        let mut all = three();
        all.iter_mut().for_each(|account| account.identity = None);
        assert_eq!(next(&all, SYSTEM, &Marks::default(), None, NOW), Next::Switch(1));
    }

    /// Every account answers with its limit: each is tried once, and then it is over, however often
    /// that is asked.
    #[test]
    fn accounts_that_are_all_full_are_tried_once_each() {
        let all = three();
        let mut memory = Memory::default();
        let (mut at, mut visited) = (0, vec![0]);
        let last = loop {
            let until = NOW + (3 - at as u64) * HOUR;
            memory.take(&all[at].key, &hit(&format!("claude:{at}"), Some(until)), NOW);
            match next(&all, &all[at].key, &memory.marks, None, NOW) {
                Next::Switch(to) => (at, _) = (to, visited.push(to)),
                over => break over,
            }
        };
        assert_eq!(visited, [0, 1, 2]);
        assert_eq!(last, Next::Full { first: Some(NOW + HOUR), until: NOW + HOUR });
        // The first one that has room again takes over.
        let later = NOW + HOUR + 1;
        assert_eq!(next(&all, &all[1].key, &memory.marks, None, later), Next::Switch(2));

        // Whom nobody may switch to is not said to reset first.
        let mut two = all.clone();
        two[2].allowed = false;
        let full = next(&two, SYSTEM, &memory.marks, None, NOW);
        assert_eq!(full, Next::Full { first: Some(NOW + 2 * HOUR), until: NOW + 2 * HOUR });

        // It has room once the last of its limits is over; a guess is not said.
        let mut week = all[..2].to_vec();
        week[1].usage = used("seven_day", 100, Some(50));
        let first = |memory: &Memory| next(&week, SYSTEM, &memory.marks, None, NOW);
        assert_eq!(
            first(&memory),
            Next::Full { first: Some(NOW + 3 * HOUR), until: NOW + 3 * HOUR }
        );
        let mut guess = Memory::default();
        guess.take(SYSTEM, &hit("e", None), NOW);
        assert_eq!(first(&guess), Next::Full { first: Some(NOW + 50 * HOUR), until: NOW + HOUR });
        guess.take("a", &hit("f", None), NOW);
        week[1].usage = None;
        let first = next(&week, SYSTEM, &guess.marks, None, NOW);
        assert_eq!(first, Next::Full { first: None, until: NOW + HOUR });
    }

    #[test]
    fn an_announced_switch_outlives_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let switch = |agent, id: &str, provider: Option<&str>| Pending {
            thread: Thread::new(agent, id).unwrap(),
            from: SYSTEM.into(),
            event: format!("claude:{id}"),
            provider: provider.map(str::to_owned),
        };
        let (one, two) =
            (switch(Agent::Claude, "s-1", None), switch(Agent::OpenCode, "s-2", Some("zen")));
        let mut memory = Memory::default();
        memory.take(SYSTEM, &hit("claude:s-1", Some(NOW + HOUR)), NOW);
        memory.announce(one.clone());
        memory.announce(two.clone());
        memory.announce(one.clone());
        assert_eq!(memory.pending(), [two.clone(), one.clone()], "one per conversation");
        memory.write(&file).unwrap();
        assert_eq!(Memory::read(&file, NOW), memory);
        assert!(memory.settle(&two.thread) && !memory.settle(&two.thread));
        assert_eq!(memory.pending(), [one]);

        // An id that is typed into a shell later has an id's shape.
        let bad = json!({"v": 1, "pending": [
            {"agent": "claude", "sid": "x; rm", "from": "a", "event": "e"},
            {"agent": "nobody", "sid": "s-1", "from": "a", "event": "e"},
            {"agent": "claude", "sid": "s-1"}, 7
        ]});
        fs::write(&file, bad.to_string()).unwrap();
        assert_eq!(Memory::read(&file, NOW), Memory::default());
    }

    /// What the user promised an agent that waits outlives the app: once per conversation, for as long
    /// as somebody may still wait for it.
    #[test]
    fn a_promise_outlives_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let promise = |id: &str, at| {
            let thread = Thread::new(Agent::Claude, id).unwrap();
            let (from, event) = (SYSTEM.to_owned(), format!("claude:{id}"));
            let waits = Pending { thread, from, event, provider: None };
            Promise { waits, at, queue: id != "s-1", word: id != "s-2" }
        };
        let (one, two) = (promise("s-1", NOW + HOUR), promise("s-2", NOW + 2 * HOUR));
        let mut memory = Memory::default();
        memory.promise(one.clone());
        memory.promise(two.clone());
        memory.promise(one.clone());
        assert_eq!(memory.promises(), [two.clone(), one.clone()], "one per conversation");
        memory.write(&file).unwrap();
        assert_eq!(Memory::read(&file, NOW), memory);
        // Its time came while the app was closed: it is still to be kept, but not a day later.
        assert_eq!(Memory::read(&file, NOW + 20 * HOUR).promises(), memory.promises());
        assert_eq!(Memory::read(&file, NOW + 25 * HOUR + 1).promises(), std::slice::from_ref(&two));
        assert!(memory.unpromise(&two.waits.thread) && !memory.unpromise(&two.waits.thread));
        assert_eq!(memory.promises(), std::slice::from_ref(&one));
        // What waits goes out, and the word is for where nothing does.
        let both = promise("s-3", NOW + HOUR);
        memory.promise(both.clone());
        memory.write(&file).unwrap();
        assert_eq!(Memory::read(&file, NOW).promises(), [one, both]);
        // The last version wrote one of the two alone.
        let old = |sid: &str, queue: bool| {
            let mut entry =
                json!({"agent": "claude", "sid": sid, "from": "a", "event": "e", "at": NOW});
            if queue {
                entry["queue"] = json!(true);
            }
            entry
        };
        let entries = [old("s-1", false), old("s-2", true)];
        fs::write(&file, json!({"v": 1, "promises": entries}).to_string()).unwrap();
        let read = Memory::read(&file, NOW);
        let kinds: Vec<_> = read.promises().iter().map(|it| (it.queue, it.word)).collect();
        assert_eq!(kinds, [(false, true), (true, false)]);

        let bad = json!({"v": 1, "promises": [
            {"agent": "claude", "sid": "x; rm", "from": "a", "event": "e", "at": NOW},
            {"agent": "claude", "sid": "s-1", "from": "a", "event": "e"}, 7
        ]});
        fs::write(&file, bad.to_string()).unwrap();
        assert_eq!(Memory::read(&file, NOW), Memory::default());
    }

    #[test]
    fn a_hand_over_outlives_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let to = |id: &str, account: Option<&str>| HandOver {
            thread: Thread::recorded("claude", id).unwrap(),
            brief: "0a1b2c3d.md".into(),
            queued: account.map(|_| "1-a.md".into()),
            to: "codex".into(),
            account: account.map(str::to_owned),
            at: NOW,
        };
        let (one, two) = (to("s-1", None), to("s-2", Some("work")));
        let mut memory = Memory::default();
        memory.hand_over(to("s-1", Some("work")));
        memory.hand_over(two.clone());
        memory.hand_over(one.clone());
        assert_eq!(memory.hand_overs(), [two.clone(), one.clone()], "one per conversation");
        memory.write(&file).unwrap();
        assert_eq!(Memory::read(&file, NOW + HOUR).hand_overs(), memory.hand_overs());
        assert!(one.is_new(NOW + 23 * HOUR) && !one.is_new(NOW + 24 * HOUR));
        assert_eq!(Memory::read(&file, NOW + 7 * 24 * HOUR).hand_overs(), [], "a week later");
        assert!(memory.handed_over(&two.thread) && !memory.handed_over(&two.thread));

        // Only a brief of ours is ever read out to an agent.
        for name in ["../../key.md", "a.md", "0a1b2c3d", "0a1b2c3d-end.md", "0a1b/c3d.md"] {
            let entry =
                json!({"agent": "claude", "sid": "s-1", "brief": name, "to": "codex", "at": NOW});
            fs::write(&file, json!({"v": 1, "handOvers": [entry]}).to_string()).unwrap();
            assert_eq!(Memory::read(&file, NOW).hand_overs(), [], "{name}");
        }
    }

    #[test]
    fn a_reset_is_said_with_its_time() {
        let line = |until| reset_line(until, NOW);
        let time = time_label((NOW + 9 * 24 * HOUR) as f64, NOW as f64).unwrap();
        assert_eq!(line(Some(NOW + 9 * 24 * HOUR)), format!("Resets at {time}"));
        for unknown in [None, Some(NOW - HOUR)] {
            assert_eq!(line(unknown), "Reset time unknown");
        }
        let mut memory = Memory::default();
        memory.take("a", &hit("e", Some(NOW + HOUR)), NOW);
        memory.take("b", &hit("f", None), NOW);
        let label = |key| memory.marks.of(key, NOW).unwrap().until_label(NOW);
        let time = time_label((NOW + HOUR) as f64, NOW as f64).unwrap();
        assert_eq!((label("a"), label("b")), (Some(format!("until {time}")), None));
        let said = format!("All Codex accounts are full. The first has room at {time}");
        assert_eq!(all_full_line("Codex", Some(NOW + HOUR), NOW), said);
        let unknown = "All Codex accounts are full";
        assert_eq!([None, Some(NOW)].map(|at| all_full_line("Codex", at, NOW)), [unknown; 2]);
    }
}
