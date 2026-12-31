//! Pulse: the per-pane agent status that the bundled Claude Code hook reports through the pane's
//! pty, as a private `ESC ] 777 ; <name> ; <json> BEL` line. Here are the vocabulary, the parsing
//! of an untrusted line, and the decisions the UI asks for. [`scan`] finds the lines in a pane's
//! raw output.
//!
//! Beside it, what else ties a pane to its agent: the hook ([`hook`]) and its registration
//! ([`hooks`]), the accounts a pane runs under ([`accounts`], Codex's folder for one in [`codex`])
//! and a conversation's way from one to another ([`carry`]), the ones there were ([`earlier`]), the
//! prompt queue the hook delivers
//! ([`queue`]), how long a question of Claude Code's stands ([`asking`]), and its own memory notes
//! across those accounts ([`memory`], on [`notes`]). When an account's plan is used up: the proof
//! of it ([`limits`]), and the mark the account keeps until its limit resets ([`failover`]). For
//! the user: the three states they read ([`state`]), who is blocked on them and for how long
//! ([`wait`]), the notices a status gives ([`display`]), the bell and the messages they go to
//! ([`bell`]), and the agent start a pane hears from a file instead ([`start`]). From Claude Code's
//! own transcripts: the tokens used in the last 30 days ([`usage`]), and how full a session's
//! context window is ([`context`]). Other agents than Claude Code (#283): OpenCode reports through
//! a bundled plugin ([`opencode`]), Codex only working or not, read off its window title
//! ([`title`]), as a few others show theirs there, and any program that speaks OSC 7501 itself
//! ([`program`], #759).

pub mod account_card;
pub mod accounts;
pub mod agent_session;
pub mod asking;
pub mod bell;
pub mod carry;
pub mod codex;
pub mod come_back;
pub mod commit_message;
pub mod context;
pub mod day;
pub mod display;
pub mod earlier;
pub mod failover;
pub mod handoff;
pub mod hook;
pub mod hooks;
pub mod later;
pub mod limits;
pub mod memory;
pub mod notes;
pub mod opencode;
pub mod plan_pace;
pub mod plugins_copy;
pub mod program;
pub mod prompt_edit;
pub mod prompts;
pub mod queue;
pub mod quiet;
pub mod remote_hooks;
pub mod scan;
pub mod send;
pub mod sign_in;
pub mod start;
pub mod state;
pub mod title;
pub mod uninstall;
pub mod usage;
pub mod wait;

use serde_json::Value;
use trunkr_config::format::parse;
use trunkr_core::names;

/// What follows `777;` in a line of ours; a stray OSC 777 of another program lacks it.
pub const PULSE_PREFIX: &str = names::PULSE_OSC;
/// The same in a line from under the app's former name: a pane that has run since, or our hook in
/// one ([`parse_pulse_osc`] takes both).
pub const OLD_PULSE_PREFIX: &str = names::OLD_PULSE_OSC;

/// The hook's fine-grained state keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Shell,
    Editing,
    Reading,
    Subagent,
    Web,
    Planning,
    Skill,
    Mcp,
    Thinking,
    Tool,
    Compacting,
    Done,
    Input,
    Ready,
    Idle,
}

/// Each key as the line writes it, and as the header names it.
const KEY_NAMES: [(Key, &str, &str); 15] = [
    (Key::Shell, "shell", "Shell"),
    (Key::Editing, "editing", "Editing"),
    (Key::Reading, "reading", "Reading"),
    (Key::Subagent, "subagent", "Subagent"),
    (Key::Web, "web", "Searching"),
    (Key::Planning, "planning", "Planning"),
    (Key::Skill, "skill", "Skill"),
    (Key::Mcp, "mcp", "MCP"),
    (Key::Thinking, "thinking", "Thinking"),
    (Key::Tool, "tool", "Working"),
    (Key::Compacting, "compacting", "Compacting"),
    (Key::Done, "done", "Done"),
    (Key::Input, "input", "Needs input"),
    (Key::Ready, "ready", "Ready"),
    (Key::Idle, "idle", "Idle"),
];

impl Key {
    /// The key as the hook writes it.
    pub fn name(self) -> &'static str {
        KEY_NAMES.iter().find(|(k, ..)| *k == self).map_or("", |&(_, n, _)| n)
    }

    /// What the hook says of it, for the header.
    pub(crate) fn label(self) -> &'static str {
        KEY_NAMES.iter().find(|(k, ..)| *k == self).map_or("", |&(.., l)| l)
    }

    fn from_name(name: &str) -> Option<Key> {
        KEY_NAMES.iter().find(|(_, n, _)| *n == name).map(|&(k, ..)| k)
    }

    /// The coarse status the UI shows for this key.
    pub fn status(self) -> Status {
        match self {
            Key::Input => Status::Waiting,
            Key::Done => Status::Done,
            Key::Ready | Key::Idle => Status::Idle,
            _ => Status::Working,
        }
    }
}

/// The agent a status comes from (#283). The Claude Code hook names none, so a line without one
/// is Claude's, as every line was before; so is one with a name not listed here (dropped, like a
/// bad `sid`). What only Claude Code has (the model, the queue, the context fill, a resume) hangs
/// on [`Agent::Claude`], not on a status having come at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    OpenCode,
    /// Any program that reports its own status through OSC 7501 ([`program`], #759).
    Program,
}

