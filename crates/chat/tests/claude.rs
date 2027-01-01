//! Claude Code's side of real conversations, captured from the program talking to a made-up model
//! (`tests/claude/*.jsonl`, its lines only), and what the view shows of them.

use std::fmt::Write;

use trunkr_chat::claude::{Claude, has_own_rules};
use trunkr_chat::engine::{Engine, Message};
use trunkr_chat::model::{AskKind, Phase};

mod outline;
use outline::{outline, short};

/// Plays a capture and gives back the outline after every line where the view asked something,
/// and at the end.
fn play(file: &str) -> (Claude, String) {
    let path = format!("{}/tests/claude/{file}.jsonl", env!("CARGO_MANIFEST_DIR"));
    let mut c = Claude::new(None, false);
    let (mut now, mut seen) = (1_000, 0);
    let mut asked = String::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        now += 100;
        if line.contains("\"conversation_reset\"") {
            let _ = writeln!(asked, "{}\ncleared", outline(c.chat()));
        }
        c.set_now(now);
        c.receive(line);
        for a in &c.chat().asks {
            if a.number > seen {
                seen = a.number;
                let _ = writeln!(asked, "asked {}", short(&format!("{:?}", a.kind)));
            }
        }
    }
    let out = asked + &outline(c.chat());
    (c, out)
}

macro_rules! plays {
    ($($name:ident $file:literal;)*) => {$(
        #[test]
        fn $name() {
            let want = include_str!(concat!("claude/", $file, ".txt"));
            let (_, got) = play($file);
            assert_eq!(got.trim(), want.replace("\r\n", "\n").trim(), "\n--- got\n{got}\n---");
        }
    )*};
}

plays! {
    a_first_message_and_a_call "basic";
    permissions_and_questions "permissions";
    a_plan "plan";
    messages_into_a_turn_and_stops "queue";
    subagents_and_background_work "tasks";
    errors "errors";
    signed_out "logged-out";
    a_summary "compact";
    a_limit "limit";
}

/// WHEN the plan's limit refuses a message past its own reset, as where the clocks differ, THEN no
/// time is known: what waits does not go out one after the other, to be refused too.
#[test]
fn a_limit_past_its_own_reset_names_no_time() {
    let until = |now: u64| {
        let mut c = Claude::new(None, false);
        c.set_now(now);
        let info = serde_json::json!({"status": "rejected", "resetsAt": 100});
        let event = serde_json::json!({"type": "rate_limit_event", "rate_limit_info": info});
        c.receive(&event.to_string());
        let words = serde_json::json!([{"type": "text", "text": "You've hit your limit"}]);
        let refused = serde_json::json!({"type": "assistant", "error": "rate_limit",
            "is_api_error_message": true, "message": {"id": "a", "content": words}});
        c.receive(&refused.to_string());
        c.chat().limit.clone().expect("no limit").until
    };
    assert_eq!(until(99_000), Some(100_000));
    assert_eq!(until(103_000), None);
}

