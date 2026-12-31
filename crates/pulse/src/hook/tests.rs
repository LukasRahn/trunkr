//! The hook event by event, as Claude Code raises them, on the files it keeps in between.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use trunkr_config::format::parse;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::names;

use super::{Hook, SILENT, USAGE_URL, mentions, safe_id};
use crate::{OLD_PULSE_PREFIX, PULSE_PREFIX, parse_pulse_osc};

/// What the hook answered one event: the JSON it printed, and the state in its line (null for none).
struct Said {
    out: Value,
    state: Value,
    token: String,
}

/// A pane with an empty queue, and the Claude folder its agent has.
struct Pane {
    _dir: tempfile::TempDir,
    claude: PathBuf,
    queue: PathBuf,
    env: HashMap<&'static str, OsString>,
    /// How far the clock is ahead, in ms.
    ahead: Cell<u64>,
    /// How often the worker was started.
    asked: Cell<usize>,
}

fn pane() -> Pane {
    let dir = tempfile::tempdir().unwrap();
    let (claude, queue) = (dir.path().join("claude"), dir.path().join("queue"));
    fs::create_dir_all(&claude).unwrap();
    fs::create_dir_all(&queue).unwrap();
    let env = HashMap::from([
        ("CLAUDE_CONFIG_DIR", claude.clone().into_os_string()),
        (names::PANE_ID_VAR, "1".into()),
        (names::QUEUE_DIR_VAR, queue.clone().into_os_string()),
    ]);
    Pane { _dir: dir, claude, queue, env, ahead: Cell::new(0), asked: Cell::new(0) }
}

impl Pane {
    fn with(mut self, var: &'static str, value: impl Into<OsString>) -> Pane {
        self.env.insert(var, value.into());
        self
    }

    fn hook(&self) -> Hook {
        Hook::new(|name| self.env.get(name).cloned(), Some("no-home".into()))
    }

    fn now(&self) -> u64 {
        epoch_now_ms() + self.ahead.get()
    }

    fn raw(&self, event: Option<&str>, payload: &str) -> String {
        let asked = || self.asked.set(self.asked.get() + 1);
        self.hook().answer(event, || payload.to_owned(), || self.now(), asked)
    }

    fn says(&self, event: &str, payload: &str) -> Said {
        let out = parse(&self.raw(Some(event), payload)).unwrap();
        let line = out["terminalSequence"].as_str().unwrap_or_default().to_owned();
        let line = line.strip_prefix("\x1b]777;").and_then(|line| line.strip_suffix('\x07'));
        let (token, state) = line.and_then(|line| line.split_once(';')).unwrap_or_default();
        Said { out, state: parse(state).unwrap_or(Value::Null), token: token.into() }
    }

    /// An event of the pane's own session, with `more` in its payload.
    fn event(&self, event: &str, more: Value) -> Said {
        let mut payload = json!({"session_id": "sid-1"});
        payload.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.says(event, &payload.to_string())
    }

    fn state(&self, event: &str, more: Value) -> Value {
        self.event(event, more).state
    }

    fn queue_up(&self, n: u32, text: &str) {
        fs::write(self.queue.join(format!("{n:010}-aaa111.txt")), text).unwrap();
    }

    fn queued(&self) -> usize {
        fs::read_dir(&self.queue).unwrap().count()
    }

    fn kept(&self, file: &str) -> PathBuf {
        self.claude.join(names::PULSE_DIR).join(file)
    }

    fn sign_in(&self, expires: u64) {
        let login = json!({"claudeAiOauth": {"accessToken": "a-login", "expiresAt": expires}});
        fs::write(self.claude.join(".credentials.json"), login.to_string()).unwrap();
    }
}

fn agent(id: &str) -> Value {
    json!({"agent_id": id})
}

