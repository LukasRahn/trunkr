//! The hook: what Claude Code runs at every event of a session, and how a pane hears from its agent.
//!
//! The program is the helper's (`trunkr-askpass --pulse <event>`), as a copy in Claude Code's folder
//! ([`crate::hooks`]). It hands in its environment, the event's payload and the clock; here is what
//! it prints, one JSON object. Its `terminalSequence` Claude Code writes into its own terminal: a
//! private line `ESC ] 777 ; trunkr ; <json> BEL`, which the pane reads
//! ([`crate::parse_pulse_osc`]).
//!
//! It runs at every tool call, so it never fails and never waits: every access to a file on the way
//! may go wrong without costing the line. It can cost what that access fed, though: a folder of
//! subagents that cannot be read counts as none, so a Stop in the middle of a turn is then taken for
//! the final one. Outside a pane it says nothing at all. Where Claude Code would take a decision it
//! gets none: its question to the user stays as it is.
//!
//! The files it keeps have the form an older version's script had (`hook.cjs`, for Node.js): a Claude
//! Code that has been running since an update goes on with that one, on the same files.
//!
//! # The app's former name
//!
//! The app under its former name may be installed beside this one, with a hook of its own in the
//! same settings.json, and a shell it started may run on in this one. Claude Code then runs both
//! hooks at every event, and only one of them may answer:
//! - A pane of this app has only today's variables, so the former hook is silent there.
//! - A pane with the former variables is the former app's, or was kept running from it. This app
//!   takes them out of the panes it starts, so where both sets are there, the former app was started
//!   from one of our panes, and its own count. There the former hook answers, and this one only where
//!   Claude Code does not run that one, with the former line, which both apps read.

mod usage;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use trunkr_config::format::{parse, to_compact};
use trunkr_config::paths::agents_home;
use trunkr_core::clock::epoch_ms;
use trunkr_core::js::{js_space, js_truthy};
use trunkr_core::names;

use crate::accounts::read_json;
use crate::come_back::why_broke_off;
use crate::{Key, hooks, queue};

pub use usage::{HEADERS as USAGE_HEADERS, URL as USAGE_URL};

/// What the hook prints where it has nothing to say.
pub const SILENT: &str = r#"{"suppressOutput":true}"#;

/// A subagent's marker outlives a Stop, as the subagent does; one whose end got lost (a killed
/// process, a crashed session) must not hold back the Done for good.
const MARKER_TTL: Duration = Duration::from_secs(4 * 60 * 60);
/// Each mentioned path's length, and how many of them a line has.
const MENTION_LEN: usize = 300;
const MENTIONS: usize = 20;

/// A status as the line carries it.
type State = Map<String, Value>;

/// Where the hook runs: Claude Code's folder, and the pane, if there is one.
pub struct Hook {
    /// The account's own, as `CLAUDE_CONFIG_DIR` names it.
    base: PathBuf,
    pane: Option<Pane>,
    /// Billed by a key, off any plan.
    api_key: bool,
}

struct Pane {
    /// Of the app under its former name.
    former: bool,
    /// The user wants the plan's usage, and the files a prompt mentions.
    usage: bool,
    mentions: bool,
    /// The pane's own queue folder, which the app has vouched for: no path is made up here. `None` in
    /// a pane without one.
    queue: Option<PathBuf>,
}

impl Pane {
    fn from(set: impl Fn(&str) -> Option<OsString>) -> Option<Pane> {
        let former = set(names::OLD_PANE_ID_VAR).is_some();
        let [usage, mentions, queue] = if former {
            [names::OLD_USAGE_VAR, names::OLD_FILE_MENTIONS_VAR, names::OLD_QUEUE_DIR_VAR]
        } else {
            set(names::PANE_ID_VAR)?;
            [names::USAGE_VAR, names::FILE_MENTIONS_VAR, names::QUEUE_DIR_VAR]
        };
        Some(Pane {
            former,
            usage: set(usage).is_some(),
            mentions: set(mentions).is_some(),
            queue: set(queue).map(PathBuf::from),
        })
    }

