//! Codex without its terminal: `codex app-server`, JSON-RPC with one object per line. It asks us
//! as we ask it; a request nobody here knows gets an error, never silence: the turn would hang.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::changes::same_place;
use crate::claude::{choice, set_sent, visible};
use crate::engine::{Engine, Message, new_id};
use crate::model::*;
use crate::page;
use crate::picture::{self, Picture};
use crate::tool;

/// Longer than this, a request is refused: nobody could read what is asked.
const MAX_ASK: usize = 512 * 1024;
/// At most this many files of one change; where it has more, no yes is taken for it.
const MAX_FILES: usize = 256;
/// At most this many models and skills of its lists.
const MAX_LIST: usize = 1024;

const READ: &str = "read";
const ASK: &str = "ask";
const AUTO: &str = "auto";
const PLAN: &str = "plan";
const FULL: &str = "full";

/// `(id, name, about, asks for nothing)`.
const MODES: [(&str, &str, &str, bool); 5] = [
    (READ, "Read only", "Asks before it changes or runs something", false),
    (ASK, "Ask first", "Works in this folder; asks before it goes beyond", false),
    (AUTO, "Auto", "Works alone; a second model checks risky steps", false),
    (PLAN, "Plan", "Reads and plans; changes nothing", false),
    (FULL, "Full access", "Runs everything and never asks", true),
];

/// What a request of ours was for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Initialize,
    /// The user's settings, before the conversation begins.
    Config,
    Account,
    Limits,
    Models,
    Skills,
    Thread,
    /// The entry of the message that began it.
    Turn(u64),
    /// Compacting or a review: a turn without a message of its own.
    Work,
    /// Model, effort and mode before.
    Settings(Option<String>, Option<String>, Option<String>),
    Commands,
    Stop(String),
    Quiet,
}

/// A question of the agent's that waits.
#[derive(Clone, Debug)]
struct Open {
    number: u64,
    /// `None`: our own, after a plan.
    request: Option<Value>,
    method: String,
    params: Value,
}