fn is_time(dur: &Value) -> bool {
    let digits = dur.as_str().and_then(|dur| dur.strip_suffix('s')).unwrap_or_default();
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Every event as the pane's header reads it, byte for byte: an older app and an older hook write
/// and read the same line.
#[test]
fn a_line_is_what_the_pane_reads() {
    let pane = pane();
    let payload = json!({
        "session_id": "sid-1", "cwd": "/code", "permission_mode": "acceptEdits",
        "tool_name": "Bash", "tool_input": {"command": "cargo\n  test"},
    });
    assert_eq!(
        pane.raw(Some("pre"), &payload.to_string()),
        r#"{"suppressOutput":true,"terminalSequence":"\u001b]777;trunkr;{\"k\":\"shell\",\"label\":\"Shell\",\"detail\":\"cargo test\",\"mode\":\"AUTO-EDIT\",\"sid\":\"sid-1\",\"cwd\":\"/code\"}\u0007"}"#
    );
    let main = r#"{"k":"shell","label":"Shell","detail":"cargo test","mode":"AUTO-EDIT","sid":"sid-1","cwd":"/code"}"#;
    assert_eq!(fs::read_to_string(pane.kept("subagent-acts/sid-1.json")).unwrap(), main);
    let line = pane.event("start", json!({"model": "claude-opus-5"})).out;
    let line = line["terminalSequence"].as_str().unwrap();
    let line = line.trim_start_matches("\x1b]777;").trim_end_matches('\x07');
    let info = parse_pulse_osc(line).unwrap();
    assert_eq!((info.label.as_str(), info.model.as_deref()), ("Ready", Some("claude-opus-5")));
    assert_eq!(pane.state("compact", json!({}))["k"], "compacting");
}

#[test]
fn a_tool_is_named_with_what_it_works_on() {
    let pane = pane();
    let long = "x".repeat(200);
    // 159 characters as JavaScript counts them, an emoji as two: half of one is left out.
    let emoji = format!("{}\u{1f600}{}", "x".repeat(158), "y".repeat(9));
    let cases = [
        ("Bash", json!({"command": long}), "shell", format!("{}…", "x".repeat(159))),
        ("Bash", json!({"command": emoji}), "shell", format!("{}…", "x".repeat(158))),
        ("Bash", json!({"command": "\u{feff} a \u{a0}\n b\t"}), "shell", "a b".into()),
        ("PowerShell", json!({"command": "npm test"}), "shell", "npm test".into()),
        ("Edit", json!({"file_path": r"C:\code\main.rs"}), "editing", "main.rs".into()),
        ("NotebookEdit", json!({"notebook_path": "/n/a.ipynb"}), "editing", "a.ipynb".into()),
        ("Read", json!({"file_path": "/code/"}), "reading", String::new()),
        ("Agent", json!({"subagent_type": "", "description": "Look"}), "subagent", "Look".into()),
        ("Task", json!({"subagent_type": "Explore"}), "subagent", "Explore".into()),
        ("WebSearch", json!({"query": "gpui"}), "web", "gpui".into()),
        ("WebFetch", json!({"url": "https://u:p@Docs.rs:443/x"}), "web", "docs.rs".into()),
        (
            "WebFetch",
            json!({"url": "http://bücher.example:8080"}),
            "web",
            "xn--bcher-kva.example:8080".into(),
        ),
        ("WebFetch", json!({"url": "no address"}), "web", String::new()),
        ("TodoWrite", json!({"todos": []}), "planning", String::new()),
        ("Skill", json!({}), "skill", String::new()),
        ("mcp__trunkr__run", json!({"command": "ls"}), "mcp", String::new()),
        ("Grep", json!("no object"), "tool", String::new()),
    ];
    for (tool, input, key, detail) in cases {
        let state = pane.state("pre", json!({"tool_name": tool, "tool_input": input}));
        let said = state["detail"].as_str().unwrap_or_default();
        assert_eq!((state["k"].as_str(), said), (Some(key), detail.as_str()), "{tool}");
    }
}

/// What cannot be read costs what it would have said, never the line; `null` is no payload at all.
#[test]
fn a_broken_payload_still_gets_its_line() {
    let pane = pane();
    let deep = format!(r#"{{"tool_name":"Bash","x":{}1{}}}"#, "[".repeat(9000), "]".repeat(9000));
    assert_eq!(pane.says("pre", &deep).state["k"], "shell", "however deep an answer goes");
    let half = r#"{"tool_name":"Bash","tool_input":{"command":"\ud83d x"},"n":1e999}"#;
    assert_eq!(pane.says("pre", half).state["detail"], "\u{fffd} x");
    let twice = r#"{"tool_name":"Read","tool_name":"Bash"}"#;
    assert_eq!(pane.says("pre", twice).state["k"], "shell");
    for text in ["", "{", "[]", "5", "\u{feff}{\"tool_name\":\"Bash\"}"] {
        assert_eq!(
            pane.says("pre", text).state,
            json!({"k": "tool", "label": "Working"}),
            "{text}"
        );
    }
    assert_eq!(pane.raw(Some("pre"), " null\n"), SILENT);
    assert_eq!(pane.raw(Some("no-event"), "{}"), SILENT);
    let odd = pane.says("pre", r#"{"session_id":5,"cwd":{},"tool_name":7,"permission_mode":[]}"#);
    assert_eq!(odd.state, json!({"k": "tool", "label": "Working"}));
}

/// A Claude Code before 2.1.139 starts the hook without its argument.
#[test]
fn without_an_argument_the_payload_names_the_event() {
    let pane = pane();
    let named = |event: &str| pane.raw(None, &json!({"hook_event_name": event}).to_string());
    assert!(named("PreToolUse").contains("tool"));
    assert!(named("StopFailure").contains("failed"));
    assert_eq!((named("SomethingNew").as_str(), named("").as_str()), (SILENT, SILENT));
}

/// An id is a file's name: one that leads out of the hook's folder is none.
#[test]
fn an_id_never_leaves_the_folder() {
    for bad in ["../..", "a/b", r"a\b", "..", ".", "C:", "a\0b", ""] {
        assert_eq!(safe_id(bad.into()), "", "{bad:?}");
    }
    assert_eq!(safe_id("0f3a-b.c".into()), "0f3a-b.c");
    let pane = pane();
    let state = pane.state("prompt", json!({"session_id": "../../x"}));
    assert_eq!(state.get("sid"), None);
    assert!(pane.kept("turn-start-default").is_file());
}

#[test]
fn a_turn_that_ends_on_an_error_is_done_and_a_queued_prompt_waits_for_a_real_stop() {
    let pane = pane();
    pane.queue_up(1, "next");
    pane.state("prompt", json!({"prompt": "hi"}));
    let failed = pane.event("stop-failure", json!({"error": "rate_limit"}));
    assert_eq!((&failed.state["k"], &failed.state["label"]), (&json!("done"), &json!("Done")));
    assert_eq!(failed.out.get("decision"), None, "a StopFailure takes no decision");
    assert!(is_time(&failed.state["dur"]), "the turn is over");
    assert_eq!((&failed.state["failed"], &failed.state["limit"]), (&json!(true), &json!(true)));
    let other = pane.state("stop-failure", json!({"error": "server_error"}));
    assert_eq!((&other["failed"], other.get("limit")), (&json!(true), None));
    assert_eq!(other.get("broke"), None);
    let words = "API Error: Unable to connect to API (ConnectionRefused)";
    let failure = json!({"error": "unknown", "last_assistant_message": words});
    assert_eq!(pane.state("stop-failure", failure)["broke"], "offline");
    assert_eq!(pane.queued(), 1);
    // What a subagent's calls repeat of the main agent's line says nothing of how its turn ended.
    pane.event("subagent-start", agent("a1"));
    let mid = pane.state("stop-failure", json!({"error": "rate_limit"}));
    assert_eq!((&mid["k"], &mid["limit"]), (&json!("subagent"), &json!(true)));
    let repeated = pane.state("pre", json!({"agent_id": "a1", "tool_name": "Read"}));
    assert_eq!(repeated["k"], "subagent");
    assert_eq!((repeated.get("failed"), repeated.get("limit")), (None, None));
    pane.event("subagent-stop", agent("a1"));
    let ended = pane.event("stop", json!({}));
    assert_eq!(ended.state.get("failed"), None);
    assert_eq!(ended.out["reason"], "Sent to you in Trunkr while you were at work:\n\nnext");
}

#[test]
fn a_stop_counts_the_subagents_claude_code_lists_not_the_markers() {
    let pane = pane();
    pane.queue_up(1, "next");
    pane.state("prompt", json!({"prompt": "hi"}));
    pane.event("subagent-start", agent("a1"));
    let task = |kind: &str, status: &str| json!({"id": "t", "type": kind, "status": status});
    let listing = json!([task("subagent", "running")]);
    let internal = json!({"agent_id": "prompt-suggestion", "background_tasks": listing});
    assert_eq!(pane.state("subagent-stop", internal)["sub"], 1, "a1's marker stays");
    // An older Claude Code lists none: that end takes the oldest marker, a1's.
    assert_eq!(pane.state("subagent-stop", agent("btw")).get("sub"), None);
    let own = pane.state("stop-failure", json!({"agent_id": "a1", "error": "rate_limit"}));
    assert_eq!(own, Value::Null, "a subagent's error");
    let stop = |tasks: Value| pane.event("stop", json!({"background_tasks": tasks}));
    let shell = task("shell", "running");
    let mid = stop(json!([task("subagent", "running"), shell]));
    assert_eq!((&mid.state["k"], &mid.state["sub"]), (&json!("subagent"), &json!(1)));
    assert_eq!(mid.out.get("decision"), None);
    let workflow = stop(json!([task("workflow", "pending"), null, 5]));
    assert_eq!((&workflow.state["k"], workflow.out.get("decision")), (&json!("subagent"), None));
    // A finished subagent and a shell left running are no turn: the queued prompt goes now.
    let done = stop(json!([shell, task("subagent", "completed")]));
    assert!(done.out["reason"].as_str().unwrap().ends_with("next"));
    pane.event("subagent-start", agent("a2"));
    assert_eq!(pane.state("stop", json!({}))["k"], "subagent", "none listed: the markers count");
}

#[test]
fn a_subagents_calls_repeat_the_main_agents_line_with_how_many_run() {
    let pane = pane();
    let brief = |state: &Value| {
        let text = |name: &str| state[name].as_str().unwrap_or_default().to_owned();
        (text("k"), text("detail"), state["sub"].as_u64().unwrap_or_default())
    };
    let says = |k: &str, detail: &str, sub: u64| (k.to_owned(), detail.to_owned(), sub);
    let call = |event: &str, id: &str, tool: &str| {
        pane.state(event, json!({"agent_id": id, "tool_name": tool}))
    };
    pane.event("prompt", json!({"prompt": "hi"}));
    let input = json!({"subagent_type": "Explore"});
    pane.event("pre", json!({"tool_name": "Agent", "tool_input": input}));
    pane.event("subagent-start", agent("a1"));
    let started = pane.state("subagent-start", agent("a2"));
    assert_eq!(brief(&started), says("subagent", "Explore", 2));
    assert_eq!(brief(&call("pre", "a1", "Read")), says("subagent", "Explore", 2));
    // The main agent works on beside them: their calls repeat its line.
    let own = pane.state("pre", json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}));
    assert_eq!(brief(&own), says("shell", "ls", 2));
    assert_eq!(brief(&call("pre", "a2", "WebFetch")), says("shell", "ls", 2));
    assert_eq!(call("pre", "prompt-suggestion", "Read"), Value::Null, "it left no marker");
    assert_eq!(brief(&pane.state("subagent-stop", agent("a1"))), says("shell", "ls", 1));
    // The main agent's own question stays up while they work.
    pane.event("pre", json!({"tool_name": "AskUserQuestion"}));
    assert_eq!(call("post", "a2", "Read"), Value::Null);
    // A wait that may be a subagent's ends with its next call: its own question, a permission.
    assert_eq!(call("pre", "a2", "AskUserQuestion")["k"], "input");
    assert_eq!(call("post", "a2", "AskUserQuestion")["k"], "subagent");
    let asks = json!({"notification_type": "permission_prompt", "message": "needs permission"});
    pane.event("notify", asks);
    assert_eq!(call("post", "a2", "Read")["k"], "subagent");
    pane.event("subagent-stop", agent("a2"));
    let done = pane.state("stop", json!({}));
    assert_eq!((&done["k"], done.get("sub")), (&json!("done"), None));
    assert_eq!(pane.state("subagent-stop", agent("btw")), Value::Null, "after the Done, nothing");
}

/// A marker whose end got lost holds back the Done for four hours, not for good.
#[test]
fn a_lost_subagent_is_forgotten() {
    let pane = pane();
    pane.event("prompt", json!({}));
    pane.event("subagent-start", agent("lost"));
    assert_eq!(pane.state("stop", json!({}))["sub"], 1);
    let marker = pane.kept("subagents/sid-1/lost");
    let grow_old = || {
        let old = SystemTime::now() - Duration::from_secs(4 * 60 * 60 + 5);
        fs::File::options().write(true).open(&marker).unwrap().set_modified(old).unwrap();
    };
    grow_old();
    pane.event("subagent-start", agent("lost"));
    assert_eq!(pane.state("stop", json!({}))["sub"], 1, "it began again");
    grow_old();
    assert_eq!(pane.state("stop", json!({}))["k"], "done");
    assert!(!marker.exists());
}

/// The turn's time is the whole one, over every Stop with subagents at work, and a compaction in
/// the middle starts nothing anew.
#[test]
fn a_turn_is_timed_from_its_prompt_to_its_last_stop() {
    let pane = pane();
    pane.event("prompt", json!({}));
    pane.event("subagent-start", agent("a1"));
    pane.ahead.set(60_000);
    assert_eq!(pane.event("start", json!({"source": "compact"})).state, Value::Null);
    let mid = pane.state("stop", json!({}));
    assert_eq!((&mid["k"], &mid["sub"], mid.get("dur")), (&json!("subagent"), &json!(1), None));
    pane.event("subagent-stop", agent("a1"));
    pane.ahead.set(64_000);
    assert_eq!(pane.state("stop", json!({}))["dur"], "1m4s");
    assert_eq!(pane.state("stop", json!({})).get("dur"), None, "timed once");
}

/// Claude Code asks its hooks for leave before it asks the user: the line goes out at once, and no
/// hook of ours ever answers for them.
#[test]
fn a_permission_prompt_is_told_at_once_and_never_decided() {
    let pane = pane();
    pane.event("prompt", json!({}));
    let bash = json!({"tool_name": "Bash", "tool_input": {"command": "rm -r out"}});
    for more in [json!({}), agent("a1")] {
        let mut asks = bash.clone();
        asks.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let said = pane.event("ask", asks);
        let state = &said.state;
        assert_eq!((&state["k"], &state["needsApproval"]), (&json!("input"), &json!(true)));
        assert_eq!(state["then"], json!({"k": "shell", "detail": "rm -r out"}));
        let printed: Vec<&String> = said.out.as_object().unwrap().keys().collect();
        assert_eq!(printed, ["suppressOutput", "terminalSequence"], "it decides");
    }
    // It asks for leave to put a question of its own, too: that is a question, and stays the main
    // agent's while a subagent works on.
    pane.event("subagent-start", agent("a1"));
    let asks = pane.state("ask", json!({"tool_name": "AskUserQuestion"}));
    assert_eq!((&asks["k"], asks.get("needsApproval")), (&json!("input"), None));
    assert_eq!(asks.get("then"), None);
    let call = json!({"agent_id": "a1", "tool_name": "Read"});
    assert_eq!(pane.state("post", call), Value::Null);
}

#[test]
fn only_a_notification_that_waits_for_the_user_says_so() {
    let pane = pane();
    let notify = |payload: Value| pane.state("notify", payload);
    let kinds = |kinds: &[&str]| kinds.iter().map(|k| json!({"notification_type": k})).collect();
    let waits: Vec<Value> = kinds(&[
        "elicitation_dialog",
        "elicitation_url_dialog",
        "agent_needs_input",
        "quota_auto_resume_stale",
    ]);
    for payload in waits.into_iter().chain([json!({"message": "Something else"})]) {
        let state = notify(payload.clone());
        assert_eq!((&state["k"], state.get("needsApproval")), (&json!("input"), None), "{payload}");
    }
    let silent: Vec<Value> = kinds(&[
        "idle_prompt",
        "auth_success",
        "elicitation_complete",
        "agent_completed",
        "quota_auto_resume_fired",
        "a_new_type",
    ]);
    // One without a kind (an older Claude Code) by its text.
    for payload in
        silent.into_iter().chain([json!({"message": "Claude is waiting for your input"})])
    {
        assert_eq!(notify(payload.clone()), Value::Null, "{payload}");
    }
    let permission = json!({"message": "Claude needs your permission to use Bash"});
    for payload in [permission, json!({"notification_type": "permission_prompt"})] {
        assert_eq!(notify(payload)["needsApproval"], true);
    }
}

#[test]
fn a_stop_that_hands_over_a_prompt_reports_thinking_and_its_own_stop_the_done() {
    let pane = pane();
    pane.queue_up(2, "second");
    pane.queue_up(1, "retry \u{e4}\n");
    pane.event("prompt", json!({}));
    let handed = pane.event("stop", json!({"permission_mode": "plan"}));
    let keys: Vec<&String> = handed.out.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["suppressOutput", "terminalSequence", "decision", "reason"]);
    assert_eq!(handed.out["decision"], "block");
    assert_eq!(
        handed.out["reason"],
        "Sent to you in Trunkr while you were at work:\n\nretry \u{e4}\n"
    );
    let thinking = json!({"k": "thinking", "label": "Thinking", "mode": "PLAN", "sid": "sid-1"});
    assert_eq!(handed.state, thinking);
    assert_eq!(pane.queued(), 1);
    pane.event("stop", json!({}));
    let done = pane.state("stop", json!({}));
    assert_eq!(done["k"], "done");
    assert!(is_time(&done["dur"]), "a queued prompt is timed as a turn of its own");
}