    /// The line's bytes for `state`.
    fn line(&self, state: &State) -> String {
        let name = if self.former { names::OLD_PULSE_OSC } else { names::PULSE_OSC };
        format!("\x1b]777;{name}{}\x07", to_compact(state))
    }

    fn says(&self, state: &State) -> String {
        to_compact(&json!({"suppressOutput": true, "terminalSequence": self.line(state)}))
    }
}

/// An event's payload, field by field: only what is read is taken apart, so nothing else in it (a
/// tool's whole answer) costs time or the event. An empty text is as good as none.
struct Payload<'a>(HashMap<String, &'a RawValue>);

impl<'a> Payload<'a> {
    /// What is no object says nothing of the event; `None` for `null`, which is no payload.
    fn read(text: &'a str) -> Option<Payload<'a>> {
        let null = text.trim_ascii() == "null";
        (!null).then(|| Payload(serde_json::from_str(text).unwrap_or_default()))
    }

    fn get(&self, name: &str) -> Value {
        self.0.get(name).and_then(|raw| parse(raw.get()).ok()).unwrap_or(Value::Null)
    }

    fn text(&self, name: &str) -> String {
        match self.get(name) {
            Value::String(text) => text,
            _ => String::new(),
        }
    }

    /// Claude Code marks a subagent's own events with its id.
    fn is_subagents(&self) -> bool {
        js_truthy(&self.get("agent_id"))
    }

    fn session(&self) -> String {
        safe_id(self.text("session_id"))
    }

    /// The background work a Stop lists as still running (from Claude Code 2.1.319 on) that ends in a
    /// turn of its own: a subagent or a workflow, not a shell or a monitor that may run for good.
    /// `None` from an older Claude Code. It beats the markers, whose count an internal agent's end
    /// (prompt suggestions, /btw: they have no start) can take from a real subagent.
    fn running_agents(&self) -> Option<usize> {
        let tasks = self.get("background_tasks");
        let turns = |task: &&Value| {
            matches!(task["status"].as_str(), Some("running" | "pending"))
                && matches!(task["type"].as_str(), Some("subagent" | "workflow"))
        };
        Some(tasks.as_array()?.iter().filter(turns).count())
    }
}

/// `id` as a file's name, or nothing: joined into a path, another one could lead out of the hook's
/// folder. Claude Code's own ids are UUIDs.
fn safe_id(id: String) -> String {
    let leads_out = id.contains(['/', '\\', ':', '\0']) || id.contains("..") || id == ".";
    if leads_out { String::new() } else { id }
}

impl Hook {
    /// As this process was started.
    pub fn here() -> Hook {
        Hook::new(|name| std::env::var_os(name), agents_home())
    }

