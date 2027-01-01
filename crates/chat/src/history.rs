//! What was said before: Claude Code replays nothing when a conversation goes on, so its past
//! comes from the transcript it keeps. The format is its own and changes: a row this does not
//! know is skipped, a broken one too.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use trunkr_pulse::context::SYNTHETIC_MODEL;
pub(crate) use trunkr_pulse::earlier::said_by_user;

use crate::claude::Claude;
use crate::engine::Engine;
use crate::model::id_ok;
use crate::tool;

/// How much of a transcript's end is read, and of each subagent's.
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_AGENT_FILE: u64 = 2 * 1024 * 1024;
/// The newest subagents whose own steps are read.
const MAX_AGENTS: usize = 32;
/// The runs of workflows an agent is looked for in.
const MAX_RUNS: usize = 1000;
/// Lines of a conversation that another agent reads.
pub const LINES_OUT: usize = 400;

/// A conversation's rows, those of its subagents by their id.
#[derive(Default)]
pub struct Past {
    rows: Vec<Value>,
    agents: Vec<(String, Vec<Value>)>,
    pub(crate) cut: bool,
}

/// How far the transcripts went when they were read: the agent writes on in them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    file: PathBuf,
    len: u64,
    agents: Vec<(String, u64)>,
}

impl Mark {
    pub(crate) fn json(&self) -> Value {
        json!({ "file": self.file.to_string_lossy(), "len": self.len, "agents": self.agents })
    }

    pub(crate) fn of_json(v: &Value) -> Option<Mark> {
        let agent = |v: &Value| {
            let id = v.get(0)?.as_str().filter(|id| id_ok(id))?;
            Some((id.to_owned(), v.get(1)?.as_u64()?))
        };
        Some(Mark {
            file: v.get("file")?.as_str()?.into(),
            len: v.get("len")?.as_u64()?,
            agents: v.get("agents")?.as_array()?.iter().map(agent).collect::<Option<_>>()?,
        })
    }
}

/// Where the transcripts of the subagents lie of the conversation at `file`.
fn beside(file: &Path) -> PathBuf {
    file.with_extension("").join("subagents")
}

impl Past {
    /// Reads the transcript at `file` and those of its subagents beside it.
    pub fn read(file: &Path) -> io::Result<Past> {
        Past::read_marked(file).map(|(past, _)| past)
    }

