//! Which accounts are full, and until when: a hit ([`crate::limits`]) marks the account it was met
//! on. The mark ends when its time comes, or when an agent finishes a turn there without an error,
//! as after credits were bought. A hit counts once, whatever says it again: a kept terminal paints
//! its last lines anew at each start.
//!
//! And which account an agent goes on with then ([`next`]): the one after its own that has room. It
//! never goes back and forth between two full ones: a hit marks the account it was met on, and a
//! marked one is not chosen. A switch that is announced is kept too ([`Pending`]), so it is announced
//! anew when the app comes back before it was through.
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
use crate::accounts::Usage;
use crate::agent_session::Thread;
use crate::limits::Hit;
use crate::usage::date_parse;

/// The file in the data folder.
pub const FILE: &str = "failover.json";
const VERSION: u64 = 1;
/// No file of ours comes near it.
const FILE_MOST: u64 = 1024 * 1024;

const MINUTE: u64 = 60_000;
/// A mark lasts this long at least: a time that has passed was misread, or a clock is wrong.
const LEAST: u64 = 10 * MINUTE;
/// How long an account counts as full when nobody says until when.
const UNKNOWN: u64 = 60 * MINUTE;
/// No limit resets later than a week from now.
const MOST: u64 = 8 * 24 * 60 * MINUTE;
/// The hits that are remembered, the newest.
const HANDLED: usize = 200;
/// The switches that are remembered: there is one per pane at most.
const PENDING: usize = 200;
/// From here on (percent) an account has no room: the agent reads its whole conversation anew there
/// and would be cut off at once.
const FULL: u8 = 95;
/// The limits every model counts for. One model's own only stands in the way where it was met.
const METERS: [&str; 2] = ["five_hour", "seven_day"];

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
        let until = match hit.until {
            Some(until) => until.clamp(now + LEAST, now + MOST),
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
    pub usage: Option<Usage>,
}

/// Where an agent goes from a full account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// To this one of the candidates.
    Switch(usize),
    /// Every one it could go to is full too. `first`: the one that has room first, and when, if
    /// anybody knows; `until`: how long that holds at most.
    Full { first: Option<(usize, u64)>, until: u64 },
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

    /// Until when the account has no room at `now`, and whether that time is known; `None` when it
    /// has some. `meter`: the limit that was met elsewhere, which counts here too.
    fn full_until(&self, marks: &Marks, meter: Option<&str>, now: u64) -> Option<(u64, bool)> {
        let mark = marks.of(&self.key, now).map(|mark| (mark.until, !mark.guess));
        let read = self.usage.as_ref().map_or(0, |usage| usage.at as u64);
        let limits = self.usage.iter().flat_map(|usage| &usage.limits);
        let counts = limits.filter(|limit| {
            METERS.contains(&limit.key.as_str()) || meter == Some(limit.key.as_str())
        });
        let spent = counts.filter(|limit| limit.pct >= FULL).map(|limit| {
            let resets = limit.resets_at.as_deref().and_then(|at| date_parse(at, &chrono::Local));
            resets.map_or((read + UNKNOWN, false), |at| (at as u64, true))
        });
        // It has room once the last of them is over. What only guesses says nothing of a time that
        // is known.
        let ends = mark.into_iter().chain(spent).filter(|(at, _)| *at > now);
        let ends: Vec<(u64, bool)> = ends.collect();
        let known = ends.iter().filter(|(_, known)| *known).max();
        known.or_else(|| ends.iter().max()).copied()
    }
}