    /// `var` reads the environment; `home` is the home folder as Claude Code finds it. Without a
    /// folder of Claude Code's it is as outside a pane: its files would go into the user's project.
    pub fn new(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Hook {
        let set = |name: &str| var(name).filter(|value| !value.is_empty());
        let named = set("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let base = named.or_else(|| Some(home?.join(".claude")));
        Hook {
            pane: base.as_ref().and_then(|_| Pane::from(set)),
            base: base.unwrap_or_default(),
            api_key: set("ANTHROPIC_API_KEY").is_some(),
        }
    }

    /// The pane this hook answers in: none outside one, nor where the former hook does. There the
    /// event would be reported twice, and its pane's queued prompt taken by the wrong one.
    fn pane(&self) -> Option<&Pane> {
        self.pane.as_ref().filter(|pane| !(pane.former && self.former_hook_runs()))
    }

    /// Whether Claude Code runs the former hook as well: a hook's command names its folder.
    fn former_hook_runs(&self) -> bool {
        let settings = hooks::read_object(&self.base.join("settings.json")).unwrap_or_default();
        settings.get("hooks").is_some_and(|all| to_compact(all).contains(names::OLD_PULSE_DIR))
    }

    /// What to print for the event `name` (the hook's argument; without one, the payload says which it
    /// is). `payload` is asked for in a pane only. `refresh` starts the worker
    /// that asks for the plan's usage ([`Hook::refresh_usage`]) and does not wait for it.
    pub fn answer(
        &self,
        name: Option<&str>,
        payload: impl FnOnce() -> String,
        now: impl Fn() -> u64,
        refresh: impl FnOnce(),
    ) -> String {
        self.event(name, payload, now, refresh).unwrap_or_else(|| SILENT.to_owned())
    }

    fn event(
        &self,
        name: Option<&str>,
        payload: impl FnOnce() -> String,
        now: impl Fn() -> u64,
        refresh: impl FnOnce(),
    ) -> Option<String> {
        let pane = self.pane()?;
        let text = payload();
        let payload = Payload::read(&text)?;
        let now = now();
        let name = hooks::event_arg(name, &payload.text("hook_event_name"))?;
        // It comes instead of a Stop when the turn ends on an error (a rate limit, say): the same end
        // of the turn, but it takes no decision, so it cannot hand over a queued prompt.
        let failed = name == "stop-failure";
        let event = if failed { "stop" } else { name };
        // A subagent's own error: not the end of the main agent's turn.
        if failed && payload.is_subagents() {
            return None;
        }
        let sid = payload.session();
        let files = Files { dir: self.dir(), sid: if sid.is_empty() { "default" } else { &sid } };
        if let Some(said) = self.subagents_event(pane, event, &payload, &files, now) {
            return said;
        }
        // Claude Code compacts in the middle of a turn: its timer and its counts go on.
        if event == "start" && payload.text("source") == "compact" {
            return None;
        }
        if event == "notify" && !needs_approval(&payload) && is_silent_notification(&payload) {
            return None;
        }

        // The subagents that still run: a Stop while there are some ends no work, only a turn. The
        // markers and the turn's timer stay, so the final one reports the Done with the whole time.
        let listed = payload.running_agents().filter(|_| event == "stop");
        let running = listed.unwrap_or_else(|| files.running(now));
        let last = event == "stop" && running == 0;
        if event == "prompt" {
            files.start_turn(now);
        }
        let took = if last { files.end_turn(now) } else { None };
        if last || event == "start" || event == "end" {
            files.forget_subagents();
        }
        if matches!(event, "start" | "prompt" | "stop") && pane.usage && self.usage_is_due(now) {
            refresh();
        }

        let running = listed.unwrap_or_else(|| files.running(now));
        let mut state = state_of(event, &payload, running, took);
        if failed {
            state.insert("failed".into(), json!(true));
            // No more than a hint: a passing "too many requests" comes under the same name. The app
            // looks for what Claude Code wrote about it.
            if payload.text("error") == "rate_limit" {
                state.insert("limit".into(), json!(true));
            }
            let words = payload.text("last_assistant_message");
            if let Some(why) = why_broke_off(&payload.text("error"), &words) {
                state.insert("broke".into(), json!(why.name()));
            }
        }
        // shortcut: a session killed before its end leaves this file (a few hundred bytes), like its
        // turn's; clear them by age if that ever matters.
        if event != "end" {
            let tool = || payload.text("tool_name");
            let asks = matches!(event, "pre" | "ask") && key_for_tool(&tool()) == Key::Input;
            files.keep_main(&state, asks && safe_id(payload.text("agent_id")).is_empty());
        }
        if event == "prompt" && pane.mentions {
            let files = mentions(&payload.text("prompt"));
            if !files.is_empty() {
                state.insert("files".into(), json!(files));
            }
        }
        self.add_usage(pane, &mut state, now);

        // A `claude` that the agent starts (a tool's, a hook's, one in the background) inherits the
        // queue's folder and runs this same hook: only the pane's own session takes a prompt, or says
        // that it began or ended.
        let own = |dir: &&PathBuf| queue::is_panes_session(dir, &payload.text("session_id"));
        let queue = pane.queue.as_ref().filter(own);
        match (event, queue) {
            // Claude Code runs these hooks before its screen is up, and then never writes their line.
            // So the start is also left in a file, which the app hands to the pane.
            ("start", Some(dir)) => queue::note_start(dir, &to_compact(&state)),
            ("end", Some(dir)) => queue::forget_start(dir),
            // Only at the end of all the work: Claude would else get its next task in the middle of
            // this one.
            ("stop", Some(dir)) if last && !failed => {
                if let Some(prompt) = queue::take(dir) {
                    return Some(self.hand_over(pane, &prompt, &payload, &files, now));
                }
            }
            _ => {}
        }
        Some(pane.says(&state))
    }

    /// A Stop's answer that has Claude go on with `prompt`, reported as that prompt's own start
    /// rather than as Done. `decision` and `reason` belong at the top: in the `hookSpecificOutput` of
    /// other events a Stop ignores them.
    fn hand_over(
        &self,
        pane: &Pane,
        prompt: &str,
        payload: &Payload,
        files: &Files,
        now: u64,
    ) -> String {
        files.start_turn(now);
        let mut state = state_of("prompt", payload, 0, None);
        self.add_usage(pane, &mut state, now);
        to_compact(&json!({
            "suppressOutput": true,
            "terminalSequence": pane.line(&state),
            "decision": "block",
            "reason": format!("Sent to you in Trunkr while you were at work:\n\n{prompt}"),
        }))
    }

    /// A subagent's own event: its start, its end or a tool call. It keeps the count of them, and its
    /// line repeats the main agent's with the fresh one, so subagents side by side do not take turns
    /// in the header. `None`: not a subagent's.
    fn subagents_event(
        &self,
        pane: &Pane,
        event: &str,
        payload: &Payload,
        files: &Files,
        now: u64,
    ) -> Option<Option<String>> {
        let id = safe_id(payload.text("agent_id"));
        let tool = matches!(event, "pre" | "post");
        match event {
            // The main agent's own call, or a subagent that waits for the user: as any other.
            "pre" | "post" if id.is_empty() => return None,
            "pre" if key_for_tool(&payload.text("tool_name")) == Key::Input => return None,
            // An internal agent (prompt suggestions, /btw) left no marker: its calls say nothing.
            "pre" | "post" if !files.marker(&id).exists() => return Some(None),
            "pre" | "post" => {}
            "subagent-start" => files.add_marker(&id, now),
            "subagent-stop" => files.remove_marker(&id, payload.running_agents().is_some()),
            _ => return None,
        }
        let main = files.main();
        let key = main.as_ref().and_then(|main| main["k"].as_str()).unwrap_or_default();
        let resting = [Key::Done, Key::Input, Key::Ready, Key::Idle].map(Key::name);
        let mut state = match &main {
            Some(Value::Object(main)) if !key.is_empty() && !resting.contains(&key) => main.clone(),
            // A start or an end is no work of its own: an internal agent's end comes after the Done.
            _ if !tool => return Some(None),
            // Nor is a call while the main agent waits for the answer to its own question.
            Some(main) if key == Key::Input.name() && js_truthy(&main["ask"]) => {
                return Some(None);
            }
            // Any other wait (a permission, a form) ends with a call: it may have been this one's.
            _ => {
                let mut state = named(Key::Subagent);
                put(&mut state, "mode", mode(payload));
                put(&mut state, "sid", &payload.session());
                state
            }
        };
        let running = files.running(now);
        if running > 0 {
            state.insert("sub".into(), json!(running));
        }
        self.add_usage(pane, &mut state, now);
        Some(Some(pane.says(&state)))
    }

    /// The hook's folder in Claude Code's.
    fn dir(&self) -> PathBuf {
        self.base.join(names::PULSE_DIR)
    }
}

/// What the hook keeps about a session.
struct Files<'a> {
    dir: PathBuf,
    sid: &'a str,
}

impl Files<'_> {
    /// One empty file per running subagent, by its id. Nothing else goes in here: they are counted.
    fn markers(&self) -> PathBuf {
        self.dir.join("subagents").join(self.sid)
    }

