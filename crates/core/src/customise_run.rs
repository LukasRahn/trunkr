//! The Customise agent without a window (#995): Claude Code run headless (`claude -p`) in
//! `<data>/customise`, its questions and answers as lines of JSON on its stdin and stdout, so no
//! terminal, no pane and no trust question. UI-free: what it is started with ([`args`]), a
//! question as its input line ([`user_line`]), its output read into [`Event`]s ([`read_line`]),
//! and the conversation the drawer shows ([`Conversation`]). The app's `workspace/customise.rs`
//! runs it and draws the drawer.

use std::path::Path;

use serde_json::{Value, json};

use crate::layout::PaneId;

/// The id the Customise agent's calls of Manifold's tools come with: no pane has it (a pane's id
/// counts up from 1, and `PaneId::MAX` is Arrange's preview).
pub const PANE: PaneId = PaneId::MAX - 1;

/// The only built-in tools it has (`--tools`): it reads, finds and writes files, only in its
/// folders. Every other one (a shell, the web, other agents and sessions, schedules) is not there.
pub const TOOLS: [&str; 5] = ["Read", "Write", "Edit", "Glob", "Grep"];

/// Denied besides, should a Claude Code ignore `--tools`: no shell, nothing from the web, no other
/// agents or sessions.
pub const DENIED: [&str; 15] = [
    "Bash",
    "PowerShell",
    "BashOutput",
    "KillShell",
    "WebFetch",
    "WebSearch",
    "Task",
    "NotebookEdit",
    "SlashCommand",
    "Skill",
    "SendMessage",
    "ListAgents",
    "CronCreate",
    "EnterWorktree",
    "Workflow",
];

/// Manifold's own tools it may call without a question, as [`MCP_FILE`]'s server names them: the
/// only ones the app answers it (the app's `customise_tool`).
pub const ALLOWED: [&str; 6] = [
    "mcp__manifold__get_context",
    "mcp__manifold__preview_layout",
    "mcp__manifold__duplicate",
    "mcp__manifold__set_theme",
    "mcp__manifold__set_layout",
    "mcp__manifold__check_mod",
];

/// The file in its folder that names Manifold's tools as its only MCP server: the agent tools'
/// own config, whose `${…}` the agent fills from its environment, so no token is in the file.
pub const MCP_FILE: &str = "manifold-tools.json";

/// What `claude` is started with: questions and answers as JSON lines, edits in its own folder and
/// in `dirs` (the themes, layouts and mods folders) without asking, the [`DENIED`] tools denied,
/// and only the MCP server of `mcp` (the [`MCP_FILE`] in its folder): no server of the user's.
/// No settings file is read (`--setting-sources ""`), so no allow rule of the user's widens it;
/// that also keeps Claude Code from reading the folder's `CLAUDE.md`, so `guide` (that file)
/// comes in with `--append-system-prompt-file`. In print mode a tool that would ask is refused
/// instead, so nothing else runs.
pub fn args(dirs: &[&Path], mcp: &Path, guide: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        "acceptEdits",
        "--setting-sources",
        "",
    ]
    .map(str::to_owned)
    .to_vec();
    for dir in dirs {
        args.push("--add-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("--append-system-prompt-file".into());
    args.push(guide.to_string_lossy().into_owned());
    args.push("--tools".into());
    args.push(TOOLS.join(","));
    args.push("--mcp-config".into());
    args.push(mcp.to_string_lossy().into_owned());
    args.push("--strict-mcp-config".into());
    args.push("--allowedTools".into());
    args.push(ALLOWED.join(","));
    args.push("--disallowedTools".into());
    args.push(DENIED.join(","));
    args
}

/// The drawer's answer when Claude Code is not signed in (#1034), in place of its raw error.
pub const SIGNED_OUT: &str =
    "Claude Code is signed out: run claude in a pane, sign in, then ask again.";

/// Whether `text`, an answer that failed or the agent's last word as it ended, is Claude Code's
/// sign-in error (an expired or refused login, no API key, its 401): the next question then
/// needs an agent started after the sign-in (#1034).
pub fn is_sign_in_error(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "/login",
        "oauth",
        "invalid api key",
        "not logged in",
        "please log in",
        "authentication_error",
        "authentication failed",
        "api error: 401",
        "status 401",
        "status: 401",
        "token has expired",
        "refresh your existing token",
        "could not refresh",
        "couldn't refresh",
        "unable to refresh",
    ]
    .iter()
    .any(|sign| text.contains(sign))
}