const AGENT_NAMES: [(Agent, &str, &str); 4] = [
    (Agent::Claude, "claude", "Claude"),
    (Agent::Codex, "codex", "Codex"),
    (Agent::OpenCode, "opencode", "OpenCode"),
    (Agent::Program, "program", "Program"),
];

impl Agent {
    /// The agent as a line names it.
    pub fn name(self) -> &'static str {
        AGENT_NAMES.iter().find(|(a, ..)| *a == self).map_or("", |&(_, n, _)| n)
    }

    /// The agent as the header names it.
    pub fn label(self) -> &'static str {
        AGENT_NAMES.iter().find(|(a, ..)| *a == self).map_or("", |&(.., l)| l)
    }

    /// The agent called `name` there; `None` for one that reports nothing of its own.
    pub fn from_name(name: &str) -> Option<Agent> {
        AGENT_NAMES.iter().find(|(_, n, _)| *n == name).map(|&(a, ..)| a)
    }
}

/// The coarse status; what the user reads of it is [`state::AgentState`]. `Exited` the app sets
/// itself when the shell ends, and a program's OSC 7501 `error` ([`program`]); no Pulse line
/// carries it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Working,
    Waiting,
    Done,
    #[default]
    Idle,
    Exited,
}

/// What a pane holds after a line: the coarse status and the facts that came with it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PulseInfo {
    /// Who reported it.
    pub agent: Agent,
    pub status: Status,
    /// The hook's own key (#808): `status` collapses eleven working keys into one, but `detail`
    /// is a file for `reading`/`editing` and a command for `shell`. `None` for `Exited`.
    pub key: Option<Key>,
    pub label: String,
    /// A file name, a command, a query or a host.
    pub detail: Option<String>,
    /// The permission mode: `PLAN`, `AUTO-EDIT`, `BYPASS`.
    pub mode: Option<String>,
    pub needs_approval: bool,
    /// What it does once the user allows it, and the `detail` of that.
    pub then: Option<(Key, Option<String>)>,
    /// Running subagents.
    pub sub: Option<f64>,
    /// The turn's duration, `4s` or `1m4s`.
    pub dur: Option<String>,
    /// Plan usage of the pane's account in percent: the 7-day and the 5-hour limit.
    pub wk: Option<u8>,
    pub s5: Option<u8>,
    /// The model, reported once at session start.
    pub model: Option<String>,
    /// The agent's session id, shape-checked ([`is_session_id`]): Claude Code's or OpenCode's.
    pub sid: Option<String>,
    /// What the agent calls that session: OpenCode's, which says it in its line.
    pub title: Option<String>,
    /// The folder the agent works in (#398), shape-checked ([`is_folder_text`]).
    pub cwd: Option<String>,
    /// Its session itself goes to another folder with this line or the next (into a worktree or out
    /// of one), where `cwd` else may be a `cd` for one command.
    pub moves: bool,
    /// The turn broke off with an error.
    pub failed: bool,
    /// Why, where the app has more to say of it ([`come_back::why_broke_off`]).
    pub broke: Option<come_back::Why>,
    /// Nobody said this: the program was seen to be gone ([`program::gone`]).
    pub unsaid: bool,
    /// It may be at a limit of its plan. A hint, no more: any program in the pane can print the
    /// line ([`limits`] has the proof).
    pub limit: bool,
    /// OpenCode's, at a limit: when it tries again (ms), and the provider that refused.
    pub until: Option<u64>,
    pub provider: Option<String>,
}

impl PulseInfo {
    /// `agent` got its turn done, where nothing but its rest says so.
    pub fn done(agent: Agent) -> PulseInfo {
        let (status, key) = (Status::Done, Some(Key::Done));
        PulseInfo { agent, status, key, label: "Done".into(), ..PulseInfo::default() }
    }
}

// The caps sit above anything the hook emits, so no real line is ever cut: `detail` is a
// 160-char command, an 80-char query, a file name (255) or a host (253); labels and modes come
// from its fixed tables.
const MAX_LABEL: usize = 64;
const MAX_DETAIL: usize = 256;
const MAX_MODE: usize = 32;
const MAX_MODEL: usize = 64;
const MAX_TITLE: usize = 200;
/// The last moment a date can be, in ms.
const MAX_TIME: f64 = 8_640_000_000_000_000.0;
/// Far above a real path (Windows' long paths end at 32767 UTF-16 units, Linux's at 4096 bytes).
const MAX_CWD: usize = 4096;

