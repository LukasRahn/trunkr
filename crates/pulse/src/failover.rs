//! Which accounts are full, and until when: a hit ([`crate::limits`]) marks the account it was met
//! on. The mark ends when its time comes, or when an agent finishes a turn there without an error,
//! as after credits were bought. A hit counts once, whatever says it again: a kept terminal paints
//! its last lines anew at each start.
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
use crate::limits::Hit;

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

/// What the app remembers of the limits its panes met.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub marks: Marks,
    /// The events of the hits that were dealt with, the oldest first.
    handled: Vec<String>,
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
        Some(Memory { marks: Marks(marks), handled: handled[old..].to_vec() })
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
        let text = to_pretty(&json!({"v": VERSION, "marks": marks, "handled": self.handled}));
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
    }
}
