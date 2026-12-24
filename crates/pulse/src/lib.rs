//! Pulse: the per-pane agent status that the bundled Claude Code hook reports through the pane's
//! pty, as a private `ESC ] 777 ; manifold ; <json> BEL` line. Ported from Electron's
//! `src/shared/pulse.ts` (1d9af70f): the vocabulary, the parsing of an untrusted line, and the
//! decisions the UI asks for. [`scan`] finds the lines in a pane's raw output.
//!
//! Beside it, what else ties a pane to Claude Code: the hook's registration ([`hooks`]), the
//! accounts a pane runs under ([`accounts`]), the prompt queue the hook delivers ([`queue`]), and
//! Claude Code's own memory notes across those accounts ([`memory`], on [`notes`]). For the user:
//! who is blocked on them and for how long ([`wait`]), the inbox Activity lists them by
//! ([`inbox`]), every agent and what it did ([`activity_log`]), what the window shows and
//! announces of a status ([`display`]), and the agent start a pane hears from a file instead
//! ([`start`]). From Claude Code's own transcripts: the tokens used in the last 30 days
//! ([`usage`]), and how full a session's context window is ([`context`]). Other agents than
//! Claude Code (#283): OpenCode reports through a bundled plugin
//! ([`opencode`]), Codex only working or not, read off its window title ([`title`]), and any
//! program that speaks OSC 7501 itself ([`program`], #759).

pub mod account_card;
pub mod accounts;
pub mod activity_log;
pub mod agent_session;
pub mod context;
pub mod display;
pub mod handoff;
pub mod hooks;
pub mod inbox;
pub mod memory;
pub mod notes;
pub mod opencode;
pub mod plugins_copy;
pub mod program;
pub mod prompts;
pub mod queue;
pub mod scan;
pub mod send;
pub mod start;
pub mod title;
pub mod uninstall;
pub mod usage;
pub mod wait;

use manifold_config::format::parse;
use manifold_core::theme_file::STATE_DEFAULTS;
use serde_json::Value;

/// What follows `777;` in a line of ours; a stray OSC 777 of another program lacks it.
pub const PULSE_PREFIX: &str = "manifold;";

/// The hook's fine-grained state keys (kept in sync with `pulse/hook.cjs`).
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

const KEY_NAMES: [(Key, &str); 15] = [
    (Key::Shell, "shell"),
    (Key::Editing, "editing"),
    (Key::Reading, "reading"),
    (Key::Subagent, "subagent"),
    (Key::Web, "web"),
    (Key::Planning, "planning"),
    (Key::Skill, "skill"),
    (Key::Mcp, "mcp"),
    (Key::Thinking, "thinking"),
    (Key::Tool, "tool"),
    (Key::Compacting, "compacting"),
    (Key::Done, "done"),
    (Key::Input, "input"),
    (Key::Ready, "ready"),
    (Key::Idle, "idle"),
];

impl Key {
    /// The key as the hook writes it.
    pub fn name(self) -> &'static str {
        KEY_NAMES.iter().find(|(k, _)| *k == self).map_or("", |&(_, n)| n)
    }

    fn from_name(name: &str) -> Option<Key> {
        KEY_NAMES.iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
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

    fn from_name(name: &str) -> Option<Agent> {
        AGENT_NAMES.iter().find(|(_, n, _)| *n == name).map(|&(a, ..)| a)
    }
}

/// The coarse status. `Exited` the app sets itself when the shell ends, and a program's OSC 7501
/// `error` ([`program`]); no Pulse line carries it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Working,
    Waiting,
    Done,
    #[default]
    Idle,
    Exited,
}

impl Status {
    /// The colour of the header, the sidebar dot and the tab.
    /// In the built-in themes; a theme file can change each (#815, `theme_file::STATE_KEYS`).
    pub fn color(self) -> u32 {
        STATE_DEFAULTS[match self {
            Status::Working => 0, // teal: at work
            Status::Waiting => 1, // amber: needs you
            Status::Done => 2,    // blue: finished
            Status::Idle => 3,    // grey
            Status::Exited => 4,  // red: the shell exited
        }]
    }
}