    fn marker(&self, id: &str) -> PathBuf {
        self.markers().join(id)
    }

    /// When the turn began.
    fn turn(&self) -> PathBuf {
        self.dir.join(format!("turn-start-{}", self.sid))
    }

    /// The main agent's last line, which a subagent's event repeats.
    fn main_line(&self) -> PathBuf {
        self.dir.join("subagent-acts").join(format!("{}.json", self.sid))
    }

    /// Each marker and how old it is, by name.
    fn all_markers(&self) -> Vec<(PathBuf, u64)> {
        let Ok(entries) = fs::read_dir(self.markers()) else { return Vec::new() };
        let made = |path: PathBuf| {
            let at = fs::metadata(&path).and_then(|meta| meta.modified()).ok()?;
            Some((path, epoch_ms(at)))
        };
        let mut all: Vec<_> = entries.flatten().filter_map(|entry| made(entry.path())).collect();
        all.sort();
        all
    }

    /// How many subagents run; a marker that is too old goes.
    fn running(&self, now: u64) -> usize {
        let old = |at: u64| now.saturating_sub(at) > MARKER_TTL.as_millis() as u64;
        let (old, live): (Vec<_>, Vec<_>) =
            self.all_markers().into_iter().partition(|&(_, at)| old(at));
        for (marker, _) in old {
            let _ = fs::remove_file(marker);
        }
        live.len()
    }

