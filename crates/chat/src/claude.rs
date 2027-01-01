//! Claude Code without its terminal: `claude` with `stream-json` both ways and its permission
//! questions on the same pipe. One JSON object per line; what is no message of ours to read is
//! passed over, and a request nobody here knows is refused, never left open: the turn would hang.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use trunkr_core::sftp::visible_name;

use crate::engine::{Engine, Message, new_id};
use crate::flow::{Flow, StepState};
use crate::history::Past;
use crate::model::*;
use crate::page;
use crate::picture::{self, Picture};
use crate::tool;

/// Longer than this, a request is refused: nobody could read what is asked.
const MAX_ASK: usize = 512 * 1024;
/// At most this many commands and models of its lists.
const MAX_LIST: usize = 1024;

/// What a request of ours was for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Initialize,
    /// The model before.
    Model(Option<String>),
    Mode(Option<String>),
    Effort(Option<String>),
    /// What of the settings counts now.
    Applied,
    Context,
    Title,
    Stop(String),
    Output(String),
    Interrupt,
}

/// A `can_use_tool` that waits.
#[derive(Clone, Debug)]
struct Open {
    number: u64,
    request: String,
    input: Value,
    suggestions: Vec<Value>,
}

pub struct Claude {
    chat: Chat,
    now: u64,
    out: Vec<String>,
    next: u64,
    /// How often a command's output was asked for.
    looks: u64,
    calls: HashMap<String, Call>,
    open: Vec<Open>,
    /// The question that stood open when the last program in this conversation ended.
    before: Option<u64>,
    /// The message each transcript (by the call that began it, "" for the main one) is in.
    message: HashMap<String, String>,
    /// Our messages by their uuid, until they were read: the entry each is.
    sent: HashMap<String, u64>,
    /// The user stopped the turn.
    stopping: bool,
    /// An error of this turn is on screen already.
    said: bool,
    /// The plan said no, until then.
    refused: Option<Option<u64>>,
    /// Calls the user said no to.
    denied: HashSet<String>,
    /// Ask for a title with the first message.
    untitled: bool,
}

/// Claude Code's own mode above its levels: it thinks at [`ULTRA_LEVEL`] and may share big work out
/// to many agents. Chosen here as an effort is.
pub const ULTRACODE: &str = "ultracode";
pub const ULTRA_LEVEL: &str = "xhigh";

/// A model's name with its version, which some lists only say at the start of the description
/// (`Opus` and `Opus 5.6 \u{b7} For complex work`), and the description without its name.
fn named(name: String, about: String) -> (String, String) {
    let (first, rest) = about.split_once(" \u{b7} ").unwrap_or((&about, ""));
    let version = first.strip_prefix(name.as_str()).and_then(|v| v.strip_prefix(' '));
    let version = version.is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()));
    match version || (first == name && !rest.is_empty()) {
        true => (first.to_owned(), rest.to_owned()),
        false => (name, about),
    }
}

/// `(id, name, about, asks for nothing)`.
const MODES: [(&str, &str, &str, bool); 5] = [
    ("default", "Ask first", "Asks before it changes or runs something", false),
    ("acceptEdits", "Accept edits", "Edits files; asks before it runs a command", false),
    ("plan", "Plan", "Reads and plans; changes nothing", false),
    ("auto", "Auto", "Works alone; only risky steps are checked", false),
    (FULL, "Full access", "Runs everything and never asks", true),
];
const FULL: &str = "bypassPermissions";

/// Whether the user's start line adds words of their own to Claude Code's instructions.
pub fn has_own_rules(args: &[String]) -> bool {
    args.iter().any(|arg| arg.starts_with("--append-system-prompt"))
}

impl Claude {
    /// `mode`: the one it was started with, `None` for the user's own setting. `resumes`: it goes
    /// on with a conversation that has its title.
    pub fn new(mode: Option<&str>, resumes: bool) -> Claude {
        Claude::told(mode, resumes, Some(page::NOTE))
    }

    /// The same with other words beside its instructions than [`page::NOTE`]. They take the place of
    /// what its command line has for that ([`has_own_rules`]).
    pub fn told(mode: Option<&str>, resumes: bool, words: Option<&str>) -> Claude {
        let mut chat = Chat { mode: mode.map(str::to_owned), ..Chat::default() };
        let started = mode == Some(FULL);
        chat.modes = MODES
            .iter()
            .map(|&(id, name, about, full)| Mode {
                id: id.into(),
                name: name.into(),
                about: about.into(),
                full,
                // Claude Code only switches to it where it was started with it.
                restarts: full && !started,
            })
            .collect();
        let mut claude = Claude {
            chat,
            now: 0,
            out: Vec::new(),
            next: 0,
            looks: 0,
            calls: HashMap::new(),
            open: Vec::new(),
            before: None,
            message: HashMap::new(),
            sent: HashMap::new(),
            stopping: false,
            said: false,
            refused: None,
            denied: HashSet::new(),
            untitled: !resumes,
        };
        let mut begin = json!({"subtype": "initialize"});
        if let Some(words) = words {
            begin["appendSystemPrompt"] = json!(words);
        }
        claude.request(Call::Initialize, begin);
        claude
    }

    fn at(&self) -> Option<u64> {
        (self.now > 0).then_some(self.now)
    }

    fn request(&mut self, call: Call, request: Value) {
        self.next += 1;
        self.request_as(format!("t{}", self.next), call, request);
    }

    fn request_as(&mut self, id: String, call: Call, request: Value) {
        self.out.push(
            json!({"type": "control_request", "request_id": id, "request": request}).to_string(),
        );
        self.calls.insert(id, call);
    }

    fn respond(&mut self, request: &str, response: Value) {
        self.out.push(
            json!({"type": "control_response", "response":
                {"subtype": "success", "request_id": request, "response": response}})
            .to_string(),
        );
    }

    fn refuse(&mut self, request: &str, why: &str) {
        self.out.push(
            json!({"type": "control_response", "response":
                {"subtype": "error", "request_id": request, "error": why}})
            .to_string(),
        );
    }

    /// The transcript a message belongs to: the subagent of the call it names, else the main one.
    /// `None`: a subagent nobody announced, whose words belong nowhere.
    fn place(&mut self, m: &Value) -> Option<Option<String>> {
        let Some(tool) = tool::text(m, "parent_tool_use_id") else { return Some(None) };
        if let Some(task) = self.chat.task_of_tool(tool) {
            return Some(Some(task.id.clone()));
        }
        let id = tool::text(m, "agent_id").unwrap_or(tool);
        if !id_ok(id) || !id_ok(tool) {
            return None;
        }
        let title = tool::text(m, "task_description").unwrap_or("Subagent");
        self.add_task(id, Some(tool), TaskKind::Agent, title, m);
        Some(Some(id.to_owned()))
    }

    fn add_task(&mut self, id: &str, tool: Option<&str>, kind: TaskKind, title: &str, m: &Value) {
        let parent = tool.and_then(|t| {
            self.chat.tasks.iter().find(|p| p.thread.tool(t).is_some()).map(|p| p.id.clone())
        });
        // The call that started it knows the whole command.
        let command = tool.and_then(|t| self.chat.thread_of(parent.as_deref())?.tool(t));
        let command = command.filter(|t| t.kind == ToolKind::Shell).map(|t| t.title.clone());
        let mut thread = Thread::default();
        thread.begin(self.at());
        self.chat.add_task(Task {
            id: id.to_owned(),
            tool: tool.map(str::to_owned),
            parent,
            kind,
            title: command.filter(|_| kind == TaskKind::Command).unwrap_or_else(|| line(title)),
            role: tool::text(m, "subagent_type").map(line),
            status: TaskStatus::Running,
            background: m.get("is_backgrounded").and_then(Value::as_bool).unwrap_or(false),
            now: String::new(),
            started: self.at(),
            ended: None,
            tokens: None,
            calls: None,
            flow: workflow(m).then(Flow::default),
            step_of: None,
            thread,
            output: String::new(),
            output_cut: false,
            result: None,
        });
    }