/// A line's payload (what follows `777;`) as the pane's new status, or `None` when it is not ours
/// or malformed. Every string on this wire is untrusted (#468): any program writing to the pane
/// can forge a line, and the strings reach the header and an OS notification. So each is stripped
/// of control, bidi and zero-width characters and capped; `dur`, `sid` and `cwd` are
/// shape-checked and dropped when they do not fit.
pub fn parse_pulse_osc(data: &str) -> Option<PulseInfo> {
    let line = data.strip_prefix(PULSE_PREFIX).or_else(|| data.strip_prefix(OLD_PULSE_PREFIX))?;
    let p = parse(line).ok()?;
    let name = p.get("k")?.as_str()?;
    let key = Key::from_name(name)?;
    let label = clamp_field(&p["label"], MAX_LABEL);
    let mut info = PulseInfo {
        agent: p["agent"].as_str().and_then(Agent::from_name).unwrap_or_default(),
        status: key.status(),
        key: Some(key),
        label: if label.is_empty() { name.to_string() } else { label },
        ..PulseInfo::default()
    };
    if p["detail"].is_string() {
        info.detail = Some(clamp_field(&p["detail"], MAX_DETAIL));
    }
    let model = clamp_model(&p["model"]);
    if !model.is_empty() {
        info.model = Some(model);
    }
    if p["mode"].is_string() {
        info.mode = Some(clamp_field(&p["mode"], MAX_MODE));
    }
    info.needs_approval = p["needsApproval"] == true;
    let (then, detail) = (&p["then"]["k"], clamp_field(&p["then"]["detail"], MAX_DETAIL));
    let then = then.as_str().and_then(Key::from_name).filter(|key| key.status() == Status::Working);
    info.then = then
        .filter(|_| info.needs_approval)
        .map(|key| (key, Some(detail).filter(|detail| !detail.is_empty())));
    // A number carries no control character and no length worth capping.
    info.sub = p["sub"].as_f64();
    info.dur = p["dur"].as_str().filter(|d| is_duration(d)).map(str::to_string);
    info.sid = p["sid"].as_str().filter(|s| is_session_id(s)).map(str::to_string);
    let title = clamp_field(&p["title"], MAX_TITLE);
    info.title = Some(title).filter(|title| info.sid.is_some() && !title.trim().is_empty());
    info.cwd = p["cwd"].as_str().filter(|s| is_folder_text(s)).map(str::to_string);
    info.moves = p["moves"] == true;
    info.wk = clamp_pct(&p["wk"]);
    info.s5 = clamp_pct(&p["s5"]);
    info.failed = p["failed"] == true;
    let broke = p["broke"].as_str().and_then(come_back::Why::from_name);
    info.broke = broke.filter(|why| info.failed && why.broke_off());
    info.limit = p["limit"] == true;
    if info.limit {
        let time = p["until"].as_f64().filter(|at| (1.0..=MAX_TIME).contains(at));
        info.until = time.map(|at| at as u64);
        info.provider = p["provider"].as_str().filter(|s| is_provider(s)).map(str::to_string);
    }
    Some(info)
}

/// A model name from an untrusted source, cleaned and capped like every string on the wire; `""`
/// for a non-string.
pub fn clamp_model(v: &Value) -> String {
    clamp_field(v, MAX_MODEL)
}

/// Whether `s` has the shape of an agent's session id: letters, digits, `_` and `-`, at most
/// 64, never a leading `-`. It is an identity (matched against sessions on disk, typed into a shell
/// by Resume), so a value that does not fit is dropped, never cleaned up. Do not widen it.
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Whether `s` has the shape of a provider's id in OpenCode (`opencode-go`, `github-copilot`): it is
/// compared with the accounts' own, so one that does not fit is dropped.
fn is_provider(s: &str) -> bool {
    let fits = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.');
    (1..=64).contains(&s.len()) && s.bytes().all(fits)
}

/// Whether `s` could be a folder's path: at most [`MAX_CWD`] bytes, nothing that changes how a
/// line renders. A path is an identity (a dialog names it, a workspace may switch to it), so one
/// that does not fit is dropped, never cleaned up.
pub fn is_folder_text(s: &str) -> bool {
    (1..=MAX_CWD).contains(&s.len()) && !s.chars().any(strippable)
}

/// The folder an agent's session started in: the one its first line named (#398). An agent that
/// reports another one later has moved there itself; one the user started in a folder has not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionFolder(Option<(String, String)>);

impl SessionFolder {
    /// Takes `info` in: the folder it names, when its agent moved there after its session started.
    /// The first line of a session (a new session id) is where that one starts.
    pub fn moved<'a>(&mut self, info: &'a PulseInfo) -> Option<&'a str> {
        let (sid, cwd) = (info.sid.as_deref()?, info.cwd.as_deref()?);
        match &self.0 {
            Some((started, at)) if started == sid => (at != cwd).then_some(cwd),
            _ => {
                self.0 = Some((sid.to_owned(), cwd.to_owned()));
                None
            }
        }
    }
}

/// The status a keystroke leaves behind that no hook reports (#1355), or `None` for no change.
/// Claude Code runs no Stop hook when the user interrupts, so a bare Esc (the one byte; Alt+key
/// and arrows send longer sequences) into a working or waiting pane puts it back at its prompt:
/// an interrupt, or a dismissed question or permission prompt. So does its Ctrl+C, which at rest
/// only clears the prompt; Codex says itself what one did. The session's facts stay (mode,
/// usage, model, sid); the turn's go. A program that reports its own status says when it goes on
/// (#860): its Esc may only leave an input mode. So does OpenCode's plugin, and there a first Esc
/// only asks for a second one.
pub fn status_after_key(data: &[u8], info: Option<&PulseInfo>) -> Option<PulseInfo> {
    let info = info?;
    let interrupts = match info.agent {
        Agent::Claude => matches!(data, b"\x1b" | b"\x03"),
        Agent::Codex => data == b"\x1b",
        Agent::OpenCode | Agent::Program => false,
    };
    let in_turn = matches!(info.status, Status::Working | Status::Waiting);
    (interrupts && in_turn).then(|| at_rest(info))
}

/// The agent of `info` is back at its prompt, with nothing that hooks have said of it since.
pub(crate) fn at_rest(info: &PulseInfo) -> PulseInfo {
    without_turn(info, Key::Ready, "Ready")
}