/// An empty prompt is dropped, not handed over, and what is no prompt's file stays.
#[test]
fn only_a_prompt_is_taken_out_of_the_queue() {
    let pane = pane();
    pane.queue_up(1, " \n\u{feff}");
    fs::write(pane.queue.join("notes.txt"), "mine").unwrap();
    let stop = pane.event("stop", json!({}));
    assert_eq!((&stop.state["k"], stop.out.get("decision")), (&json!("done"), None));
    assert_eq!(pane.queued(), 1);
}

#[test]
fn a_claude_the_agent_started_takes_no_prompt_and_says_nothing_of_its_session() {
    let pane = pane();
    let start = pane.queue.join("session-started.json");
    // As the app writes it, once it heard of the session.
    fs::write(pane.queue.join("session-id"), "sid-1").unwrap();
    pane.queue_up(1, "next");
    let line = pane.state("start", json!({}));
    let kept = || parse(&fs::read_to_string(&start).unwrap()).unwrap();
    assert_eq!((kept(), &line["k"]), (line.clone(), &json!("ready")));
    for event in ["start", "stop", "end"] {
        let nested = pane.event(event, json!({"session_id": "nested"}));
        assert_eq!(nested.out.get("decision"), None, "{event}");
    }
    assert_eq!(kept()["sid"], "sid-1", "its start still stands");
    let own = pane.event("stop", json!({}));
    assert!(own.out["reason"].as_str().unwrap().ends_with("next"), "the pane's own agent gets it");
    assert_eq!(pane.state("end", json!({}))["k"], "idle");
    assert!(!start.exists());
}