    /// Something of a turn came: one runs, whoever began it.
    fn turn_runs(&mut self) {
        if self.chat.thread.open_turn().is_none() {
            self.chat.thread.begin(self.at());
            self.said = false;
            self.stopping = false;
            self.chat.limit = None;
        }
        if self.chat.phase != Phase::Working {
            self.chat.phase = Phase::Working;
            self.chat.live = Live::Thinking;
        }
    }

    fn live(&mut self, live: Live) {
        if !self.stopping {
            self.chat.live = live;
        }
    }

    fn turn_ends(&mut self, outcome: Outcome) {
        let at = self.at();
        self.chat.thread.end(at, outcome);
        self.stopping = false;
        // A subagent that goes on beside the conversation still waits for its answer.
        let Chat { asks, tasks, .. } = &mut self.chat;
        asks.retain(|a| {
            let task = a.task.as_deref().and_then(|id| tasks.iter().find(|t| t.id == id));
            task.is_some_and(|t| t.background && t.status.runs())
        });
        self.open.retain(|o| asks.iter().any(|a| a.number == o.number));
        self.chat.live = Live::Thinking;
        if !matches!(self.chat.phase, Phase::Ended(_)) {
            self.chat.phase = Phase::Ready;
        }
    }

    // ---- what it says -------------------------------------------------------------------------

    fn assistant(&mut self, m: &Value) {
        if !m.get("message").is_some_and(Value::is_object) {
            return;
        }
        let Some(place) = self.place(m) else { return };
        if place.is_none() {
            self.turn_runs();
        }
        let message = m.get("message").unwrap_or(&Value::Null);
        let blocks = message.get("content").and_then(Value::as_array);
        if m.get("is_api_error_message").and_then(Value::as_bool) == Some(true)
            || m.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
        {
            let words = blocks.into_iter().flatten().filter_map(|b| tool::text(b, "text"));
            let words = words.collect::<Vec<_>>().join("\n");
            return self.api_error(place.as_deref(), m, &words);
        }
        let key = message.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let at = self.at();
        for block in blocks.into_iter().flatten() {
            let ms = m.get("thinking_duration_ms").and_then(Value::as_u64);
            self.block(place.as_deref(), at, &key, block, ms);
        }
        if place.is_none()
            && let Some(model) = tool::text(message, "model").filter(|m| !m.starts_with('<'))
        {
            self.chat.model = Some(line(model));
        }
    }

    /// One finished block of a message: it takes the place of what was written of it so far.
    fn block(
        &mut self,
        place: Option<&str>,
        at: Option<u64>,
        key: &str,
        b: &Value,
        ms: Option<u64>,
    ) {
        let said = |key: &str| b.get(key).and_then(Value::as_str).map(cut);
        match b.get("type").and_then(Value::as_str) {
            Some("text") => {
                let Some(text) = said("text") else { return };
                let Some(thread) = self.chat.thread_mut(place) else { return };
                let open = thread.open_entry(key, |k| matches!(k, Kind::Text { .. }));
                let kind = Kind::Text { text, open: false };
                match open {
                    Some(id) => thread.edit(id, |e| e.kind = kind),
                    None if matches!(&kind, Kind::Text { text, .. } if text.trim().is_empty()) => {}
                    None => {
                        thread.push(at, key, kind);
                    }
                }
            }
            Some("thinking") => {
                let text = said("thinking").unwrap_or_default();
                let Some(thread) = self.chat.thread_mut(place) else { return };
                let open = thread.open_entry(key, |k| matches!(k, Kind::Thought { .. }));
                match open {
                    Some(id) => thread.edit(id, |e| {
                        if let Kind::Thought { text: was, open, ms: took } = &mut e.kind {
                            if !text.is_empty() {
                                *was = text;
                            }
                            (*open, *took) = (false, ms.or(*took));
                        }
                    }),
                    None if text.trim().is_empty() && ms.is_none() => {}
                    None => {
                        thread.push(at, key, Kind::Thought { text, open: false, ms });
                    }
                }
            }
            Some("tool_use" | "server_tool_use") => {
                let name = b.get("name").and_then(Value::as_str).unwrap_or("Tool");
                let Some(id) = b.get("id").and_then(Value::as_str).filter(|id| id_ok(id)) else {
                    return;
                };
                let input = b.get("input").cloned().unwrap_or(Value::Null);
                self.tool_use(place, at, key, id, name, &input);
            }
            _ => {}
        }
    }

    fn tool_use(
        &mut self,
        place: Option<&str>,
        at: Option<u64>,
        key: &str,
        id: &str,
        name: &str,
        input: &Value,
    ) {
        match name {
            "TodoWrite" if place.is_none() => {
                if let Some(todos) = tool::todos(input) {
                    self.chat.todos = todos;
                }
            }
            "TaskUpdate" if place.is_none() => self.todo_update(input),
            _ => {}
        }
        let Some(thread) = self.chat.thread_mut(place) else { return };
        if thread.edit_tool(id, |t| tool::read_input(t, input)) {
            return;
        }
        let mut call = Tool::new(id, name);
        tool::read_input(&mut call, input);
        thread.push(at, key, Kind::Tool(call));
    }

    fn todo_update(&mut self, input: &Value) {
        let Some(id) = tool::text(input, "taskId") else { return };
        let state = tool::text(input, "status");
        if state == Some("deleted") {
            return self.chat.todos.retain(|t| t.id != id);
        }
        if let Some(todo) = self.chat.todos.iter_mut().find(|t| t.id == id) {
            if let Some(state) = state {
                todo.state = tool::todo_state(state);
            }
            if let Some(subject) = tool::text(input, "subject") {
                todo.text = line(subject);
            }
        }
    }

    fn api_error(&mut self, place: Option<&str>, m: &Value, words: &str) {
        let at = self.at();
        if place.is_some() {
            if let Some(thread) = self.chat.thread_mut(place) {
                thread.push(at, "", Kind::Notice { text: cut(words), level: Level::Error });
            }
            return;
        }
        self.said = true;
        let field = |a: &str, b: &str| m.get(a).or_else(|| m.get(b)).cloned().unwrap_or_default();
        let status = field("api_error_status", "apiErrorStatus").as_u64();
        let api = field("api_error", "apiError");
        // `authentication_failed` alone also stands for a 403 and for a gateway's own refusal.
        self.chat.signed_out = m.get("error").and_then(Value::as_str)
            == Some("authentication_failed")
            && (status == Some(401) || api.as_str() == Some("no_credential"));
        if m.get("error").and_then(Value::as_str) == Some("rate_limit")
            && let Some(until) = self.refused
        {
            // Refused past its own reset it is not over: nobody knows when it is.
            self.chat.limit = Some(Limit { until: until.filter(|at| *at > self.now) });
        }
        self.chat.notice(at, words, Level::Error);
    }