/// Where the agent on account `from` goes at `now` after it met the limit `meter`: to the first of
/// `all` after its own that can take over and has room, around the end of the list.
pub fn next(all: &[Candidate], from: &str, marks: &Marks, meter: Option<&str>, now: u64) -> Next {
    let Some(own) = all.iter().position(|account| account.key == from) else { return Next::Alone };
    let others = (1..all.len()).map(|step| (own + step) % all.len());
    let others: Vec<usize> = others.filter(|&i| all[i].may_follow(&all[own])).collect();
    if others.is_empty() {
        return Next::Alone;
    }
    let full = |i: usize| all[i].full_until(marks, meter, now);
    if let Some(i) = others.iter().copied().find(|&i| full(i).is_none()) {
        return Next::Switch(i);
    }
    let ends = std::iter::once(own).chain(others).filter_map(|i| Some((i, full(i)?)));
    let ends: Vec<(usize, (u64, bool))> = ends.collect();
    let known = ends.iter().filter(|(_, (_, known))| *known).map(|(i, (at, _))| (*i, *at));
    Next::Full {
        first: known.min_by_key(|(_, at)| *at),
        until: ends.iter().map(|(_, (at, _))| *at).min().unwrap_or(now),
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

/// What the app remembers of the limits its panes met.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub marks: Marks,
    /// The events of the hits that were dealt with, the oldest first.
    handled: Vec<String>,
    /// The switches under way, one for each conversation.
    pending: Vec<Pending>,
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
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let switch = |entry: &Value| {
            Some(Pending {
                thread: Thread::recorded(entry["agent"].as_str()?, entry["sid"].as_str()?)?,
                from: text(&entry["from"])?,
                event: text(&entry["event"])?,
                provider: text(&entry["provider"]),
            })
        };
        let pending = file["pending"].as_array().into_iter().flatten().filter_map(switch);
        pending.for_each(|switch| memory.announce(switch));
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
        let pending = self.pending.iter().map(|Pending { thread, from, event, provider }| {
            let mut entry = json!({
                "agent": thread.agent.name(), "sid": thread.id, "from": from, "event": event
            });
            if let Some(provider) = provider {
                entry["provider"] = json!(provider);
            }
            entry
        });
        let pending: Vec<Value> = pending.collect();
        let text = to_pretty(&json!({
            "v": VERSION, "marks": marks, "handled": self.handled, "pending": pending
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

/// What is said at `now` when every account is full: which one resets `first`, by its name.
pub fn full_line(first: Option<(&str, u64)>, now: u64) -> String {
    let first = first.filter(|(_, at)| *at > now);
    let time = first.and_then(|(name, at)| Some((name, time_label(at as f64, now as f64)?)));
    match time {
        Some((name, time)) => format!("All accounts are full. {name} resets first, at {time}"),
        None => "All accounts are full. Reset time unknown".into(),
    }
}

/// What stands at `now` in the pane of an agent, called `agent`, whose accounts are all full by
/// `marks`.
pub fn all_full_line(agent: &str, marks: &[Mark], now: u64) -> String {
    let first = marks.iter().filter(|mark| !mark.guess).map(|mark| mark.until).min();
    let all = format!("All {agent} accounts are full");
    match first.and_then(|at| time_label(at as f64, now as f64)) {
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
    use crate::accounts::Limit;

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
    fn the_next_account_is_the_first_after_its_own_that_has_room() {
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
            next(&all, SYSTEM, &none, Some("seven_day_opus"), NOW) == Next::Switch(2)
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
        assert_eq!(last, Next::Full { first: Some((2, NOW + HOUR)), until: NOW + HOUR });
        // The first one that has room again takes over.
        let later = NOW + HOUR + 1;
        assert_eq!(next(&all, &all[1].key, &memory.marks, None, later), Next::Switch(2));

        // Whom nobody may switch to is not said to reset first.
        let mut two = all.clone();
        two[2].allowed = false;
        let full = next(&two, SYSTEM, &memory.marks, None, NOW);
        assert_eq!(full, Next::Full { first: Some((1, NOW + 2 * HOUR)), until: NOW + 2 * HOUR });

        // It has room once the last of its limits is over; a guess is not said.
        let mut week = all[..2].to_vec();
        week[1].usage = used("seven_day", 100, Some(50));
        let first = |memory: &Memory| next(&week, SYSTEM, &memory.marks, None, NOW);
        assert_eq!(
            first(&memory),
            Next::Full { first: Some((0, NOW + 3 * HOUR)), until: NOW + 3 * HOUR }
        );
        let mut guess = Memory::default();
        guess.take(SYSTEM, &hit("e", None), NOW);
        assert_eq!(
            first(&guess),
            Next::Full { first: Some((1, NOW + 50 * HOUR)), until: NOW + HOUR }
        );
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
        let said = format!("All accounts are full. Work resets first, at {time}");
        assert_eq!(full_line(Some(("Work", NOW + HOUR)), NOW), said);
        let unknown = "All accounts are full. Reset time unknown";
        assert_eq!([None, Some(("Work", NOW))].map(|first| full_line(first, NOW)), [unknown; 2]);
    }

    /// The line that stays in the pane says when the first account has room, by what their plans
    /// said and not by a guess.
    #[test]
    fn an_agent_whose_accounts_are_all_full_says_when_one_has_room() {
        let mark =
            |hours: u64, guess| Mark { until: NOW + hours * HOUR, set: NOW, meter: None, guess };
        let time = time_label((NOW + 2 * HOUR) as f64, NOW as f64).unwrap();
        let marks = [mark(5, false), mark(1, true), mark(2, false)];
        let said = format!("All Codex accounts are full. The first has room at {time}");
        assert_eq!(all_full_line("Codex", &marks, NOW), said);
        assert_eq!(all_full_line("Codex", &[mark(1, true)], NOW), "All Codex accounts are full");
    }
}
