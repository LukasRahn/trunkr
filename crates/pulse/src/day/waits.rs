//! When agents waited for the user, as the app saw it: a permission that was asked for stands in no
//! file of theirs. The app keeps this in its data folder, for as long as the agents keep their
//! conversations and a little longer; it never leaves the device.

use serde_json::{Value, json};

use super::Span;
use crate::agent_session::Thread;

/// A shorter wait is none: the user was there.
const SHORTEST: u64 = 5_000;
const KEPT_MS: u64 = 60 * 24 * 60 * 60 * 1000;
const MOST: usize = 5000;

/// The waits the app saw, in the order they ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Waits(Vec<(Thread, Span)>);

impl Waits {
    /// What `text` holds, a wait a line; a line that does not read is left out.
    pub fn parse(text: &str) -> Waits {
        let read = |line: &str| {
            let row: Value = serde_json::from_str(line).ok()?;
            let thread = Thread::recorded(row["agent"].as_str()?, row["id"].as_str()?)?;
            let span = Span { from: row["from"].as_u64()?, to: row["to"].as_u64()? };
            (span.from <= span.to).then_some((thread, span))
        };
        Waits(text.lines().filter_map(read).collect())
    }

    pub fn to_text(&self) -> String {
        let line = |(thread, span): &(Thread, Span)| {
            let agent = thread.agent.name();
            json!({"agent": agent, "id": thread.id, "from": span.from, "to": span.to}).to_string()
        };
        self.0.iter().map(|wait| line(wait) + "\n").collect()
    }

    /// Notes that the agent in `thread` waited for `span`, which is just over. `false`: that is
    /// nothing to keep.
    pub fn add(&mut self, thread: Thread, span: Span) -> bool {
        if span.ms() < SHORTEST {
            return false;
        }
        let old = span.to.saturating_sub(KEPT_MS);
        self.0.retain(|(_, was)| was.to >= old);
        self.0.push((thread, span));
        let over = self.0.len().saturating_sub(MOST);
        self.0.drain(..over);
        true
    }

    /// How long the agent in `thread` waited in `day`.
    pub fn of(&self, thread: &Thread, day: Span) -> impl Iterator<Item = Span> {
        let own = self.0.iter().filter(move |(of, _)| of == thread);
        own.filter_map(move |(_, span)| span.within(day))
    }
}
