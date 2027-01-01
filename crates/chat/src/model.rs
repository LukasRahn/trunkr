//! What a conversation holds: its entries by turn, the subagents and commands beside it, what
//! waits for the user, and what can be switched. Every engine builds the same one.

use std::collections::HashMap;

use trunkr_core::diff_lines::DiffLine;

use crate::flow::Flow;
use crate::picture::{MAX_ALL, Picture};

/// At most this many entries in one transcript; the oldest go first.
pub const MAX_ENTRIES: usize = 4000;
/// At most this many bytes of text in one transcript; the oldest go first, the newest stays.
pub const MAX_BYTES: usize = 24 * 1024 * 1024;
/// At most this many bytes of one text (an answer, a command); the rest is cut.
pub const MAX_TEXT: usize = 256 * 1024;
/// At most this many bytes of a tool's output: its beginning and its end.
pub const MAX_OUTPUT: usize = 64 * 1024;
/// At most this many bytes of a text drawn on one line, of its first line only.
pub const MAX_LINE: usize = 1024;
/// A longer id is refused whole: cut, it would name something else.
pub const MAX_ID: usize = 512;
/// At most this many subagents and commands; the oldest that ended go first.
pub const MAX_TASKS: usize = 256;
/// At most this many questions wait for the user; one more is refused.
pub const MAX_ASKS: usize = 32;
/// At most this many rows of one diff; a longer one says that it is cut.
pub const MAX_DIFF: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Shell,
    Edit,
    Read,
    Search,
    Web,
    Agent,
    /// A script that sets several agents to work.
    Flow,
    Skill,
    Mcp,
    Todo,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
    /// The turn was stopped before it ended, or the user said no.
    Stopped,
}

/// What becomes of a file beside the lines that change in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fate {
    #[default]
    Stays,
    /// All of it is written anew, whatever stood there.
    Written,
    Deleted,
}

/// One file a tool changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// Where the file goes, if it is moved.
    pub moved_to: Option<String>,
    pub fate: Fate,
    /// What its diff says beside the lines, as it says it: another mode, say.
    pub beside: Vec<String>,
    pub lines: Vec<DiffLine>,
    pub added: usize,
    pub removed: usize,
    /// Not all of it is here: past [`MAX_DIFF`] rows, a row or a name too long, files left out.
    pub cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    /// The agent's id for the call.
    pub id: String,
    pub kind: ToolKind,
    /// The tool as the agent names it.
    pub name: String,
    /// What it acts on, one line: the command, the file, the words searched for.
    pub title: String,
    /// The whole of it where `title` is a part (a command of several lines), or the agent's words
    /// for the call.
    pub detail: String,
    pub note: Option<String>,
    pub status: ToolStatus,
    pub output: String,
    pub output_cut: bool,
    pub exit: Option<i32>,
    pub changes: Vec<FileChange>,
    /// What it showed the agent.
    pub pictures: Vec<Picture>,
}

impl Tool {
    pub fn new(id: &str, name: &str) -> Tool {
        Tool {
            id: id.to_owned(),
            kind: ToolKind::Other,
            name: line(name),
            title: String::new(),
            detail: String::new(),
            note: None,
            status: ToolStatus::Running,
            output: String::new(),
            output_cut: false,
            exit: None,
            changes: Vec::new(),
            pictures: Vec::new(),
        }
    }

    pub fn set_output(&mut self, text: &str) {
        (self.output, self.output_cut) = ends(text, MAX_OUTPUT);
    }
}

/// Where a message of the user's stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Written to the agent, which has not said that it read it.
    Waiting,
    Read,
    /// Stopped before the agent read it.
    Unread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Said in passing: a quiet line.
    Quiet,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    User {
        text: String,
        images: Vec<Picture>,
        sent: Sent,
    },
    /// The agent's words. `open`: more of them may come.
    Text {
        text: String,
        open: bool,
    },
    Thought {
        text: String,
        open: bool,
        ms: Option<u64>,
    },
    Tool(Tool),
    Notice {
        text: String,
        level: Level,
    },
    /// The conversation was summarised; tokens before and after.
    Compacted {
        before: Option<u64>,
        after: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Counted up, never used twice in one transcript.
    pub id: u64,
    pub turn: u64,
    /// Unix ms; `None` where nobody said.
    pub at: Option<u64>,
    /// The agent's id for the message it belongs to.
    pub key: String,
    pub kind: Kind,
}