    /// The same, and how far it read.
    pub fn read_marked(file: &Path) -> io::Result<(Past, Mark)> {
        let (text, cut, len) = tail(file, MAX_FILE, u64::MAX)?;
        let mut past = Past { rows: rows_of(&text), agents: Vec::new(), cut };
        let mut mark = Mark { file: file.to_owned(), len, agents: Vec::new() };
        let Ok(dir) = std::fs::read_dir(beside(file)) else {
            return Ok((past, mark));
        };
        let mut files: Vec<_> = dir
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let id = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?;
                let at = e.metadata().ok().filter(|m| m.is_file())?.modified().ok()?;
                id_ok(id).then(|| (at, id.to_owned(), e.path()))
            })
            .collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        for (_, id, path) in files.into_iter().take(MAX_AGENTS) {
            if let Ok((text, _, len)) = tail(&path, MAX_AGENT_FILE, u64::MAX) {
                past.agents.push((id.clone(), rows_of(&text)));
                mark.agents.push((id, len));
            }
        }
        Ok((past, mark))
    }

    /// Once more what was read up to `mark`, and nothing of what was written since.
    pub fn read_to(mark: &Mark) -> io::Result<Past> {
        let (text, cut, _) = tail(&mark.file, MAX_FILE, mark.len)?;
        let dir = beside(&mark.file);
        let agent = |(id, len): &(String, u64)| {
            let (text, ..) =
                tail(&dir.join(format!("agent-{id}.jsonl")), MAX_AGENT_FILE, *len).ok()?;
            Some((id.clone(), rows_of(&text)))
        };
        let agents = mark.agents.iter().filter_map(agent).collect();
        Ok(Past { rows: rows_of(&text), agents, cut })
    }

    /// What agent `id` of a workflow did, one that the conversation at `file` started.
    pub fn read_step(file: &Path, id: &str) -> io::Result<Past> {
        if !crate::flow::file_ok(id) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let runs = file.with_extension("").join("subagents").join("workflows");
        let name = format!("agent-{id}.jsonl");
        for run in std::fs::read_dir(runs)?.flatten().take(MAX_RUNS) {
            let at = run.path().join(&name);
            if std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_file()) {
                let (text, cut, _) = tail(&at, MAX_AGENT_FILE, u64::MAX)?;
                return Ok(Past { rows: rows_of(&text), agents: Vec::new(), cut });
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }

    /// Its rows in order.
    pub(crate) fn each(&self, mut take: impl FnMut(&Value)) {
        line_of_talk(&self.rows).into_iter().for_each(&mut take);
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// The end of the conversation in the transcript at `file` as plain text, for another agent to read.
/// Empty where nothing can be read.
pub fn read_out(file: &Path) -> String {
    let mut claude = Claude::told(None, true, None);
    claude.remember(&Past::read(file).unwrap_or_default());
    crate::rows::tail(claude.chat(), LINES_OUT)
}

impl Claude {
    /// Shows `past` above what comes. Before the first line of the agent.
    pub fn remember(&mut self, past: &Past) {
        for row in line_of_talk(&past.rows) {
            self.replay(row, None);
        }
        for (id, rows) in &past.agents {
            for row in line_of_talk(rows) {
                self.replay(row, Some(id));
            }
        }
        self.replayed(past.cut);
        if let Some(input) = open_question(&past.rows) {
            self.still_asks(input);
        }
    }
}

/// The questions the conversation ends with: nobody answered or dismissed them, and nothing was said
/// after them.
fn open_question(rows: &[Value]) -> Option<&Value> {
    let blocks = |row: &&Value| row.pointer("/message/content").is_some();
    let last = line_of_talk(rows).into_iter().rev().find(blocks)?;
    let mut blocks = last.pointer("/message/content")?.as_array()?.iter();
    let asks = |b: &&Value| {
        tool::text(b, "type") == Some("tool_use")
            && tool::text(b, "name") == Some("AskUserQuestion")
    };
    blocks.find(asks)?.get("input")
}

/// The last `max` bytes of the first `to` of `file` from the start of a line, whether that is not
/// all, and how many those first ones were.
fn tail(file: &Path, max: u64, to: u64) -> io::Result<(String, bool, u64)> {
    let mut f = File::open(file)?;
    let len = f.metadata()?.len();
    if to != u64::MAX && len < to {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "it is another one by now"));
    }
    let len = len.min(to);
    let cut = len > max;
    if cut {
        f.seek(SeekFrom::Start(len - max))?;
    }
    let mut bytes = Vec::new();
    f.take(len.min(max)).read_to_end(&mut bytes)?;
    if cut {
        let at = bytes.iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| i + 1);
        bytes.drain(..at);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), cut, len))
}

fn rows_of(text: &str) -> Vec<Value> {
    // What the requests to the model held: large, and nothing to show.
    let shows = |l: &&str| !l.contains("\"type\":\"api-request");
    let row = |l: &str| serde_json::from_str::<Value>(l).ok();
    text.lines().filter(shows).filter_map(row).map(slim).collect()
}

/// Whether the program filled in for an answer that never came, as it does where a turn was cut off:
/// nobody said that. An error of the service has the same model, and is something.
fn filled_in(row: &Value) -> bool {
    row.pointer("/message/model").and_then(Value::as_str) == Some(SYNTHETIC_MODEL)
        && row.get("isApiErrorMessage") != Some(&Value::Bool(true))
}

/// A row's own id and its place are all that counts of what is not shown.
fn slim(mut row: Value) -> Value {
    if filled_in(&row) {
        (row["type"], row["message"]) = (Value::Null, Value::Null);
    }
    if tool::text(&row, "type") == Some("attachment")
        && row.pointer("/attachment/type").and_then(Value::as_str) != Some("queued_command")
    {
        row["attachment"] = Value::Null;
    }
    row
}