/// A question as the agent's input line.
pub fn user_line(text: &str) -> String {
    json!({
        "type": "user",
        "message": {"role": "user", "content": [{"type": "text", "text": text}]}
    })
    .to_string()
}

/// What a line of the agent's output says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// It began a step: a tool call, `id` its call's id, `text` one short line for the drawer.
    Step { id: String, text: String },
    /// That step ended, failed or not.
    StepDone { id: String, failed: bool },
    /// It said `text` on its way.
    Said(String),
    /// Its answer to the question: `text`, or what went wrong.
    Done { text: String, failed: bool },
    /// Claude Code is not signed in (#1034): this agent answers nothing until it starts anew.
    SignedOut,
}

/// The events of one line of the agent's output; nothing for a line it does not know. `data` is
/// the data folder: a path under it is shown from there (`themes/forest.json`).
pub fn read_line(line: &str, data: &Path) -> Vec<Event> {
    let Ok(value) = serde_json::from_str::<Value>(line) else { return Vec::new() };
    let content = || value["message"]["content"].as_array().cloned().unwrap_or_default();
    match value["type"].as_str() {
        Some("assistant") => content()
            .iter()
            .filter_map(|part| match part["type"].as_str()? {
                "text" => {
                    let text = part["text"].as_str()?.trim();
                    (!text.is_empty()).then(|| Event::Said(text.to_owned()))
                }
                "tool_use" => {
                    let id = part["id"].as_str()?.to_owned();
                    let text = step_text(part["name"].as_str()?, &part["input"], data)?;
                    Some(Event::Step { id, text })
                }
                _ => None,
            })
            .collect(),
        Some("user") => content()
            .iter()
            .filter(|part| part["type"] == "tool_result")
            .filter_map(|part| {
                let id = part["tool_use_id"].as_str()?.to_owned();
                Some(Event::StepDone { id, failed: part["is_error"] == true })
            })
            .collect(),
        Some("result") => {
            let failed = value["is_error"] == true || value["subtype"] != "success";
            let text = value["result"].as_str().map(str::trim).filter(|t| !t.is_empty());
            let refused = value["api_error_status"] == 401;
            if refused || (failed && text.is_some_and(is_sign_in_error)) {
                let text = SIGNED_OUT.to_owned();
                // First: the agent ends before the answer could send a waiting question to it.
                return vec![Event::SignedOut, Event::Done { text, failed: true }];
            }
            let text = match (text, failed) {
                (Some(text), _) => text.to_owned(),
                (None, false) => "Done.".to_owned(),
                (None, true) => "It stopped before it was done.".to_owned(),
            };
            vec![Event::Done { text, failed }]
        }
        _ => Vec::new(),
    }
}

/// The drawer's line for a call of tool `name` with `input`; `None` for one the user need not see
/// (its to-do list).
fn step_text(name: &str, input: &Value, data: &Path) -> Option<String> {
    let path = || shown_path(input["file_path"].as_str().unwrap_or_default(), data);
    // Manifold's own tools, by their last part: `mcp__manifold__set_theme`.
    let own = name.starts_with("mcp__").then(|| name.rsplit("__").next()).flatten();
    let text = match (name, own) {
        (_, Some("set_theme")) => "Switching the theme".to_owned(),
        (_, Some("set_layout")) => "Switching the layout".to_owned(),
        (_, Some("preview_layout")) => "Checking the layout".to_owned(),
        (_, Some("duplicate")) => "Making a copy".to_owned(),
        (_, Some("check_mod")) => "Checking the mod".to_owned(),
        (_, Some("get_context")) => "Looking at Manifold".to_owned(),
        ("Read", _) => format!("Reading {}", path()),
        ("Write", _) => format!("Writing {}", path()),
        ("Edit" | "MultiEdit", _) => format!("Editing {}", path()),
        ("Glob" | "Grep" | "LS", _) => "Looking through the files".to_owned(),
        ("TodoWrite", _) => return None,
        (_, Some(tool)) => format!("Using {tool}"),
        (name, None) => format!("Using {name}"),
    };
    Some(text)
}