/// It goes on with its turn: with what it asked leave for, if it said so.
pub(crate) fn in_turn(info: &PulseInfo) -> PulseInfo {
    match &info.then {
        Some((key, detail)) => {
            PulseInfo { detail: detail.clone(), ..without_turn(info, *key, key.label()) }
        }
        None => without_turn(info, Key::Tool, "Working"),
    }
}

fn without_turn(info: &PulseInfo, key: Key, label: &str) -> PulseInfo {
    PulseInfo {
        agent: info.agent,
        status: key.status(),
        key: Some(key),
        label: label.into(),
        mode: info.mode.clone(),
        wk: info.wk,
        s5: info.s5,
        model: info.model.clone(),
        sid: info.sid.clone(),
        title: info.title.clone(),
        ..PulseInfo::default()
    }
}

/// Where a status change may notify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// An OS notification: the window is not focused.
    Os,
    /// A card in the app: focused, but the user looks at another pane.
    InApp,
}

/// Which channel a pane's notice ([`display::next_notice`]) takes, if any. `pulse` is the config's
/// `settings.pulse`. Its `enabled` gates both: with Pulse off the hook is not installed, so a
/// status there can only come from a forged line, which must never raise a notification (#468).
pub fn notify_channel(pulse: &Value, window_focused: bool, pane_active: bool) -> Option<Channel> {
    let on = |key: &str| pulse[key] == true;
    if !on("enabled") {
        return None;
    }
    if !window_focused {
        return on("notifications").then_some(Channel::Os);
    }
    if pane_active {
        return None;
    }
    on("inAppNotifications").then_some(Channel::InApp)
}

/// One untrusted string field, cleaned and capped; a non-string is `""`.
fn clamp_field(v: &Value, max: usize) -> String {
    v.as_str().map_or(String::new(), |s| clamp_str(s, max))
}