    fn add_marker(&self, id: &str, now: u64) {
        let _ = fs::create_dir_all(self.markers());
        let unnamed = now.to_string();
        let marker = fs::File::create(self.marker(if id.is_empty() { &unnamed } else { id }));
        // One that is there already counts from now on: emptying an empty file leaves its time.
        let now = UNIX_EPOCH + Duration::from_millis(now);
        let _ = marker.and_then(|marker| marker.set_modified(now));
    }

    /// A subagent ended. Where Claude Code lists its tasks (`listed`), an id without a marker is an
    /// internal agent's and a lost marker goes at the Stop. An older one names no agent, or another:
    /// there the oldest marker goes, or a missed end would keep the turn "still working" for good.
    fn remove_marker(&self, id: &str, listed: bool) {
        let named = self.marker(id);
        let gone = if !id.is_empty() && named.exists() {
            Some(named)
        } else if !id.is_empty() && listed {
            None
        } else {
            self.all_markers().into_iter().min_by_key(|&(_, at)| at).map(|(marker, _)| marker)
        };
        if let Some(marker) = gone {
            let _ = fs::remove_file(marker);
        }
    }

    fn forget_subagents(&self) {
        let _ = fs::remove_dir_all(self.markers());
        let _ = fs::remove_file(self.main_line());
    }

    fn main(&self) -> Option<Value> {
        read_json(&self.main_line())
    }

    /// Keeps `state` without what only its own event says. `asks`: the main agent waits for the
    /// answer to its question.
    fn keep_main(&self, state: &State, asks: bool) {
        let mut kept = state.clone();
        for field in ["sub", "failed", "broke", "limit", "moves"] {
            kept.shift_remove(field);
        }
        if asks {
            kept.insert("ask".into(), json!(true));
        }
        let file = self.main_line();
        let _ = file.parent().map(fs::create_dir_all);
        let _ = fs::write(file, to_compact(&kept));
    }

    fn start_turn(&self, now: u64) {
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::write(self.turn(), now.to_string());
    }