/// `path` from the data folder when it is under it, else its file name alone.
fn shown_path(path: &str, data: &Path) -> String {
    let p = Path::new(path);
    if let Ok(rel) = p.strip_prefix(data) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    p.file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Where a step stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Running,
    Done,
    Failed,
}

/// What a step switched, which Undo brings back: the theme file or layout in use before it
/// (`None`: the built-in one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    Theme(Option<String>),
    Layout(Option<String>),
}

/// A line in the drawer under a question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The tool call's id; empty for a step the app added (a switch).
    pub id: String,
    pub text: String,
    pub state: StepState,
    /// What its Undo brings back, while it still can.
    pub undo: Option<Undo>,
}

/// A question and what came of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    /// It went to the agent. One asked while another works waits: Claude Code would fold it
    /// into the running one and answer both at once.
    pub sent: bool,
    pub steps: Vec<Step>,
    /// Its answer, once the agent is done with it.
    pub answer: Option<String>,
    /// It ended without an answer of its own: the agent failed or ended.
    pub failed: bool,
}

impl Turn {
    pub fn working(&self) -> bool {
        self.answer.is_none()
    }
}

/// The drawer's conversation: every question of this run of the agent, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    pub turns: Vec<Turn>,
    /// What the user did since the agent last heard (#1173): an Undo, the way back. Said in
    /// front of the next question, so its answer does not take back what is no longer so.
    told: Vec<String>,
}

impl Conversation {
    /// The user asked `question`: a turn of its own, working until the agent answers. What to
    /// send the agent now: the question, unless another one works (it waits for that answer).
    pub fn ask(&mut self, question: &str) -> Option<String> {
        let busy = self.working();
        let question = question.trim().to_owned();
        self.turns.push(Turn { question: question.clone(), sent: !busy, ..Turn::default() });
        (!busy).then(|| self.with_told(question))
    }

    /// The next waiting question, marked sent: what goes to the agent once it answered.
    fn next(&mut self) -> Option<String> {
        let turn = self.turns.iter_mut().find(|t| t.working() && !t.sent)?;
        turn.sent = true;
        let question = turn.question.clone();
        Some(self.with_told(question))
    }

    /// The user did `what` in the drawer or the window: the agent hears it with the next
    /// question (#1173).
    pub fn tell(&mut self, what: String) {
        self.told.push(what);
    }

    /// `question` with what the agent was not told yet in front of it.
    fn with_told(&mut self, question: String) -> String {
        if self.told.is_empty() {
            return question;
        }
        let told = std::mem::take(&mut self.told).join(" ");
        format!("(Since your last answer: {told})\n\n{question}")
    }

    /// No Undo is offered any more (#1173): the user went back to the defaults another way, and
    /// an Undo would set what they left again.
    pub fn drop_undos(&mut self) {
        for step in self.turns.iter_mut().flat_map(|t| t.steps.iter_mut()) {
            step.undo = None;
        }
    }

    /// Whether a question waits for its answer.
    pub fn working(&self) -> bool {
        self.turns.iter().any(Turn::working)
    }

    /// The turn the agent works on: the oldest without an answer (questions asked meanwhile wait
    /// behind it, as the agent reads them in order).
    fn current(&mut self) -> Option<&mut Turn> {
        self.turns.iter_mut().find(|t| t.working())
    }