#[test]
fn a_message_goes_out_as_one_line() {
    let mut c = Claude::new(None, false);
    c.take_out();
    c.send(Message::says("a\nb"));
    let out = c.take_out();
    assert!(out.iter().all(|l| !l.contains('\n')));
    assert!(out.iter().any(|l| l.contains(r#""a\nb""#)), "{out:?}");
}

/// WHEN a conversation begins or goes on THEN the agent hears how a page is shown, beside the
/// user's own instructions and not in their place.
#[test]
fn the_agent_hears_of_pages_at_the_start() {
    for resumes in [false, true] {
        let first = Claude::new(None, resumes).take_out().remove(0);
        let first: serde_json::Value = serde_json::from_str(&first).unwrap();
        let request = &first["request"];
        assert_eq!(request["subtype"], "initialize");
        assert_eq!(request["appendSystemPrompt"], trunkr_chat::page::NOTE);
        assert!(request.get("systemPrompt").is_none());
    }
}

/// WHEN the user's start line has rules of their own THEN the agent has those, and no note in their
/// place.
#[test]
fn the_users_own_rules_stay() {
    let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    assert!(has_own_rules(&args("-p --append-system-prompt Never")));
    assert!(has_own_rules(&args("-p --append-system-prompt-file=a.md")));
    assert!(!has_own_rules(&args("-p --model opus")));
    let first = Claude::told(None, false, None).take_out().remove(0);
    assert!(first.contains("initialize") && !first.contains("appendSystemPrompt"), "{first}");
}

#[test]
fn garbage_changes_nothing() {
    let mut c = Claude::new(None, false);
    for line in [
        "",
        "x",
        "[]",
        "{}",
        "null",
        "{\"type\":\"assistant\"}",
        "{\"type\":\"user\",\"message\":3}",
        "{\"type\":\"control_request\",\"request_id\":\"1\",\"request\":{\"subtype\":\"never_heard\"}}",
    ] {
        c.receive(line);
    }
    assert_eq!(c.chat().phase, Phase::Starting);
    assert!(c.chat().thread.entries().is_empty());
    // An unknown question is refused, or the agent would wait for ever.
    assert!(c.take_out().iter().any(|l| l.contains("\"error\"")));
}

/// What a permission question shows of the call it is about.
fn asks_for(name: &str, input: serde_json::Value) -> (String, bool, Claude) {
    let mut c = Claude::new(None, false);
    let request = serde_json::json!({"subtype": "can_use_tool", "tool_name": name, "input": input});
    let ask = serde_json::json!({"type": "control_request", "request_id": "1", "request": request});
    c.receive(&ask.to_string());
    let AskKind::Permission { what, changes, .. } = &c.chat().asks[0].kind else { panic!() };
    (what.clone(), changes.iter().any(|f| f.cut), c)
}

#[test]
fn a_question_shows_all_that_a_yes_allows() {
    let input = serde_json::json!({
        "command": "ls", "description": "Lists", "dangerouslyDisableSandbox": true,
        "run_in_background": false,
    });
    assert_eq!(asks_for("Bash", input).0, "ls\ndangerouslyDisableSandbox: true");
    let input = serde_json::json!({
        "file_path": "/a", "old_string": "x", "new_string": "y", "replace_all": true,
    });
    let (what, cut, _) = asks_for("Edit", input);
    assert_eq!((what.as_str(), cut), ("/a\nreplace_all: true", false));
    // An edit in a form nobody knows shows as it came, not as a bare path.
    let (what, ..) = asks_for("Edit", serde_json::json!({"path": "/a", "body": "rm"}));
    assert!(what.contains("rm"), "{what}");
    // A row too long to show whole counts as cut: no yes to it.
    let long = "x".repeat(5000);
    let (_, cut, _) = asks_for("Write", serde_json::json!({"file_path": "/a", "content": long}));
    assert!(cut);
}

/// WHEN a plan asks for more than itself, or a call is stopped at a path THEN the question says so.
#[test]
fn a_question_says_what_comes_along() {
    let mut c = Claude::new(None, false);
    let mut asks = |request: serde_json::Value| {
        let mut request = request;
        request["subtype"] = "can_use_tool".into();
        let line = serde_json::json!({"type": "control_request", "request_id": "1",
            "request": request});
        c.receive(&line.to_string());
        c.chat().asks.last().unwrap().kind.clone()
    };
    let allowed = serde_json::json!([{"tool": "Bash", "prompt": "push to the server"}]);
    let asked = asks(serde_json::json!({"tool_name": "ExitPlanMode",
        "input": {"plan": "Build it", "allowedPrompts": allowed}}));
    let AskKind::Plan { text, .. } = asked else { panic!("{asked:?}") };
    assert!(text.contains("push to the server") && text.ends_with("Build it"), "{text}");
    let asked = asks(serde_json::json!({"tool_name": "Bash", "input": {"command": "cat x"},
        "decision_reason": "It leads elsewhere", "blocked_path": "/etc/shadow"}));
    let AskKind::Permission { reason, .. } = asked else { panic!("{asked:?}") };
    let reason = reason.unwrap();
    assert!(reason.contains("It leads elsewhere") && reason.contains("/etc/shadow"), "{reason}");
}

/// Answers the last request of `subtype` in what `c` sent, and gives back that request.
fn answers(c: &mut Claude, subtype: &str, response: serde_json::Value) -> serde_json::Value {
    let sent = c.take_out();
    let mut sent = sent.iter().rev().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap());
    let request = sent.find(|m| m["request"]["subtype"] == subtype).expect(subtype);
    let answer = serde_json::json!({"type": "control_response", "response":
        {"subtype": "success", "request_id": request["request_id"], "response": response}});
    c.receive(&answer.to_string());
    request["request"].clone()
}

fn applied(effort: &str, ultracode: bool) -> serde_json::Value {
    serde_json::json!({"applied":
        {"effort": effort, "ultracode": ultracode, "ultracodeAvailable": true}})
}

/// WHEN a model can think at Extra high THEN Ultracode is offered above its levels, goes out as
/// Claude Code's own mode, and ends with the next level; what counts is what Claude Code says.
#[test]
fn ultracode_is_a_mode_above_the_levels() {
    let mut c = Claude::new(None, false);
    let levels = ["low", "medium", "high", "xhigh", "max"];
    let models = serde_json::json!({"models": [
        {"value": "opus", "displayName": "Opus", "resolvedModel": "claude-opus-5-6",
         "description": "Opus 5.6 \u{b7} For complex work \u{b7} $4/$20", "supportedEffortLevels": levels},
        {"value": "old", "displayName": "Haiku 4.5", "resolvedModel": "claude-haiku-4-5",
         "description": "Haiku 4.5 \u{b7} The fastest", "supportedEffortLevels": ["low", "high"]},
        {"value": "own", "displayName": "Mine", "description": "Mine and mine alone"},
    ]});
    answers(&mut c, "initialize", models);
    let said: Vec<(&str, &str)> =
        c.chat().models.iter().map(|m| (m.name.as_str(), m.about.as_str())).collect();
    let want = [
        ("Opus 5.6", "For complex work \u{b7} $4/$20"),
        ("Haiku 4.5", "The fastest"),
        ("Mine", "Mine and mine alone"),
    ];
    assert_eq!(said, want, "the name has the version, the description does not repeat it");
    assert_eq!(c.chat().models[0].efforts.last().unwrap(), "ultracode");
    assert_eq!(c.chat().models[1].efforts, ["low", "high"]);

    answers(&mut c, "get_settings", applied("medium", false));
    assert_eq!(c.chat().effort.as_deref(), Some("medium"), "the user's own setting shows");

    c.set_model("opus");
    answers(&mut c, "set_model", serde_json::json!({"model": "claude-opus-5-6"}));
    c.set_effort("ultracode");
    // What counted before the click says nothing about it.
    answers(&mut c, "get_settings", applied("medium", false));
    assert_eq!(c.chat().effort.as_deref(), Some("ultracode"));
    c.set_effort("ultracode");
    let sent = answers(&mut c, "apply_flag_settings", serde_json::Value::Null);
    let want = serde_json::json!({"effortLevel": "xhigh", "ultracode": true});
    assert_eq!(sent["settings"], want);

    c.set_effort("high");
    let sent = answers(&mut c, "apply_flag_settings", serde_json::Value::Null);
    let want = serde_json::json!({"effortLevel": "high", "ultracode": false});
    assert_eq!(sent["settings"], want);
}

/// WHEN Claude Code says that Ultracode is not to be had THEN it is not offered.
#[test]
fn ultracode_goes_where_it_is_not_to_be_had() {
    let mut c = Claude::new(None, false);
    let models = serde_json::json!({"models": [
        {"value": "opus", "displayName": "Opus 5.6", "supportedEffortLevels": ["high", "xhigh"]},
    ]});
    answers(&mut c, "initialize", models);
    let none = serde_json::json!({"applied": {"effort": "xhigh", "ultracodeAvailable": false}});
    answers(&mut c, "get_settings", none);
    assert_eq!(c.chat().models[0].efforts, ["high", "xhigh"]);
    assert_eq!(c.chat().effort.as_deref(), Some("xhigh"));
}