    /// The turn is over: how long it took, in ms, if its start was noted.
    fn end_turn(&self, now: u64) -> Option<i64> {
        let text = fs::read_to_string(self.turn()).ok()?;
        let _ = fs::remove_file(self.turn());
        Some(now as i64 - text.trim().parse::<i64>().ok()?)
    }
}

/// `64000` → `1m4s`.
fn duration(ms: i64) -> String {
    let s = (ms + 500).div_euclid(1000);
    if s < 60 { format!("{s}s") } else { format!("{}m{}s", s / 60, s % 60) }
}

fn named(key: Key) -> State {
    let mut state = State::new();
    state.insert("k".into(), key.name().into());
    state.insert("label".into(), key.label().into());
    state
}

/// Puts a text into `state`, unless it is empty.
fn put(state: &mut State, name: &str, text: &str) {
    if !text.is_empty() {
        state.insert(name.into(), text.into());
    }
}

/// The status `event` stands for, while `running` subagents run; `took`: the turn that just ended.
fn state_of(event: &str, payload: &Payload, running: usize, took: Option<i64>) -> State {
    let tool = payload.text("tool_name");
    // A Stop with subagents still at work is no Done.
    let working = event == "stop" && running > 0;
    let mut state = named(if working { Key::Subagent } else { key_for_event(event, &tool) });
    if event == "pre" {
        put(&mut state, "detail", &detail(&tool, &payload.get("tool_input")));
    }
    put(&mut state, "mode", mode(payload));
    // Claude Code asks for leave to put a question of its own to the user, too.
    let approval = event == "ask" && key_for_tool(&tool) != Key::Input;
    if approval || event == "notify" && needs_approval(payload) {
        state.insert("needsApproval".into(), json!(true));
    }
    // No hook says that the user allowed it, so this one says what it does then.
    if approval {
        let mut then = State::new();
        put(&mut then, "k", key_for_tool(&tool).name());
        put(&mut then, "detail", &detail(&tool, &payload.get("tool_input")));
        state.insert("then".into(), then.into());
    }
    if running > 0 {
        state.insert("sub".into(), json!(running));
    }
    put(&mut state, "dur", &took.map(duration).unwrap_or_default());
    // Only a session's start names the model.
    if event == "start" {
        put(&mut state, "model", &payload.text("model"));
    }
    put(&mut state, "sid", &payload.session());
    // The folder Claude Code works in, which follows its `cd`. Not a subagent's, which can have a
    // worktree of its own.
    if !payload.is_subagents() {
        put(&mut state, "cwd", &payload.text("cwd"));
        // The session itself goes into a worktree or out of one: its tab goes along at once.
        if event == "post" && matches!(tool.as_str(), "EnterWorktree" | "ExitWorktree") {
            state.insert("moves".into(), json!(true));
        }
    }
    state
}

fn key_for_event(event: &str, tool: &str) -> Key {
    match event {
        "pre" => key_for_tool(tool),
        "post" | "prompt" => Key::Thinking,
        "stop" => Key::Done,
        "ask" | "notify" => Key::Input,
        "compact" => Key::Compacting,
        "start" => Key::Ready,
        "end" => Key::Idle,
        _ => Key::Tool,
    }
}

fn key_for_tool(tool: &str) -> Key {
    match tool {
        _ if tool.starts_with("mcp__") => Key::Mcp,
        "Bash" | "PowerShell" => Key::Shell,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Key::Editing,
        "Read" | "NotebookRead" => Key::Reading,
        // `Task` is what an older Claude Code calls it.
        "Agent" | "Task" => Key::Subagent,
        "WebSearch" | "WebFetch" => Key::Web,
        "TodoWrite" => Key::Planning,
        "Skill" => Key::Skill,
        "AskUserQuestion" => Key::Input,
        _ => Key::Tool,
    }
}

/// A few words on what a tool is about to do: a file's name, a command, a query, a host. The caps only
/// bound the line; the header cuts what does not fit.
fn detail(tool: &str, input: &Value) -> String {
    let text = |name: &str| input[name].as_str().filter(|text| !text.is_empty());
    let first = |a, b| text(a).or_else(|| text(b)).unwrap_or_default();
    match tool {
        "Bash" | "PowerShell" => cut(first("command", ""), 160),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" | "NotebookRead" => {
            let path = first("file_path", "notebook_path");
            path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned()
        }
        "Agent" | "Task" => cut(first("subagent_type", "description"), 80),
        "WebSearch" => cut(first("query", ""), 80),
        "WebFetch" => url::Url::parse(first("url", "")).map_or_else(|_| String::new(), host),
        _ => String::new(),
    }
}