#[test]
fn a_line_has_the_folder_claude_works_in_and_nothing_that_is_none() {
    let pane = pane();
    let cwd = r"C:\code\new-repo";
    for event in ["pre", "post", "stop", "prompt"] {
        assert_eq!(pane.state(event, json!({"cwd": cwd}))["cwd"], cwd);
    }
    for bad in [json!(null), json!(""), json!(5), json!({})] {
        assert_eq!(pane.state("stop", json!({"cwd": bad})).get("cwd"), None);
    }
}

#[test]
fn a_session_says_that_it_enters_or_leaves_a_worktree_and_a_subagent_does_not() {
    let pane = pane();
    let moves = |event: &str, tool: &str| {
        let payload = json!({"cwd": "/code/.claude/worktrees/fix", "tool_name": tool});
        pane.state(event, payload)["moves"] == true
    };
    assert!(moves("post", "EnterWorktree") && moves("post", "ExitWorktree"));
    assert!(!moves("pre", "EnterWorktree") && !moves("post", "Bash"));
    let asks = json!({"cwd": "/x", "tool_name": "AskUserQuestion", "agent_id": "a1"});
    let asks = pane.state("pre", asks);
    assert_eq!((&asks["k"], asks.get("cwd")), (&json!("input"), None));
}

#[test]
fn a_prompt_shows_the_files_it_names() {
    let found = |text: &str| mentions(text).join(" ");
    let cases = [
        ("@src/main.rs and (@docs/), then @a\\b.", "src/main.rs docs a/b"),
        ("me@example.com, a/@b, @@c, @ d", ""),
        ("@../secret @a..b @. @/", ""),
        ("@a @a @b.", "a b"),
        // The dot ends the first one, so nothing is left before the second.
        ("@a.@b", "a"),
        ("\u{e4}@x \u{1f600}@y", "x y"),
    ];
    for (text, want) in cases {
        assert_eq!(found(text), want, "{text}");
    }
    let many: String = (0..30).map(|n| format!("@f{n} ")).collect();
    assert_eq!(mentions(&many).len(), 20);
    assert_eq!(mentions(&format!("@{}", "x".repeat(400)))[0].len(), 300);

    let prompt = json!({"prompt": "look at @src/main.rs"});
    assert_eq!(pane().state("prompt", prompt.clone()).get("files"), None, "not wanted");
    let pane = pane().with(names::FILE_MENTIONS_VAR, "1");
    assert_eq!(pane.state("prompt", prompt)["files"], json!(["src/main.rs"]));
    let main = fs::read_to_string(pane.kept("subagent-acts/sid-1.json")).unwrap();
    assert!(!main.contains("files"), "only that event's: {main}");
}