impl Entry {
    pub fn pictures(&self) -> &[Picture] {
        match &self.kind {
            Kind::User { images, .. } => images,
            Kind::Tool(tool) => &tool.pictures,
            _ => &[],
        }
    }

    fn shots(&self) -> usize {
        self.pictures().iter().map(Picture::size).sum()
    }

    fn size(&self) -> usize {
        match &self.kind {
            Kind::User { text, .. }
            | Kind::Text { text, .. }
            | Kind::Thought { text, .. }
            | Kind::Notice { text, .. } => text.len(),
            Kind::Tool(tool) => {
                let changes = tool.changes.iter().flat_map(|c| &c.lines);
                tool.output.len()
                    + tool.detail.len()
                    + changes.map(|l| l.text.len() + 16).sum::<usize>()
            }
            Kind::Compacted { .. } => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub id: u64,
    pub started: Option<u64>,
    pub ended: Option<u64>,
    /// `None` while it runs.
    pub outcome: Option<Outcome>,
    /// How long it stood still for an answer of the user's, in ms.
    pub waited: u64,
}

/// One transcript: the main agent's, or a subagent's.
#[derive(Clone, Debug, Default)]
pub struct Thread {
    entries: Vec<Entry>,
    turns: Vec<Turn>,
    bytes: usize,
    /// The bytes of all its pictures.
    shots: usize,
    next: u64,
    /// The entry of each tool call.
    tools: HashMap<String, u64>,
    /// Older entries went ([`MAX_ENTRIES`], [`MAX_BYTES`]) or were not read.
    pub cut: bool,
}

impl Thread {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    pub fn turn(&self, id: u64) -> Option<&Turn> {
        self.turns.binary_search_by_key(&id, |t| t.id).ok().map(|i| &self.turns[i])
    }

    /// The turn that runs.
    pub fn open_turn(&self) -> Option<&Turn> {
        self.turns.last().filter(|t| t.outcome.is_none())
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.entries.binary_search_by_key(&id, |e| e.id).ok()
    }

    pub fn entry(&self, id: u64) -> Option<&Entry> {
        self.index(id).map(|i| &self.entries[i])
    }

    pub fn tool(&self, id: &str) -> Option<&Tool> {
        match &self.entry(*self.tools.get(id)?)?.kind {
            Kind::Tool(tool) => Some(tool),
            _ => None,
        }
    }

    pub fn begin(&mut self, at: Option<u64>) {
        if self.open_turn().is_none() {
            let id = self.turns.last().map_or(1, |t| t.id + 1);
            self.turns.push(Turn { id, started: at, ended: None, outcome: None, waited: 0 });
        }
    }

    /// Ends the turn that runs; what it left running did not finish.
    pub fn end(&mut self, at: Option<u64>, outcome: Outcome) {
        self.settle();
        for entry in self.entries.iter_mut().rev() {
            if self.turns.last().is_none_or(|t| t.id != entry.turn) {
                break;
            }
            if let Kind::Tool(tool) = &mut entry.kind
                && tool.status == ToolStatus::Running
            {
                tool.status = ToolStatus::Stopped;
            }
        }
        if let Some(turn) = self.turns.last_mut().filter(|t| t.outcome.is_none()) {
            turn.ended = at;
            turn.outcome = Some(outcome);
        }
    }

    /// The last turn stood still for `ms`, for an answer.
    pub fn waited(&mut self, ms: u64) {
        if let Some(turn) = self.turns.last_mut() {
            turn.waited += ms;
        }
    }

    /// Nothing more comes for the texts that were still being written.
    pub fn settle(&mut self) {
        for entry in self.entries.iter_mut().rev().take(64) {
            if let Kind::Text { open, .. } | Kind::Thought { open, .. } = &mut entry.kind {
                *open = false;
            }
        }
    }

    pub fn push(&mut self, at: Option<u64>, key: &str, kind: Kind) -> u64 {
        self.next += 1;
        let id = self.next;
        if let Kind::Tool(tool) = &kind {
            self.tools.insert(tool.id.clone(), id);
        }
        let turn = self.turns.last().map_or(0, |t| t.id);
        let entry = Entry { id, turn, at, key: key.to_owned(), kind };
        self.bytes += entry.size();
        self.shots += entry.shots();
        self.entries.push(entry);
        self.trim();
        id
    }

    /// Changes entry `id` in place.
    pub fn edit(&mut self, id: u64, change: impl FnOnce(&mut Entry)) {
        let Some(i) = self.index(id) else { return };
        let (before, shots) = (self.entries[i].size(), self.entries[i].shots());
        change(&mut self.entries[i]);
        self.bytes = (self.bytes + self.entries[i].size()).saturating_sub(before);
        self.shots = (self.shots + self.entries[i].shots()).saturating_sub(shots);
        self.trim();
    }

    pub fn edit_tool(&mut self, id: &str, change: impl FnOnce(&mut Tool)) -> bool {
        let Some(&entry) = self.tools.get(id) else { return false };
        self.edit(entry, |e| {
            if let Kind::Tool(tool) = &mut e.kind {
                change(tool);
            }
        });
        true
    }

    /// Takes entry `id` out again.
    pub fn remove(&mut self, id: u64) -> Option<Entry> {
        let entry = self.entries.remove(self.index(id)?);
        self.bytes = self.bytes.saturating_sub(entry.size());
        self.shots = self.shots.saturating_sub(entry.shots());
        Some(entry)
    }

    /// The last entry of message `key` that is still being written and that `fits`.
    pub fn open_entry(&self, key: &str, fits: impl Fn(&Kind) -> bool) -> Option<u64> {
        let written = |e: &&Entry| {
            let open = matches!(e.kind, Kind::Text { open: true, .. })
                || matches!(e.kind, Kind::Thought { open: true, .. });
            open && e.key == key && fits(&e.kind)
        };
        // The first of them: a message's finished blocks come in the order they were begun.
        self.entries.iter().rev().take(64).filter(written).last().map(|e| e.id)
    }

    /// Lets the oldest pictures go once there are too many; the newest message keeps its own.
    fn trim_pictures(&mut self) {
        if self.shots <= MAX_ALL {
            return;
        }
        let newest = self.entries.len().saturating_sub(1);
        for entry in &mut self.entries[..newest] {
            let had = entry.shots();
            if let Kind::User { images: all, .. } | Kind::Tool(Tool { pictures: all, .. }) =
                &mut entry.kind
            {
                all.iter_mut().for_each(Picture::let_go);
            }
            self.shots = self.shots.saturating_sub(had);
            // In steps, as the entries.
            if self.shots <= MAX_ALL / 4 * 3 {
                return;
            }
        }
    }

    fn trim(&mut self) {
        self.trim_pictures();
        let mut drop = 0;
        while drop + 1 < self.entries.len()
            && (self.entries.len() - drop > MAX_ENTRIES || self.bytes > MAX_BYTES)
        {
            self.bytes = self.bytes.saturating_sub(self.entries[drop].size());
            drop += 1;
        }
        if drop == 0 {
            return;
        }
        // In steps: one at a time would move the whole list with every new entry.
        let drop = (drop + MAX_ENTRIES / 16).min(self.entries.len() - 1);
        for entry in self.entries.drain(..drop) {
            if let Kind::Tool(tool) = &entry.kind {
                self.tools.remove(&tool.id);
            }
        }
        self.bytes = self.entries.iter().map(Entry::size).sum();
        self.shots = self.entries.iter().map(Entry::shots).sum();
        self.cut = true;
        let first = self.entries.first().map_or(0, |e| e.turn);
        self.turns.retain(|t| t.id >= first);
    }

    pub fn clear(&mut self) {
        let next = self.next;
        let turn = self.turns.last().map(|t| t.id);
        *self = Thread { next, ..Thread::default() };
        // A turn's number is never used twice either: the view keeps what is folded by it.
        if let Some(id) = turn {
            let outcome = Some(Outcome::Done);
            self.turns.push(Turn { id, started: None, ended: None, outcome, waited: 0 });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    Agent,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Running,
    /// Asked to stop, not ended yet.
    Stopping,
    Done,
    Failed,
    Stopped,
}

impl TaskStatus {
    pub fn runs(self) -> bool {
        matches!(self, TaskStatus::Running | TaskStatus::Stopping)
    }
}

/// A subagent, or a command that runs beside the conversation.
#[derive(Clone, Debug)]
pub struct Task {
    pub id: String,
    /// The call that started it.
    pub tool: Option<String>,
    /// The subagent whose call that was; `None` for the main agent's.
    pub parent: Option<String>,
    pub kind: TaskKind,
    pub title: String,
    /// What kind of subagent it is, as the agent names it.
    pub role: Option<String>,
    pub status: TaskStatus,
    /// It goes on while the main agent does something else.
    pub background: bool,
    /// What it does right now, in the agent's words.
    pub now: String,
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub tokens: Option<u64>,
    pub calls: Option<u64>,
    /// The agents it set to work, where it is a workflow.
    pub flow: Option<Flow>,
    /// The workflow whose agent it is.
    pub step_of: Option<String>,
    /// A subagent's own transcript.
    pub thread: Thread,
    /// A command's output so far.
    pub output: String,
    pub output_cut: bool,
    /// What it brought back.
    pub result: Option<String>,
}

impl Task {
    /// Whether the list names it: a command the agent itself waits for is only a row above.
    pub fn listed(&self) -> bool {
        self.step_of.is_none() && (self.kind == TaskKind::Agent || self.background)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Todo {
    pub id: String,
    pub text: String,
    pub state: TodoState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoState {
    Open,
    Doing,
    Done,
}

/// One answer a permission offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// What it allows beyond this once, in full.
    pub about: Option<String>,
    pub allows: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub header: String,
    pub text: String,
    pub multi: bool,
    /// Label and description.
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskKind {
    Permission {
        kind: ToolKind,
        /// What is asked, in a few words.
        title: String,
        /// Exactly what would run or be opened; never cut.
        what: String,
        /// Why the agent has to ask.
        reason: Option<String>,
        changes: Vec<FileChange>,
        choices: Vec<Choice>,
        /// The answer to a no can carry words for the agent.
        words: bool,
    },
    Questions(Vec<Question>),
    /// A plan to approve, Markdown, with the modes it can go on in.
    Plan {
        text: String,
        choices: Vec<Choice>,
    },
    /// The agent wants a sign-in first.
    SignIn {
        choices: Vec<Choice>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// This conversation's number for it, never used twice.
    pub number: u64,
    /// The subagent that asks.
    pub task: Option<String>,
    pub kind: AskKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// One of the choices offered, with the user's words.
    Choice { id: String, words: String },
    /// For each question the labels picked, or the user's own words; empty: skipped.
    Questions(Vec<Vec<String>>),
    /// Not answered: the agent hears that the user did not want to.
    Dismiss,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// What it is asked for by.
    pub id: String,
    /// The model that is meant by it now.
    pub resolved: String,
    pub name: String,
    pub about: String,
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub id: String,
    pub name: String,
    pub about: String,
    /// Nothing is asked any more.
    pub full: bool,
    /// Only an agent that was started with it can be in it.
    pub restarts: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    pub about: String,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Ready,
    Working,
    /// The agent is gone; why.
    Ended(String),
}

/// What the one live line says while the agent works.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Live {
    #[default]
    Thinking,
    Writing,
    Compacting,
    Stopping,
    /// The service refused; it is asked again.
    Retry {
        why: String,
        attempt: u64,
        of: u64,
        at: u64,
    },
}

/// The plan's limit stopped the agent; Unix ms of when it goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    pub until: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub phase: Phase,
    pub live: Live,
    pub thread: Thread,
    pub tasks: Vec<Task>,
    pub todos: Vec<Todo>,
    pub asks: Vec<Ask>,
    pub session: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub models: Vec<Model>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub modes: Vec<Mode>,
    pub mode: Option<String>,
    pub commands: Vec<Command>,
    /// Tokens in the context window, and its size.
    pub context: Option<(u64, u64)>,
    pub limit: Option<Limit>,
    pub signed_out: bool,
    /// The plan's use in percent: 5 hours, 7 days.
    pub plan: (Option<u8>, Option<u8>),
    /// When each of the two begins anew, Unix ms.
    pub resets: (Option<u64>, Option<u64>),
    /// Counted up with every change, so a view knows when to draw.
    pub revision: u64,
    pub(crate) last_ask: u64,
}

impl Default for Chat {
    fn default() -> Chat {
        Chat {
            phase: Phase::Starting,
            live: Live::default(),
            thread: Thread::default(),
            tasks: Vec::new(),
            todos: Vec::new(),
            asks: Vec::new(),
            session: None,
            title: None,
            cwd: None,
            models: Vec::new(),
            model: None,
            effort: None,
            modes: Vec::new(),
            mode: None,
            commands: Vec::new(),
            context: None,
            limit: None,
            signed_out: false,
            plan: (None, None),
            resets: (None, None),
            revision: 0,
            last_ask: 0,
        }
    }
}

impl Chat {
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn task_mut(&mut self, id: &str) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    pub fn task_of_tool(&self, tool: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.tool.as_deref() == Some(tool))
    }

    /// The transcript of subagent `task`, or the main one.
    pub fn thread_of(&self, task: Option<&str>) -> Option<&Thread> {
        match task {
            None => Some(&self.thread),
            Some(id) => self.task(id).map(|t| &t.thread),
        }
    }

    pub fn thread_mut(&mut self, task: Option<&str>) -> Option<&mut Thread> {
        match task {
            None => Some(&mut self.thread),
            Some(id) => self.task_mut(id).map(|t| &mut t.thread),
        }
    }

    pub fn add_task(&mut self, task: Task) {
        if self.tasks.len() >= MAX_TASKS
            && let Some(old) = self.tasks.iter().position(|t| !t.status.runs())
        {
            self.tasks.remove(old);
        }
        self.tasks.push(task);
    }

    /// The subagents and commands to list that run: how many of each.
    pub fn running(&self) -> (usize, usize) {
        let runs = |kind| {
            let of = |t: &&Task| t.listed() && t.status.runs() && t.kind == kind;
            self.tasks.iter().filter(of).count()
        };
        (runs(TaskKind::Agent), runs(TaskKind::Command))
    }

    /// The subagents and commands of now, and those before: now is what runs and what ended since
    /// the user's last message. So each message counts anew, and the numbers of a long
    /// conversation never add up.
    pub fn now_and_before(&self) -> (Vec<&Task>, Vec<&Task>) {
        let own = |e: &&Entry| matches!(e.kind, Kind::User { sent: Sent::Read, .. });
        let since = self.thread.entries().iter().rev().find(own).and_then(|e| e.at);
        let counts = |t: &&Task| t.status.runs() || t.ended.is_some_and(|at| Some(at) >= since);
        self.tasks.iter().filter(|t| t.listed()).partition(counts)
    }

    pub fn notice(&mut self, at: Option<u64>, text: &str, level: Level) {
        self.thread.push(at, "", Kind::Notice { text: cut(text), level });
    }

    /// Puts a question up and returns its number; `None` past [`MAX_ASKS`].
    pub fn ask(&mut self, task: Option<String>, kind: AskKind) -> Option<u64> {
        if self.asks.len() >= MAX_ASKS {
            return None;
        }
        self.last_ask += 1;
        self.asks.push(Ask { number: self.last_ask, task, kind });
        Some(self.last_ask)
    }

    /// The model in use, as the picker names it.
    pub fn model_now(&self) -> Option<&Model> {
        let now = self.model.as_deref()?;
        let named = |m: &&Model| m.id == now || m.resolved == now;
        // "Default" says less than the name of the model behind it.
        let named: Vec<&Model> = self.models.iter().filter(named).collect();
        named.iter().find(|m| m.id != "default").or(named.first()).copied()
    }

    pub fn working(&self) -> bool {
        self.phase == Phase::Working
    }

    /// The agent is gone: nothing of it runs any more, and nobody can take an answer.
    pub fn over(&mut self, at: Option<u64>, why: &str) {
        if matches!(self.phase, Phase::Ended(_)) {
            return;
        }
        if self.thread.open_turn().is_some() {
            self.thread.end(at, Outcome::Failed);
        }
        self.asks.clear();
        for task in self.tasks.iter_mut().filter(|t| t.status.runs()) {
            task.status = TaskStatus::Stopped;
            task.ended = at;
            task.thread.end(at, Outcome::Stopped);
        }
        self.phase = Phase::Ended(line(why));
    }
}

/// `text` up to [`MAX_TEXT`] bytes.
pub fn cut(text: &str) -> String {
    prefix(text, MAX_TEXT).to_owned()
}

/// The first line of `text`, at most [`MAX_LINE`] bytes, with nothing in it that hides or turns
/// around what is drawn.
pub fn line(text: &str) -> String {
    let first = text.trim_start().lines().next().unwrap_or_default().trim_end();
    trunkr_core::sftp::visible_name(prefix(first, MAX_LINE))
}

/// The longest beginning of `text` within `max` bytes that ends between two characters.
pub fn prefix(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `text` within `max` bytes: its beginning and its end, with a line between them that says so.
/// Whether something was left out.
pub fn ends(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let head = prefix(text, max / 2);
    let mut from = text.len() - max / 2;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    (format!("{head}\n…\n{}", &text[from..]), true)
}

/// An id of the agent's as it may be kept.
pub fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str, open: bool) -> Kind {
        Kind::Text { text: text.into(), open }
    }

    /// WHEN a conversation set subagents to work again and again THEN only those of now count: what
    /// runs, and what ended since the user's last message that the agent read.
    #[test]
    fn subagents_count_anew_with_each_message() {
        let mut chat = Chat::default();
        let says = |chat: &mut Chat, at, sent| {
            let kind = Kind::User { text: "x".into(), images: Vec::new(), sent };
            chat.thread.push(Some(at), "", kind);
        };
        let starts = |chat: &mut Chat, id: &str, at| {
            chat.add_task(Task {
                id: id.into(),
                tool: None,
                parent: None,
                kind: TaskKind::Agent,
                title: id.into(),
                role: None,
                status: TaskStatus::Running,
                background: true,
                now: String::new(),
                started: Some(at),
                ended: None,
                tokens: None,
                calls: None,
                flow: None,
                step_of: None,
                thread: Thread::default(),
                output: String::new(),
                output_cut: false,
                result: None,
            });
        };
        let ends = |chat: &mut Chat, id: &str, at| {
            let task = chat.task_mut(id).unwrap();
            (task.status, task.ended) = (TaskStatus::Done, Some(at));
        };
        let counts = |chat: &Chat| {
            let (now, before) = chat.now_and_before();
            (now.len(), before.len())
        };
        says(&mut chat, 10, Sent::Read);
        ["a", "b", "c"].iter().for_each(|id| starts(&mut chat, id, 20));
        ends(&mut chat, "a", 30);
        ends(&mut chat, "b", 30);
        assert_eq!(counts(&chat), (3, 0));
        // One that still runs stays, and one that waits to be read changes nothing yet.
        says(&mut chat, 40, Sent::Waiting);
        assert_eq!(counts(&chat), (3, 0));
        says(&mut chat, 41, Sent::Read);
        assert_eq!(counts(&chat), (1, 2));
        ["d", "e", "f"].iter().for_each(|id| starts(&mut chat, id, 50));
        assert_eq!(counts(&chat), (4, 2));
        ["c", "d", "e", "f"].iter().for_each(|id| ends(&mut chat, id, 60));
        assert_eq!(counts(&chat), (4, 2));
        says(&mut chat, 70, Sent::Read);
        assert_eq!(counts(&chat), (0, 6));
    }

    #[test]
    fn a_turn_ends_what_it_left_running() {
        let mut t = Thread::default();
        t.begin(Some(1));
        t.push(None, "", Kind::Tool(Tool::new("a", "Bash")));
        t.push(None, "m", text("hal", true));
        t.end(Some(5), Outcome::Stopped);
        assert_eq!(t.tool("a").unwrap().status, ToolStatus::Stopped);
        assert_eq!(t.entries()[1].kind, text("hal", false));
        assert!(t.open_turn().is_none());
        assert_eq!(t.turn(1).unwrap().outcome, Some(Outcome::Stopped));
    }

    #[test]
    fn a_transcript_stays_within_its_bounds_and_says_so() {
        let mut t = Thread::default();
        t.begin(None);
        for i in 0..MAX_ENTRIES + 10 {
            t.push(None, "", Kind::Tool(Tool::new(&i.to_string(), "Read")));
        }
        assert!(t.cut && t.entries().len() <= MAX_ENTRIES);
        assert!(t.tool("0").is_none(), "a dropped call is no longer found");
        let last = (MAX_ENTRIES + 9).to_string();
        assert_eq!(t.tool(&last).unwrap().id, last);
    }

    #[test]
    fn long_output_keeps_both_ends() {
        let long = format!("start{}end", "ä".repeat(MAX_OUTPUT));
        let (kept, was_cut) = ends(&long, MAX_OUTPUT);
        assert!(was_cut && kept.starts_with("start") && kept.ends_with("end"));
        assert!(kept.len() < MAX_OUTPUT + 16);
    }

    #[test]
    fn what_ends_leaves_nothing_running_and_nothing_to_answer() {
        let mut chat = Chat::default();
        chat.thread.begin(None);
        chat.ask(None, AskKind::Questions(Vec::new())).unwrap();
        chat.over(None, "exited with code 1: boom\nmore");
        assert!(chat.asks.is_empty() && chat.thread.open_turn().is_none());
        assert_eq!(chat.phase, Phase::Ended("exited with code 1: boom".into()));
    }
}