/// The host, with its port unless that is the scheme's own.
fn host(url: url::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}

/// `text` on one line, of at most `max` characters as JavaScript counts them, "…" for the rest.
fn cut(text: &str, max: usize) -> String {
    let words: Vec<&str> = text.split(js_space).filter(|word| !word.is_empty()).collect();
    let text = words.join(" ");
    if text.encode_utf16().count() <= max {
        return text;
    }
    let mut left = max - 1;
    let fits = |c: &char| left.checked_sub(c.len_utf16()).map(|rest| left = rest).is_some();
    let mut cut: String = text.chars().take_while(fits).collect();
    cut.push('…');
    cut
}

/// The permission mode as the header names it.
fn mode(payload: &Payload) -> &'static str {
    match payload.text("permission_mode").as_str() {
        "plan" => "PLAN",
        "acceptEdits" => "AUTO-EDIT",
        "bypassPermissions" => "BYPASS",
        _ => "",
    }
}

fn needs_approval(payload: &Payload) -> bool {
    match payload.text("notification_type").as_str() {
        "" => payload.text("message").to_lowercase().contains("permission"),
        kind => kind == "permission_prompt",
    }
}

/// Whether nobody has to answer a notification. Of those that name their kind only these wait for
/// the user; the others tell what already happened, or come a minute after a turn while background
/// work still runs (`idle_prompt`). One without a kind (an older Claude Code) is judged by its text.
fn is_silent_notification(payload: &Payload) -> bool {
    match payload.text("notification_type").as_str() {
        "" => payload.text("message").to_lowercase().contains("waiting for your input"),
        "permission_prompt"
        | "elicitation_dialog"
        | "elicitation_url_dialog"
        | "agent_needs_input"
        | "quota_auto_resume_stale" => false,
        _ => true,
    }
}

/// The files a prompt names with an `@`, for the Files panel: no mail address (an `@` right after a
/// word), no path that leads up, no punctuation of the sentence. One that names no file is left for
/// the panel to find out.
fn mentions(prompt: &str) -> Vec<String> {
    let bytes = prompt.as_bytes();
    let in_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let in_path = |b: &&u8| in_word(**b) || b"._-/\\".contains(*b);
    let mut out: Vec<String> = Vec::new();
    // Where the last mention ended: the character before the next `@` comes after it.
    let mut end = 0;
    for (at, _) in prompt.match_indices('@') {
        let free = |b: u8| !(in_word(b) || b == b'@' || b == b'/');
        let starts = at == 0 || (at > end && free(bytes[at - 1]));
        let len = bytes[at + 1..].iter().take_while(in_path).count();
        if !starts || len == 0 {
            continue;
        }
        end = at + 1 + len;
        let path = prompt[at + 1..end].replace('\\', "/");
        let path = path.trim_end_matches('.');
        let path = path.strip_suffix('/').unwrap_or(path);
        if path.is_empty() || path.contains("..") {
            continue;
        }
        let path = &path[..path.len().min(MENTION_LEN)];
        if !out.iter().any(|known| known == path) {
            out.push(path.to_owned());
        }
        if out.len() == MENTIONS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests;