/// A pane blocked on a permission prompt rides on `waiting`, but needs the user to act: it gets
/// its own strong orange, apart from `waiting` and `exited`, and its own label.
pub const APPROVAL_COLOR: u32 = STATE_DEFAULTS[5];
pub const APPROVAL_LABEL: &str = "Needs approval";
/// A pane that waits for the user's answer, on its badge (#752).
pub const INPUT_LABEL: &str = "Needs input";

/// What a pane holds after a line: the coarse status and the telemetry the UI shows.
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
    /// Running subagents.
    pub sub: Option<f64>,
    /// The first of them by start (#458), each with its type and what it does; empty from a hook
    /// that does not list them (Electron's copy).
    pub subs: Vec<Sub>,
    /// The turn's duration, `4s` or `1m4s`.
    pub dur: Option<String>,
    /// Plan usage of the pane's account in percent: the 7-day and the 5-hour limit.
    pub wk: Option<u8>,
    pub s5: Option<u8>,
    /// The model, reported once at session start.
    pub model: Option<String>,
    /// Claude Code's session id, shape-checked ([`is_session_id`]).
    pub sid: Option<String>,
    /// The folder the agent works in (#398), shape-checked ([`is_folder_text`]).
    pub cwd: Option<String>,
}

/// A running subagent as the line lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sub {
    /// Claude Code's id for it, shape-checked like a session id: it keeps its figure in the office.
    pub id: String,
    /// Its type: `Explore`, `Plan`, a custom agent's name; empty when the line has none.
    pub kind: String,
    /// What it does: the hook's key for its last call.
    pub key: Option<Key>,
}

impl PulseInfo {
    /// The header and dot colour: the approval colour while it needs approval, else the status's.
    pub fn color(&self) -> u32 {
        if self.needs_approval { APPROVAL_COLOR } else { self.status.color() }
    }
}

// The caps sit above anything the hook emits, so no real line is ever cut: `detail` is a
// 160-char command, an 80-char query, a file name (255) or a host (253); labels and modes come
// from its fixed tables.
const MAX_LABEL: usize = 64;
const MAX_DETAIL: usize = 256;
const MAX_MODE: usize = 32;
const MAX_MODEL: usize = 64;
/// Far above a real path (Windows' long paths end at 32767 UTF-16 units, Linux's at 4096 bytes).
const MAX_CWD: usize = 4096;
/// The hook lists at most six, the seats of the office's table.
const MAX_SUBS: usize = 6;
const MAX_SUB_KIND: usize = 40;

/// A line's payload (what follows `777;`) as the pane's new status, or `None` when it is not ours
/// or malformed. Every string on this wire is untrusted (#468): any program writing to the pane
/// can forge a line, and the strings reach the header and an OS notification. So each is stripped
/// of control, bidi and zero-width characters and capped; `dur`, `sid` and `cwd` are
/// shape-checked and dropped when they do not fit.
pub fn parse_pulse_osc(data: &str) -> Option<PulseInfo> {
    let p = parse(data.strip_prefix(PULSE_PREFIX)?).ok()?;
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
    // A number carries no control character and no length worth capping.
    info.sub = p["sub"].as_f64();
    info.subs = p["subs"].as_array().map_or(Vec::new(), |subs| parse_subs(subs));
    info.dur = p["dur"].as_str().filter(|d| is_duration(d)).map(str::to_string);
    info.sid = p["sid"].as_str().filter(|s| is_session_id(s)).map(str::to_string);
    info.cwd = p["cwd"].as_str().filter(|s| is_folder_text(s)).map(str::to_string);
    info.wk = clamp_pct(&p["wk"]);
    info.s5 = clamp_pct(&p["s5"]);
    Some(info)
}