    /// A stream event: what is being written right now.
    fn stream(&mut self, m: &Value) {
        let Some(place) = self.place(m) else { return };
        let parent = tool::text(m, "parent_tool_use_id").unwrap_or_default().to_owned();
        let Some(e) = m.get("event") else { return };
        let at = self.at();
        let place = place.as_deref();
        match e.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let id = e.pointer("/message/id").and_then(Value::as_str).unwrap_or_default();
                if place.is_none() {
                    self.turn_runs();
                    self.live(Live::Thinking);
                }
                self.message.insert(parent, id.to_owned());
            }
            Some("content_block_start") => {
                let key = self.message.get(&parent).cloned().unwrap_or_default();
                let b = e.get("content_block").unwrap_or(&Value::Null);
                match b.get("type").and_then(Value::as_str) {
                    Some("tool_use") => self.block(place, at, &key, b, None),
                    Some("text") => {
                        if place.is_none() {
                            self.live(Live::Writing);
                        }
                        let text = b.get("text").and_then(Value::as_str).unwrap_or_default();
                        let kind = Kind::Text { text: cut(text), open: true };
                        if let Some(thread) = self.chat.thread_mut(place) {
                            thread.push(at, &key, kind);
                        }
                    }
                    Some("thinking") => {
                        if place.is_none() {
                            self.live(Live::Thinking);
                        }
                        let kind = Kind::Thought { text: String::new(), open: true, ms: None };
                        if let Some(thread) = self.chat.thread_mut(place) {
                            thread.push(at, &key, kind);
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_delta") => {
                let d = e.get("delta").unwrap_or(&Value::Null);
                let more = d.get("text").or_else(|| d.get("thinking")).and_then(Value::as_str);
                let Some(more) = more else { return };
                let words = d.get("text").is_some();
                let key = self.message.get(&parent).cloned().unwrap_or_default();
                let Some(thread) = self.chat.thread_mut(place) else { return };
                // The block written now is the last one begun.
                let last = thread.entries().iter().rev().take(64).find(|e| {
                    e.key == key
                        && match e.kind {
                            Kind::Text { open, .. } => open && words,
                            Kind::Thought { open, .. } => open && !words,
                            _ => false,
                        }
                });
                let Some(id) = last.map(|e| e.id) else { return };
                thread.edit(id, |e| {
                    if let Kind::Text { text, .. } | Kind::Thought { text, .. } = &mut e.kind {
                        text.push_str(prefix(more, MAX_TEXT.saturating_sub(text.len())));
                    }
                });
            }
            _ => {}
        }
    }

    /// A user message that comes back: one of ours it read, or what a tool brought.
    fn user(&mut self, m: &Value) {
        if m.get("isReplay").and_then(Value::as_bool) == Some(true) {
            let uuid = tool::text(m, "uuid").unwrap_or_default().to_owned();
            return self.read(&uuid);
        }
        let Some(place) = self.place(m) else { return };
        let place = place.as_deref();
        let at = self.at();
        let content = m.pointer("/message/content");
        let result = m.get("tool_use_result").or_else(|| m.get("toolUseResult"));
        for b in content.and_then(Value::as_array).into_iter().flatten() {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_result") => self.tool_result(place, m, b, result),
                // What a subagent was asked.
                Some("text") if place.is_some() => {
                    let text = cut(b.get("text").and_then(Value::as_str).unwrap_or_default());
                    let Some(thread) = self.chat.thread_mut(place) else { return };
                    thread.push(at, "", Kind::User { text, images: Vec::new(), sent: Sent::Read });
                }
                _ => {}
            }
        }
    }