// --- Beside the app's former name ---

/// Registers the hooks in `folders`, and answers a Stop of a pane with these apps' variables: whose
/// line it is, the prompt it hands over, and the queues that still have one.
fn beside(folders: &[&str], apps: &[&str]) -> (String, String, Vec<&'static str>) {
    let mut pane = pane();
    let command = |name: &&str| json!({"hooks": [{"type": "command", "command": format!("/c/{name}/hook stop")}]});
    let stop: Vec<Value> = folders.iter().map(command).collect();
    let settings = format!("\u{feff}{}", json!({"hooks": {"Stop": stop}}));
    fs::write(pane.claude.join("settings.json"), settings).unwrap();
    let theirs = pane.claude.join("their-queue");
    fs::create_dir(&theirs).unwrap();
    pane.queue_up(1, "ours");
    fs::write(theirs.join("0000000001-aaa111.txt"), "theirs").unwrap();
    pane.env.insert(names::OLD_PANE_ID_VAR, "3".into());
    pane.env.insert(names::OLD_QUEUE_DIR_VAR, theirs.clone().into_os_string());
    pane.env.retain(|name, _| {
        name.starts_with("CLAUDE") || apps.iter().any(|app| name.starts_with(app))
    });
    let said = pane.event("stop", json!({}));
    let holds = |dir: &Path| fs::read_dir(dir).unwrap().count() > 0;
    let left = [("ours", &pane.queue), ("theirs", &theirs)].into_iter();
    let left = left.filter(|(_, dir)| holds(dir)).map(|(name, _)| name).collect();
    let reason = said.out["reason"].as_str().unwrap_or_default();
    (said.token, reason.lines().last().unwrap_or_default().to_owned(), left)
}