/// The listed subagents whose id fits, at most [`MAX_SUBS`]: the list is as untrusted as the rest.
fn parse_subs(subs: &[Value]) -> Vec<Sub> {
    let sub = |s: &Value| {
        let id = s["id"].as_str().filter(|id| is_session_id(id))?;
        let key = s["k"].as_str().and_then(Key::from_name);
        Some(Sub { id: id.to_string(), kind: clamp_field(&s["t"], MAX_SUB_KIND), key })
    };
    subs.iter().take(MAX_SUBS).filter_map(sub).collect()
}

/// A model name from an untrusted source, cleaned and capped like every string on the wire; `""`
/// for a non-string.
pub fn clamp_model(v: &Value) -> String {
    clamp_field(v, MAX_MODEL)
}

/// Whether `s` has the shape of a Claude Code session id: letters, digits, `_` and `-`, at most
/// 64, never a leading `-`. It is an identity (matched against sessions on disk, typed into a shell
/// by Resume), so a value that does not fit is dropped, never cleaned up. Do not widen it.
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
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
/// an interrupt, or a dismissed question or permission prompt. The session's facts stay (mode,
/// usage, model, sid); the turn's go. A program that reports its own status says when it goes on
/// (#860): its Esc may only leave an input mode.
pub fn status_after_key(data: &[u8], info: Option<&PulseInfo>) -> Option<PulseInfo> {
    let info = info?;
    match info.agent {
        Agent::Claude | Agent::Codex | Agent::OpenCode => {}
        Agent::Program => return None,
    }
    if data != b"\x1b" || !matches!(info.status, Status::Working | Status::Waiting) {
        return None;
    }
    Some(PulseInfo {
        agent: info.agent,
        status: Status::Idle,
        key: Some(Key::Ready),
        label: "Ready".into(),
        mode: info.mode.clone(),
        wk: info.wk,
        s5: info.s5,
        model: info.model.clone(),
        sid: info.sid.clone(),
        ..PulseInfo::default()
    })
}

/// Where a status change may notify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// An OS notification: the window is not focused.
    Os,
    /// A card in the app: focused, but the user looks at another pane.
    InApp,
}

