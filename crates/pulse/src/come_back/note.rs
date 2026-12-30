//! Who is at work, written down as it changes: a small file in the data folder, always whole. It
//! says which conversation of which agent in which pane, and since when, but nothing of what they
//! are about. The run that ends writes how; one that does not say was cut off.

use serde_json::{Value, json};

use super::{At, Entry, Way, Why};
use crate::Agent;
use crate::agent_session::Thread;
use trunkr_core::layout::pane_of;

pub const FILE: &str = "at-work.json";
const VERSION: u64 = 1;
/// A larger file is none of ours.
pub const LARGEST: u64 = 1_000_000;
/// More agents than anybody has at work.
const MOST: usize = 500;
/// Hard ends that are kept.
const HARD: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Note {
    /// When the run that writes it began, and when it wrote it (ms since the epoch).
    pub began: u64,
    pub written: u64,
    pub end: Option<(Way, u64)>,
    /// The starts that came after an end without a word, the newest last.
    pub hard: Vec<u64>,
    pub agents: Vec<Entry>,
}

const WAYS: [(Way, &str); 3] =
    [(Way::Quit, "quit"), (Way::Update, "update"), (Way::Computer, "computer")];
const ATS: [(At, &str); 4] =
    [(At::Works, "works"), (At::Runs, "runs"), (At::Asks, "asks"), (At::Limit, "limit")];

fn word<T: PartialEq>(all: &[(T, &'static str)], one: &T) -> &'static str {
    all.iter().find(|(it, _)| it == one).map_or("", |(_, word)| word)
}

fn from_word<T: Copy>(all: &[(T, &'static str)], word: &Value) -> Option<T> {
    let word = word.as_str()?;
    all.iter().find(|(_, one)| *one == word).map(|(it, _)| *it)
}

impl Note {
    /// The one a run that begins at `now` starts with; `hard` as in [`Note::hard`].
    pub fn begins(now: u64, mut hard: Vec<u64>) -> Note {
        hard.drain(..hard.len().saturating_sub(HARD));
        Note { began: now, written: now, hard, ..Note::default() }
    }

    pub fn to_json(&self) -> String {
        let agent = |e: &Entry| {
            json!({
                "pane": e.pane, "agent": e.thread.agent.name(), "id": e.thread.id,
                "at": word(&ATS, &e.at), "since": e.since,
                "agents": e.agents, "commands": e.commands,
                "kept": e.kept, "waits": e.waits.map(Why::name),
            })
        };
        let end = self.end.map(|(way, at)| json!({ "way": word(&WAYS, &way), "at": at }));
        let all = json!({
            "version": VERSION, "began": self.began, "written": self.written, "end": end,
            "hard": self.hard, "agents": self.agents.iter().map(agent).collect::<Vec<_>>(),
        });
        serde_json::to_string_pretty(&all).unwrap_or_default()
    }

    /// Reads what [`Note::to_json`] wrote; an agent that does not read is left out. `None`: it is
    /// none of this app's, or of a later one.
    pub fn read(text: &str) -> Option<Note> {
        let all: Value = serde_json::from_str(text).ok()?;
        if all.get("version")?.as_u64()? != VERSION {
            return None;
        }
        let agent = |v: &Value| {
            let agent = Agent::from_name(v["agent"].as_str()?)?;
            let pane = v["pane"].as_str().filter(|pane| pane_of(pane).is_some())?;
            let count = |key: &str| v[key].as_u64().unwrap_or(0).min(10_000) as usize;
            Some(Entry {
                pane: pane.to_owned(),
                thread: Thread::new(agent, v["id"].as_str()?)?,
                at: from_word(&ATS, &v["at"])?,
                since: v["since"].as_u64()?,
                agents: count("agents"),
                commands: count("commands"),
                kept: v["kept"] == true,
                waits: v["waits"].as_str().and_then(Why::from_name),
            })
        };
        let list = |key: &str| all[key].as_array().map(Vec::as_slice).unwrap_or_default();
        let end = &all["end"];
        Some(Note {
            began: all["began"].as_u64()?,
            written: all["written"].as_u64()?,
            end: from_word(&WAYS, &end["way"]).zip(end["at"].as_u64()),
            hard: list("hard").iter().take(HARD).filter_map(Value::as_u64).collect(),
            agents: list("agents").iter().take(MOST).filter_map(agent).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN it is written THEN it reads as it was, whatever each agent is at.
    #[test]
    fn it_reads_as_it_was_written() {
        let entry = |n: usize, agent, at, waits| Entry {
            pane: format!("pane-{n}"),
            thread: Thread::new(agent, "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92").unwrap(),
            at,
            since: 5,
            agents: n,
            commands: 2 * n,
            kept: n == 1,
            waits,
        };
        let note = Note {
            began: 1,
            written: 9,
            end: Some((Way::Update, 9)),
            hard: vec![3, 4],
            agents: vec![
                entry(1, Agent::Claude, At::Works, None),
                entry(2, Agent::Codex, At::Asks, None),
                entry(3, Agent::OpenCode, At::Limit, Some(Why::Limit)),
                entry(4, Agent::Claude, At::Runs, None),
            ],
        };
        assert_eq!(Note::read(&note.to_json()), Some(note.clone()));
        let open = Note { end: None, ..note };
        assert_eq!(Note::read(&open.to_json()), Some(open));
    }

    /// WHEN the file is another version's, half of one or somebody's own THEN nothing of it counts,
    /// and an agent that does not read costs only itself.
    #[test]
    fn what_does_not_read_is_left_out() {
        assert_eq!(Note::read(r#"{"version": 2, "began": 1, "written": 1}"#), None);
        assert_eq!(Note::read(r#"{"version": 1, "began": 1, "wri"#), None);
        assert_eq!(Note::read(""), None);
        let sid = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
        let row = |pane: &str, agent: &str, id: &str| json!({"pane": pane, "agent": agent, "id": id, "at": "works", "since": 1});
        let text = json!({"version": 1, "began": 1, "written": 1, "agents": [
            row("pane-1", "claude", "x; rm -rf"), row("pane-2", "nobody", sid),
            row("../3", "claude", sid), row("pane-4", "claude", sid)]});
        let note = Note::read(&text.to_string()).unwrap();
        assert_eq!(note.agents.iter().map(|e| e.pane.as_str()).collect::<Vec<_>>(), ["pane-4"]);
    }
}