const OURS: &[&str] = &[names::PULSE_DIR];
const BOTH: &[&str] = &[names::PULSE_DIR, names::OLD_PULSE_DIR];

#[test]
fn a_pane_of_this_app_is_this_hooks_whichever_else_is_registered() {
    let ours = PULSE_PREFIX.trim_end_matches(';').to_owned();
    for folders in [OURS, BOTH] {
        let said = beside(folders, &[names::VAR_PREFIX]);
        assert_eq!(said, (ours.clone(), "ours".into(), vec!["theirs"]));
    }
}

/// With both apps' variables too: there the former one was started from a pane of this one.
#[test]
fn a_pane_of_the_former_app_is_its_own_hooks_while_that_runs() {
    let former = OLD_PULSE_PREFIX.trim_end_matches(';').to_owned();
    for apps in [&[names::OLD_VAR_PREFIX][..], &[names::OLD_VAR_PREFIX, names::VAR_PREFIX]] {
        let nothing = (String::new(), String::new(), vec!["ours", "theirs"]);
        let mut silent = beside(BOTH, apps);
        silent.2.retain(|_| true);
        assert_eq!(silent, nothing);
        // Without that hook this one answers, in the words of that pane.
        assert_eq!(beside(OURS, apps), (former.clone(), "theirs".into(), vec!["ours"]));
    }
}