    /// The agent said `event`; what to send it next (a question that waited for this answer).
    pub fn take(&mut self, event: Event) -> Option<String> {
        let turn = self.current()?;
        match event {
            Event::Step { id, text } => {
                turn.steps.push(Step { id, text, state: StepState::Running, undo: None });
            }
            Event::StepDone { id, failed } => {
                if let Some(step) = turn.steps.iter_mut().find(|s| s.id == id) {
                    step.state = if failed { StepState::Failed } else { StepState::Done };
                }
            }
            // What it says on its way is in its answer's place until the answer comes.
            Event::Said(_) | Event::SignedOut => {}
            Event::Done { text, failed } => {
                for step in turn.steps.iter_mut().filter(|s| s.state == StepState::Running) {
                    step.state = if failed { StepState::Failed } else { StepState::Done };
                }
                turn.answer = Some(text);
                turn.failed = failed;
                return self.next();
            }
        }
        None
    }

    /// The app switched the theme or the layout for the agent: a done step with `text` and its
    /// `undo`, in the turn it works on (else the last one).
    pub fn switched(&mut self, text: String, undo: Undo) {
        // Only the newest switch of a kind can be undone: an older one would undo past it.
        let same = |u: &Undo| std::mem::discriminant(u) == std::mem::discriminant(&undo);
        for step in self.turns.iter_mut().flat_map(|t| t.steps.iter_mut()) {
            if step.undo.as_ref().is_some_and(same) {
                step.undo = None;
            }
        }
        let step = Step { id: String::new(), text, state: StepState::Done, undo: Some(undo) };
        if let Some(turn) = self.current() {
            turn.steps.push(step);
        } else if let Some(turn) = self.turns.last_mut() {
            turn.steps.push(step);
        }
    }

    /// The undo of turn `turn`'s step `step`, taken: it is used once.
    pub fn take_undo(&mut self, turn: usize, step: usize) -> Option<Undo> {
        self.turns.get_mut(turn)?.steps.get_mut(step)?.undo.take()
    }

    /// The agent ended (`why`): every question still open ends with that.
    pub fn ended(&mut self, why: &str) {
        while let Some(turn) = self.current() {
            for step in turn.steps.iter_mut().filter(|s| s.state == StepState::Running) {
                step.state = StepState::Failed;
            }
            turn.answer = Some(why.to_owned());
            turn.failed = true;
        }
    }