pub struct Codex {
    chat: Chat,
    now: u64,
    out: Vec<String>,
    next: u64,
    calls: HashMap<String, Call>,
    open: Vec<Open>,
    folder: String,
    resume: Option<String>,
    /// Whether it hears [`page::NOTE`].
    pages: bool,
    /// Model and mode it was started with.
    asked: (Option<String>, Option<String>),
    /// The user's own settings give it Full access.
    full: bool,
    /// The turn that runs in each thread.
    turns: HashMap<String, String>,
    /// Our messages by the id we gave them: the entry each is.
    sent: HashMap<String, u64>,
    /// The process of each command that runs on.
    processes: HashMap<String, String>,
    /// The effort each model starts with.
    defaults: HashMap<String, String>,
    /// Skills by name: where each lies.
    skills: HashMap<String, String>,
    /// Its own sandbox for this folder, with what the user's settings add to it.
    workspace: Option<Value>,
    /// When each window of the plan starts again (Unix ms), and how full it is.
    windows: [(Option<u64>, u8); 2],
    stopping: bool,
    said: bool,
    /// A plan was written in this turn.
    planned: bool,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Whether the user's settings `config` let it run everything and never ask.
fn is_full(config: &Value) -> bool {
    let picked = config.get("profiles").and_then(|p| p.get(str_of(config, "profile")));
    let set = |key| picked.and_then(|p| tool::text(p, key)).or_else(|| tool::text(config, key));
    let free = |sandbox: &str| sandbox == "danger-full-access";
    set("approval_policy") == Some("never") && set("sandbox_mode").is_none_or(free)
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

impl Codex {
    /// Talks about `folder`. `resume`: the conversation it goes on with. `mode`: the one it is
    /// started in, `None` for the user's own setting.
    pub fn new(
        folder: &str,
        resume: Option<&str>,
        model: Option<&str>,
        mode: Option<&str>,
    ) -> Codex {
        let mut chat = Chat { cwd: Some(folder.to_owned()), ..Chat::default() };
        chat.modes = MODES
            .iter()
            .map(|&(id, name, about, full)| Mode {
                id: id.into(),
                name: name.into(),
                about: about.into(),
                full,
                restarts: false,
            })
            .collect();
        let mut codex = Codex {
            chat,
            now: 0,
            out: Vec::new(),
            next: 0,
            calls: HashMap::new(),
            open: Vec::new(),
            folder: folder.to_owned(),
            resume: resume.map(str::to_owned),
            pages: true,
            asked: (model.map(str::to_owned), mode.map(str::to_owned)),
            full: false,
            turns: HashMap::new(),
            sent: HashMap::new(),
            processes: HashMap::new(),
            defaults: HashMap::new(),
            skills: HashMap::new(),
            workspace: None,
            windows: [(None, 0); 2],
            stopping: false,
            said: false,
            planned: false,
        };
        codex.request(
            Call::Initialize,
            "initialize",
            json!({"clientInfo": {"name": "trunkr", "title": "Trunkr",
                    "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true, "requestAttestation": false}}),
        );
        codex
    }

    /// The user wants no pages: it hears nothing of them.
    pub fn without_pages(self) -> Codex {
        Codex { pages: false, ..self }
    }

    fn at(&self) -> Option<u64> {
        (self.now > 0).then_some(self.now)
    }

    fn request(&mut self, call: Call, method: &str, params: Value) {
        self.next += 1;
        // Not a number: those are the agent's own.
        let id = format!("t{}", self.next);
        let mut m = json!({"id": id, "method": method});
        if !params.is_null() {
            m["params"] = params;
        }
        self.out.push(m.to_string());
        self.calls.insert(id, call);
    }

    /// The id of a message that goes out with what the user does now: a next app's engine, which does
    /// it again, has to know it by the same one ([`crate::record`]).
    fn id_of_now(&self) -> String {
        format!("a{}-{}", self.now, self.next)
    }

    fn respond(&mut self, id: &Value, result: Value) {
        self.out.push(json!({"id": id, "result": result}).to_string());
    }

    fn refuse(&mut self, id: &Value, why: &str) {
        self.out.push(json!({"id": id, "error": {"code": -32601, "message": why}}).to_string());
    }

    fn main(&self) -> &str {
        self.chat.session.as_deref().unwrap_or_default()
    }

    /// The transcript thread `id` is: the main one, or a subagent's. `None`: nobody's we know.
    fn place(&self, id: &str) -> Option<Option<String>> {
        if id.is_empty() || id == self.main() {
            return Some(None);
        }
        self.chat.task(id).map(|t| Some(t.id.clone()))
    }

    fn task(&self, id: &str, kind: TaskKind, title: &str) -> Task {
        let mut thread = Thread::default();
        if kind == TaskKind::Agent {
            thread.begin(self.at());
        }
        Task {
            id: id.to_owned(),
            tool: None,
            parent: None,
            kind,
            title: line(title),
            role: None,
            status: TaskStatus::Running,
            background: true,
            now: String::new(),
            started: self.at(),
            ended: None,
            tokens: None,
            calls: None,
            flow: None,
            step_of: None,
            thread,
            output: String::new(),
            output_cut: false,
            result: None,
        }
    }

    // ---- turns --------------------------------------------------------------------------------

    fn turn_runs(&mut self) {
        if self.chat.thread.open_turn().is_none() {
            self.chat.thread.begin(self.at());
            (self.said, self.stopping, self.planned) = (false, false, false);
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

    fn turn_started(&mut self, p: &Value) {
        let thread = str_of(p, "threadId").to_owned();
        let turn = p.get("turn").map(|t| str_of(t, "id")).unwrap_or_default();
        if !id_ok(turn) || !id_ok(&thread) {
            return;
        }
        let turn = turn.to_owned();
        let at = self.at();
        match self.place(&thread) {
            None => return,
            Some(None) => {
                let stop = self.stopping && !self.turns.contains_key(&thread);
                self.turn_runs();
                if stop {
                    self.stop_turn(&thread, &turn);
                }
            }
            Some(Some(task)) => {
                if let Some(task) = self.chat.task_mut(&task) {
                    if !task.status.runs() {
                        (task.status, task.ended) = (TaskStatus::Running, None);
                    }
                    task.thread.begin(at);
                }
            }
        }
        self.turns.insert(thread, turn);
    }

    fn stop_turn(&mut self, thread: &str, turn: &str) {
        // Its answer may never come; the turn's own end says that it stopped.
        self.request(Call::Quiet, "turn/interrupt", json!({"threadId": thread, "turnId": turn}));
    }

    fn turn_completed(&mut self, p: &Value) {
        let thread = str_of(p, "threadId");
        let Some(place) = self.place(thread) else { return };
        let turn = p.get("turn").unwrap_or(&Value::Null);
        self.turns.remove(thread);
        let outcome = match str_of(turn, "status") {
            "interrupted" => Outcome::Stopped,
            "failed" => Outcome::Failed,
            _ => Outcome::Done,
        };
        let at = self.at();
        if let Some(id) = place {
            self.withdraw(|o| str_of(&o.params, "threadId") == id);
            let Some(task) = self.chat.task_mut(&id) else { return };
            task.thread.end(at, outcome);
            (task.ended, task.now) = (at, String::new());
            task.status = match outcome {
                Outcome::Done => TaskStatus::Done,
                Outcome::Stopped => TaskStatus::Stopped,
                Outcome::Failed => TaskStatus::Failed,
            };
            task.result = task.thread.entries().iter().rev().find_map(|e| match &e.kind {
                Kind::Text { text, .. } => Some(text.clone()),
                _ => None,
            });
            return;
        }
        if let Some(error) = turn.get("error").filter(|e| !e.is_null()) {
            self.failed(error);
        }
        let main = self.main().to_owned();
        self.withdraw(|o| o.request.is_some() && str_of(&o.params, "threadId") == main);
        let runs = |e: &Entry| matches!(&e.kind, Kind::Tool(t) if t.kind == ToolKind::Shell && t.status == ToolStatus::Running);
        let left = self.chat.thread.entries().iter().rev().take(256).any(runs);
        self.chat.thread.end(at, outcome);
        for (_, entry) in std::mem::take(&mut self.sent) {
            self.chat.thread.edit(entry, |e| {
                if matches!(e.kind, Kind::User { sent: Sent::Waiting, .. }) {
                    set_sent(e, Sent::Unread);
                }
            });
        }
        (self.stopping, self.chat.live) = (false, Live::Thinking);
        if !matches!(self.chat.phase, Phase::Ended(_)) {
            self.chat.phase = Phase::Ready;
        }
        if left {
            self.refresh_commands();
        }
        if self.planned && outcome == Outcome::Done && self.chat.mode.as_deref() == Some(PLAN) {
            self.ask_plan();
        }
        self.planned = false;
    }

    /// Codex itself does not ask about its plan: the next message says how it goes on.
    fn ask_plan(&mut self) {
        let choices = vec![
            choice(ASK, "Start, ask first", Some("Asks before it leaves this folder".into()), true),
            choice(AUTO, "Start in Auto", Some("A second model checks risky steps".into()), true),
            choice("deny", "Keep planning", None, false),
        ];
        // The plan itself is the message above.
        if let Some(number) = self.chat.ask(None, AskKind::Plan { text: String::new(), choices }) {
            let (method, params) = (String::new(), Value::Null);
            self.open.push(Open { number, request: None, method, params });
        }
    }

    /// Something went wrong for good.
    fn failed(&mut self, error: &Value) {
        let info = error.get("codexErrorInfo").unwrap_or(&Value::Null);
        let status = info.as_object().and_then(|o| o.values().next());
        let status = status.and_then(|s| s.get("httpStatusCode")).and_then(Value::as_u64);
        if info.as_str() == Some("usageLimitExceeded") {
            // The window that is full says when it goes on.
            let full = self.windows.iter().filter(|(_, used)| *used >= 100);
            let until = full.filter_map(|(at, _)| *at).max();
            // Refused past its own reset it is not over: nobody knows when it is.
            self.chat.limit = Some(Limit { until: until.filter(|at| *at > self.now) });
        }
        if info.as_str() == Some("unauthorized") || status == Some(401) {
            self.chat.signed_out = true;
        }
        if !std::mem::replace(&mut self.said, true) {
            let at = self.at();
            self.chat.notice(at, &error_words(str_of(error, "message")), Level::Error);
        }
    }

    fn error(&mut self, p: &Value) {
        let Some(place) = self.place(str_of(p, "threadId")) else { return };
        let error = p.get("error").unwrap_or(&Value::Null);
        if p.get("willRetry").and_then(Value::as_bool) == Some(true) {
            if place.is_some() {
                return;
            }
            // "Reconnecting... 2/5"
            let words = str_of(error, "message");
            let tries = words.rsplit(' ').next().and_then(|n| n.split_once('/'));
            let tries = tries.and_then(|(n, of)| Some((n.parse().ok()?, of.parse().ok()?)));
            let (attempt, of) = tries.unwrap_or((1, 1));
            let at = self.now;
            let why = "No connection to the service".into();
            return self.live(Live::Retry { why, attempt, of, at });
        }
        match place {
            None => self.failed(error),
            Some(id) => {
                let (at, words) = (self.at(), error_words(str_of(error, "message")));
                if let Some(thread) = self.chat.thread_mut(Some(&id)) {
                    thread.push(at, "", Kind::Notice { text: words, level: Level::Error });
                }
            }
        }
    }

    // ---- items --------------------------------------------------------------------------------

    /// One item of a turn, begun or `done`: the same ones make up the history.
    fn item(&mut self, place: Option<&str>, at: Option<u64>, i: &Value, done: bool) {
        let id = str_of(i, "id");
        if !id_ok(id) {
            return;
        }
        match str_of(i, "type") {
            "userMessage" => self.user(place, at, id, i),
            "agentMessage" => self.words(place, at, id, str_of(i, "text"), done),
            "plan" => {
                self.planned |= place.is_none() && done;
                self.words(place, at, id, str_of(i, "text"), done);
            }
            "reasoning" => {
                let parts: Vec<&str> = list(i, "summary").filter_map(Value::as_str).collect();
                let ms = |key| i.get(key).and_then(Value::as_u64);
                let took = ms("completedAtMs").zip(ms("startedAtMs"));
                let took = took.and_then(|(end, start)| end.checked_sub(start)).filter(|_| done);
                self.thought(place, at, id, &parts.join("\n\n"), took, done);
            }
            "subAgentActivity" => self.agent(place, i),
            "contextCompaction" => {
                let Some(thread) = self.chat.thread_mut(place) else { return };
                if done && find(thread, id).is_none() {
                    thread.push(at, id, Kind::Compacted { before: None, after: None });
                }
                if place.is_none() {
                    self.live(if done { Live::Thinking } else { Live::Compacting });
                }
            }
            "enteredReviewMode" if done => {
                let Some(thread) = self.chat.thread_mut(place) else { return };
                let text = format!("Reviews {}", line(str_of(i, "review")));
                thread.push(at, id, Kind::Notice { text, level: Level::Quiet });
            }
            "exitedReviewMode" => self.words(place, at, id, str_of(i, "review"), done),
            _ => self.tool(place, at, id, i, done),
        }
    }

    fn user(&mut self, place: Option<&str>, at: Option<u64>, id: &str, i: &Value) {
        if let Some(entry) = self.sent.remove(str_of(i, "clientId")) {
            self.chat.thread.edit(entry, |e| {
                set_sent(e, Sent::Read);
                e.key = id.to_owned();
            });
            return;
        }
        let Some(thread) = self.chat.thread_mut(place) else { return };
        if find(thread, id).is_some() {
            return;
        }
        let texts: Vec<&str> = list(i, "content").filter_map(|c| tool::text(c, "text")).collect();
        let images = picture::of_blocks(i.get("content"));
        let text = cut(&texts.join("\n"));
        if !text.is_empty() || !images.is_empty() {
            thread.push(at, id, Kind::User { text, images, sent: Sent::Read });
        }
    }

    fn words(&mut self, place: Option<&str>, at: Option<u64>, id: &str, text: &str, done: bool) {
        let Some(thread) = self.chat.thread_mut(place) else { return };
        match find(thread, id) {
            Some(entry) => thread.edit(entry, |e| {
                if let Kind::Text { text: was, open } = &mut e.kind {
                    if done && !text.is_empty() {
                        *was = cut(text);
                    }
                    *open = !done;
                }
            }),
            None if text.trim().is_empty() => {}
            None => {
                thread.push(at, id, Kind::Text { text: cut(text), open: !done });
            }
        }
    }

    fn thought(
        &mut self,
        place: Option<&str>,
        at: Option<u64>,
        id: &str,
        text: &str,
        took: Option<u64>,
        done: bool,
    ) {
        let Some(thread) = self.chat.thread_mut(place) else { return };
        match find(thread, id) {
            Some(entry) => thread.edit(entry, |e| {
                if let Kind::Thought { text: was, open, ms } = &mut e.kind {
                    if done && !text.is_empty() {
                        *was = cut(text);
                    }
                    (*open, *ms) = (!done, took.or(*ms));
                }
            }),
            None if text.trim().is_empty() => {}
            None => {
                thread.push(at, id, Kind::Thought { text: cut(text), open: !done, ms: took });
            }
        }
    }

    /// More of a text that is being written.
    fn delta(&mut self, p: &Value, thought: bool) {
        let (id, more) = (str_of(p, "itemId"), str_of(p, "delta"));
        let Some(place) = self.place(str_of(p, "threadId")).filter(|_| id_ok(id)) else { return };
        let at = self.at();
        let main = place.is_none();
        let Some(thread) = self.chat.thread_mut(place.as_deref()) else { return };
        match find(thread, id) {
            Some(entry) => thread.edit(entry, |e| {
                if let Kind::Text { text, .. } | Kind::Thought { text, .. } = &mut e.kind {
                    text.push_str(prefix(more, MAX_TEXT.saturating_sub(text.len())));
                }
            }),
            None if more.trim().is_empty() => {}
            None => {
                let text = cut(more);
                let kind = if thought {
                    Kind::Thought { text, open: true, ms: None }
                } else {
                    Kind::Text { text, open: true }
                };
                thread.push(at, id, kind);
            }
        }
        if main {
            self.live(if thought { Live::Thinking } else { Live::Writing });
        }
    }

    /// A next part of a summary stands apart from the one before.
    fn next_part(&mut self, p: &Value) {
        let Some(place) = self.place(str_of(p, "threadId")) else { return };
        let Some(thread) = self.chat.thread_mut(place.as_deref()) else { return };
        if let Some(entry) = find(thread, str_of(p, "itemId")) {
            thread.edit(entry, |e| {
                if let Kind::Thought { text, .. } = &mut e.kind {
                    text.push_str("\n\n");
                }
            });
        }
    }

    fn output(&mut self, p: &Value) {
        let (id, more) = (str_of(p, "itemId"), str_of(p, "delta"));
        let Some(place) = self.place(str_of(p, "threadId")) else { return };
        let join = |output: &mut String, was_cut: &mut bool| {
            output.push_str(more);
            // Not at every piece: the middle goes each time.
            if output.len() > 2 * MAX_OUTPUT {
                (*output, *was_cut) = (ends(output, MAX_OUTPUT).0, true);
            }
        };
        if let Some(thread) = self.chat.thread_mut(place.as_deref()) {
            thread.edit_tool(id, |t| join(&mut t.output, &mut t.output_cut));
        }
        if let Some(task) = self.chat.task_mut(id).filter(|t| t.kind == TaskKind::Command) {
            join(&mut task.output, &mut task.output_cut);
        }
    }

    fn tool(&mut self, place: Option<&str>, at: Option<u64>, id: &str, i: &Value, done: bool) {
        let Some(mut call) = read_tool(id, i) else { return };
        if !done && call.status != ToolStatus::Running {
            call.status = ToolStatus::Running;
        }
        if done && call.status == ToolStatus::Running {
            call.status = ToolStatus::Done;
        }
        if done && self.chat.task(id).is_some_and(|t| t.kind == TaskKind::Command) {
            let ended = self.at();
            self.processes.remove(id);
            if let Some(task) = self.chat.task_mut(id) {
                task.status = match call.status {
                    _ if task.status == TaskStatus::Stopping => TaskStatus::Stopped,
                    ToolStatus::Failed => TaskStatus::Failed,
                    ToolStatus::Stopped => TaskStatus::Stopped,
                    _ => TaskStatus::Done,
                };
                task.ended = ended;
                if !call.output.is_empty() {
                    (task.output, task.output_cut) = (call.output.clone(), call.output_cut);
                }
            }
        }
        let Some(thread) = self.chat.thread_mut(place) else { return };
        let known = thread.edit_tool(id, |t| {
            if call.output.is_empty() {
                (call.output, call.output_cut) = (t.output.clone(), t.output_cut);
            }
            *t = call.clone();
        });
        if !known {
            thread.push(at, id, Kind::Tool(call));
        }
        if place.is_none() {
            self.live(Live::Thinking);
        }
    }

    /// A subagent began, went on or ended.
    fn agent(&mut self, place: Option<&str>, i: &Value) {
        let (id, thread) = (str_of(i, "id"), str_of(i, "agentThreadId"));
        if !id_ok(thread) || thread == self.main() {
            return;
        }
        let path = str_of(i, "agentPath");
        let name = path.rsplit('/').next().unwrap_or_default().replace('_', " ");
        let name = if name.is_empty() { "Subagent".to_owned() } else { line(&name) };
        let ended = str_of(i, "kind") == "completed";
        if self.chat.task(thread).is_none() {
            let mut task = self.task(thread, TaskKind::Agent, &name);
            task.parent = place.map(str::to_owned);
            task.tool = Some(id.to_owned());
            task.role = tool::text(i, "model").map(line);
            self.chat.add_task(task);
            let at = self.at();
            if let Some(thread) = self.chat.thread_mut(place) {
                let mut call = Tool::new(id, "Agent");
                (call.kind, call.title) = (ToolKind::Agent, name);
                call.status = ToolStatus::Done;
                thread.push(at, id, Kind::Tool(call));
            }
        }
        let at = self.at();
        if ended && let Some(task) = self.chat.task_mut(thread).filter(|t| t.status.runs()) {
            task.thread.end(at, Outcome::Done);
            (task.status, task.ended) = (TaskStatus::Done, at);
        }
    }

    // ---- what beside the turns is said --------------------------------------------------------

    fn limits(&mut self, v: &Value) {
        let limits = v.get("rateLimits").unwrap_or(&Value::Null);
        for key in ["primary", "secondary"] {
            let Some(w) = limits.get(key).filter(|w| !w.is_null()) else { continue };
            let Some(used) = w.get("usedPercent").and_then(Value::as_f64) else { continue };
            let used = used.round().clamp(0.0, 100.0) as u8;
            let minutes = w.get("windowDurationMins").and_then(Value::as_u64);
            let long = minutes.map_or(key == "secondary", |m| m > 24 * 60);
            let until = w.get("resetsAt").and_then(Value::as_u64).map(|s| s.saturating_mul(1000));
            self.windows[usize::from(long)] = (until, used);
            let resets = if long { &mut self.chat.resets.1 } else { &mut self.chat.resets.0 };
            *resets = until;
            let of = if long { &mut self.chat.plan.1 } else { &mut self.chat.plan.0 };
            *of = Some(used);
        }
    }

    /// The model, effort and mode as they are now, whoever set them.
    fn settings(&mut self, v: &Value, sandbox: &str, effort: &str) {
        if let Some(model) = tool::text(v, "model") {
            self.chat.model = Some(line(model));
        }
        if let Some(effort) = tool::text(v, effort) {
            self.chat.effort = Some(line(effort));
        }
        let boxed = v.get(sandbox).unwrap_or(&Value::Null);
        if str_of(boxed, "type") == "workspaceWrite" {
            self.workspace = Some(boxed.clone());
        }
        let plans = v.pointer("/collaborationMode/mode").and_then(Value::as_str) == Some(PLAN);
        let asks = v.get("approvalPolicy").and_then(Value::as_str).unwrap_or_default();
        let auto = matches!(str_of(v, "approvalsReviewer"), "auto_review" | "guardian_subagent");
        self.chat.mode = match (str_of(boxed, "type"), asks) {
            _ if plans => Some(PLAN),
            ("dangerFullAccess", "never") => Some(FULL),
            ("workspaceWrite", "on-request") if auto => Some(AUTO),
            ("workspaceWrite", "on-request") => Some(ASK),
            ("readOnly", _) => Some(READ),
            // The user's own mix, which is none of ours.
            _ => None,
        }
        .map(str::to_owned);
    }

    fn thread_is(&mut self, v: &Value) {
        let thread = v.get("thread").unwrap_or(&Value::Null);
        let Some(id) = tool::text(thread, "id").filter(|id| id_ok(id)) else {
            let at = self.at();
            return self.chat.over(at, "It started no conversation");
        };
        self.chat.session = Some(id.to_owned());
        self.chat.title = tool::text(thread, "name").map(line);
        if let Some(cwd) = tool::text(v, "cwd") {
            self.chat.cwd = Some(cwd.to_owned());
        }
        self.settings(v, "sandbox", "reasoningEffort");
        // Turned on in the run before, it ended with that.
        let full = |mode: &Option<String>| mode.as_deref() == Some(FULL);
        let given = self.full || full(&self.asked.1);
        if self.resume.is_some() && full(&self.chat.mode) && !given {
            self.set_mode(ASK);
        }
        for turn in list(thread, "turns") {
            self.replay(turn);
        }
        if self.chat.title.is_none() && !self.chat.thread.entries().is_empty() {
            self.chat.title = tool::text(thread, "preview").map(title_of);
        }
        if self.chat.phase == Phase::Starting {
            self.chat.phase = Phase::Ready;
        }
        let folder = self.folder.clone();
        self.request(Call::Skills, "skills/list", json!({"cwds": [folder]}));
    }

    /// A turn from before.
    fn replay(&mut self, turn: &Value) {
        let time = |key| turn.get(key).and_then(Value::as_u64).map(|s: u64| s.saturating_mul(1000));
        self.chat.thread.begin(time("startedAt"));
        let now = std::mem::replace(&mut self.now, time("startedAt").unwrap_or(0));
        for i in list(turn, "items") {
            self.item(None, time("startedAt"), i, true);
        }
        if let Some(error) = turn.get("error").filter(|e| !e.is_null()) {
            let text = error_words(str_of(error, "message"));
            self.chat.notice(time("completedAt"), &text, Level::Error);
        }
        let outcome = match str_of(turn, "status") {
            "completed" => Outcome::Done,
            "failed" => Outcome::Failed,
            _ => Outcome::Stopped,
        };
        self.chat.thread.end(time("completedAt"), outcome);
        // What ran then does not any more.
        for task in self.chat.tasks.iter_mut().filter(|t| t.status.runs()) {
            task.thread.end(time("completedAt"), Outcome::Done);
            (task.status, task.ended) = (TaskStatus::Done, time("completedAt"));
        }
        (self.now, self.planned) = (now, false);
    }

    fn told(&mut self, method: &str, p: &Value) {
        let at = self.at();
        let ours = |c: &Codex| c.place(str_of(p, "threadId")) == Some(None);
        match method {
            "turn/started" => self.turn_started(p),
            "turn/completed" => self.turn_completed(p),
            "item/started" | "item/completed" => {
                let Some(place) = self.place(str_of(p, "threadId")) else { return };
                let Some(item) = p.get("item") else { return };
                self.item(place.as_deref(), at, item, method == "item/completed");
            }
            "item/agentMessage/delta" | "item/plan/delta" => self.delta(p, false),
            "item/reasoning/summaryTextDelta" => self.delta(p, true),
            "item/reasoning/summaryPartAdded" => self.next_part(p),
            "item/commandExecution/outputDelta" => self.output(p),
            "turn/plan/updated" if ours(self) => {
                let todo = |(n, s): (usize, &Value)| Todo {
                    id: n.to_string(),
                    text: line(str_of(s, "step")),
                    state: tool::todo_state(str_of(s, "status")),
                };
                self.chat.todos = list(p, "plan").take(256).enumerate().map(todo).collect();
            }
            "thread/tokenUsage/updated" => {
                let n = |path: &str| p.pointer(path).and_then(Value::as_u64);
                let used = n("/tokenUsage/last/totalTokens");
                match self.place(str_of(p, "threadId")) {
                    Some(None) => {
                        let size = n("/tokenUsage/modelContextWindow").filter(|s| *s > 0);
                        self.chat.context = used.zip(size).or(self.chat.context);
                    }
                    Some(Some(id)) => {
                        if let Some(task) = self.chat.task_mut(&id) {
                            task.tokens = n("/tokenUsage/total/totalTokens");
                        }
                    }
                    None => {}
                }
            }
            "account/rateLimits/updated" => self.limits(p),
            "account/updated" => {
                if p.get("authMode").is_some_and(|m| !m.is_null()) {
                    self.chat.signed_out = false;
                }
            }
            "error" => self.error(p),
            "serverRequest/resolved" => {
                let id = p.get("requestId").cloned().unwrap_or(Value::Null);
                self.withdraw(|o| o.request.as_ref() == Some(&id));
            }
            "thread/started" if self.chat.session.is_none() => {
                let thread = p.get("thread").unwrap_or(&Value::Null);
                if thread.get("parentThreadId").is_none_or(Value::is_null) {
                    let id = tool::text(thread, "id").filter(|id| id_ok(id));
                    self.chat.session = id.map(str::to_owned);
                }
            }
            "thread/name/updated" if ours(self) => {
                self.chat.title = tool::text(p, "threadName").map(line).or(self.chat.title.take());
            }
            "thread/settings/updated" if ours(self) => {
                if let Some(s) = p.get("threadSettings") {
                    self.settings(s, "sandboxPolicy", "effort");
                }
            }
            "model/rerouted" if ours(self) => {
                if let Some(model) = tool::text(p, "toModel").map(line) {
                    self.chat.notice(at, &format!("Goes on with {model}"), Level::Warning);
                    self.chat.model = Some(model);
                }
            }
            "item/autoApprovalReview/completed" => {
                let status = p.pointer("/review/status").and_then(Value::as_str);
                let place = self.place(str_of(p, "threadId"));
                if let (Some("denied"), Some(place)) = (status, place) {
                    let why = p.pointer("/review/rationale").and_then(Value::as_str);
                    let text = format!("Held back: {}", line(why.unwrap_or("too risky")));
                    if let Some(thread) = self.chat.thread_mut(place.as_deref()) {
                        thread.push(at, "", Kind::Notice { text, level: Level::Warning });
                    }
                }
            }
            "warning" | "guardianWarning" => {
                if let Some(words) = tool::text(p, "message") {
                    self.chat.notice(at, words, Level::Warning);
                }
            }
            "configWarning" => {
                if let Some(words) = tool::text(p, "summary") {
                    self.chat.notice(at, words, Level::Warning);
                }
            }
            "mcpServer/startupStatus/updated" if str_of(p, "status") == "failed" => {
                let name = line(str_of(p, "name"));
                let text = format!("MCP server {name} did not start");
                self.chat.notice(at, &text, Level::Warning);
            }
            _ => {}
        }
    }

    // ---- what it asks -------------------------------------------------------------------------

    fn asked(&mut self, id: &Value, method: &str, p: &Value) {
        if p.to_string().len() > MAX_ASK {
            return self.refuse(id, "Too long to show to the user");
        }
        let place = self.place(str_of(p, "threadId"));
        let kind = match method {
            "item/commandExecution/requestApproval" => command_ask(p, self.chat.cwd.as_deref()),
            "item/fileChange/requestApproval" => {
                let place = place.clone().flatten();
                let thread = self.chat.thread_of(place.as_deref());
                file_ask(p, thread.and_then(|t| t.tool(str_of(p, "itemId"))))
            }
            "item/permissions/requestApproval" => access_ask(p, self.chat.cwd.as_deref()),
            "mcpServer/elicitation/request" => match server_ask(p) {
                Some(kind) => kind,
                None => {
                    let at = self.at();
                    self.respond(id, json!({"action": "cancel", "content": null}));
                    return self.chat.notice(
                        at,
                        "An MCP server asked for a form; use the terminal for it",
                        Level::Warning,
                    );
                }
            },
            "item/tool/requestUserInput" => match questions(p) {
                Some(questions) => AskKind::Questions(questions),
                None => return self.refuse(id, "The questions could not be read"),
            },
            _ => return self.refuse(id, "Unsupported request"),
        };
        // Whoever asks, the user sees it: a thread nobody announced asks as the main one.
        match self.chat.ask(place.flatten(), kind) {
            Some(number) => self.open.push(Open {
                number,
                request: Some(id.clone()),
                method: method.to_owned(),
                params: p.clone(),
            }),
            None => self.refuse(id, "Too many questions are open"),
        }
    }

    /// Takes away the questions nobody needs an answer to any more.
    fn withdraw(&mut self, gone: impl Fn(&Open) -> bool) {
        let numbers: HashSet<u64> =
            self.open.iter().filter(|o| gone(o)).map(|o| o.number).collect();
        self.open.retain(|o| !numbers.contains(&o.number));
        self.chat.asks.retain(|a| !numbers.contains(&a.number));
    }

    // ---- what it answers ----------------------------------------------------------------------

    fn answered(&mut self, m: &Value) {
        let Some(call) = m.get("id").and_then(Value::as_str).and_then(|id| self.calls.remove(id))
        else {
            return;
        };
        let at = self.at();
        if let Some(error) = m.get("error") {
            let why = error_words(str_of(error, "message"));
            match call {
                Call::Initialize | Call::Thread => self.chat.over(at, &why),
                // An older one: what the user's settings tell the agent stays all it is told.
                Call::Config => self.begin(None),
                Call::Turn(entry) => {
                    self.sent.retain(|_, e| *e != entry);
                    self.chat.thread.edit(entry, |e| set_sent(e, Sent::Unread));
                    self.not_begun(&why);
                }
                Call::Work => self.not_begun(&why),
                Call::Settings(model, effort, mode) => {
                    (self.chat.model, self.chat.effort, self.chat.mode) = (model, effort, mode);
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
                Call::Account | Call::Limits | Call::Models | Call::Skills => {}
                Call::Commands | Call::Quiet => {}
            }
            return;
        }
        let v = m.get("result").unwrap_or(&Value::Null);
        match call {
            Call::Initialize => self.initialized(),
            Call::Config => {
                self.full = is_full(v.get("config").unwrap_or(&Value::Null));
                let own = v.pointer("/config/developer_instructions").and_then(Value::as_str);
                let own = own.map(str::trim).filter(|own| !own.is_empty());
                let note = page::NOTE;
                let told = own.map_or_else(|| note.into(), |own| format!("{own}\n\n{note}"));
                self.begin(self.pages.then_some(told));
            }
            Call::Account => {
                self.chat.signed_out = v.get("account").is_some_and(Value::is_null)
                    && v.get("requiresOpenaiAuth").and_then(Value::as_bool) == Some(true);
            }
            Call::Limits => self.limits(v),
            Call::Models => self.models(v),
            Call::Skills => self.commands(v),
            Call::Thread => self.thread_is(v),
            Call::Turn(_) => {
                let main = self.main().to_owned();
                let turn = v.get("turn").map(|t| str_of(t, "id")).unwrap_or_default().to_owned();
                // One that already ended is not said again.
                if id_ok(&turn) && self.chat.working() && !self.turns.contains_key(&main) {
                    if self.stopping {
                        self.stop_turn(&main, &turn);
                    }
                    self.turns.insert(main, turn);
                }
            }
            Call::Commands => self.runs_on(v),
            Call::Settings(..) | Call::Stop(_) | Call::Work | Call::Quiet => {}
        }
    }

    /// A turn we asked for did not come about.
    fn not_begun(&mut self, why: &str) {
        let at = self.at();
        self.chat.notice(at, why, Level::Error);
        let main = self.main().to_owned();
        if !self.turns.contains_key(&main) && self.chat.working() {
            self.chat.thread.end(at, Outcome::Failed);
            self.chat.phase = Phase::Ready;
            self.stopping = false;
        }
    }

    fn initialized(&mut self) {
        self.out.push(json!({"method": "initialized"}).to_string());
        self.request(Call::Account, "account/read", json!({"refreshToken": false}));
        self.request(Call::Limits, "account/rateLimits/read", Value::Null);
        self.request(Call::Models, "model/list", json!({}));
        let p = json!({"cwd": self.folder, "includeLayers": false});
        self.request(Call::Config, "config/read", p);
    }

    /// Begins the conversation, or goes on with it. `told` takes the place of what the user's
    /// settings tell the agent, so it has that in it.
    fn begin(&mut self, told: Option<String>) {
        let mut p = json!({"cwd": self.folder});
        if let Some(told) = told {
            p["developerInstructions"] = json!(told);
        }
        if let (Some(model), _) = &self.asked {
            p["model"] = json!(model);
        }
        match self.asked.1.as_deref() {
            Some(FULL) => {
                (p["approvalPolicy"], p["sandbox"]) = (json!("never"), json!("danger-full-access"));
            }
            Some(AUTO) => {
                p["approvalPolicy"] = json!("on-request");
                p["approvalsReviewer"] = json!("auto_review");
                p["sandbox"] = json!("workspace-write");
            }
            _ => {}
        }
        match self.resume.clone() {
            Some(id) => {
                p["threadId"] = json!(id);
                self.request(Call::Thread, "thread/resume", p);
            }
            None => self.request(Call::Thread, "thread/start", p),
        }
    }

    fn models(&mut self, v: &Value) {
        self.chat.models.clear();
        for m in list(v, "data").take(MAX_LIST) {
            let Some(id) = tool::text(m, "id").filter(|id| id_ok(id)) else { continue };
            if m.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let model = tool::text(m, "model").unwrap_or(id);
            if let Some(effort) = tool::text(m, "defaultReasoningEffort") {
                self.defaults.insert(model.to_owned(), effort.to_owned());
            }
            let efforts = list(m, "supportedReasoningEfforts");
            self.chat.models.push(Model {
                id: id.to_owned(),
                resolved: model.to_owned(),
                name: tool::text(m, "displayName").map_or_else(|| line(id), line),
                about: line(str_of(m, "description")),
                efforts: efforts
                    .filter_map(|e| tool::text(e, "reasoningEffort").map(line))
                    .take(16)
                    .collect(),
            });
        }
    }

    fn commands(&mut self, v: &Value) {
        let command = |name: &str, about: &str, hint: &str| Command {
            name: name.into(),
            about: line(about),
            hint: hint.into(),
        };
        self.chat.commands = vec![
            command("compact", "Summarises the conversation to free up context", ""),
            command("review", "Reviews your uncommitted changes", "[what to look at]"),
        ];
        self.skills.clear();
        for s in list(v, "data").flat_map(|d| list(d, "skills")).take(MAX_LIST) {
            let (Some(name), Some(path)) = (tool::text(s, "name"), tool::text(s, "path")) else {
                continue;
            };
            let off = s.get("enabled").and_then(Value::as_bool) == Some(false);
            let taken = self.skills.contains_key(name) || matches!(name, "compact" | "review");
            if off || taken || !id_ok(name) || name.contains(char::is_whitespace) {
                continue;
            }
            let about = tool::text(s, "shortDescription").unwrap_or(str_of(s, "description"));
            self.chat.commands.push(command(name, about, ""));
            self.skills.insert(name.to_owned(), path.to_owned());
        }
    }

    // ---- commands that run on -----------------------------------------------------------------

    fn refresh_commands(&mut self) {
        if !self.calls.values().any(|c| *c == Call::Commands) {
            let id = self.main().to_owned();
            self.request(
                Call::Commands,
                "thread/backgroundTerminals/list",
                json!({"threadId": id}),
            );
        }
    }

    fn runs_on(&mut self, v: &Value) {
        let at = self.at();
        let mut runs = HashSet::new();
        for c in list(v, "data").take(MAX_TASKS) {
            let (id, process) = (str_of(c, "itemId"), str_of(c, "processId"));
            if !id_ok(id) || !id_ok(process) {
                continue;
            }
            runs.insert(id.to_owned());
            self.processes.insert(id.to_owned(), process.to_owned());
            if self.chat.task(id).is_some() {
                continue;
            }
            let title = tool::command_line(str_of(c, "command"));
            let mut task = self.task(id, TaskKind::Command, &title);
            task.tool = Some(id.to_owned());
            if let Some(entry) = self.chat.thread.entries().iter().rev().find(|e| e.key == id) {
                task.started = entry.at;
            }
            self.chat.thread.edit_tool(id, |t| {
                t.status = ToolStatus::Done;
                t.note = Some("Runs in the background".into());
                (task.output, task.output_cut) = (t.output.clone(), t.output_cut);
            });
            self.chat.add_task(task);
        }
        let over =
            |t: &&mut Task| t.kind == TaskKind::Command && t.status.runs() && !runs.contains(&t.id);
        for task in self.chat.tasks.iter_mut().filter(over) {
            task.status = match task.status {
                TaskStatus::Stopping => TaskStatus::Stopped,
                _ => TaskStatus::Done,
            };
            task.ended = at;
        }
    }

    // ---- what the user does -------------------------------------------------------------------

    fn change(&mut self, mut p: Value, was: Call) {
        p["threadId"] = json!(self.main());
        self.chat.revision += 1;
        self.request(was, "thread/settings/update", p);
    }

    fn was(&self) -> Call {
        Call::Settings(self.chat.model.clone(), self.chat.effort.clone(), self.chat.mode.clone())
    }

    fn collaboration(&self, mode: &str) -> Value {
        json!({"mode": mode, "settings": {"model": self.chat.model,
            "reasoning_effort": self.chat.effort, "developer_instructions": null}})
    }

    fn talk(&mut self, text: &str, input: Vec<Value>, images: Vec<Picture>, id: String) {
        let at = self.at();
        self.turn_runs();
        let kind = Kind::User { text: cut(text), images, sent: Sent::Waiting };
        let entry = self.chat.thread.push(at, "", kind);
        self.sent.insert(id.clone(), entry);
        if self.chat.title.is_none() && !text.is_empty() {
            self.chat.title = Some(title_of(text));
        }
        let main = self.main().to_owned();
        // In a turn that runs this goes into it, and after its end it begins the next one.
        self.request(
            Call::Turn(entry),
            "turn/start",
            json!({"threadId": main, "input": input, "clientUserMessageId": id}),
        );
    }
}

impl Engine for Codex {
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
        if matches!(self.chat.phase, Phase::Ended(_)) || !m.is_object() {
            return;
        }
        self.chat.revision += 1;
        let p = m.get("params").unwrap_or(&Value::Null);
        match (m.get("method").and_then(Value::as_str), m.get("id")) {
            (Some(method), Some(id)) => self.asked(id, method, p),
            (Some(method), None) => self.told(method, p),
            (None, Some(_)) => self.answered(&m),
            (None, None) => {}
        }
    }

    fn take_out(&mut self) -> Vec<String> {
        std::mem::take(&mut self.out)
    }

    fn send(&mut self, message: Message) {
        self.send_as(message, new_id());
    }

    fn send_as(&mut self, message: Message, id: String) {
        if matches!(self.chat.phase, Phase::Ended(_) | Phase::Starting) {
            return;
        }
        self.chat.revision += 1;
        let text = message.text.trim().to_owned();
        let main = self.main().to_owned();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let (command, rest) = (word.strip_prefix('/'), rest.trim());
        let alone = message.images.is_empty() && !self.chat.working();
        if command == Some("compact") && alone {
            self.turn_runs();
            self.chat.live = Live::Compacting;
            let p = json!({"threadId": main});
            return self.request(Call::Work, "thread/compact/start", p);
        }
        if command == Some("review") && alone {
            self.turn_runs();
            let target = if rest.is_empty() {
                json!({"type": "uncommittedChanges"})
            } else {
                json!({"type": "custom", "instructions": rest})
            };
            let p = json!({"threadId": main, "target": target});
            return self.request(Call::Work, "review/start", p);
        }
        let mut input: Vec<Value> = message
            .images
            .iter()
            .map(|i| match &i.path {
                Some(path) => json!({"type": "localImage", "path": path}),
                None => json!({"type": "image",
                    "url": format!("data:{};base64,{}", i.mime, i.base64)}),
            })
            .collect();
        let skill = command.and_then(|name| Some((name, self.skills.get(name)?.clone())));
        let words = match &skill {
            Some((name, _)) => format!("${name} {rest}").trim_end().to_owned(),
            None => text.clone(),
        };
        if !words.is_empty() {
            input.push(json!({"type": "text", "text": words, "text_elements": []}));
        }
        if let Some((name, path)) = skill {
            input.push(json!({"type": "skill", "name": name, "path": path}));
        }
        self.talk(&text, input, message.images.iter().map(Picture::from).collect(), id);
    }

    fn interrupt(&mut self) {
        if !self.chat.working() || std::mem::replace(&mut self.stopping, true) {
            return;
        }
        self.chat.live = Live::Stopping;
        self.chat.revision += 1;
        let main = self.main().to_owned();
        // Not begun yet: then it is stopped as soon as it has a name.
        if let Some(turn) = self.turns.get(&main).cloned() {
            self.stop_turn(&main, &turn);
        }
    }

    fn answer(&mut self, number: u64, answer: Answer) {
        let Some(at) = self.open.iter().position(|o| o.number == number) else { return };
        let Some(ask) = self.chat.asks.iter().find(|a| a.number == number).cloned() else { return };
        let open = self.open[at].clone();
        // The words for the agent after a no, and the mode it goes on in after a plan.
        let (mut words_after, mut goes_on, mut stops) = (None, None, false);
        let (response, receipt) = match (&ask.kind, &answer) {
            (AskKind::Questions(questions), Answer::Questions(given)) => {
                if given.len() != questions.len() || given.iter().all(Vec::is_empty) {
                    return;
                }
                let mut answers = serde_json::Map::new();
                let mut said = Vec::new();
                let asked = list(&open.params, "questions");
                for ((q, a), from) in questions.iter().zip(given).zip(asked) {
                    let id = str_of(from, "id").to_owned();
                    answers.insert(id, json!({"answers": a}));
                    if a.is_empty() {
                        continue;
                    }
                    let name = if q.header.is_empty() { line(&q.text) } else { q.header.clone() };
                    let secret = from.get("isSecret").and_then(Value::as_bool) == Some(true);
                    let a = if secret { "…".to_owned() } else { line(&a.join(", ")) };
                    said.push(format!("{name}: {a}"));
                }
                (json!({"answers": answers}), said.join(" · "))
            }
            (AskKind::Plan { choices, .. }, Answer::Choice { id, words }) => {
                let Some(choice) = choices.iter().find(|c| c.id == *id) else { return };
                if choice.allows {
                    goes_on = Some(id.clone());
                    (Value::Null, format!("Plan approved: {}", choice.label))
                } else {
                    words_after = Some(words.trim().to_owned()).filter(|w| !w.is_empty());
                    (Value::Null, "Kept planning".to_owned())
                }
            }
            (_, Answer::Dismiss) => {
                stops = open.request.is_some();
                (no(&open.method, true), "Not answered".to_owned())
            }
            (AskKind::Permission { choices, what, .. }, Answer::Choice { id, words }) => {
                let Some(choice) = choices.iter().find(|c| c.id == *id) else { return };
                let what = tool::command_line(what);
                if choice.allows {
                    let Some(yes) = yes(&open, id) else { return };
                    let label = if id == "accept" { "Allowed" } else { &choice.label };
                    (yes, format!("{label}: {what}"))
                } else if words.trim().is_empty() {
                    // A plain no stops the agent, which waits for what to do instead.
                    stops = true;
                    (no(&open.method, true), format!("Denied: {what}"))
                } else {
                    words_after = Some(words.trim().to_owned());
                    (no(&open.method, false), format!("Denied: {what}"))
                }
            }
            _ => return,
        };
        self.open.remove(at);
        self.chat.asks.retain(|a| a.number != number);
        if let Some(request) = &open.request {
            self.respond(request, response);
        }
        let at = self.at();
        if let Some(thread) = self.chat.thread_mut(ask.task.as_deref()) {
            thread.push(at, "", Kind::Notice { text: receipt, level: Level::Quiet });
        }
        self.chat.revision += 1;
        // The no to a command or a change stops the turn by itself.
        let by_itself =
            ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
        if stops && !by_itself.contains(&open.method.as_str()) {
            self.interrupt();
        }
        if let Some(mode) = goes_on {
            self.set_mode(&mode);
            let text = "Implement the plan.".to_owned();
            self.send_as(Message::says(text), self.id_of_now());
        }
        if let Some(text) = words_after {
            self.send_as(Message::says(text), self.id_of_now());
        }
    }

    fn set_model(&mut self, id: &str) {
        let Some(model) = self.chat.models.iter().find(|m| m.id == id).cloned() else { return };
        let was = self.was();
        let mut p = json!({"model": model.resolved});
        // An effort the new model does not know would fail with the next message.
        if !self.chat.effort.as_ref().is_some_and(|e| model.efforts.contains(e)) {
            self.chat.effort = self.defaults.get(&model.resolved).cloned();
            p["effort"] = json!(self.chat.effort);
        }
        self.chat.model = Some(model.resolved);
        self.change(p, was);
    }

    fn set_effort(&mut self, effort: &str) {
        if !self.chat.model_now().is_some_and(|m| m.efforts.iter().any(|e| e == effort)) {
            return;
        }
        let was = self.was();
        self.chat.effort = Some(effort.to_owned());
        self.change(json!({"effort": effort}), was);
    }

    fn set_mode(&mut self, id: &str) {
        if !self.chat.modes.iter().any(|m| m.id == id) || self.chat.mode.as_deref() == Some(id) {
            return;
        }
        let was = self.was();
        if id == PLAN {
            self.chat.mode = Some(id.to_owned());
            return self.change(json!({"collaborationMode": self.collaboration("plan")}), was);
        }
        let workspace = self.workspace.clone().unwrap_or_else(|| {
            json!({"type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": false})
        });
        let (asks, reviewer, sandbox) = match id {
            READ => ("on-request", "user", json!({"type": "readOnly", "networkAccess": false})),
            AUTO => ("on-request", "auto_review", workspace),
            FULL => ("never", "user", json!({"type": "dangerFullAccess"})),
            _ => ("on-request", "user", workspace),
        };
        let mut p = json!({"approvalPolicy": asks, "approvalsReviewer": reviewer,
            "sandboxPolicy": sandbox});
        if self.chat.mode.as_deref() == Some(PLAN) {
            p["collaborationMode"] = self.collaboration("default");
        }
        self.chat.mode = Some(id.to_owned());
        self.change(p, was);
    }

    fn stop_task(&mut self, id: &str) {
        let running = |t: &&mut Task| t.status == TaskStatus::Running;
        let Some(task) = self.chat.task_mut(id).filter(running) else { return };
        let kind = task.kind;
        let (method, p) = match kind {
            TaskKind::Command => {
                let Some(process) = self.processes.get(id).cloned() else { return };
                let p = json!({"threadId": self.main(), "processId": process});
                ("thread/backgroundTerminals/terminate", p)
            }
            TaskKind::Agent => {
                let Some(turn) = self.turns.get(id) else { return };
                ("turn/interrupt", json!({"threadId": id, "turnId": turn}))
            }
        };
        if let Some(task) = self.chat.task_mut(id) {
            task.status = TaskStatus::Stopping;
        }
        self.chat.revision += 1;
        self.request(Call::Stop(id.to_owned()), method, p);
    }

    fn refresh(&mut self) {
        if !self.calls.values().any(|c| *c == Call::Limits) && self.chat.session.is_some() {
            self.request(Call::Limits, "account/rateLimits/read", Value::Null);
        }
    }

    fn exited(&mut self, why: &str) {
        let at = self.at();
        self.open.clear();
        self.chat.over(at, why);
        self.chat.revision += 1;
    }
}

/// The entry that is item `id`.
fn find(thread: &Thread, id: &str) -> Option<u64> {
    thread.entries().iter().rev().take(512).find(|e| e.key == id).map(|e| e.id)
}

fn title_of(text: &str) -> String {
    let first = line(text);
    match prefix(&first, 80) {
        whole if whole.len() == first.len() => first,
        part => format!("{}…", part.trim_end()),
    }
}

/// An error's words: the service's own where it is wrapped in JSON.
fn error_words(text: &str) -> String {
    let inner = serde_json::from_str::<Value>(text).ok();
    let inner = inner.as_ref().and_then(|v| {
        v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str)
    });
    let words = inner.unwrap_or(text).trim();
    if words.is_empty() { "It did not work".to_owned() } else { cut(words) }
}

fn changes(i: &Value) -> Vec<FileChange> {
    let change = |c: &Value| {
        let (path, diff) = (str_of(c, "path"), str_of(c, "diff"));
        match c.pointer("/kind/type").and_then(Value::as_str) {
            // The whole file, not a diff.
            Some("add") => tool::written(path, diff),
            Some("delete") => tool::deleted(path, diff),
            _ => {
                let to = c.pointer("/kind/move_path").and_then(Value::as_str);
                // It names the new place once more, under the lines.
                let own = to.and_then(|_| diff.rsplit_once("\n\nMoved to: "));
                let own = own.filter(|(_, under)| !under.contains('\n')).map(|(own, _)| own);
                tool::moved(tool::unified(path, own.unwrap_or(diff)), to)
            }
        }
    };
    let mut all: Vec<FileChange> = list(i, "changes").take(MAX_FILES).map(change).collect();
    // The files left out belong to what is not shown.
    if list(i, "changes").nth(MAX_FILES).is_some()
        && let Some(last) = all.last_mut()
    {
        last.cut = true;
    }
    all
}

/// The command as the agent wrote it, without the shell that is wrapped around it.
fn command_of(i: &Value) -> String {
    let parts: Vec<&str> =
        list(i, "commandActions").filter_map(|a| tool::text(a, "command")).collect();
    if parts.is_empty() { str_of(i, "command").to_owned() } else { parts.join(" && ") }
}

fn pretty(v: &Value) -> String {
    if v.is_null() { String::new() } else { serde_json::to_string_pretty(v).unwrap_or_default() }
}

fn read_tool(id: &str, i: &Value) -> Option<Tool> {
    let kind = str_of(i, "type");
    let mut t = Tool::new(id, kind);
    t.status = match str_of(i, "status") {
        "completed" => ToolStatus::Done,
        "failed" => ToolStatus::Failed,
        "declined" | "interrupted" => ToolStatus::Stopped,
        _ => ToolStatus::Running,
    };
    match kind {
        "commandExecution" => {
            let actions: Vec<&Value> = list(i, "commandActions").collect();
            let of = |kind: &str| {
                !actions.is_empty() && actions.iter().all(|a| str_of(a, "type") == kind)
            };
            let command = command_of(i);
            (t.name, t.kind, t.title) =
                ("Shell".into(), ToolKind::Shell, tool::command_line(&command));
            if of("read") {
                let names: Vec<&str> = actions.iter().map(|a| str_of(a, "path")).collect();
                (t.kind, t.title) = (ToolKind::Read, line(&names.join(", ")));
            } else if of("search") {
                let words: Vec<&str> =
                    actions.iter().filter_map(|a| tool::text(a, "query")).collect();
                if !words.is_empty() {
                    (t.kind, t.title) = (ToolKind::Search, line(&words.join(", ")));
                }
            }
            t.detail = cut(&command);
            t.set_output(str_of(i, "aggregatedOutput"));
            t.exit = i.get("exitCode").and_then(Value::as_i64).and_then(|c| i32::try_from(c).ok());
        }
        "fileChange" => {
            t.changes = changes(i);
            (t.name, t.kind) = ("Edit".into(), ToolKind::Edit);
            t.title = tool::changed(&t.changes, list(i, "changes").count());
        }
        "mcpToolCall" => {
            let (server, name) = (str_of(i, "server"), str_of(i, "tool").replace('_', " "));
            (t.kind, t.title) = (ToolKind::Mcp, line(&format!("{server}: {name}")));
            t.name = t.title.clone();
            t.detail = cut(&pretty(i.get("arguments").unwrap_or(&Value::Null)));
            let error = i.pointer("/error/message").and_then(Value::as_str);
            let result = i.get("result").unwrap_or(&Value::Null);
            let texts: Vec<&str> =
                list(result, "content").filter_map(|c| tool::text(c, "text")).collect();
            t.set_output(error.unwrap_or(&texts.join("\n")));
        }
        "dynamicToolCall" => {
            t.name = line(str_of(i, "tool"));
            t.title = t.name.clone();
            t.detail = cut(&pretty(i.get("arguments").unwrap_or(&Value::Null)));
            let texts: Vec<&str> =
                list(i, "contentItems").filter_map(|c| tool::text(c, "text")).collect();
            t.set_output(&texts.join("\n"));
        }
        "webSearch" => {
            let action = i.get("action").unwrap_or(&Value::Null);
            let what = ["query", "url", "pattern"].iter().find_map(|k| tool::text(action, k));
            (t.name, t.kind) = ("Web".into(), ToolKind::Web);
            t.title = line(tool::text(i, "query").or(what).unwrap_or("The web"));
        }
        "imageView" => {
            (t.name, t.kind, t.title) = ("Picture".into(), ToolKind::Read, line(str_of(i, "path")));
            t.pictures = picture::file(str_of(i, "path")).into_iter().collect();
        }
        "collabAgentToolCall" => {
            t.kind = ToolKind::Agent;
            t.title = match str_of(i, "tool") {
                "spawnAgent" => "New subagent",
                "wait" => "Waits for its subagents",
                "closeAgent" => "Closes a subagent",
                "interruptAgent" => "Stops a subagent",
                "listAgents" => "Looks at its subagents",
                _ => "Writes to a subagent",
            }
            .into();
            t.name = "Agent".into();
            t.detail = cut(str_of(i, "prompt"));
        }
        _ => return None,
    }
    Some(t)
}

/// Whether the agent takes `decision` for a request; an older one does not say.
fn offers(p: &Value, decision: &str) -> bool {
    match p.get("availableDecisions").and_then(Value::as_array) {
        Some(all) => all.iter().any(|d| d.as_str() == Some(decision) || d.get(decision).is_some()),
        None => decision != "acceptWithExecpolicyAmendment",
    }
}

fn permission(kind: ToolKind, title: &str, what: &str, p: &Value, choices: Vec<Choice>) -> AskKind {
    AskKind::Permission {
        kind,
        title: title.into(),
        what: visible(what),
        reason: tool::text(p, "reason").map(visible),
        changes: Vec::new(),
        choices,
        words: true,
    }
}

/// Where it runs, if that is not the folder the chat is in.
fn elsewhere(p: &Value, cwd: Option<&str>) -> String {
    let here = |at: &&str| cwd.is_some_and(|cwd| same_place(at, cwd, None));
    match tool::text(p, "cwd").filter(|at| !here(at)) {
        Some(at) => format!("\nIn: {at}"),
        None => String::new(),
    }
}

fn command_ask(p: &Value, cwd: Option<&str>) -> AskKind {
    let network = p.get("networkApprovalContext").filter(|n| !n.is_null());
    // Exactly what would run, the shell around it too.
    let mut what = str_of(p, "command").to_owned();
    if what.is_empty() {
        what = command_of(p);
    }
    let title = match network {
        Some(n) => {
            what = format!("{}://{}\n{what}", str_of(n, "protocol"), str_of(n, "host"));
            "Allow this connection?"
        }
        // What it types into a program of its that runs.
        None if str_of(p, "kind") == "writeStdin" => "Type this into its terminal?",
        None => "Run this command?",
    };
    what.push_str(&elsewhere(p, cwd));
    if let Some(more) = p.get("additionalPermissions").filter(|m| !m.is_null()) {
        what = format!("{what}\nWith access to: {}", pretty(more));
    }
    let mut choices = vec![choice("accept", "Allow", None, true)];
    if offers(p, "acceptForSession") {
        let about = Some("The same again in this session".to_owned());
        choices.push(choice("acceptForSession", "Allow for this session", about, true));
    }
    let rule: Vec<&str> =
        list(p, "proposedExecpolicyAmendment").filter_map(Value::as_str).collect();
    if !rule.is_empty() && offers(p, "acceptWithExecpolicyAmendment") {
        let about = format!("Every command that begins with: {}", visible(&rule.join(" ")));
        choices.push(choice("always", "Always allow", Some(about), true));
    }
    choices.push(choice("deny", "Deny", None, false));
    permission(ToolKind::Shell, title, &what, p, choices)
}

fn file_ask(p: &Value, call: Option<&Tool>) -> AskKind {
    let of = call.map(|t| t.changes.clone()).unwrap_or_default();
    let root = tool::text(p, "grantRoot");
    let mut places = tool::places(&of);
    places.extend(root.map(str::to_owned));
    let title = tool::asks(&of);
    let about = match root {
        Some(root) => format!("Everything in {}", visible(root)),
        None => "The same files in this session".to_owned(),
    };
    let mut choices = vec![
        choice("accept", "Allow", None, true),
        choice("acceptForSession", "Allow for this session", Some(about), true),
        choice("deny", "Deny", None, false),
    ];
    if of.is_empty() {
        // Nobody can say yes to what does not show.
        choices.retain(|choice| !choice.allows);
        places.insert(0, "It did not say what changes: open it as a terminal to see it".into());
    }
    let mut kind = permission(ToolKind::Edit, title, &places.join("\n"), p, choices);
    if let AskKind::Permission { changes, .. } = &mut kind {
        *changes = of;
    }
    kind
}

fn access_ask(p: &Value, cwd: Option<&str>) -> AskKind {
    let what = pretty(p.get("permissions").unwrap_or(&Value::Null)) + &elsewhere(p, cwd);
    let choices = vec![
        choice("accept", "Allow", Some("For this turn".into()), true),
        choice("acceptForSession", "Allow for this session", None, true),
        choice("deny", "Deny", None, false),
    ];
    permission(ToolKind::Other, "Give more access?", &what, p, choices)
}

/// A server's question that a yes or no answers: nothing is to be filled in.
fn server_ask(p: &Value) -> Option<AskKind> {
    let fields = p.pointer("/requestedSchema/properties").and_then(Value::as_object);
    if str_of(p, "mode") != "form" || fields.is_some_and(|f| !f.is_empty()) {
        return None;
    }
    let mut what = str_of(p, "message").to_owned();
    if let Some(with) = p.pointer("/_meta/tool_params").filter(|v| !v.is_null()) {
        what = format!("{what}\n{}", pretty(with));
    }
    let title = format!("Allow {}?", line(str_of(p, "serverName")));
    let choices = vec![choice("accept", "Allow", None, true), choice("deny", "Deny", None, false)];
    Some(permission(ToolKind::Mcp, &title, &what, p, choices))
}

fn questions(p: &Value) -> Option<Vec<Question>> {
    let question = |q: &Value| {
        id_ok(str_of(q, "id")).then_some(())?;
        Some(Question {
            header: tool::text(q, "header").map(line).unwrap_or_default(),
            text: tool::text(q, "question")?.to_owned(),
            multi: false,
            options: list(q, "options")
                .filter_map(|o| {
                    let about = str_of(o, "description").to_owned();
                    Some((tool::text(o, "label")?.to_owned(), about))
                })
                .collect(),
        })
    };
    // Whole or not at all: an answer to a part would look like one to everything.
    let all: Option<Vec<Question>> = list(p, "questions").map(question).collect();
    all.filter(|l| !l.is_empty() && l.len() <= 16 && l.iter().all(|q| q.options.len() <= 32))
}

fn yes(open: &Open, id: &str) -> Option<Value> {
    Some(match open.method.as_str() {
        "item/permissions/requestApproval" => {
            // As it was asked: a part left out stays out.
            let mut given = open.params.get("permissions").cloned().unwrap_or(json!({}));
            if let Some(given) = given.as_object_mut() {
                given.retain(|_, v| !v.is_null());
            }
            let scope = if id == "acceptForSession" { "session" } else { "turn" };
            json!({"permissions": given, "scope": scope})
        }
        "mcpServer/elicitation/request" => json!({"action": "accept", "content": {}}),
        _ if id == "always" => {
            let rule = open.params.get("proposedExecpolicyAmendment")?;
            json!({"decision": {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": rule}}})
        }
        _ => json!({"decision": id}),
    })
}

fn no(method: &str, stop: bool) -> Value {
    match method {
        "item/permissions/requestApproval" => json!({"permissions": {}, "scope": "turn"}),
        "mcpServer/elicitation/request" => json!({"action": "decline", "content": null}),
        "item/tool/requestUserInput" => json!({"answers": {}}),
        _ => json!({"decision": if stop { "cancel" } else { "decline" }}),
    }
}