#[test]
fn outside_a_pane_nothing_is_read_and_nothing_said() {
    let nowhere = pane();
    // Nor in one whose agent has no folder of its own: neither named nor in a home.
    for (var, home) in [("CLAUDE_CONFIG_DIR", Some("h".into())), (names::PANE_ID_VAR, None)] {
        let hook = Hook::new(|name| (name == var).then(|| "x".into()), home);
        let said =
            hook.answer(Some("stop"), || panic!("read"), || panic!("asked"), || panic!("ran"));
        assert_eq!(said, SILENT);
    }
    // An empty variable is none.
    let empty = nowhere.with(names::PANE_ID_VAR, "");
    assert_eq!(empty.raw(Some("stop"), "{}"), SILENT);
    assert!(!empty.kept("").exists());
}

// --- The plan's usage ---

fn reading(pane: &Pane, folder: &str, age: u64, week: u8) {
    let (dir, at) = (pane.claude.join(folder), pane.now() - age);
    fs::create_dir_all(&dir).unwrap();
    let limits = json!([{"k": "seven_day", "u": week, "r": null}]);
    let cache = json!({"wk": week, "s5": null, "at": at, "lim": limits, "rs": []});
    fs::write(dir.join("usage-cache.json"), cache.to_string()).unwrap();
}

#[test]
fn the_usage_shown_is_the_newer_reading_of_both_hooks() {
    let pane = pane().with(names::USAGE_VAR, "1");
    let week = |pane: &Pane| pane.state("prompt", json!({})).get("wk").and_then(Value::as_u64);
    assert_eq!(week(&pane), None);
    reading(&pane, names::OLD_PULSE_DIR, 3000, 40);
    assert_eq!(week(&pane), Some(40));
    reading(&pane, names::PULSE_DIR, 2000, 41);
    assert_eq!(week(&pane), Some(41));
    reading(&pane, names::OLD_PULSE_DIR, 1000, 42);
    assert_eq!(week(&pane), Some(42));
    // A subagent's call and a handed over prompt carry it too, the kept line does not.
    pane.event("subagent-start", agent("a1"));
    let call = pane.state("pre", json!({"agent_id": "a1", "tool_name": "Read"}));
    assert_eq!((&call["wk"], call.get("s5")), (&json!(42), None));
    assert!(!fs::read_to_string(pane.kept("subagent-acts/sid-1.json")).unwrap().contains("wk"));
    pane.ahead.set(16 * 60 * 1000);
    assert_eq!(week(&pane), None, "too old to show");
}

#[test]
fn the_worker_starts_at_a_turns_ends_once_the_reading_is_old() {
    let pane = pane().with(names::USAGE_VAR, "1");
    let asks = |pane: &Pane, event: &str| {
        let before = pane.asked.get();
        pane.event(event, json!({}));
        pane.asked.get() > before
    };
    assert!(!asks(&pane, "prompt"), "nobody is signed in");
    pane.sign_in(pane.now() - 1);
    assert!(!asks(&pane, "prompt"), "the login has expired");
    pane.sign_in(pane.now() + 3_600_000);
    assert!(!asks(&pane, "pre") && !asks(&pane, "end"));
    assert!(asks(&pane, "stop"));
    assert!(!asks(&pane, "prompt"), "one is under way");
    pane.ahead.set(21_000);
    assert!(asks(&pane, "start"));
    pane.ahead.set(0);
    fs::remove_file(pane.kept("usage-refresh.lock")).unwrap();
    reading(&pane, names::PULSE_DIR, 59_000, 40);
    assert!(!asks(&pane, "prompt"), "the reading is fresh");
    reading(&pane, names::PULSE_DIR, 61_000, 40);
    let billed = pane.with("ANTHROPIC_API_KEY", "key");
    assert!(!asks(&billed, "prompt"), "no plan");
    let mut unwanted = billed;
    unwanted.env.remove("ANTHROPIC_API_KEY");
    assert!(asks(&unwanted, "prompt"));
    fs::remove_file(unwanted.kept("usage-refresh.lock")).unwrap();
    unwanted.env.remove(names::USAGE_VAR);
    assert!(!asks(&unwanted, "prompt"), "not wanted");
}

