//! Which rows a transcript makes: a message, one bar per turn, what the agent did folded into
//! one line, its words. A turn that is over shows its answer; the way there is one click away.

use std::collections::{HashMap, HashSet};

use trunkr_core::diff_lines::DiffKind;

use crate::model::{Chat, Entry, Kind, Level, Outcome, Thread, ToolKind, ToolStatus};
use crate::tool::{count_words, verb};

/// What the reader opened and closed.
#[derive(Clone, Debug, Default)]
pub struct Folds {
    /// Turns opened or closed by hand.
    pub turns: HashMap<u64, bool>,
    /// Entries opened: a call's output, a thought, a long message; a run of calls by its first.
    pub open: HashSet<u64>,
}

impl Folds {
    pub fn toggle(&mut self, id: u64) {
        if !self.open.remove(&id) {
            self.open.insert(id);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// Older entries are not here.
    Cut,
    User(u64),
    /// A turn's bar. `folds`: there is something to open or close.
    Bar {
        turn: u64,
        folds: bool,
        open: bool,
    },
    Text(u64),
    /// A run of calls and thoughts in one line; its members follow as steps where it is open.
    Run {
        first: u64,
        last: u64,
        open: bool,
    },
    /// One call or thought on its own; `inside` a run that is open.
    Step {
        id: u64,
        inside: bool,
    },
    Notice(u64),
    Compacted(u64),
    /// The files a finished turn changed.
    Changes(u64),
}

impl Row {
    /// What a row is, whatever stands in it: the same row before and after a change.
    pub fn key(&self) -> (u8, u64) {
        match self {
            Row::Cut => (0, 0),
            Row::User(id) => (1, *id),
            Row::Bar { turn, .. } => (2, *turn),
            Row::Text(id) => (3, *id),
            Row::Run { first, .. } => (4, *first),
            Row::Step { id, .. } => (5, *id),
            Row::Notice(id) => (6, *id),
            Row::Compacted(id) => (7, *id),
            Row::Changes(turn) => (8, *turn),
        }
    }
}

/// The rows of `thread`. `bars`: with a bar for each turn (a subagent has one turn and none).
pub fn rows(thread: &Thread, folds: &Folds, bars: bool) -> Vec<Row> {
    let mut out = Vec::new();
    if thread.cut {
        out.push(Row::Cut);
    }
    let entries = thread.entries();
    let mut from = 0;
    while from < entries.len() {
        let turn = entries[from].turn;
        let len = entries[from..].iter().take_while(|e| e.turn == turn).count();
        turn_rows(thread, turn, &entries[from..from + len], folds, bars, &mut out);
        from += len;
    }
    out
}

fn turn_rows(
    thread: &Thread,
    id: u64,
    entries: &[Entry],
    folds: &Folds,
    bars: bool,
    out: &mut Vec<Row>,
) {
    let turn = thread.turn(id).filter(|_| bars);
    let over = turn.is_some_and(|t| t.outcome.is_some());
    // The answer: the texts after the last step.
    let work = |e: &Entry| matches!(e.kind, Kind::Tool(_) | Kind::Thought { .. });
    let answer = entries.iter().rposition(work).map_or(0, |i| i + 1);
    let hidden = |i: usize, e: &Entry| {
        i < answer
            && match &e.kind {
                Kind::Notice { level, .. } => *level == Level::Quiet,
                Kind::User { .. } | Kind::Compacted { .. } => false,
                _ => true,
            }
    };
    let has_work = entries.iter().enumerate().any(|(i, e)| hidden(i, e));
    // Without a word at the end the last words before it are the answer; a turn that was cut off
    // shows how far it came.
    let ends_in_words = entries[answer..].iter().any(|e| matches!(e.kind, Kind::Text { .. }));
    let done = turn.is_some_and(|t| t.outcome == Some(Outcome::Done));
    let open =
        !over || folds.turns.get(&id).copied().unwrap_or(!has_work || !ends_in_words || !done);
    let mut bar = turn.is_some() && (has_work || !over || !done);
    // The bar stands under the message that began the turn.
    let begins = matches!(entries.first().map(|e| &e.kind), Some(Kind::User { .. }));
    let push_bar =
        |out: &mut Vec<Row>| out.push(Row::Bar { turn: id, folds: over && has_work, open });
    if bar && !begins {
        push_bar(out);
        bar = false;
    }
    let mut run: Vec<&Entry> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if !open && hidden(i, e) {
            continue;
        }
        if !alone(e) {
            run.push(e);
            continue;
        }
        flush(&mut run, folds, out);
        match &e.kind {
            Kind::User { .. } => out.push(Row::User(e.id)),
            Kind::Text { text, .. } if text.trim().is_empty() => {}
            Kind::Text { .. } => out.push(Row::Text(e.id)),
            Kind::Notice { .. } => out.push(Row::Notice(e.id)),
            Kind::Compacted { .. } => out.push(Row::Compacted(e.id)),
            Kind::Tool(_) | Kind::Thought { .. } => {
                out.push(Row::Step { id: e.id, inside: false });
            }
        }
        if bar && i == 0 {
            push_bar(out);
            bar = false;
        }
    }
    flush(&mut run, folds, out);
    if over && entries.iter().any(changes) {
        out.push(Row::Changes(id));
    }
}

fn changes(e: &Entry) -> bool {
    matches!(&e.kind, Kind::Tool(t) if t.status == ToolStatus::Done && !t.changes.is_empty())
}

/// Whether an entry stands by itself: words, a change with its lines, a subagent.
fn alone(e: &Entry) -> bool {
    match &e.kind {
        Kind::Tool(t) => matches!(t.kind, ToolKind::Edit | ToolKind::Agent),
        Kind::Thought { .. } => false,
        _ => true,
    }
}

fn flush(run: &mut Vec<&Entry>, folds: &Folds, out: &mut Vec<Row>) {
    let entries = std::mem::take(run);
    // A thought of which nothing is known is no step.
    let shows = |e: &&&Entry| match &e.kind {
        Kind::Thought { text, open, ms } => *open || ms.is_some() || !text.trim().is_empty(),
        _ => true,
    };
    let entries: Vec<&Entry> = entries.iter().filter(shows).copied().collect();
    match entries.as_slice() {
        [] => {}
        [one] => out.push(Row::Step { id: one.id, inside: false }),
        [first, .., last] => {
            let open = folds.open.contains(&first.id);
            out.push(Row::Run { first: first.id, last: last.id, open });
            if open {
                out.extend(entries.iter().map(|e| Row::Step { id: e.id, inside: true }));
            }
        }
    }
}

/// A run of steps in words, and how many of them failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunWords {
    pub text: String,
    pub failed: usize,
    pub runs: bool,
}