    fn tool_result(&mut self, place: Option<&str>, m: &Value, b: &Value, result: Option<&Value>) {
        let Some(id) = b.get("tool_use_id").and_then(Value::as_str).map(str::to_owned) else {
            return;
        };
        let failed = b.get("is_error").and_then(Value::as_bool) == Some(true);
        let text = result_text(b.get("content"));
        let pictures = picture::of_blocks(b.get("content"));
        let rejected = m
            .get("tool_result_meta")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|x| x.pointer("/permission_decision/decision") == Some(&json!("reject")));
        // As it says so itself, for one that was stopped before anybody answered.
        let unwanted = text.starts_with("The user doesn't want to proceed with this tool use");
        let refused = self.denied.remove(&id) || rejected || unwanted;
        if !failed && let Some(todo) = result.and_then(|r| r.get("task")) {
            self.todo_new(todo);
        }
        let aside = self.chat.task_of_tool(&id).is_some_and(|t| t.listed());
        let Some(thread) = self.chat.thread_mut(place) else { return };
        thread.edit_tool(&id, |t| {
            t.status = match (failed, refused) {
                (true, true) => ToolStatus::Stopped,
                (true, false) => ToolStatus::Failed,
                _ => ToolStatus::Done,
            };
            // What the agent hears of something that runs beside it is about ids and files.
            if !aside || failed {
                let shell = t.kind == ToolKind::Shell;
                let (exit, text) = if shell { exit_code(&text) } else { (None, text.as_str()) };
                t.exit = exit;
                t.set_output(text);
            }
            t.pictures = pictures;
            if let Some(change) = result.and_then(tool::result_change) {
                t.changes = vec![change];
            }
        });
        if place.is_none() {
            self.live(Live::Thinking);
        }
    }

    fn todo_new(&mut self, task: &Value) {
        let (Some(id), Some(subject)) = (tool::text(task, "id"), tool::text(task, "subject"))
        else {
            return;
        };
        if id_ok(id) && self.chat.todos.len() < 200 && !self.chat.todos.iter().any(|t| t.id == id) {
            // A list that is done makes room for the next one.
            if self.chat.todos.iter().all(|t| t.state == TodoState::Done) {
                self.chat.todos.clear();
            }
            let (id, text) = (id.to_owned(), line(subject));
            self.chat.todos.push(Todo { id, text, state: TodoState::Open });
        }
    }

    /// The agent took our message `uuid` in.
    fn read(&mut self, uuid: &str) {
        let Some(entry) = self.sent.remove(uuid) else { return };
        let at = self.at();
        self.turn_runs();
        // It was read here, after what came since it was written.
        let last = self.chat.thread.entries().last().is_some_and(|e| e.id == entry);
        if last {
            self.chat.thread.edit(entry, |e| set_sent(e, Sent::Read));
        } else if let Some(mut e) = self.chat.thread.remove(entry) {
            set_sent(&mut e, Sent::Read);
            self.chat.thread.push(at, "", e.kind);
        }
    }

    fn unread(&mut self, uuid: &str) {
        if let Some(entry) = self.sent.remove(uuid) {
            self.chat.thread.edit(entry, |e| set_sent(e, Sent::Unread));
        }
    }

    fn system(&mut self, m: &Value) {
        let at = self.at();
        match m.get("subtype").and_then(Value::as_str).unwrap_or_default() {
            "init" => {
                if let Some(id) = tool::text(m, "session_id").filter(|id| id_ok(id)) {
                    self.chat.session = Some(id.to_owned());
                }
                if let Some(model) = tool::text(m, "model") {
                    self.chat.model = Some(line(model));
                }
                self.set_mode_now(tool::text(m, "permissionMode"));
                self.chat.cwd = tool::text(m, "cwd").map(str::to_owned);
                self.turn_runs();
            }
            "status" => {
                self.set_mode_now(tool::text(m, "permissionMode"));
                match tool::text(m, "status") {
                    Some("compacting") => {
                        self.turn_runs();
                        self.live(Live::Compacting);
                    }
                    Some("requesting") => self.live(Live::Thinking),
                    _ => {}
                }
                if tool::text(m, "compact_result") == Some("failed") {
                    self.chat.notice(
                        at,
                        "The conversation could not be summarised",
                        Level::Warning,
                    );
                }
            }
            "compact_boundary" => {
                let n = |key: &str| m.pointer(&format!("/compact_metadata/{key}"))?.as_u64();
                let (before, after) = (n("pre_tokens"), n("post_tokens"));
                self.chat.thread.push(at, "", Kind::Compacted { before, after });
            }
            "session_state_changed" => {
                let idle = tool::text(m, "state") == Some("idle");
                // The end of a turn whose result was lost; never of one just asked for.
                if idle && self.sent.is_empty() && self.chat.thread.open_turn().is_some() {
                    let stopped = self.stopping;
                    self.turn_ends(if stopped { Outcome::Stopped } else { Outcome::Done });
                }
            }
            "session_title_changed" => self.chat.title = tool::text(m, "title").map(line),
            "local_command_output" => {
                if let Some(text) = tool::text(m, "content") {
                    self.chat.thread.push(at, "", Kind::Text { text: cut(text), open: false });
                }
            }
            "model_fallback" => {
                if let Some(text) = tool::text(m, "content") {
                    self.chat.notice(at, text, Level::Warning);
                }
            }
            "api_retry" => {
                let n = |key: &str| m.get(key).and_then(Value::as_u64).unwrap_or(0);
                let why = match m.get("error_status").and_then(Value::as_u64) {
                    Some(429) => "Rate limited",
                    Some(529 | 503) => "The service is busy",
                    Some(401 | 403) => "Signing in failed",
                    Some(500..) => "The service failed",
                    _ => "No connection",
                };
                let (attempt, of) = (n("attempt"), n("max_retries"));
                let at = self.now + n("retry_delay_ms");
                self.live(Live::Retry { why: why.into(), attempt, of, at });
            }
            "task_started" => {
                let Some(id) = tool::text(m, "task_id").filter(|id| id_ok(id)) else { return };
                let kind = match tool::text(m, "task_type") {
                    Some("local_bash") => TaskKind::Command,
                    _ => TaskKind::Agent,
                };
                if let Some(task) = self.chat.task_mut(id) {
                    // It goes on after it had ended (another message to it).
                    if !task.status.runs() {
                        (task.status, task.ended) = (TaskStatus::Running, None);
                        task.thread.begin(at);
                    }
                    return;
                }
                let name = tool::text(m, "workflow_name").filter(|n| !n.trim().is_empty());
                let title = name.or(tool::text(m, "description")).unwrap_or("Task");
                self.add_task(id, tool::text(m, "tool_use_id"), kind, title, m);
            }
            "task_progress" => {
                let Some(id) = tool::text(m, "task_id") else { return };
                let Some(task) = self.chat.task_mut(id) else { return };
                if let Some(now) = tool::text(m, "description") {
                    task.now = line(now);
                }
                let n = |key: &str| m.get("usage")?.get(key)?.as_u64();
                if let Some(flow) = m.get("workflow_progress").and_then(Flow::read) {
                    task.flow = Some(flow);
                }
                task.tokens = n("total_tokens").or(task.tokens);
                task.calls = n("tool_uses").or(task.calls);
            }
            "task_updated" => {
                let Some(id) = tool::text(m, "task_id").map(str::to_owned) else { return };
                let Some(patch) = m.get("patch") else { return };
                if let Some(task) = self.chat.task_mut(&id)
                    && let Some(aside) = patch.get("is_backgrounded").and_then(Value::as_bool)
                {
                    task.background = aside;
                }
                self.task_status(&id, tool::text(patch, "status"));
            }
            "task_notification" => {
                let Some(id) = tool::text(m, "task_id").map(str::to_owned) else { return };
                if let Some(task) = self.chat.task_mut(&id)
                    && task.kind == TaskKind::Agent
                {
                    task.result = tool::text(m, "summary").map(cut).or(task.result.take());
                }
                self.task_status(&id, tool::text(m, "status"));
            }
            "background_tasks_changed" => {
                let list = m.get("tasks").and_then(Value::as_array);
                for t in list.into_iter().flatten().take(MAX_TASKS) {
                    let Some(id) = tool::text(t, "task_id") else { continue };
                    if let Some(task) = self.chat.task_mut(id) {
                        task.background = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn task_status(&mut self, id: &str, status: Option<&str>) {
        let status = match status {
            Some("completed") => TaskStatus::Done,
            Some("failed") => TaskStatus::Failed,
            Some("killed" | "stopped") => TaskStatus::Stopped,
            _ => return,
        };
        let at = self.at();
        let Some(task) = self.chat.task_mut(id).filter(|t| t.status.runs()) else { return };
        task.status = status;
        task.ended = at;
        task.now.clear();
        task.flow.iter_mut().for_each(Flow::end);
        let outcome = match status {
            TaskStatus::Done => Outcome::Done,
            TaskStatus::Failed => Outcome::Failed,
            _ => Outcome::Stopped,
        };
        task.thread.end(at, outcome);
        // Its last words are worth reading after it went.
        if task.kind == TaskKind::Command && task.background {
            self.read_task(id);
        }
    }

    fn set_mode_now(&mut self, mode: Option<&str>) {
        if let Some(mode) = mode {
            self.chat.mode = Some(line(mode));
        }
    }

    fn result(&mut self, m: &Value) {
        let aborted = tool::text(m, "terminal_reason").is_some_and(|r| r.starts_with("aborted"));
        let failed = m.get("is_error").and_then(Value::as_bool) == Some(true)
            || tool::text(m, "subtype").is_some_and(|s| s != "success");
        let outcome = match (self.stopping || aborted, failed) {
            (true, _) => Outcome::Stopped,
            (_, true) => Outcome::Failed,
            _ => Outcome::Done,
        };
        if outcome == Outcome::Failed && !self.said {
            let errors = m.get("errors").and_then(Value::as_array).into_iter().flatten();
            let errors: Vec<&str> = errors.filter_map(Value::as_str).collect();
            let why = match tool::text(m, "result") {
                Some(text) => text.to_owned(),
                None if !errors.is_empty() => errors.join("\n"),
                None => "The turn failed".to_owned(),
            };
            let at = self.at();
            self.chat.notice(at, &why, Level::Error);
        }
        if outcome == Outcome::Done {
            self.chat.signed_out = false;
        }
        self.turn_ends(outcome);
        self.refresh();
    }

    fn lifecycle(&mut self, m: &Value) {
        let Some(uuid) = tool::text(m, "command_uuid").map(str::to_owned) else { return };
        match tool::text(m, "state") {
            Some("started") => self.read(&uuid),
            Some("cancelled" | "discarded" | "refused") => self.unread(&uuid),
            _ => {}
        }
    }

    fn rate_limit(&mut self, m: &Value) {
        let Some(info) = m.get("rate_limit_info") else { return };
        let until = info.get("resetsAt").and_then(Value::as_u64).map(|s| s.saturating_mul(1000));
        self.refused = (tool::text(info, "status") == Some("rejected")).then_some(until);
        let window = |name: &str| {
            let used = info.pointer(&format!("/unifiedWindows/{name}/utilization"));
            let used = used.or_else(|| {
                info.get("utilization").filter(|_| tool::text(info, "rateLimitType") == Some(name))
            });
            used?.as_f64().map(|u| (u * 100.0).round().clamp(0.0, 100.0) as u8)
        };
        let resets = |name: &str| {
            let at = info.pointer(&format!("/unifiedWindows/{name}/resetsAt"));
            let at = at.or_else(|| {
                info.get("resetsAt").filter(|_| tool::text(info, "rateLimitType") == Some(name))
            });
            at?.as_u64().map(|s| s.saturating_mul(1000))
        };
        self.chat.resets.0 = resets("five_hour").or(self.chat.resets.0);
        self.chat.resets.1 = resets("seven_day").or(self.chat.resets.1);
        self.chat.plan.0 = window("five_hour").or(self.chat.plan.0);
        self.chat.plan.1 = window("seven_day").or(self.chat.plan.1);
    }

    // ---- what it asks -------------------------------------------------------------------------

    fn asked(&mut self, m: &Value) {
        let Some(id) = tool::text(m, "request_id").filter(|id| id_ok(id)).map(str::to_owned) else {
            return;
        };
        let r = m.get("request").cloned().unwrap_or(Value::Null);
        match tool::text(&r, "subtype") {
            Some("can_use_tool") => self.permission(id, &r),
            Some("elicitation") => {
                let at = self.at();
                self.respond(&id, json!({"action": "cancel"}));
                self.chat.notice(
                    at,
                    "An MCP server asked for a form; use the terminal for it",
                    Level::Warning,
                );
            }
            _ => self.refuse(&id, "Unsupported request"),
        }
    }

    fn permission(&mut self, id: String, r: &Value) {
        let name = tool::text(r, "tool_name").unwrap_or("Tool").to_owned();
        let input = r.get("input").cloned().unwrap_or(Value::Null);
        if input.to_string().len() > MAX_ASK {
            return self
                .respond(&id, deny("Too long to show to the user. Use smaller steps.", false));
        }
        let task = tool::text(r, "agent_id").filter(|a| self.chat.task(a).is_some());
        let task = task.map(str::to_owned);
        let suggestions: Vec<Value> =
            r.get("permission_suggestions").and_then(Value::as_array).cloned().unwrap_or_default();
        let kind = match name.as_str() {
            "AskUserQuestion" => match questions(&input) {
                Some(questions) => AskKind::Questions(questions),
                None => return self.refuse(&id, "The questions could not be read"),
            },
            "ExitPlanMode" => {
                let mut text =
                    tool::text(&input, "plan").unwrap_or("The plan is empty.").to_owned();
                // What it wants allowed along with the plan is part of what a yes is for. In front:
                // nothing in the plan can swallow it there.
                let more = also(&input, &["plan", "planFilePath"]);
                if !more.is_empty() {
                    text = format!("**It also asks for**\n\n```\n{more}\n```\n\n{text}");
                }
                AskKind::Plan { text, choices: plan_choices(r) }
            }
            _ => permission_kind(&name, &input, r, &suggestions),
        };
        match self.chat.ask(task, kind) {
            Some(number) => self.open.push(Open { number, request: id, input, suggestions }),
            None => self.respond(&id, deny("Too many questions are open.", false)),
        }
    }

    /// Takes a question away that nobody needs an answer to any more.
    fn withdrawn(&mut self, request: &str) {
        if let Some(i) = self.open.iter().position(|o| o.request == request) {
            let open = self.open.remove(i);
            self.chat.asks.retain(|a| a.number != open.number);
        }
    }

    // ---- what it answers ----------------------------------------------------------------------

    fn answered(&mut self, m: &Value) {
        let r = m.get("response").unwrap_or(&Value::Null);
        let Some(call) = tool::text(r, "request_id").and_then(|id| self.calls.remove(id)) else {
            return;
        };
        let at = self.at();
        if tool::text(r, "subtype") != Some("success") {
            let why = line(tool::text(r, "error").unwrap_or("It did not work"));
            match call {
                Call::Initialize => self.chat.over(at, &why),
                Call::Model(was) => {
                    self.chat.model = was;
                    self.chat.notice(at, &why, Level::Warning);
                }
                Call::Mode(was) => {
                    self.chat.mode = was;
                    self.chat.notice(at, &why, Level::Warning);
                }
                Call::Effort(was) => {
                    self.chat.effort = was;
                    self.chat.notice(at, &why, Level::Warning);
                }
                Call::Stop(id) => {
                    if let Some(task) = self.chat.task_mut(&id)
                        && task.status == TaskStatus::Stopping
                    {
                        task.status = TaskStatus::Running;
                    }
                    self.chat.notice(at, &why, Level::Warning);
                }
                // An older one does not say what counts.
                Call::Applied | Call::Context | Call::Title | Call::Output(_) | Call::Interrupt => {
                }
            }
            return;
        }
        let v = r.get("response").unwrap_or(&Value::Null);
        match call {
            Call::Initialize => self.initialized(v),
            Call::Model(_) => {
                if let Some(model) = tool::text(v, "model") {
                    self.chat.model = Some(line(model));
                }
                // Another model can bring another effort.
                self.look_applied();
            }
            Call::Applied => self.applied(v.get("applied").unwrap_or(&Value::Null)),
            Call::Mode(_) => self.set_mode_now(tool::text(v, "mode")),
            Call::Context => {
                let n = |key: &str| v.get(key).and_then(Value::as_u64);
                if let (Some(used), Some(size)) = (n("totalTokens"), n("maxTokens")) {
                    self.chat.context = (size > 0).then_some((used, size));
                }
            }
            Call::Title => {
                if let Some(title) = tool::text(v, "title") {
                    self.chat.title = Some(line(title));
                }
            }
            Call::Output(id) => {
                let text = tool::text(v, "output").unwrap_or_default();
                let more = v.get("truncated").and_then(Value::as_bool) == Some(true);
                if let Some(task) = self.chat.task_mut(&id) {
                    (task.output, task.output_cut) = ends(text, MAX_OUTPUT);
                    task.output_cut |= more;
                }
            }
            // It stopped already, before its own word came.
            Call::Effort(_) => self.look_applied(),
            Call::Stop(_) | Call::Interrupt => {}
        }
    }

    fn look_applied(&mut self) {
        if !self.calls.values().any(|c| *c == Call::Applied) {
            self.request(Call::Applied, json!({"subtype": "get_settings"}));
        }
    }

    /// The effort that counts, whoever set it: the user's own settings, the model, a click here.
    fn applied(&mut self, v: &Value) {
        // Something else was picked meanwhile, and its own answer says what counts then.
        if v.is_null() || self.calls.values().any(|c| matches!(c, Call::Effort(_) | Call::Model(_)))
        {
            return;
        }
        let flag = |key: &str| v.get(key).and_then(Value::as_bool);
        if flag("ultracodeAvailable") == Some(false) {
            self.chat.models.iter_mut().for_each(|m| m.efforts.retain(|e| e != ULTRACODE));
        }
        let effort = tool::text(v, "effort").map(line);
        let ultra = flag("ultracode") == Some(true) && effort.as_deref() == Some(ULTRA_LEVEL);
        self.chat.effort = if ultra { Some(ULTRACODE.to_owned()) } else { effort };
    }

    fn initialized(&mut self, v: &Value) {
        let list = |key: &str| v.get(key).and_then(Value::as_array).into_iter().flatten();
        let words = |v: &Value, key: &str| tool::text(v, key).map(line).unwrap_or_default();
        self.chat.commands = list("commands")
            .take(MAX_LIST)
            .filter_map(|c| {
                let name = tool::text(c, "name").filter(|n| id_ok(n))?.to_owned();
                Some(Command {
                    name,
                    about: words(c, "description"),
                    hint: words(c, "argumentHint"),
                })
            })
            .collect();
        self.chat.models = list("models")
            .take(MAX_LIST)
            .filter_map(|m| {
                let id = tool::text(m, "value").filter(|n| id_ok(n))?.to_owned();
                let efforts = m.get("supportedEffortLevels").and_then(Value::as_array);
                let mut efforts: Vec<String> = efforts
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.as_str().map(line))
                    .take(16)
                    .collect();
                if efforts.iter().any(|e| e == ULTRA_LEVEL) {
                    efforts.push(ULTRACODE.to_owned());
                }
                let name = tool::text(m, "displayName").map_or_else(|| id.clone(), line);
                let (name, about) = named(name, words(m, "description"));
                let resolved = tool::text(m, "resolvedModel").unwrap_or(&id).to_owned();
                Some(Model { id, resolved, name, about, efforts })
            })
            .collect();
        if self.chat.model.is_none() {
            let default = self.chat.models.iter().find(|m| m.id == "default");
            self.chat.model = default.map(|m| m.resolved.clone());
        }
        if self.chat.mode.is_none() {
            self.set_mode_now(tool::text(v, "current_permission_mode"));
        }
        let account = v.get("account").unwrap_or(&Value::Null);
        self.chat.signed_out = tool::text(account, "tokenSource") == Some("none")
            && tool::text(account, "apiKeySource").is_none_or(|s| s == "none")
            && tool::text(account, "apiProvider").is_none_or(|p| p == "firstParty");
        if self.chat.phase == Phase::Starting {
            self.chat.phase = Phase::Ready;
        }
        self.look_applied();
        self.refresh();
    }
}

pub(crate) fn set_sent(e: &mut Entry, to: Sent) {
    if let Kind::User { sent, .. } = &mut e.kind {
        *sent = to;
    }
}

/// A tool result's words: its text, or its text blocks and a mark for a picture.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => {
            let word = |b: &Value| match b.get("type").and_then(Value::as_str) {
                Some("text") => b.get("text").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            };
            blocks.iter().filter_map(word).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// `Exit code 2` in front of a failed command's output.
fn exit_code(text: &str) -> (Option<i32>, &str) {
    let Some(rest) = text.strip_prefix("Exit code ") else { return (None, text) };
    let (code, rest) = rest.split_once('\n').unwrap_or((rest, ""));
    match code.trim().parse() {
        Ok(code) => (Some(code), rest),
        Err(_) => (None, text),
    }
}

/// `text` line by line, with whatever hides or turns around what is drawn made visible.
pub fn visible(text: &str) -> String {
    text.split('\n')
        .map(|l| visible_name(&l.trim_end_matches('\r').replace('\t', "    ")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn questions(input: &Value) -> Option<Vec<Question>> {
    let list = input.get("questions")?.as_array()?;
    let question = |q: &Value| {
        let options = q.get("options").and_then(Value::as_array).into_iter().flatten();
        Some(Question {
            header: tool::text(q, "header").map(line).unwrap_or_default(),
            text: tool::text(q, "question")?.to_owned(),
            multi: q.get("multiSelect").and_then(Value::as_bool) == Some(true),
            options: options
                .filter_map(|o| {
                    let about = tool::text(o, "description").unwrap_or_default().to_owned();
                    Some((tool::text(o, "label")?.to_owned(), about))
                })
                .collect(),
        })
    };
    // Whole or not at all: an answer to a part would look like one to everything.
    let list: Option<Vec<Question>> = list.iter().map(question).collect();
    list.filter(|l| !l.is_empty() && l.len() <= 16 && l.iter().all(|q| q.options.len() <= 32))
}

pub(crate) fn choice(id: &str, label: &str, about: Option<String>, allows: bool) -> Choice {
    Choice { id: id.into(), label: label.into(), about, allows }
}

fn plan_choices(r: &Value) -> Vec<Choice> {
    let mut choices = vec![
        choice(
            "acceptEdits",
            "Start, accept edits",
            Some("Edits files without asking".into()),
            true,
        ),
        choice("default", "Start, ask first", Some("Asks before each change".into()), true),
    ];
    if r.get("auto_mode_offered").and_then(Value::as_bool) == Some(true) {
        choices.insert(
            0,
            choice("auto", "Start in Auto", Some("Only risky steps are checked".into()), true),
        );
    }
    choices.push(choice("deny", "Keep planning", None, false));
    choices
}

fn permission_kind(name: &str, input: &Value, r: &Value, suggestions: &[Value]) -> AskKind {
    let mut call = Tool::new("ask", name);
    tool::read_input(&mut call, input);
    let title = match call.kind {
        ToolKind::Shell => "Run this command?".to_owned(),
        ToolKind::Edit => "Change this file?".to_owned(),
        ToolKind::Read => "Read this?".to_owned(),
        ToolKind::Web => "Open this?".to_owned(),
        ToolKind::Mcp => format!("Use {}?", call.title),
        _ => format!("Use {}?", call.name),
    };
    let named = match call.kind {
        ToolKind::Shell => input.get("command").and_then(Value::as_str).map(|c| ("command", c)),
        ToolKind::Edit | ToolKind::Read | ToolKind::Web => {
            let keys = ["file_path", "notebook_path", "path", "url", "query"];
            keys.iter().find_map(|k| Some((*k, tool::text(input, k)?)))
        }
        _ => None,
    };
    // An edit whose change cannot be drawn shows as it came.
    let named = named.filter(|_| call.kind != ToolKind::Edit || !call.changes.is_empty());
    let what = match named {
        Some((key, what)) => format!("{what}{}", more_input(call.kind, key, input)),
        None => serde_json::to_string_pretty(input).unwrap_or_default(),
    };
    let mut choices = vec![choice("once", "Allow", None, true)];
    if r.get("suppress_always_allow_rule").and_then(Value::as_bool) != Some(true) {
        let rules = rules_of(suggestions);
        if !rules.is_empty() {
            choices.push(choice("session", "Allow for this session", Some(rules.join("\n")), true));
        }
        if suggestions.iter().any(accepts_edits) && call.kind == ToolKind::Edit {
            let about = Some("No more questions about edits in this session".to_owned());
            choices.push(choice("edits", "Allow all edits", about, true));
        }
    }
    choices.push(choice("deny", "Deny", None, false));
    // The place it is about can be another one than the call names: behind a link, say.
    let place = tool::text(r, "blocked_path").filter(|at| !what.contains(at));
    let reason = tool::text(r, "decision_reason").into_iter().chain(place);
    let reason = reason.map(visible).collect::<Vec<_>>().join("\n");
    AskKind::Permission {
        kind: call.kind,
        title,
        what: visible(&what),
        reason: (!reason.is_empty()).then_some(reason),
        changes: call.changes,
        choices,
        words: true,
    }
}

/// What else a call says beside what its question shows already, a line each: a command outside the
/// sandbox, an edit at every place.
fn more_input(kind: ToolKind, named: &str, input: &Value) -> String {
    let shown: &[&str] = match kind {
        ToolKind::Shell => &[named, "description"],
        // A whole new text is what is drawn of an edit that has one.
        ToolKind::Edit if input.get("content").is_some_and(Value::is_string) => &[named, "content"],
        ToolKind::Edit => &[named, "old_string", "new_string", "new_source", "edits"],
        _ => &[named],
    };
    let out = match also(input, shown) {
        more if more.is_empty() => more,
        more => format!("\n{more}"),
    };
    // Several edits of one file: which of them are for every place.
    let all = |e: &&Value| e.get("replace_all") == Some(&json!(true));
    let edits = input.get("edits").and_then(Value::as_array).into_iter().flatten();
    match edits.filter(all).count() {
        0 => out,
        n => format!("{out}\nreplace_all: {n} of the edits"),
    }
}

/// What `input` says beside `shown`, a line each.
pub(crate) fn also(input: &Value, shown: &[&str]) -> String {
    let nothing = |v: &Value| {
        v.is_null()
            || *v == json!(false)
            || v.as_str() == Some("")
            || v.as_array().is_some_and(Vec::is_empty)
            || v.as_object().is_some_and(serde_json::Map::is_empty)
    };
    let more = input.as_object().into_iter().flatten();
    let more = more.filter(|(key, value)| !shown.contains(&key.as_str()) && !nothing(value));
    more.map(|(key, value)| format!("{key}: {value}")).collect::<Vec<_>>().join("\n")
}

fn accepts_edits(s: &Value) -> bool {
    tool::text(s, "type") == Some("setMode") && tool::text(s, "mode") == Some("acceptEdits")
}

/// Whether a suggestion only allows more of what was asked: a rule that allows, or a folder.
fn widens(s: &Value) -> bool {
    match tool::text(s, "type") {
        Some("addRules") => tool::text(s, "behavior") == Some("allow"),
        Some("addDirectories") => true,
        _ => false,
    }
}

/// What the rules of the suggestions allow, one line each.
fn rules_of(suggestions: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for s in suggestions.iter().filter(|s| widens(s)) {
        for rule in s.get("rules").and_then(Value::as_array).into_iter().flatten() {
            let name = tool::text(rule, "toolName").unwrap_or("?");
            out.push(match tool::text(rule, "ruleContent") {
                Some(what) => visible_name(&format!("{name}: {what}")),
                None => visible_name(&format!("{name}: everything")),
            });
        }
        for dir in s.get("directories").and_then(Value::as_array).into_iter().flatten() {
            out.push(visible_name(&format!("Folder: {}", dir.as_str().unwrap_or("?"))));
        }
    }
    out
}

fn deny(why: &str, stop: bool) -> Value {
    let mut v = json!({"behavior": "deny", "message": why});
    if stop {
        v["interrupt"] = json!(true);
    }
    v
}

impl Engine for Claude {
    fn chat(&self) -> &Chat {
        &self.chat
    }

    fn chat_mut(&mut self) -> &mut Chat {
        &mut self.chat
    }

    fn set_now(&mut self, now: u64) {
        self.now = now;
    }

    fn receive(&mut self, line: &str) {
        let Ok(m) = serde_json::from_str::<Value>(line) else { return };
        if matches!(self.chat.phase, Phase::Ended(_)) {
            return;
        }
        self.chat.revision += 1;
        match m.get("type").and_then(Value::as_str).unwrap_or_default() {
            "stream_event" => self.stream(&m),
            "assistant" => self.assistant(&m),
            "user" => self.user(&m),
            "system" => self.system(&m),
            "result" => self.result(&m),
            "control_request" => self.asked(&m),
            "control_response" => self.answered(&m),
            "control_cancel_request" => {
                self.withdrawn(tool::text(&m, "request_id").unwrap_or_default());
            }
            "command_lifecycle" => self.lifecycle(&m),
            "rate_limit_event" => self.rate_limit(&m),
            "conversation_reset" => {
                self.chat.thread.clear();
                self.chat.todos.clear();
                self.chat.tasks.retain(|t| t.status.runs());
                self.chat.title = None;
                self.untitled = true;
                if let Some(id) = tool::text(&m, "new_conversation_id").filter(|id| id_ok(id)) {
                    self.chat.session = Some(id.to_owned());
                }
            }
            _ => {}
        }
    }

    fn take_out(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    fn send(&mut self, message: Message) {
        self.send_as(message, new_id());
    }

    fn send_as(&mut self, message: Message, uuid: String) {
        if matches!(self.chat.phase, Phase::Ended(_)) {
            return;
        }
        let mut content: Vec<Value> = message
            .images
            .iter()
            .map(|i| {
                json!({"type": "image", "source":
                    {"type": "base64", "media_type": i.mime, "data": &*i.base64}})
            })
            .collect();
        // One text, and last: only there does it read a slash command.
        let text = message.text.trim();
        if !text.is_empty() {
            content.push(json!({"type": "text", "text": text}));
        }
        self.out.push(
            json!({"type": "user", "uuid": uuid, "parent_tool_use_id": null,
                "message": {"role": "user", "content": content}})
            .to_string(),
        );
        let at = self.at();
        self.turn_runs();
        let kind = Kind::User {
            text: cut(text),
            images: message.images.iter().map(Picture::from).collect(),
            sent: Sent::Waiting,
        };
        let entry = self.chat.thread.push(at, "", kind);
        self.sent.insert(uuid, entry);
        if self.untitled && !text.is_empty() && !text.starts_with('/') {
            self.untitled = false;
            let about = prefix(text, 4000);
            self.request(
                Call::Title,
                json!({"subtype": "generate_session_title", "description": about, "persist": true}),
            );
        }
        self.chat.revision += 1;
    }

    fn interrupt(&mut self) {
        if !self.chat.working() {
            return;
        }
        self.stopping = true;
        self.chat.live = Live::Stopping;
        self.chat.revision += 1;
        self.request(Call::Interrupt, json!({"subtype": "interrupt", "cancel_queued": true}));
    }

    fn asked_before(&self) -> Option<u64> {
        self.before.filter(|number| self.chat.asks.iter().any(|ask| ask.number == *number))
    }

    fn answer(&mut self, number: u64, answer: Answer) {
        let Some(at) = self.open.iter().position(|o| o.number == number) else { return };
        let Some(ask) = self.chat.asks.iter().find(|a| a.number == number).cloned() else { return };
        let input = self.open[at].input.clone();
        let (response, receipt) = match (&ask.kind, &answer) {
            (AskKind::Questions(questions), Answer::Questions(given)) => {
                if given.len() != questions.len() || given.iter().all(Vec::is_empty) {
                    return;
                }
                let mut answers = serde_json::Map::new();
                let mut said = Vec::new();
                for (q, a) in questions.iter().zip(given).filter(|(_, a)| !a.is_empty()) {
                    let a = a.join(", ");
                    let name = if q.header.is_empty() { line(&q.text) } else { q.header.clone() };
                    said.push(format!("{name}: {}", line(&a)));
                    answers.insert(q.text.clone(), json!(a));
                }
                let mut input = input;
                input["answers"] = Value::Object(answers);
                (json!({"behavior": "allow", "updatedInput": input}), said.join(" · "))
            }
            (_, Answer::Dismiss) => {
                self.stopping = true;
                (deny("The user did not want to answer.", true), "Not answered".to_owned())
            }
            (AskKind::Plan { choices, .. }, Answer::Choice { id, words }) => {
                let Some(choice) = choices.iter().find(|c| c.id == *id) else { return };
                if choice.allows {
                    let mode = json!([{"type": "setMode", "mode": id, "destination": "session"}]);
                    let yes = json!({"behavior": "allow", "updatedInput": input,
                        "updatedPermissions": mode});
                    (yes, format!("Plan approved: {}", choice.label))
                } else if words.trim().is_empty() {
                    self.stopping = true;
                    (deny("The user wants to keep planning.", true), "Kept planning".to_owned())
                } else {
                    (deny(words.trim(), false), format!("Kept planning: {}", line(words)))
                }
            }
            (AskKind::Permission { choices, what, .. }, Answer::Choice { id, words }) => {
                let Some(choice) = choices.iter().find(|c| c.id == *id) else { return };
                let what = tool::command_line(what);
                if choice.allows {
                    let mut yes = json!({"behavior": "allow", "updatedInput": input});
                    let given = |s: &Value| match id.as_str() {
                        "session" => widens(s),
                        "edits" => accepts_edits(s),
                        _ => false,
                    };
                    // For this session only: nothing is written into the user's settings.
                    let rules: Vec<Value> = self.open[at]
                        .suggestions
                        .iter()
                        .filter(|s| given(s))
                        .map(|s| {
                            let mut s = s.clone();
                            s["destination"] = json!("session");
                            s
                        })
                        .collect();
                    if !rules.is_empty() {
                        yes["updatedPermissions"] = json!(rules);
                    }
                    (
                        yes,
                        format!("{}: {what}", if id == "once" { "Allowed" } else { &choice.label }),
                    )
                } else if words.trim().is_empty() {
                    // A plain no stops the agent, which waits for what to do instead.
                    self.stopping = true;
                    (deny("The user did not allow this.", true), format!("Denied: {what}"))
                } else {
                    (deny(words.trim(), false), format!("Denied: {what} ({})", line(words)))
                }
            }
            _ => return,
        };
        let open = self.open.remove(at);
        self.chat.asks.retain(|a| a.number != number);
        self.respond(&open.request, response);
        let at = self.at();
        if let Some(thread) = self.chat.thread_mut(ask.task.as_deref()) {
            thread.push(at, "", Kind::Notice { text: receipt, level: Level::Quiet });
        }
        self.chat.revision += 1;
    }

    fn set_model(&mut self, id: &str) {
        let Some(model) = self.chat.models.iter().find(|m| m.id == id) else { return };
        let was = self.chat.model.replace(model.resolved.clone());
        self.chat.revision += 1;
        self.request(Call::Model(was), json!({"subtype": "set_model", "model": id}));
    }

    fn set_effort(&mut self, effort: &str) {
        if !self.chat.model_now().is_some_and(|m| m.efforts.iter().any(|e| e == effort)) {
            return;
        }
        let was = self.chat.effort.replace(effort.to_owned());
        self.chat.revision += 1;
        let ultra = effort == ULTRACODE;
        let level = if ultra { ULTRA_LEVEL } else { effort };
        let mut settings = json!({"effortLevel": level});
        if ultra || was.as_deref() == Some(ULTRACODE) {
            settings["ultracode"] = json!(ultra);
        }
        self.request(
            Call::Effort(was),
            json!({"subtype": "apply_flag_settings", "settings": settings}),
        );
    }

    fn set_mode(&mut self, id: &str) {
        if !self.chat.modes.iter().any(|m| m.id == id && !m.restarts) {
            return;
        }
        let was = self.chat.mode.replace(id.to_owned());
        self.chat.revision += 1;
        self.request(Call::Mode(was), json!({"subtype": "set_permission_mode", "mode": id}));
    }

    fn stop_task(&mut self, id: &str) {
        // A step of a workflow is known only once its page was open, which a next app's engine does
        // not hear of ([`crate::record`]).
        if let Some(task) = self.chat.task_mut(id) {
            if task.status != TaskStatus::Running {
                return;
            }
            task.status = TaskStatus::Stopping;
        }
        self.chat.revision += 1;
        self.request(Call::Stop(id.to_owned()), json!({"subtype": "stop_task", "task_id": id}));
    }

    fn read_step(&mut self, flow: &str, id: &str, past: &Past) {
        self.step(flow, id, past);
    }

    fn read_task(&mut self, id: &str) {
        let asked = Call::Output(id.to_owned());
        let command = self.chat.task(id).is_some_and(|t| t.kind == TaskKind::Command);
        if command && !self.calls.values().any(|c| *c == asked) {
            // Counted apart: a next app's engine does not ask it again ([`crate::record`]).
            self.looks += 1;
            let name = format!("o{}-{}", self.now, self.looks);
            self.request_as(name, asked, json!({"subtype": "get_task_output", "task_id": id}));
        }
    }

    fn refresh(&mut self) {
        if !self.calls.values().any(|c| *c == Call::Context) {
            self.request(
                Call::Context,
                json!({"subtype": "get_context_usage", "detail": "summary"}),
            );
        }
    }

    fn exited(&mut self, why: &str) {
        let at = self.at();
        self.open.clear();
        self.chat.over(at, why);
        self.chat.revision += 1;
    }
}

impl Claude {
    /// One row of a transcript file: the same blocks as the live stream carries, without asking
    /// for anything. `task`: the subagent whose file it is.
    pub(crate) fn replay(&mut self, row: &Value, task: Option<&str>) {
        let flag = |key: &str| row.get(key).and_then(Value::as_bool) == Some(true);
        if (flag("isSidechain") && task.is_none())
            || flag("isMeta")
            || flag("isVisibleInTranscriptOnly")
            || flag("isCompactSummary")
        {
            return;
        }
        if let Some(at) = tool::text(row, "timestamp").and_then(crate::history::millis) {
            self.now = at;
        }
        let at = self.at();
        match row.get("type").and_then(Value::as_str) {
            Some("user") => {
                let content = row.pointer("/message/content");
                let results = content.and_then(Value::as_array).into_iter().flatten();
                let results = results.filter(|b| tool::text(b, "type") == Some("tool_result"));
                let mut had = false;
                for b in results {
                    had = true;
                    let result = row.get("toolUseResult");
                    self.replay_agent(b, result);
                    self.tool_result(task, row, b, result);
                }
                if had
                    || row
                        .get("origin")
                        .is_some_and(|o| tool::text(o, "kind").is_some_and(|k| k != "human"))
                {
                    return;
                }
                let (text, images) = user_words(content);
                let Some(text) = crate::history::said_by_user(&text) else { return };
                if let Some(thread) = self.chat.thread_mut(task) {
                    // The next message is the only sign that a turn was over.
                    if task.is_none() {
                        let ended = thread.entries().last().and_then(|e| e.at);
                        thread.end(ended, Outcome::Done);
                    }
                    thread.begin(at);
                    thread.push(at, "", Kind::User { text, images, sent: Sent::Read });
                }
            }
            // Sent into a turn that ran.
            Some("attachment") => {
                let sent = row
                    .get("attachment")
                    .filter(|a| tool::text(a, "type") == Some("queued_command"));
                let (text, images) = user_words(sent.and_then(|a| a.get("prompt")));
                let Some(text) = crate::history::said_by_user(&text) else { return };
                if let Some(thread) = self.chat.thread_mut(task) {
                    thread.push(at, "", Kind::User { text, images, sent: Sent::Read });
                }
            }
            Some("assistant") => {
                if let Some(thread) = self.chat.thread_mut(task) {
                    thread.begin(at);
                }
                let mut row = row.clone();
                // Its file says whose it is; the row's own word is not needed.
                row["parent_tool_use_id"] = Value::Null;
                match task {
                    None => {
                        self.assistant(&row);
                        self.chat.phase = Phase::Starting;
                    }
                    Some(_) => {
                        let key = row.pointer("/message/id").and_then(Value::as_str);
                        let key = key.unwrap_or_default().to_owned();
                        let blocks = row.pointer("/message/content").and_then(Value::as_array);
                        for b in blocks.into_iter().flatten() {
                            self.block(task, at, &key, b, None);
                        }
                    }
                }
            }
            Some("system") if tool::text(row, "subtype") == Some("compact_boundary") => {
                let n = |key: &str| row.pointer(&format!("/compactMetadata/{key}"))?.as_u64();
                let kind = Kind::Compacted { before: n("preTokens"), after: n("postTokens") };
                self.chat.thread.push(at, "", kind);
            }
            Some("ai-title" | "custom-title") => {
                let title = tool::text(row, "customTitle").or_else(|| tool::text(row, "aiTitle"));
                if let Some(title) = title {
                    self.chat.title = Some(line(title));
                }
            }
            _ => {}
        }
    }

    /// The subagent a call of the past was: it ended with that run of the agent at the latest.
    fn replay_agent(&mut self, b: &Value, result: Option<&Value>) {
        let Some(id) = result.and_then(|r| tool::text(r, "agentId")).filter(|id| id_ok(id)) else {
            return;
        };
        let Some(call) = b.get("tool_use_id").and_then(Value::as_str) else { return };
        let Some(title) = self.chat.thread.tool(call).map(|t| t.title.clone()) else { return };
        if self.chat.task(id).is_none() {
            self.add_task(id, Some(call), TaskKind::Agent, &title, &Value::Null);
            let at = self.at();
            if let Some(task) = self.chat.task_mut(id) {
                task.status = TaskStatus::Done;
                (task.started, task.ended) = (None, at);
                task.thread = Thread::default();
            }
        }
    }

    /// The conversation of a workflow's agent `id` as far as it is written, `rows` of its file.
    pub(crate) fn step(&mut self, flow: &str, id: &str, past: &Past) {
        let Some(of) = self.chat.task(flow).and_then(|t| t.flow.as_ref()) else { return };
        let Some(step) = of.steps.iter().find(|s| s.id.as_deref() == Some(id)).cloned() else {
            return;
        };
        let now = self.now;
        if self.chat.task(id).is_none() {
            self.add_task(id, None, TaskKind::Agent, &step.name, &Value::Null);
        }
        let Some(task) = self.chat.task_mut(id) else { return };
        // A transcript starts over with other numbers, so nothing folded is mixed up.
        task.thread.clear();
        task.parent = Some(flow.to_owned());
        task.step_of = Some(flow.to_owned());
        past.each(|row| self.replay(row, Some(id)));
        self.now = now;
        if let Some(task) = self.chat.task_mut(id) {
            task.thread.cut |= past.cut;
            task.status = match step.state {
                StepState::Waits | StepState::Runs => TaskStatus::Running,
                StepState::Done => TaskStatus::Done,
                StepState::Failed => TaskStatus::Failed,
                StepState::Stopped => TaskStatus::Stopped,
            };
            (task.started, task.tokens) = (step.started, step.tokens);
            task.ended = step.started.zip(step.ms).map(|(from, ms)| from + ms);
            task.now = step.now;
            if !task.status.runs() {
                task.thread.end(task.ended, Outcome::Done);
            }
        }
        self.chat.revision += 1;
    }

    /// The user has yet to answer the questions in `input`, which the last program asked.
    pub(crate) fn still_asks(&mut self, input: &Value) {
        if let Some(all) = questions(input) {
            self.before = self.chat.ask(None, AskKind::Questions(all));
        }
    }

    /// The past is read: what it left open did not finish.
    pub(crate) fn replayed(&mut self, cut: bool) {
        self.chat.thread.cut |= cut;
        let ended = self.chat.thread.entries().last().and_then(|e| e.at);
        self.chat.thread.end(ended, Outcome::Done);
        self.chat.phase = Phase::Starting;
        self.chat.live = Live::Thinking;
        self.chat.limit = None;
        self.chat.signed_out = false;
        self.now = 0;
        self.chat.revision += 1;
    }
}

/// Whether the start of a task is a workflow's.
fn workflow(m: &Value) -> bool {
    tool::text(m, "task_type") == Some("local_workflow") || m.get("workflow_name").is_some()
}

fn user_words(content: Option<&Value>) -> (String, Vec<Picture>) {
    let text = match content {
        Some(Value::String(s)) => cut(s),
        Some(Value::Array(blocks)) => {
            let texts: Vec<&str> = blocks.iter().filter_map(|b| tool::text(b, "text")).collect();
            cut(&texts.join("\n"))
        }
        _ => String::new(),
    };
    (text, picture::of_blocks(content))
}