/// What the worker keeps of the answer `body`, asked with the pane's login.
fn refreshed(pane: &Pane, body: &str, now: u64) -> Value {
    let ask = |token: &str| {
        assert_eq!(token, "a-login");
        Some(body.to_owned())
    };
    pane.hook().refresh_usage(|| now, ask);
    let cache = fs::read_to_string(pane.kept("usage-cache.json")).unwrap_or_default();
    parse(&cache).unwrap_or(Value::Null)
}

#[test]
fn an_answer_without_a_limit_keeps_the_last_reading() {
    let pane = pane();
    pane.hook().refresh_usage(|| 5, |_| panic!("asked without a login"));
    pane.sign_in(u64::MAX / 4);
    let last = refreshed(&pane, r#"{"five_hour":{"utilization":6.5}}"#, 1000);
    let five = json!([{"k": "five_hour", "u": 7, "r": null}]);
    assert_eq!(last, json!({"wk": null, "s5": 7, "at": 1000, "lim": five, "rs": []}));
    let none = ["{}", r#"{"error":{"type":"rate_limit"}}"#, "[]", "null", "<html>"];
    for body in none.into_iter().chain([r#"{"five_hour":null}"#, r#"{"a":{"utilization":"9"}}"#]) {
        assert_eq!(refreshed(&pane, body, 2000), last, "{body}");
    }
    let both = r#"{"five_hour":{"utilization":120,"resets_at":"2026-10-20T12:00:00Z"},
        "seven_day":{"utilization":50},"Bad Key":{"utilization":1},"list":[1]}"#;
    let fresh = refreshed(&pane, both, 3000);
    assert_eq!((&fresh["s5"], &fresh["wk"], &fresh["at"]), (&json!(100), &json!(50), &json!(3000)));
    let limits = json!([{"k": "five_hour", "u": 100, "r": "2026-10-20T12:00:00Z"},
        {"k": "seven_day", "u": 50, "r": null}]);
    assert_eq!(fresh["lim"], limits);
    let many: Value = (0..20).map(|n| (format!("l{n}"), json!({"utilization": n}))).collect();
    let bounded = refreshed(&pane, &many.to_string(), 4000);
    assert_eq!(bounded["lim"].as_array().unwrap().len(), 12);
}

#[test]
fn the_limit_resets_are_counted_as_claude_code_counts_them() {
    assert!(USAGE_URL.ends_with("/api/oauth/usage?cedar_ember=1"));
    let pane = pane();
    pane.sign_in(u64::MAX / 4);
    // 2026-11-21T12:00:00Z
    let now = 1_795_262_400_000;
    let grant = |more: Value| {
        let mut grant =
            json!({"resets_left": 1, "ends_at": "2026-12-10T00:00:00Z", "paused": false});
        grant.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        grant
    };
    let held = |block: Value| {
        let body = json!({"five_hour": {"utilization": 3}, "cedar_ember": block});
        refreshed(&pane, &body.to_string(), now)["rs"].clone()
    };
    let grants = json!([
        grant(json!({})),
        grant(json!({"resets_left": 0})),
        grant(json!({"paused": true})),
        grant(json!({"ends_at": "2026-11-20T00:00:00Z"})),
        grant(json!({"resets_left": 2.0, "ends_at": null})),
        grant(json!({"ends_at": "soon"})),
        grant(json!({"resets_left": 1.5})),
        // Kept in one form, whatever form it came in.
        grant(json!({"ends_at": "2026-12-10T09:00:00.123456+09:00"})),
        null,
    ]);
    let end = "2026-12-10T00:00:00.000Z";
    let want = json!([{"n": 1, "e": end}, {"n": 2, "e": null}, {"n": 1, "e": null},
        {"n": 1, "e": "2026-12-10T00:00:00.123Z"}]);
    assert_eq!(held(json!({"eligible": true, "grants": grants})), want);
    assert_eq!(held(json!({"eligible": false, "grants": grants})), json!([]));
    for bad in [json!(null), json!(5), json!([]), json!({"eligible": true, "grants": {}})] {
        assert_eq!(held(bad), json!([]));
    }
    let many = vec![grant(json!({})); 20];
    let many = held(json!({"eligible": true, "grants": many}));
    assert_eq!(many.as_array().unwrap().len(), 8);
}