/// `s` without the characters that change what a line renders, cut to `max` UTF-16 units
/// (JavaScript's length) without splitting a pair.
fn clamp_str(s: &str, max: usize) -> String {
    let mut units = 0;
    s.chars()
        .filter(|&c| !strippable(c))
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// What is taken out of a line: C0 and C1 controls, the Arabic letter mark, zero-width space, the
/// direction marks, bidi embeddings, overrides and isolates, word joiner and BOM. ZWJ and ZWNJ
/// stay: they carry meaning (emoji, scripts).
pub(crate) fn strippable(c: char) -> bool {
    matches!(
        c,
        '\u{0}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// The hook's `fmtDuration` shapes and nothing else: `<sec>s` or `<min>m<sec>s`.
fn is_duration(s: &str) -> bool {
    let Some(body) = s.strip_suffix('s') else { return false };
    match body.split_once('m') {
        Some((min, sec)) => digits(min, 7) && digits(sec, 2),
        None => digits(body, 7),
    }
}

/// 1 to `max` ASCII digits (JavaScript's `\d`).
fn digits(t: &str, max: usize) -> bool {
    (1..=max).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit())
}

/// A usage percentage, rounded and clamped to 0–100 (the endpoint briefly reports a bit over);
/// `None` for anything but a number.
pub(crate) fn clamp_pct(v: &Value) -> Option<u8> {
    v.as_f64().map(|p| p.round().clamp(0.0, 100.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::{
        Agent, Channel, Key, MAX_CWD, OLD_PULSE_PREFIX, PULSE_PREFIX, PulseInfo, SessionFolder,
        Status, clamp_model, is_session_id, notify_channel, parse_pulse_osc, status_after_key,
    };
    use serde_json::{Value, json};

    // Control characters as escapes, never as raw bytes in the source.
    const ESC: &str = "\x1b";
    const BEL: &str = "\x07";
    /// Reverses the rest of a rendered line: a line-forging primitive.
    const RTL_OVERRIDE: &str = "\u{202e}";

    fn osc(payload: Value) -> String {
        format!("{PULSE_PREFIX}{payload}")
    }

    fn parsed(payload: Value) -> PulseInfo {
        parse_pulse_osc(&osc(payload)).expect("a valid line")
    }

    #[test]
    fn maps_each_key_to_its_status() {
        let working = [
            "shell",
            "editing",
            "reading",
            "subagent",
            "web",
            "planning",
            "skill",
            "mcp",
            "thinking",
            "tool",
            "compacting",
        ];
        for k in working {
            assert_eq!(parsed(json!({"k": k})).status, Status::Working, "{k}");
        }
        assert_eq!(Key::Input.status(), Status::Waiting);
        assert_eq!(Key::Done.status(), Status::Done);
        assert_eq!(Key::Ready.status(), Status::Idle);
        assert_eq!(Key::Idle.status(), Status::Idle);
        for k in ["done", "input", "ready", "idle"] {
            assert_eq!(parsed(json!({"k": k})).key.unwrap().name(), k);
        }
    }

    #[test]
    fn parses_a_line_with_telemetry() {
        let info = parsed(json!({
            "k": "editing", "label": "Editing", "detail": "badge.ts", "mode": "PLAN", "sub": 2,
            "dur": "1m4s"
        }));
        let want = PulseInfo {
            status: Status::Working,
            key: Some(Key::Editing),
            label: "Editing".into(),
            detail: Some("badge.ts".into()),
            mode: Some("PLAN".into()),
            sub: Some(2.0),
            dur: Some("1m4s".into()),
            ..PulseInfo::default()
        };
        assert_eq!(info, want);
    }

    /// #808: `reading` and `shell` are both `working` and both carry a detail; only the key tells
    /// a file from a command.
    #[test]
    fn carries_the_key_not_just_the_status() {
        let reading = parsed(json!({"k": "reading", "detail": "x.md"}));
        let shell = parsed(json!({"k": "shell", "detail": "x.md"}));
        assert_eq!(reading.status, shell.status);
        assert_eq!(reading.key, Some(Key::Reading));
        assert_eq!(shell.key, Some(Key::Shell));
    }

    #[test]
    fn input_with_approval_is_waiting_and_needs_approval() {
        let info = parsed(json!({"k": "input", "label": "Needs input", "needsApproval": true}));
        assert_eq!(info.status, Status::Waiting);
        assert!(info.needs_approval);
        // Only a real `true` counts.
        assert!(!parsed(json!({"k": "input", "needsApproval": "true"})).needs_approval);
        let then = |state: Value| parsed(state).then;
        let npm = json!({"k": "shell", "detail": "npm\u{202e} test"});
        let asks = then(json!({"k": "input", "needsApproval": true, "then": npm}));
        assert_eq!(asks, Some((Key::Shell, Some("npm test".into()))));
        assert_eq!(then(json!({"k": "input", "then": npm})), None);
        for then_does in [json!({"k": "done"}), json!({"k": "x"}), json!("shell"), json!(null)] {
            let asks = json!({"k": "input", "needsApproval": true, "then": then_does});
            assert_eq!(then(asks), None);
        }
    }

    /// A pane from under the app's former name says the same words after another name.
    #[test]
    fn a_line_from_under_the_former_name_is_read_alike() {
        let state = json!({"k": "input", "needsApproval": true});
        let former = format!("{OLD_PULSE_PREFIX}{state}");
        assert_eq!(parse_pulse_osc(&former), Some(parsed(state)));
    }

    #[test]
    fn the_key_is_the_label_when_none_is_given() {
        assert_eq!(parsed(json!({"k": "done"})).label, "done");
        assert_eq!(parsed(json!({"k": "done", "label": ""})).label, "done");
        assert_eq!(parsed(json!({"k": "done", "label": 12345})).label, "done");
    }

    #[test]
    fn refuses_what_is_not_a_line_of_ours() {
        let lines = [
            "notify;something".to_string(),
            format!("{PULSE_PREFIX}{{ not json"),
            osc(json!({"k": "dancing"})),
            osc(json!({"k": 5})),
            osc(json!({"label": "Editing"})),
            osc(json!(["k", "done"])),
            osc(json!(null)),
            format!(" {}", osc(json!({"k": "done"}))),
        ];
        for line in lines {
            assert_eq!(parse_pulse_osc(&line), None, "{line}");
        }
    }

    #[test]
    fn drops_telemetry_of_the_wrong_type() {
        let info = parsed(json!({"k": "shell", "sub": "many", "dur": 42, "detail": {"a": 1}}));
        assert_eq!(info.sub, None);
        assert_eq!(info.dur, None);
        assert_eq!(info.detail, None);
    }

    #[test]
    fn rounds_and_clamps_plan_usage() {
        let info = parsed(json!({"k": "editing", "wk": 61.4, "s5": 80}));
        assert_eq!((info.wk, info.s5), (Some(61), Some(80)));
        let info = parsed(json!({"k": "editing", "wk": 103, "s5": "lots"}));
        assert_eq!((info.wk, info.s5), (Some(100), None));
        assert_eq!(parsed(json!({"k": "editing", "wk": -3})).wk, Some(0));
        assert_eq!(parsed(json!({"k": "editing", "wk": 0.5})).wk, Some(1));
    }

    /// JavaScript's Infinity, which `Number.isFinite` refuses: the number is simply not there.
    #[test]
    fn a_number_beyond_f64_is_absent() {
        let line = format!(r#"{PULSE_PREFIX}{{"k":"shell","sub":1e400,"wk":-1e400}}"#);
        let info = parse_pulse_osc(&line).unwrap();
        assert_eq!((info.sub, info.wk), (None, None));
    }

    #[test]
    fn carries_a_model_and_omits_a_blank_or_non_string_one() {
        let model = |v: Value| parsed(json!({"k": "ready", "model": v})).model;
        assert_eq!(model(json!("claude-opus-4-8")).as_deref(), Some("claude-opus-4-8"));
        assert_eq!(model(json!("")), None);
        assert_eq!(model(json!(5)), None);
    }

    #[test]
    fn caps_every_string_field() {
        let long = |c: &str| c.repeat(5000);
        let info = parsed(json!({
            "k": "shell", "label": long("L"), "detail": long("D"), "mode": long("M"),
            "model": long("X")
        }));
        assert_eq!(info.label.len(), 64);
        assert_eq!(info.detail.unwrap().len(), 256);
        assert_eq!(info.mode.unwrap().len(), 32);
        assert_eq!(info.model.unwrap().len(), 64);
    }

    #[test]
    fn never_cuts_what_the_hook_emits() {
        // A Bash detail is capped at 160 by the hook; a file name is up to 255 (NAME_MAX).
        let bash = format!("git commit -m {}", "x".repeat(146));
        let name = format!("{}.ts", "a".repeat(252));
        assert_eq!(parsed(json!({"k": "shell", "detail": bash})).detail, Some(bash));
        assert_eq!(parsed(json!({"k": "reading", "detail": name})).detail, Some(name));
        assert_eq!(parsed(json!({"k": "input", "label": "Needs input"})).label, "Needs input");
        let mode = parsed(json!({"k": "shell", "mode": "AUTO-EDIT"})).mode;
        assert_eq!(mode.as_deref(), Some("AUTO-EDIT"));
        let model = "claude-opus-4-8[1m]";
        assert_eq!(parsed(json!({"k": "ready", "model": model})).model.as_deref(), Some(model));
    }

    #[test]
    fn strips_escapes_bel_newlines_and_bidi_from_every_string_field() {
        let label = format!("Needs input{ESC}[2K{BEL}");
        assert!(label.contains(ESC) && label.contains(BEL));
        let info = parsed(json!({
            "k": "input", "label": label, "detail": "notes.txt\nrm -rf ~",
            "mode": format!("PLAN{ESC}[31m"), "model": format!("opus{BEL}")
        }));
        assert_eq!(info.label, "Needs input[2K");
        assert_eq!(info.detail.as_deref(), Some("notes.txtrm -rf ~"));
        assert_eq!(info.mode.as_deref(), Some("PLAN[31m"));
        assert_eq!(info.model.as_deref(), Some("opus"));
        let detail = |s: String| parsed(json!({"k": "reading", "detail": s})).detail.unwrap();
        assert_eq!(detail(format!("gnp.{RTL_OVERRIDE}3pm")), "gnp.3pm");
        // C1, zero-width space, word joiner and BOM go; ZWJ stays (it joins emoji).
        let odd = "a\u{85}b\u{200b}c\u{2060}d\u{feff}e\u{200d}f";
        assert_eq!(detail(odd.to_string()), "abcde\u{200d}f");
    }

    #[test]
    fn never_cuts_an_emoji_in_half() {
        // 'x' + 200 emoji: a cut at 256 UTF-16 units lands inside the 128th.
        let long = format!("x{}", "\u{1F600}".repeat(200));
        let detail = parsed(json!({"k": "shell", "detail": long})).detail.unwrap();
        assert_eq!(detail.encode_utf16().count(), 255);
    }

    /// The hook cuts a long command with `slice(0, 159)`, which can leave half an emoji, and
    /// `JSON.stringify` writes that half as an escaped lone surrogate. The line still counts.
    #[test]
    fn a_half_emoji_from_the_hook_keeps_the_line() {
        let line = format!(r#"{PULSE_PREFIX}{{"k":"shell","detail":"echo {}d83d"}}"#, r"\u");
        let info = parse_pulse_osc(&line).expect("the line is not dropped");
        assert_eq!(info.detail, Some(format!("echo {}", char::REPLACEMENT_CHARACTER)));
    }

    #[test]
    fn a_limit_comes_with_when_and_whose_as_far_as_they_fit() {
        let line = json!({"k": "thinking", "agent": "opencode", "limit": true,
            "until": 1_790_000_000_000_u64, "provider": "opencode-go"});
        let info = parsed(line.clone());
        assert!(info.limit && !info.failed);
        assert_eq!(info.until, Some(1_790_000_000_000));
        assert_eq!(info.provider.as_deref(), Some("opencode-go"));
        for (until, provider) in [(json!("soon"), json!("a b")), (json!(-5), json!(7))] {
            let mut line = line.clone();
            (line["until"], line["provider"]) = (until, provider);
            let info = parsed(line);
            assert_eq!((info.limit, info.until, info.provider), (true, None, None));
        }
        let info = parsed(json!({"k": "done", "failed": true, "limit": "yes", "until": 5}));
        assert_eq!((info.failed, info.limit, info.until), (true, false, None));
    }

    #[test]
    fn accepts_only_the_durations_the_hook_writes() {
        let dur = |v: String| parsed(json!({"k": "done", "dur": v})).dur;
        for ok in ["4s", "59s", "1m4s", "1440m0s", "9999999m59s"] {
            assert_eq!(dur(ok.to_string()).as_deref(), Some(ok));
        }
        let bad =
            ["Wire $500 to acct 12345", "s", "m4s", "1m", "1m123s", "1h4s", "1m4s\n", "10000000s"];
        for b in bad {
            assert_eq!(dur(b.to_string()), None, "{b:?}");
        }
        assert_eq!(dur(format!("{}s", "9".repeat(400))), None);
        assert_eq!(dur(format!("1m4s{ESC}[2J")), None);
        assert_eq!(parsed(json!({"k": "done", "dur": 42})).dur, None);
    }

    fn pulse(enabled: bool, os: bool, in_app: bool) -> Value {
        json!({"enabled": enabled, "notifications": os, "inAppNotifications": in_app})
    }

    #[test]
    fn notifies_on_no_channel_while_pulse_is_off() {
        // The shipped default: Pulse off, both channels on.
        let off = pulse(false, true, true);
        for focused in [true, false] {
            for active in [true, false] {
                assert_eq!(notify_channel(&off, focused, active), None);
            }
        }
        // The same inputs do pick a channel with Pulse on, so the gate is what said no.
        let on = pulse(true, true, true);
        assert_eq!(notify_channel(&on, false, false), Some(Channel::Os));
        assert_eq!(notify_channel(&on, true, false), Some(Channel::InApp));
        assert_eq!(notify_channel(&json!({}), false, false), None);
    }

    #[test]
    fn picks_the_channel_by_focus_and_flags() {
        let on = pulse(true, true, true);
        assert_eq!(notify_channel(&on, false, true), Some(Channel::Os));
        // The pane the user already watches says nothing.
        assert_eq!(notify_channel(&on, true, true), None);
        let no_os = pulse(true, false, true);
        assert_eq!(notify_channel(&no_os, false, false), None);
        assert_eq!(notify_channel(&no_os, true, false), Some(Channel::InApp));
        let no_in_app = pulse(true, true, false);
        assert_eq!(notify_channel(&no_in_app, true, false), None);
        assert_eq!(notify_channel(&no_in_app, false, false), Some(Channel::Os));
    }

    #[test]
    fn carries_the_agents_folder_and_drops_one_that_does_not_fit() {
        let cwd = |v: Value| parsed(json!({"k": "done", "cwd": v})).cwd;
        for path in [r"C:\code\new repo", "/home/me/x"] {
            assert_eq!(cwd(json!(path)).as_deref(), Some(path));
        }
        let bad = [
            json!(format!("/x{BEL}")),
            json!(format!("/x{RTL_OVERRIDE}y")),
            json!("/x\n/y"),
            json!(""),
            json!("/".repeat(MAX_CWD + 1)),
            json!(7),
        ];
        for v in bad {
            assert_eq!(cwd(v.clone()), None, "{v}");
        }
        assert_eq!(cwd(json!("/".repeat(MAX_CWD))).map(|c| c.len()), Some(MAX_CWD));
        assert!(parsed(json!({"k": "thinking", "cwd": "/x", "moves": true})).moves);
        assert!(!parsed(json!({"k": "thinking", "cwd": "/x", "moves": 1})).moves);
    }

    #[test]
    fn an_agent_has_moved_when_its_session_names_another_folder_than_it_started_in() {
        let line = |sid: Option<&str>, cwd: Option<&str>| PulseInfo {
            sid: sid.map(Into::into),
            cwd: cwd.map(Into::into),
            ..PulseInfo::default()
        };
        let mut folder = SessionFolder::default();
        assert_eq!(folder.moved(&line(Some("a"), Some("/app"))), None, "where it starts");
        assert_eq!(folder.moved(&line(Some("a"), Some("/app"))), None);
        assert_eq!(folder.moved(&line(Some("a"), Some("/new"))), Some("/new"));
        assert_eq!(folder.moved(&line(Some("a"), None)), None, "a line without a folder");
        assert_eq!(folder.moved(&line(None, Some("/x"))), None, "a line without a session");
        assert_eq!(folder.moved(&line(Some("a"), Some("/new"))), Some("/new"), "start kept");
        // `/clear` or a new `claude` in the folder the last one moved to: no move of its own.
        assert_eq!(folder.moved(&line(Some("b"), Some("/new"))), None);
        assert_eq!(folder.moved(&line(Some("b"), Some("/app"))), Some("/app"));
    }

    #[test]
    fn carries_a_session_id_and_drops_anything_else() {
        let uuid = "7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92";
        let sid = |v: Value| parsed(json!({"k": "thinking", "sid": v})).sid;
        assert_eq!(sid(json!(uuid)).as_deref(), Some(uuid));
        let bad = [
            json!("../../etc/passwd"),
            json!("a/b"),
            json!(r"a\b"),
            json!(".."),
            json!(".hidden"),
            json!(""),
            json!(42),
            json!("a".repeat(65)),
        ];
        for v in bad {
            assert_eq!(sid(v.clone()), None, "{v}");
        }
        assert_eq!(parsed(json!({"k": "thinking"})).sid, None);
    }

    #[test]
    fn a_title_comes_with_its_session_and_without_what_changes_a_line() {
        let title = |v: Value| parsed(json!({"k": "done", "sid": "ses_1", "title": v})).title;
        assert_eq!(
            title(json!("Fix\u{1b}[2J the\u{202e} login")).as_deref(),
            Some("Fix[2J the login")
        );
        assert_eq!(title(json!("x".repeat(500))).map(|t| t.len()), Some(200));
        assert_eq!((title(json!(" ")), title(json!(7))), (None, None));
        assert_eq!(parsed(json!({"k": "done", "title": "Whose?"})).title, None);
    }

    #[test]
    fn session_id_shape() {
        for ok in ["7c1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92", "a", "A_b-9"] {
            assert!(is_session_id(ok), "{ok}");
        }
        assert!(is_session_id(&"a".repeat(64)));
        assert!(!is_session_id(&"a".repeat(65)));
        let bad = [
            "",
            "-r",
            "-abc",
            "_a",
            "a b",
            "a;b",
            "a&b",
            "a|b",
            "a`b",
            "a$(b)",
            "a\nb",
            "a/b",
            r"a\b",
            "..",
            ".",
            "../x",
            "a.b",
            "a.jsonl",
            "a\"b",
            "a'b",
            "a%b",
            "a^b",
            "a!b",
            "\u{e4}",
            "../../etc/passwd",
        ];
        for s in bad {
            assert!(!is_session_id(s), "{s:?}");
        }
    }

    #[test]
    fn clamp_model_cleans_and_caps_like_the_parser() {
        assert_eq!(clamp_model(&json!(format!("opus{BEL}{RTL_OVERRIDE}"))), "opus");
        assert_eq!(clamp_model(&json!("X".repeat(5000))).len(), 64);
        assert_eq!(clamp_model(&json!("claude-opus-5")), "claude-opus-5");
        for bad in [json!(5), json!(null), json!({})] {
            assert_eq!(clamp_model(&bad), "");
        }
    }

    fn working() -> PulseInfo {
        PulseInfo {
            agent: Agent::Claude,
            status: Status::Working,
            key: Some(Key::Editing),
            label: "Editing".into(),
            detail: Some("a.ts".into()),
            mode: Some("PLAN".into()),
            needs_approval: false,
            then: Some((Key::Shell, None)),
            sub: Some(2.0),
            dur: Some("4s".into()),
            wk: Some(40),
            s5: Some(12),
            model: Some("claude-opus-5-5".into()),
            title: None,
            sid: Some("abc".into()),
            cwd: Some("/code/app".into()),
            moves: true,
            failed: true,
            broke: None,
            unsaid: false,
            limit: true,
            until: Some(1),
            provider: Some("opencode".into()),
        }
    }

    #[test]
    fn esc_puts_a_working_pane_back_at_its_prompt() {
        let want = PulseInfo {
            status: Status::Idle,
            key: Some(Key::Ready),
            label: "Ready".into(),
            mode: Some("PLAN".into()),
            wk: Some(40),
            s5: Some(12),
            model: Some("claude-opus-5-5".into()),
            sid: Some("abc".into()),
            ..PulseInfo::default()
        };
        assert_eq!(status_after_key(b"\x1b", Some(&working())), Some(want));
    }

    #[test]
    fn esc_dismisses_a_question_or_an_approval_prompt() {
        let waiting =
            PulseInfo { status: Status::Waiting, key: Some(Key::Input), ..PulseInfo::default() };
        assert_eq!(status_after_key(b"\x1b", Some(&waiting)).unwrap().key, Some(Key::Ready));
        for status in [Status::Working, Status::Waiting] {
            let approval = PulseInfo { status, needs_approval: true, ..PulseInfo::default() };
            assert!(!status_after_key(b"\x1b", Some(&approval)).unwrap().needs_approval);
        }
    }

    #[test]
    fn esc_leaves_every_other_state_alone() {
        let others = [
            (Status::Idle, Some(Key::Ready)),
            (Status::Done, Some(Key::Done)),
            (Status::Idle, Some(Key::Idle)),
            (Status::Exited, None),
        ];
        for (status, key) in others {
            let info = PulseInfo { status, key, ..PulseInfo::default() };
            assert_eq!(status_after_key(b"\x1b", Some(&info)), None);
        }
        assert_eq!(status_after_key(b"\x1b", None), None);
    }

    #[test]
    fn only_a_bare_esc_counts() {
        let keys: [&[u8]; 6] = [b"\x1b[A", b"\x1bb", b"\x1b\x1b", b"x", b"\r", b""];
        for data in keys {
            assert_eq!(status_after_key(data, Some(&working())), None, "{data:?}");
        }
    }

    /// The Claude Code hook names no agent: its lines stay Claude's (#283).
    #[test]
    fn a_line_names_its_agent_and_one_without_is_claudes() {
        assert_eq!(parsed(json!({"k": "thinking"})).agent, Agent::Claude);
        assert_eq!(parsed(json!({"k": "thinking", "agent": "opencode"})).agent, Agent::OpenCode);
        assert_eq!(parsed(json!({"k": "ready", "agent": "codex"})).agent, Agent::Codex);
        for junk in [json!("gemini"), json!("Codex"), json!(1), json!(null), json!(["codex"])] {
            assert_eq!(parsed(json!({"k": "done", "agent": junk})).agent, Agent::Claude, "{junk}");
        }
        for agent in [Agent::Claude, Agent::Codex, Agent::OpenCode, Agent::Program] {
            assert_eq!(parsed(json!({"k": "done", "agent": agent.name()})).agent, agent);
            assert!(!agent.label().is_empty());
        }
    }

    #[test]
    fn esc_keeps_the_agent() {
        let codex = PulseInfo { agent: Agent::Codex, ..working() };
        assert_eq!(status_after_key(b"\x1b", Some(&codex)).unwrap().agent, Agent::Codex);
    }

    /// Claude Code says nothing of an interrupt, whichever key it was; its own "idle" does not end
    /// what a hook said.
    #[test]
    fn a_turn_ended_by_ctrl_c_is_over() {
        let ready = |info: &PulseInfo| {
            let after = status_after_key(b"\x03", Some(info))?;
            Some((after.status, after.key, after.sid))
        };
        for status in [Status::Working, Status::Waiting] {
            let info = PulseInfo { status, ..working() };
            assert_eq!(ready(&info), Some((Status::Idle, Some(Key::Ready), info.sid.clone())));
        }
        // At rest it only clears the prompt.
        for status in [Status::Idle, Status::Done] {
            assert_eq!(ready(&PulseInfo { status, ..working() }), None, "{status:?}");
        }
    }

    /// OpenCode, Codex and a program say themselves what a Ctrl+C did, and OpenCode's first Esc
    /// only asks for a second one.
    #[test]
    fn a_key_ends_no_turn_that_its_agent_says_the_end_of() {
        for agent in [Agent::Codex, Agent::OpenCode, Agent::Program] {
            let info = PulseInfo { agent, ..working() };
            assert_eq!(status_after_key(b"\x03", Some(&info)), None, "{agent:?}");
        }
        for status in [Status::Working, Status::Waiting] {
            let info = PulseInfo { agent: Agent::OpenCode, status, ..working() };
            assert_eq!(status_after_key(b"\x1b", Some(&info)), None, "{status:?}");
        }
    }
}