/// The rows of the conversation as it stands. Each names the one before it; going back to an
/// earlier message leaves a branch behind, and what was said there is no part of it any more.
fn line_of_talk(rows: &[Value]) -> Vec<&Value> {
    let uuid = |r: &Value| tool::text(r, "uuid").map(str::to_owned);
    let at: HashMap<String, usize> =
        rows.iter().enumerate().filter_map(|(i, r)| Some((uuid(r)?, i))).collect();
    let mut on: HashSet<usize> = HashSet::new();
    let mut next = rows.iter().rposition(|r| uuid(r).is_some());
    while let Some(i) = next {
        if !on.insert(i) {
            break;
        }
        let parent =
            ["parentUuid", "logicalParentUuid"].iter().find_map(|k| tool::text(&rows[i], k));
        next = match parent {
            None => None,
            // One that is not here: the row before it is the best guess.
            Some(p) => match at.get(p) {
                Some(j) => Some(*j),
                None => rows[..i].iter().rposition(|r| uuid(r).is_some()),
            },
        };
    }
    // Calls made at once hang side by side, and only one of them leads on: the others belong to
    // the same message, and their results to them.
    let message = |r: &Value| r.pointer("/message/id").and_then(Value::as_str).map(str::to_owned);
    let said: HashSet<String> = on.iter().filter_map(|i| message(&rows[*i])).collect();
    let mut calls: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let list = row.pointer("/message/content").and_then(Value::as_array);
        let list = list.into_iter().flatten();
        let ours = on.contains(&i)
            || uuid(row).is_none()
            || message(row).is_some_and(|m| said.contains(&m))
            || list
                .clone()
                .any(|b| tool::text(b, "tool_use_id").is_some_and(|id| calls.contains(id)));
        if ours {
            calls.extend(list.filter_map(|b| tool::text(b, "id")));
            out.push(row);
        }
    }
    out
}