/// What the run from `first` to `last` did: `Read 3 files, ran 2 commands`, each kind in the order
/// it was first used. While one of its calls runs, that one.
pub fn run_words(thread: &Thread, first: u64, last: u64) -> RunWords {
    let entries = thread.entries();
    let from = entries.partition_point(|e| e.id < first);
    let to = entries.partition_point(|e| e.id <= last);
    let mut kinds: Vec<(ToolKind, usize)> = Vec::new();
    let (mut failed, mut current, mut thought) = (0, None, None);
    for e in &entries[from..to] {
        match &e.kind {
            Kind::Tool(t) => {
                match kinds.iter_mut().find(|(k, _)| *k == t.kind) {
                    Some((_, n)) => *n += 1,
                    None => kinds.push((t.kind, 1)),
                }
                failed += usize::from(t.status == ToolStatus::Failed);
                if t.status == ToolStatus::Running {
                    current = Some(t);
                }
            }
            Kind::Thought { ms, .. } => thought = Some(thought.unwrap_or(0) + ms.unwrap_or(0)),
            _ => {}
        }
    }
    if let Some(t) = current {
        let text = format!("{} {}", verb(t.kind, true), t.title);
        return RunWords { text, failed, runs: true };
    }
    let mut words: Vec<String> =
        kinds.iter().map(|(kind, n)| count_words(*kind, *n, false)).collect();
    for w in words.iter_mut().skip(1) {
        // One sentence: only its first word is a capital.
        if let Some(c) = w.get(..1).map(str::to_lowercase) {
            w.replace_range(..1, &c);
        }
    }
    if words.is_empty() {
        words.push(thought_words(thought.filter(|ms| *ms > 0)));
    }
    RunWords { text: words.join(", "), failed, runs: false }
}

pub fn thought_words(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => format!("Thought for {}", time_words(ms.max(1000))),
        None => "Thought".to_owned(),
    }
}

/// `4s`, `1:04`, `1:02:03`.
pub fn time_words(ms: u64) -> String {
    let s = ms / 1000;
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}:{s:02}"),
        (h, m, s) => format!("{h}:{m:02}:{s:02}"),
    }
}

/// One changed file of a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

/// The files turn `turn` changed, those its subagents changed too, in the order they were first
/// touched. The numbers add up what each edit said.
pub fn changed(chat: &Chat, turn: u64) -> Vec<Changed> {
    let mut out: Vec<Changed> = Vec::new();
    let mut take = |e: &Entry| {
        let Kind::Tool(t) = &e.kind else { return };
        for c in t.changes.iter().filter(|_| t.status == ToolStatus::Done) {
            match out.iter_mut().find(|o| o.path == c.path) {
                Some(o) => {
                    o.added += c.added;
                    o.removed += c.removed;
                }
                None => {
                    out.push(Changed { path: c.path.clone(), added: c.added, removed: c.removed })
                }
            }
        }
    };
    for e in chat.thread.entries().iter().filter(|e| e.turn == turn) {
        take(e);
        if let Kind::Tool(t) = &e.kind
            && t.kind == ToolKind::Agent
            && let Some(task) = chat.task_of_tool(&t.id)
        {
            task.thread.entries().iter().for_each(&mut take);
        }
    }
    out
}

