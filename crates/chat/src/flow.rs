//! A workflow: a script of the agent's own that sets several agents to work, in phases. The agent
//! says with each step how all of them stand; the last word counts. The format is its own and may
//! change: what does not read is left out.

use serde_json::Value;

use crate::model::{id_ok, line};
use crate::tool::text;

/// At most this many phases and agents are kept.
const MOST: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Waits,
    Runs,
    Done,
    Failed,
    /// It ran when the whole was stopped.
    Stopped,
}

/// One agent of a workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    /// Which of the phases; `None`: none of them.
    pub phase: Option<usize>,
    pub state: StepState,
    /// Its id, by which its own conversation is found.
    pub id: Option<String>,
    pub model: Option<String>,
    /// What it does right now, or why it failed.
    pub now: String,
    pub started: Option<u64>,
    pub ms: Option<u64>,
    pub tokens: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    pub phases: Vec<String>,
    pub steps: Vec<Step>,
}

/// How a phase stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub all: usize,
    pub done: usize,
    pub failed: usize,
    pub runs: usize,
}

impl Count {
    pub fn over(&self) -> bool {
        self.all > 0 && self.done + self.failed == self.all
    }
}

impl Flow {
    /// How it stands by `list`, the agent's whole account of it. `None`: this says nothing.
    pub fn read(list: &Value) -> Option<Flow> {
        let list = list.as_array()?;
        let number = |e: &Value, key: &str| e.get(key).and_then(Value::as_u64);
        let kind = |e: &Value| text(e, "type").unwrap_or_default().to_owned();
        let mut phases: Vec<(u64, String)> = Vec::new();
        let mut name = |index: u64, title: Option<&str>| {
            let title = title.map(line).unwrap_or_default();
            let room = phases.len() < MOST;
            match phases.iter_mut().find(|(i, _)| *i == index) {
                Some((_, known)) if known.is_empty() => *known = title,
                Some(_) => {}
                None if room => phases.push((index, title)),
                None => {}
            }
        };
        for e in list {
            match kind(e).as_str() {
                "workflow_phase" => {
                    if let Some(index) = number(e, "index") {
                        name(index, text(e, "title"));
                    }
                }
                "workflow_agent" => {
                    if let Some(index) = number(e, "phaseIndex") {
                        name(index, text(e, "phaseTitle"));
                    }
                }
                _ => {}
            }
        }
        phases.sort_by_key(|(index, _)| *index);
        let mut steps: Vec<(u64, Step)> = Vec::new();
        for e in list.iter().filter(|e| kind(e) == "workflow_agent") {
            let Some(index) = number(e, "index") else { continue };
            let started = number(e, "startedAt");
            let state = match text(e, "state") {
                Some("done") => StepState::Done,
                Some("error") => StepState::Failed,
                Some("progress") => StepState::Runs,
                _ if started.is_some() => StepState::Runs,
                _ => StepState::Waits,
            };
            let tool = line(text(e, "lastToolName").unwrap_or_default());
            let what = line(text(e, "lastToolSummary").unwrap_or_default());
            let now = match state {
                StepState::Failed => line(text(e, "error").unwrap_or_default()),
                StepState::Runs if what.is_empty() => tool,
                StepState::Runs if tool.is_empty() => what,
                StepState::Runs => format!("{tool}: {what}"),
                _ => String::new(),
            };
            let phase = number(e, "phaseIndex");
            let step = Step {
                name: line(text(e, "label").unwrap_or("Agent")),
                phase: phase.and_then(|p| phases.iter().position(|(i, _)| *i == p)),
                state,
                id: text(e, "agentId").filter(|id| file_ok(id)).map(str::to_owned),
                model: text(e, "model").map(line),
                now,
                started,
                ms: number(e, "durationMs"),
                tokens: number(e, "tokens"),
            };
            let room = steps.len() < MOST;
            // A second try takes the place of the first.
            match steps.iter_mut().find(|(i, _)| *i == index) {
                Some((_, known)) => *known = step,
                None if room => steps.push((index, step)),
                None => {}
            }
        }
        steps.sort_by_key(|(index, _)| *index);
        if phases.is_empty() && steps.is_empty() {
            return None;
        }
        Some(Flow {
            phases: phases.into_iter().map(|(_, title)| title).collect(),
            steps: steps.into_iter().map(|(_, step)| step).collect(),
        })
    }

    pub fn of(&self, phase: Option<usize>) -> impl Iterator<Item = (usize, &Step)> {
        self.steps.iter().enumerate().filter(move |(_, s)| s.phase == phase)
    }

    pub fn count(&self, phase: Option<usize>) -> Count {
        count(self.of(phase).map(|(_, s)| s))
    }

    pub fn all(&self) -> Count {
        count(self.steps.iter())
    }

    /// The whole is over: what still ran was stopped, and what waited never begins.
    pub fn end(&mut self) {
        for step in self.steps.iter_mut().filter(|s| s.state == StepState::Runs) {
            step.state = StepState::Stopped;
            step.now.clear();
        }
    }
}

fn count<'a>(steps: impl Iterator<Item = &'a Step>) -> Count {
    steps.fold(Count::default(), |mut n, s| {
        n.all += 1;
        n.done += usize::from(s.state == StepState::Done);
        n.failed += usize::from(matches!(s.state, StepState::Failed | StepState::Stopped));
        n.runs += usize::from(s.state == StepState::Runs);
        n
    })
}

/// Whether `id` can be a part of a file's name and nothing more.
pub fn file_ok(id: &str) -> bool {
    id_ok(id) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told() -> Value {
        json!([
            {"type": "workflow_phase", "index": 1, "title": "Design"},
            {"type": "workflow_phase", "index": 2, "title": "Merge"},
            {"type": "workflow_agent", "index": 2, "label": "b", "phaseIndex": 1, "state": "error",
             "error": "limit\nmore", "startedAt": 5},
            {"type": "workflow_agent", "index": 1, "label": "a", "phaseIndex": 1, "state": "done",
             "agentId": "a90", "durationMs": 9000, "tokens": 1200},
            {"type": "workflow_agent", "index": 3, "label": "c", "phaseIndex": 2,
             "state": "progress", "lastToolName": "Bash", "lastToolSummary": "ls",
             "agentId": "../x"},
            {"type": "workflow_agent", "index": 4, "label": "d", "phaseIndex": 3,
             "phaseTitle": "Challenge", "state": "start"},
            {"type": "something_new"}, 7,
        ])
    }

    /// WHEN a workflow tells how it stands THEN each phase has its agents with what they do.
    #[test]
    fn phases_and_their_agents_are_read() {
        let mut flow = Flow::read(&told()).unwrap();
        assert_eq!(flow.phases, ["Design", "Merge", "Challenge"]);
        let names: Vec<&str> = flow.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        assert_eq!(flow.count(Some(0)), Count { all: 2, done: 1, failed: 1, runs: 0 });
        assert!(flow.count(Some(0)).over() && !flow.count(Some(2)).over());
        assert_eq!(flow.steps[1].now, "limit");
        assert_eq!((flow.steps[2].now.as_str(), &flow.steps[2].id), ("Bash: ls", &None));
        assert_eq!(flow.steps[3].state, StepState::Waits);
        flow.end();
        assert_eq!(flow.steps[2].state, StepState::Stopped);
        assert_eq!(flow.steps[3].state, StepState::Waits);
        assert_eq!(Flow::read(&json!([])), None);
        assert_eq!(Flow::read(&Value::Null), None);
    }
}