    /// One line for the title bar while the drawer is closed: the step it is on, else the last
    /// answer's last sentence.
    pub fn line(&self) -> Option<String> {
        let turn = self.turns.iter().find(|t| t.working()).or(self.turns.last())?;
        match &turn.answer {
            None => {
                Some(turn.steps.iter().rev().find(|s| s.state == StepState::Running).map_or_else(
                    || "Working\u{2026}".to_owned(),
                    |s| format!("{}\u{2026}", s.text),
                ))
            }
            Some(answer) => crate::customise::last_sentence(answer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// #1173: what the user did goes in front of the next question, once.
    #[test]
    fn what_the_user_did_goes_with_the_next_question() {
        let mut talk = Conversation::default();
        assert_eq!(talk.ask("green tabs").as_deref(), Some("green tabs"));
        talk.tell("The user undid \"Theme: Forest\".".into());
        assert_eq!(talk.ask("and the sidebar?"), None, "waits for the first answer");
        let next = talk.take(Event::Done { text: "Done.".into(), failed: false });
        let next = next.expect("the waiting question goes");
        assert!(next.starts_with("(Since your last answer: The user undid"), "{next}");
        assert!(next.ends_with("\n\nand the sidebar?"), "{next}");
        talk.take(Event::Done { text: "Done.".into(), failed: false });
        assert_eq!(talk.ask("thanks").as_deref(), Some("thanks"), "told once");
        assert_eq!(talk.turns[1].question, "and the sidebar?", "the drawer shows the user's words");
    }

    fn data() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\data" } else { "/data" })
    }

    fn under(rel: &str) -> String {
        data().join(rel).to_string_lossy().into_owned()
    }

    /// #995: headless, as JSON lines, edits only in its folders, no shell and nothing from the web.
    #[test]
    fn it_runs_headless_with_no_shell() {
        let themes = data().join("themes");
        let mcp = data().join("customise").join(MCP_FILE);
        let guide = data().join("customise").join(crate::customise::GUIDE);
        let args = args(&[themes.as_path()], &mcp, &guide);
        let at = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].as_str());
        assert!(args.iter().any(|a| a == "-p"));
        assert_eq!(at("--input-format"), Some("stream-json"));
        assert_eq!(at("--output-format"), Some("stream-json"));
        assert_eq!(at("--permission-mode"), Some("acceptEdits"));
        assert_eq!(at("--add-dir"), Some(themes.to_string_lossy().as_ref()));
        let denied = at("--disallowedTools").unwrap();
        for tool in ["Bash", "WebFetch", "WebSearch", "Task"] {
            assert!(denied.split(',').any(|t| t == tool), "{tool}");
        }
        assert_eq!(at("--mcp-config"), Some(mcp.to_string_lossy().as_ref()));
        assert!(args.iter().any(|a| a == "--strict-mcp-config"), "no server of the user's");
        assert_eq!(at("--tools"), Some("Read,Write,Edit,Glob,Grep"), "only file tools");
        assert_eq!(at("--setting-sources"), Some(""), "no allow rule of the user's");
        assert_eq!(
            at("--append-system-prompt-file"),
            Some(guide.to_string_lossy().as_ref()),
            "no settings source reads the folder's CLAUDE.md: the guide comes in this way"
        );
        for tool in ["PowerShell", "SendMessage", "CronCreate"] {
            assert!(denied.split(',').any(|t| t == tool), "{tool}");
        }
        let allowed = at("--allowedTools").unwrap();
        assert!(allowed.split(',').all(|t| t.starts_with("mcp__manifold__")), "{allowed}");
        assert!(!args.iter().any(|a| a.contains("bypass")), "no permission is bypassed");
    }

    /// #1034: Claude Code's sign-in error is one line that says how to sign in, and says the
    /// agent must start anew; another failure, or an answer that names a login, is not.
    #[test]
    fn a_sign_in_error_reads_as_signed_out() {
        let result = |v: Value| read_line(&v.to_string(), &data());
        let signed_out =
            vec![Event::SignedOut, Event::Done { text: SIGNED_OUT.to_owned(), failed: true }];
        for error in [
            "OAuth token has expired. Please obtain a new token or refresh your existing token.",
            "Invalid API key \u{b7} Please run /login",
            "API Error: 401 {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\"}}",
        ] {
            let v =
                json!({"type": "result", "subtype": "success", "is_error": true, "result": error});
            assert_eq!(result(v), signed_out, "{error}");
        }
        let refused = json!({"type": "result", "subtype": "error_during_execution",
            "api_error_status": 401});
        assert_eq!(result(refused), signed_out);
        let other = json!({"type": "result", "subtype": "error_max_turns", "is_error": true,
            "result": "Reached the maximum number of turns."});
        assert_eq!(
            result(other),
            vec![Event::Done { text: "Reached the maximum number of turns.".into(), failed: true }]
        );
        let fine = json!({"type": "result", "subtype": "success",
            "result": "The login screen's colours follow the theme too."});
        assert!(matches!(&result(fine)[..], [Event::Done { failed: false, .. }]));
        assert!(is_sign_in_error("Exit code 1: Not logged in \u{b7} Please run /login"));
        assert!(!is_sign_in_error("Exit code 1: killed"));
        // Digits that only look like the status: no sign-in, the real error shows.
        assert!(!is_sign_in_error("API Error: 500 {\"request_id\":\"req_0401ab\"}"));
        assert!(!is_sign_in_error("Claude usage limit reached|1764014401"));
    }