/// The entries whose words hold `find` (lower case), in order.
pub fn matches(thread: &Thread, find: &str) -> Vec<u64> {
    let find = find.to_lowercase();
    if find.is_empty() {
        return Vec::new();
    }
    let has = |text: &str| text.to_lowercase().contains(&find);
    let hit = |e: &&Entry| match &e.kind {
        Kind::User { text, .. }
        | Kind::Text { text, .. }
        | Kind::Thought { text, .. }
        | Kind::Notice { text, .. } => has(text),
        Kind::Tool(t) => {
            let lines = t.changes.iter().flat_map(|c| &c.lines);
            let mut lines = lines.filter(|l| l.kind != DiffKind::Hunk);
            has(&t.title) || has(&t.detail) || has(&t.output) || lines.any(|l| has(&l.text))
        }
        Kind::Compacted { .. } => false,
    };
    thread.entries().iter().filter(hit).map(|e| e.id).collect()
}

/// The last `lines` lines of the conversation as plain text, for another agent to read.
pub fn tail(chat: &Chat, lines: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    for e in chat.thread.entries().iter().rev() {
        let text = match &e.kind {
            Kind::User { text, .. } => format!("> {text}"),
            Kind::Text { text, .. } | Kind::Notice { text, .. } => text.clone(),
            Kind::Tool(t) => format!("[{} {}]", verb(t.kind, false), t.title),
            _ => continue,
        };
        out.extend(text.lines().rev().map(str::to_owned));
        if out.len() >= lines {
            break;
        }
    }
    out.truncate(lines);
    out.reverse();
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Sent, Tool};

    fn tool(id: &str, kind: ToolKind, status: ToolStatus) -> Kind {
        Kind::Tool(Tool { kind, status, title: id.into(), ..Tool::new(id, "x") })
    }

    fn user() -> Kind {
        Kind::User { text: "hi".into(), images: 0, sent: Sent::Read }
    }

    fn says(text: &str) -> Kind {
        Kind::Text { text: text.into(), open: false }
    }

    fn worked() -> Thread {
        let mut t = Thread::default();
        t.begin(Some(0));
        t.push(None, "", user());
        t.push(None, "", says("I look."));
        t.push(None, "", tool("a", ToolKind::Read, ToolStatus::Done));
        t.push(None, "", tool("b", ToolKind::Read, ToolStatus::Failed));
        t.push(None, "", tool("c", ToolKind::Shell, ToolStatus::Done));
        t.push(None, "", says("Done."));
        t
    }

    #[test]
    fn a_turn_that_runs_shows_its_steps_in_one_line() {
        let t = worked();
        let bar = Row::Bar { turn: 1, folds: false, open: true };
        let run = Row::Run { first: 3, last: 5, open: false };
        assert_eq!(
            rows(&t, &Folds::default(), true),
            [Row::User(1), bar, Row::Text(2), run, Row::Text(6)]
        );
        let words = run_words(&t, 3, 5);
        assert_eq!((words.text.as_str(), words.failed), ("Read 2 files, ran 1 command", 1));
    }

    #[test]
    fn a_turn_that_is_over_folds_to_its_answer_and_opens_again() {
        let mut t = worked();
        t.end(Some(9), Outcome::Done);
        let bar = |open| Row::Bar { turn: 1, folds: true, open };
        let mut folds = Folds::default();
        assert_eq!(rows(&t, &folds, true), [Row::User(1), bar(false), Row::Text(6)]);
        folds.turns.insert(1, true);
        folds.toggle(3);
        let rows = rows(&t, &folds, true);
        assert_eq!(rows[1], bar(true));
        assert!(rows.contains(&Row::Step { id: 4, inside: true }));
    }

    #[test]
    fn a_turn_that_was_stopped_stays_open() {
        let mut t = worked();
        t.end(Some(9), Outcome::Stopped);
        assert!(rows(&t, &Folds::default(), true).contains(&Row::Text(2)));
    }

    #[test]
    fn a_plain_answer_has_no_bar() {
        let mut t = Thread::default();
        t.begin(None);
        t.push(None, "", user());
        t.push(None, "", says("Hello."));
        t.end(None, Outcome::Done);
        assert_eq!(rows(&t, &Folds::default(), true), [Row::User(1), Row::Text(2)]);
    }

    #[test]
    fn times_read_short() {
        assert_eq!(time_words(4_200), "4s");
        assert_eq!(time_words(64_000), "1:04");
        assert_eq!(time_words(3_723_000), "1:02:03");
    }
}