/// Which channel a pane's new `status` notifies on, if any. `pulse` is the config's
/// `settings.pulse`. Its `enabled` gates both: with Pulse off the hook is not installed, so a
/// status there can only come from a forged line, which must never raise a notification (#468).
pub fn notify_channel(
    pulse: &Value,
    status: Status,
    window_focused: bool,
    pane_active: bool,
) -> Option<Channel> {
    let on = |key: &str| pulse[key] == true;
    if !on("enabled") || !matches!(status, Status::Waiting | Status::Done) {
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

/// Electron's `stripControlChars` (`src/shared/auth-contract.ts`): C0 and C1 controls, the
/// Arabic letter mark, zero-width space, the direction marks, bidi embeddings, overrides and
/// isolates, word joiner and BOM. ZWJ and ZWNJ stay: they carry meaning (emoji, scripts).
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
        APPROVAL_COLOR, Agent, Channel, Key, MAX_CWD, PULSE_PREFIX, PulseInfo, SessionFolder,
        Status, Sub, clamp_model, is_session_id, notify_channel, parse_pulse_osc, status_after_key,
    };
    use serde_json::{Value, json};

    /// #815: the colours theme files change are Pulse's own.
    #[test]
    fn the_state_colours_are_the_theme_files_defaults() {
        use manifold_core::theme_file::STATE_DEFAULTS;
        let states = [Status::Working, Status::Waiting, Status::Done, Status::Idle, Status::Exited];
        assert_eq!(states.map(Status::color)[..], STATE_DEFAULTS[..5]);
        assert_eq!(APPROVAL_COLOR, STATE_DEFAULTS[5]);
        assert_eq!(
            [0x5fa3a3, 0xd9b06c, 0x6c9ed9, 0x6e6e6e, 0xc96e6e, 0xe0863a],
            STATE_DEFAULTS,
            "the built-in themes' state colours stay as they were"
        );
    }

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
    fn every_status_has_its_own_colour_and_approval_another() {
        let all = [Status::Working, Status::Waiting, Status::Done, Status::Idle, Status::Exited];
        let mut colors: Vec<u32> = all.iter().map(|s| s.color()).collect();
        colors.push(APPROVAL_COLOR);
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), 6);
    }

    #[test]
    fn needing_approval_wins_the_colour_whatever_the_status() {
        let info = |status: Status, needs_approval: bool| PulseInfo {
            status,
            needs_approval,
            ..PulseInfo::default()
        };
        assert_eq!(info(Status::Waiting, true).color(), APPROVAL_COLOR);
        assert_eq!(info(Status::Working, true).color(), APPROVAL_COLOR);
        assert_eq!(info(Status::Waiting, false).color(), Status::Waiting.color());
        assert_eq!(info(Status::Done, false).color(), Status::Done.color());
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

    /// #458: the subagents the hook lists, as untrusted as the rest of the line.
    #[test]
    fn parses_the_listed_subagents_and_drops_what_does_not_fit() {
        let sub = |id: &str, kind: &str, key| Sub { id: id.into(), kind: kind.into(), key };
        let info = parsed(json!({"k": "shell", "sub": 9, "subs": [
            {"id": "a1", "t": "Explore", "k": "reading"},
            {"id": "a2"},
            {"id": "../x", "t": "Plan"},
            {"t": "no id"},
            "a3",
            {"id": "a4", "t": "Pl\u{202e}an", "k": "nonsense"},
            {"id": "a5"}, {"id": "a6"}, {"id": "a7"}
        ]}));
        let want = [
            sub("a1", "Explore", Some(Key::Reading)),
            sub("a2", "", None),
            sub("a4", "Plan", None),
        ];
        assert_eq!(info.subs, want, "the first six entries, of which three fit");
        let long = parsed(json!({"k": "shell", "subs": [{"id": "a", "t": "x".repeat(100)}]}));
        assert_eq!(long.subs[0].kind.chars().count(), 40);
        assert!(parsed(json!({"k": "shell", "subs": {"id": "a"}})).subs.is_empty());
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
        for status in [Status::Waiting, Status::Done] {
            for focused in [true, false] {
                for active in [true, false] {
                    assert_eq!(notify_channel(&off, status, focused, active), None);
                }
            }
        }
        // The same inputs do pick a channel with Pulse on, so the gate is what said no.
        let on = pulse(true, true, true);
        assert_eq!(notify_channel(&on, Status::Waiting, false, false), Some(Channel::Os));
        assert_eq!(notify_channel(&on, Status::Waiting, true, false), Some(Channel::InApp));
        assert_eq!(notify_channel(&json!({}), Status::Done, false, false), None);
    }

    #[test]
    fn picks_the_channel_by_focus_and_flags() {
        let on = pulse(true, true, true);
        assert_eq!(notify_channel(&on, Status::Done, false, false), Some(Channel::Os));
        assert_eq!(notify_channel(&on, Status::Done, false, true), Some(Channel::Os));
        assert_eq!(notify_channel(&on, Status::Done, true, false), Some(Channel::InApp));
        // The pane the user already watches says nothing.
        assert_eq!(notify_channel(&on, Status::Waiting, true, true), None);
        let no_os = pulse(true, false, true);
        assert_eq!(notify_channel(&no_os, Status::Done, false, false), None);
        assert_eq!(notify_channel(&no_os, Status::Done, true, false), Some(Channel::InApp));
        let no_in_app = pulse(true, true, false);
        assert_eq!(notify_channel(&no_in_app, Status::Done, true, false), None);
        assert_eq!(notify_channel(&no_in_app, Status::Done, false, false), Some(Channel::Os));
        for status in [Status::Working, Status::Idle, Status::Exited] {
            assert_eq!(notify_channel(&on, status, false, false), None);
        }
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
            sub: Some(2.0),
            subs: vec![Sub { id: "a1".into(), kind: "Explore".into(), key: None }],
            dur: Some("4s".into()),
            wk: Some(40),
            s5: Some(12),
            model: Some("claude-opus-5-5".into()),
            sid: Some("abc".into()),
            cwd: Some("/code/app".into()),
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
}