    #[test]
    fn a_question_is_one_user_line() {
        let line = user_line("make the tabs \"green\"\nplease");
        assert!(!line.contains('\n'));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["content"][0]["text"], "make the tabs \"green\"\nplease");
    }

    #[test]
    fn its_output_reads_as_steps_and_an_answer() {
        let d = data();
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": "I'll make it."},
            {"type": "tool_use", "id": "t1", "name": "Write",
             "input": {"file_path": under("themes/forest.json")}},
            {"type": "tool_use", "id": "t2", "name": "mcp__manifold__set_theme",
             "input": {"theme": "forest"}},
            {"type": "tool_use", "id": "t3", "name": "TodoWrite", "input": {}},
            {"type": "tool_use", "id": "t4", "name": "Read",
             "input": {"file_path": "/elsewhere/notes.md"}}
        ]}});
        assert_eq!(
            read_line(&tool.to_string(), &d),
            [
                Event::Said("I'll make it.".into()),
                Event::Step { id: "t1".into(), text: "Writing themes/forest.json".into() },
                Event::Step { id: "t2".into(), text: "Switching the theme".into() },
                Event::Step { id: "t4".into(), text: "Reading notes.md".into() },
            ]
        );
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "ok"},
            {"type": "tool_result", "tool_use_id": "t2", "is_error": true, "content": "no"}
        ]}});
        assert_eq!(
            read_line(&result.to_string(), &d),
            [
                Event::StepDone { id: "t1".into(), failed: false },
                Event::StepDone { id: "t2".into(), failed: true },
            ]
        );
        let done = json!({"type": "result", "subtype": "success", "is_error": false,
                          "result": "The tabs are green."});
        let want = Event::Done { text: "The tabs are green.".into(), failed: false };
        assert_eq!(read_line(&done.to_string(), &d), [want]);
        let failed = json!({"type": "result", "subtype": "error_during_execution"});
        assert!(matches!(
            &read_line(&failed.to_string(), &d)[..],
            [Event::Done { failed: true, .. }]
        ));
        assert!(read_line("not json", &d).is_empty());
        assert!(read_line(r#"{"type":"system","subtype":"init"}"#, &d).is_empty());
    }

    #[test]
    fn the_conversation_follows_the_agent() {
        let mut c = Conversation::default();
        assert_eq!(c.ask("make the tabs green").as_deref(), Some("make the tabs green"));
        assert!(c.working());
        assert_eq!(c.line().as_deref(), Some("Working\u{2026}"));
        c.take(Event::Step { id: "t1".into(), text: "Writing themes/forest.json".into() });
        assert_eq!(c.line().as_deref(), Some("Writing themes/forest.json\u{2026}"));
        // #995: a follow-up asked meanwhile waits behind the first, and goes once it is answered:
        // Claude Code would fold it into the running turn and answer both at once.
        assert_eq!(c.ask("and the title bar blue"), None, "sent while the first works");
        assert!(!c.turns[1].sent);
        assert_eq!(c.take(Event::StepDone { id: "t1".into(), failed: false }), None);
        c.switched("Theme: Forest".into(), Undo::Theme(None));
        let done = Event::Done { text: "Made it. The tabs are green.".into(), failed: false };
        assert_eq!(c.take(done).as_deref(), Some("and the title bar blue"));
        assert!(c.turns[1].sent);
        assert_eq!(c.turns[0].steps.len(), 2);
        assert_eq!(c.turns[0].steps[0].state, StepState::Done);
        assert_eq!(c.turns[0].answer.as_deref(), Some("Made it. The tabs are green."));
        assert!(c.turns[1].working());
        c.switched("Theme: Sky".into(), Undo::Theme(Some("forest".into())));
        // Only the newest switch of a kind keeps its Undo.
        assert_eq!(c.turns[0].steps[1].undo, None);
        assert_eq!(c.take_undo(1, 0), Some(Undo::Theme(Some("forest".into()))));
        assert_eq!(c.take_undo(1, 0), None, "used once");
        c.ended("Claude Code ended");
        assert!(!c.working());
        assert!(c.turns[1].failed);
        assert_eq!(c.line().as_deref(), Some("Claude Code ended"));
    }
}
