//! Claude Code's side of real conversations, captured from the program talking to a made-up model
//! (`tests/claude/*.jsonl`, its lines only), and what the view shows of them.

use std::fmt::Write;

use trunkr_chat::claude::Claude;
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

#[test]
fn a_message_goes_out_as_one_line() {
    let mut c = Claude::new(None, false);
    c.take_out();
    c.send(Message { text: "a\nb".into(), images: Vec::new() });
    let out = c.take_out();
    assert!(out.iter().all(|l| !l.contains('\n')));
    assert!(out.iter().any(|l| l.contains(r#""a\nb""#)), "{out:?}");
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