/// `2026-12-28T10:11:12.345Z` in ms since the epoch.
pub(crate) fn millis(time: &str) -> Option<u64> {
    let b = time.as_bytes();
    let shape = b.len() >= 20 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':';
    if !shape || !time.is_ascii() || b[16] != b':' || b[b.len() - 1] != b'Z' {
        return None;
    }
    let n = |from: usize, to: usize| time[from..to].parse::<u64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, min, s) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since the epoch, a year beginning in March.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719_468;
    let part: String = time[19..b.len() - 1].chars().skip(1).chain("000".chars()).take(3).collect();
    let ms: u64 = part.parse().ok()?;
    Some((((days * 24 + h) * 60 + min) * 60 + s) * 1000 + ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use crate::model::{Answer, AskKind, Kind, ToolStatus};
    use crate::talk::Talk;
    use serde_json::json;

    fn claude(file: &str) -> Claude {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/claude");
        let past = Past::read(&dir.join(file)).unwrap();
        let mut c = Claude::new(None, true);
        c.remember(&past);
        c
    }

    fn said(c: &Claude) -> Vec<String> {
        let mine = |e: &crate::model::Entry| match &e.kind {
            Kind::User { text, .. } => Some(text.clone()),
            _ => None,
        };
        c.chat().thread.entries().iter().filter_map(mine).collect()
    }

    #[test]
    fn times_are_read() {
        assert_eq!(millis("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(millis("2026-12-28T10:11:12.345Z"), Some(1_798_452_672_345));
        assert_eq!(millis("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
        assert_eq!(millis("yesterday"), None);
    }

    #[test]
    fn only_the_users_own_words_are_theirs() {
        assert_eq!(said_by_user(" hi "), Some("hi".into()));
        let command = "<command-name>/compact</command-name>\n<command-args>short</command-args>";
        assert_eq!(said_by_user(command).as_deref(), Some("/compact short"));
        assert_eq!(said_by_user("<task-notification>x"), None);
        assert_eq!(said_by_user("[Request interrupted by user]"), None);
        let quoted = "what is <command-name>x</command-name>?";
        assert_eq!(said_by_user(quoted).as_deref(), Some(quoted));
    }

    /// A conversation whose last turn asks the user something, as the file has it after a program
    /// went on with it once and ended again.
    fn asked() -> Vec<Value> {
        let row = |id: &str, of: &str, kind: &str, message: Value| {
            json!({"type": kind, "uuid": id, "parentUuid": of, "message": message,
                "timestamp": "2026-12-31T04:30:00.000Z"})
        };
        let options = json!([{"label": "Euro", "description": "As now"}, {"label": "Both"}]);
        let questions = json!([{"header": "Currency", "question": "Which currency?",
            "multiSelect": false, "options": options}]);
        let call = json!({"type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion",
            "input": {"questions": questions}});
        let filled = json!({"id": "m2", "role": "assistant", "model": "<synthetic>",
            "stop_reason": "stop_sequence",
            "content": [{"type": "text", "text": "No response requested."}]});
        vec![
            row("a", "", "user", json!({"role": "user", "content": "Add a shop"})),
            row(
                "b",
                "a",
                "assistant",
                json!({"id": "m1", "role": "assistant",
                "model": "claude-opus-5-6", "content": [call]}),
            ),
            row("c", "b", "assistant", filled),
        ]
    }

    fn past(rows: &[Value]) -> Past {
        let text: Vec<String> = rows.iter().map(Value::to_string).collect();
        Past { rows: rows_of(&text.join("\n")), ..Past::default() }
    }

    /// WHEN the program ended with a question open THEN the chat asks it again, with its choices; the
    /// answer goes out as the user's words, and nothing the program filled in shows.
    #[test]
    fn a_question_from_before_can_still_be_answered() {
        let mut c = Claude::new(None, true);
        c.remember(&past(&asked()));
        let texts =
            c.chat().thread.entries().iter().filter(|e| matches!(e.kind, Kind::Text { .. }));
        assert_eq!(texts.count(), 0, "an answer nobody gave");
        let number = c.chat().asks[0].number;
        let AskKind::Questions(all) = &c.chat().asks[0].kind else { panic!("no question") };
        assert_eq!((all[0].text.as_str(), all[0].options.len()), ("Which currency?", 2));
        let mut talk = Talk::new(Box::new(c));
        talk.answer(number, Answer::Questions(vec![vec!["Euro".into()]]), 5);
        assert!(talk.chat().asks.is_empty());
        let [says] = talk.queue() else { panic!("no answer") };
        let says = &says.message.text;
        assert!(says.contains("Which currency?") && says.contains("My answer: Euro"), "{says}");
    }

    /// WHEN the user had answered, or went on without it THEN nothing is asked again.
    #[test]
    fn a_question_that_was_answered_is_none() {
        let mut rows = asked();
        let result = json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": "Euro"});
        rows[2] = json!({"type": "user", "uuid": "c", "parentUuid": "b",
            "message": {"role": "user", "content": [result]}});
        let mut c = Claude::new(None, true);
        c.remember(&past(&rows));
        assert!(c.chat().asks.is_empty());
    }

    #[test]
    fn a_conversation_comes_back_with_its_calls_and_its_subagent() {
        let c = claude("transcript-main.jsonl");
        assert_eq!(said(&c).len(), 7);
        assert_eq!(said(&c)[0], "[[agent]] first");
        let tools: Vec<_> = c
            .chat()
            .thread
            .entries()
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Tool(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!((tools.len(), tools[0].status), (1, ToolStatus::Done));
        assert_eq!(c.chat().tasks.len(), 1);
        assert_eq!(c.chat().running().0, 0);
        assert!(c.chat().thread.turns().iter().all(|t| t.outcome.is_some()));
    }

    #[test]
    fn a_message_sent_into_a_turn_is_not_lost() {
        let said = said(&claude("transcript-queue.jsonl"));
        assert!(said.contains(&"second message, sent during the tool".to_owned()), "{said:?}");
        assert!(!said.iter().any(|s| s.starts_with("[Request")));
    }

    #[test]
    fn a_branch_that_was_left_is_gone() {
        let said = said(&claude("transcript-two-processes.jsonl"));
        assert_eq!(said, ["[[agent]] go", "[[text]] from the first again"]);
    }

    #[test]
    fn a_summary_is_a_line_and_not_the_users_words() {
        let c = claude("transcript-compact.jsonl");
        assert!(c.chat().thread.entries().iter().any(|e| matches!(e.kind, Kind::Compacted { .. })));
        let said = said(&c);
        assert_eq!(said[..2], ["[[bash]] one", "[[text]] two"]);
        assert!(said[2].starts_with("/compact"), "{said:?}");
    }
}
