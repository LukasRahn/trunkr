//! An ACP agent's side of real conversations, captured from the program talking to a made-up model
//! (`tests/acp/*.jsonl`, its lines only), and what the view shows of them.

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::{Value, json};
use trunkr_chat::acp::Acp;
use trunkr_chat::engine::{Engine, Message};
use trunkr_chat::model::{Answer, AskKind, Kind, Phase};
use trunkr_chat::page::NOTE;

mod outline;
use outline::{outline, short};

fn play(file: &str, resume: Option<&str>) -> String {
    let path = format!("{}/tests/acp/{file}.jsonl", env!("CARGO_MANIFEST_DIR"));
    let mut c = Acp::new("C:/demo/work", resume);
    let (mut now, mut seen, mut asked) = (1_000, 0, String::new());
    // The capture's ids are its own: an answer goes to the oldest request of ours that waits.
    let mut waiting: Vec<Value> = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        now += 100;
        c.set_now(now);
        let ours = c.take_out().into_iter().map(|l| serde_json::from_str::<Value>(&l).unwrap());
        waiting.extend(ours.filter(|m| m.get("method").is_some() && m.get("id").is_some()));
        let mut m: Value = serde_json::from_str(line).unwrap();
        if m.get("method").is_none() {
            // Prompts are what the capture's user typed; which words does not matter here.
            if waiting.is_empty() && m.pointer("/result/stopReason").is_some() {
                continue;
            }
            if waiting.is_empty() {
                continue;
            }
            m["id"] = waiting.remove(0)["id"].clone();
        } else if c.chat().phase == Phase::Ready && line.contains("agent_thought_chunk") {
            c.send(Message::says("go"));
        }
        c.receive(&m.to_string());
        for a in &c.chat().asks {
            if a.number > seen {
                seen = a.number;
                let _ = writeln!(asked, "asked {}", short(&format!("{:?}", a.kind)));
            }
        }
    }
    asked + &outline(c.chat())
}

macro_rules! plays {
    ($($name:ident $file:literal $resume:expr;)*) => {$(
        #[test]
        fn $name() {
            let want = include_str!(concat!("acp/", $file, ".txt"));
            let got = play($file, $resume);
            assert_eq!(got.trim(), want.replace("\r\n", "\n").trim(), "\n--- got\n{got}\n---");
        }
    )*};
}

plays! {
    a_conversation "basic" None;
    a_conversation_from_before "load" Some("ses_d41a3568effeiTGvaegNPLFUsh");
}

/// What the agent was asked, by method.
fn asks(c: &mut Acp) -> HashMap<String, Value> {
    let out = c.take_out().into_iter().map(|l| serde_json::from_str::<Value>(&l).unwrap());
    out.map(|m| (m["method"].as_str().unwrap_or("answer").to_owned(), m)).collect()
}

fn reply(c: &mut Acp, asked: &Value, result: Value) {
    c.receive(&json!({"jsonrpc": "2.0", "id": asked["id"], "result": result}).to_string());
}

fn greeted() -> Acp {
    let mut c = Acp::new("C:/demo/work", None);
    let init = asks(&mut c)["initialize"].clone();
    let methods = json!([{"id": "web", "name": "Sign in"}, {"id": "key", "type": "env_var"}]);
    reply(&mut c, &init, json!({"protocolVersion": 1, "authMethods": methods}));
    c
}

fn ready() -> Acp {
    goes_on(greeted())
}

fn goes_on(mut c: Acp) -> Acp {
    let new = asks(&mut c)["session/new"].clone();
    let modes = json!({"currentModeId": "default", "availableModes":
        [{"id": "default", "name": "Default"}, {"id": "yolo", "name": "YOLO"}]});
    reply(&mut c, &new, json!({"sessionId": "s", "modes": modes}));
    c
}

/// WHEN the first message goes out THEN the agent hears of pages beside it, once, and the user's
/// message shows as it was typed, also when the conversation comes back.
#[test]
fn the_first_message_brings_the_apps_note() {
    let mut c = ready();
    let said = |c: &mut Acp, text: &str| -> Vec<Value> {
        c.send(Message::says(text));
        let asked = asks(c)["session/prompt"].clone();
        reply(c, &asked, json!({"stopReason": "end_turn"}));
        asked["params"]["prompt"].as_array().unwrap().clone()
    };
    assert_eq!(said(&mut c, "/init").len(), 1, "a command stands alone");
    let first = said(&mut c, "Hello");
    assert_eq!((first.len(), &first[0]["text"]), (2, &json!("Hello")));
    assert!(first[1]["text"].as_str().unwrap().contains(NOTE));
    assert_eq!(said(&mut c, "And now?").len(), 1);
    let mut quiet = goes_on(greeted().without_pages());
    assert_eq!(said(&mut quiet, "Hello").len(), 1, "the user wants no pages");

    let mut c = Acp::new("C:/demo/work", Some("s"));
    let init = asks(&mut c)["initialize"].clone();
    reply(&mut c, &init, json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}));
    let load = asks(&mut c)["session/load"].clone();
    for block in &first {
        let u = json!({"sessionUpdate": "user_message_chunk", "content": block});
        let p = json!({"sessionId": "s", "update": u});
        c.receive(&json!({"method": "session/update", "params": p}).to_string());
    }
    reply(&mut c, &load, json!({}));
    let users: Vec<&str> = c
        .chat()
        .thread
        .entries()
        .iter()
        .filter_map(|e| match &e.kind {
            Kind::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["Hello"]);
    assert_eq!(said(&mut c, "On").len(), 1, "it heard it before");
}

fn permission(c: &mut Acp) -> u64 {
    let call = json!({"toolCallId": "t", "kind": "execute", "rawInput": {"command": "rm x"}});
    let options = json!([{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]);
    let p = json!({"sessionId": "s", "toolCall": call, "options": options});
    c.receive(&json!({"id": 5, "method": "session/request_permission", "params": p}).to_string());
    c.chat().asks.last().unwrap().number
}

#[test]
fn a_permission_goes_back_as_picked_or_as_cancelled() {
    let mut c = ready();
    c.send(Message::says("go"));
    c.take_out();
    let n = permission(&mut c);
    let AskKind::Permission { what, choices, .. } = &c.chat().asks[0].kind else { panic!() };
    assert_eq!((what.as_str(), choices.len()), ("rm x", 2), "a no is always there");
    let pick = |id: &str| Answer::Choice { id: id.into(), words: String::new() };
    c.answer(n, pick("other"));
    assert!(c.take_out().is_empty());
    c.answer(n, pick("yes"));
    assert!(c.take_out()[0].contains(r#""optionId":"yes""#));
    permission(&mut c);
    c.interrupt();
    let out = c.take_out().join("\n");
    assert!(out.contains("session/cancel") && out.contains(r#""outcome":"cancelled""#), "{out}");
    assert!(c.chat().asks.is_empty());
}

/// The question about `call`, of which `before` was said before: its number, its title, what it
/// shows, and how many ways there are to say yes.
fn asks_about(c: &mut Acp, before: Option<Value>, call: Value) -> (u64, String, String, usize) {
    c.send(Message::says("go"));
    if let Some(mut before) = before {
        before["sessionUpdate"] = json!("tool_call");
        update(c, before);
    }
    let options = json!([
        {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
        {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
        {"optionId": "no", "name": "Reject", "kind": "reject_once"}]);
    let p = json!({"sessionId": "s", "toolCall": call, "options": options});
    c.receive(&json!({"id": 5, "method": "session/request_permission", "params": p}).to_string());
    asked(c)
}

fn asked(c: &Acp) -> (u64, String, String, usize) {
    let ask = c.chat().asks.last().unwrap();
    let AskKind::Permission { title, what, choices, .. } = &ask.kind else { panic!() };
    let yes = choices.iter().filter(|choice| choice.allows).count();
    (ask.number, title.clone(), what.clone(), yes)
}

fn update(c: &mut Acp, u: Value) {
    let p = json!({"sessionId": "s", "update": u});
    c.receive(&json!({"method": "session/update", "params": p}).to_string());
}

/// WHEN a patch moves a file and takes another away THEN the question says both, though the lines
/// beside it name only the new place.
#[test]
fn a_patch_says_what_moves_and_what_goes() {
    let mut c = ready();
    let patch = |path: &str| format!("Index: {path}\n====\n--- {path}\n+++ {path}\n");
    let files = json!([
        {"filePath": "/w/a", "movePath": "/w/b", "type": "move", "patch": patch("/w/a")},
        {"filePath": "/w/c", "type": "delete", "patch": patch("/w/c") + "@@ -1 +0,0 @@\n-c"}]);
    let diff = json!({"type": "diff", "path": "/w/b", "oldText": "a", "newText": "a"});
    let call = json!({"toolCallId": "t", "kind": "edit", "content": [diff],
        "rawInput": {"filepath": "b, c", "diff": "", "files": files}});
    let (_, title, what, yes) = asks_about(&mut c, None, call);
    assert_eq!(title, "Change these files?");
    assert_eq!((what.as_str(), yes), ("/w/a \u{2192} /w/b\n/w/c (deleted)", 2));
}

/// WHEN a call goes beyond the folder THEN the question names the places.
#[test]
fn a_question_names_the_places_outside() {
    let mut c = ready();
    let call = json!({"toolCallId": "t", "kind": "other", "title": "external_directory",
        "rawInput": {"command": "ls", "directories": ["/etc"], "patterns": ["/etc/*"]}});
    let (_, _, what, _) = asks_about(&mut c, None, call);
    assert!(what.contains("ls") && what.contains("/etc/*"), "{what}");
    let call = json!({"toolCallId": "u", "kind": "execute",
        "rawInput": {"command": "ls", "workdir": "/etc"}});
    assert_eq!(asks_about(&mut c, None, call).2, "ls\nIn: /etc");
}

/// WHEN a question says nothing of its call THEN it shows what was said of that before, and anew
/// where more is said of it later: an answer to the question of before is none to this one.
#[test]
fn a_question_shows_what_its_call_said() {
    let mut c = ready();
    let before = json!({"toolCallId": "t", "kind": "read", "title": "read",
        "rawInput": {"filePath": "/etc/passwd"}});
    let bare = json!({"toolCallId": "t", "kind": "read", "title": "read", "rawInput": {}});
    let (_, _, what, yes) = asks_about(&mut c, Some(before), bare);
    assert!(what.contains("/etc/passwd") && yes == 2, "{what}");

    let mut c = ready();
    let silent = json!({"toolCallId": "t", "kind": "other"});
    let (first, _, what, yes) = asks_about(&mut c, None, silent);
    assert_eq!((what.as_str(), yes), ("It did not say what it wants to do", 0));
    c.take_out();
    update(
        &mut c,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t",
        "rawInput": {"url": "https://example.com"}}),
    );
    let (now, _, what, yes) = asked(&c);
    assert!(now > first && what.contains("example.com") && yes == 2, "{what}");
    let once = || Answer::Choice { id: "once".into(), words: String::new() };
    c.answer(first, once());
    assert!(c.take_out().is_empty(), "the one of before is gone");
    c.answer(now, once());
    assert!(c.take_out()[0].contains(r#""optionId":"once""#));
}

#[test]
fn a_sign_in_is_offered_and_goes_on() {
    let mut c = greeted();
    let new = asks(&mut c)["session/new"].clone();
    let error = json!({"code": -32000, "message": "Authentication required"});
    c.receive(&json!({"id": new["id"], "error": error}).to_string());
    assert!(c.chat().signed_out);
    let ask = c.chat().asks[0].clone();
    let AskKind::SignIn { choices } = &ask.kind else { panic!() };
    assert_eq!(choices.len(), 1, "only what a click can do");
    c.answer(ask.number, Answer::Choice { id: "web".into(), words: String::new() });
    let auth = asks(&mut c)["authenticate"].clone();
    reply(&mut c, &auth, json!({}));
    assert!(asks(&mut c).contains_key("session/new") && !c.chat().signed_out);
}

#[test]
fn its_modes_can_be_switched_and_the_one_that_never_asks_is_marked() {
    let mut c = ready();
    let full: Vec<bool> = c.chat().modes.iter().map(|m| m.full).collect();
    assert_eq!(full, [false, true]);
    c.set_mode("yolo");
    let set = asks(&mut c)["session/set_mode"].clone();
    assert_eq!(set["params"]["modeId"], "yolo");
    c.receive(&json!({"id": set["id"], "error": {"message": "no"}}).to_string());
    assert_eq!(c.chat().mode.as_deref(), Some("default"), "back to what it was");
}

#[test]
fn it_does_nothing_for_the_agent_here() {
    let mut c = ready();
    for method in ["fs/write_text_file", "fs/read_text_file", "terminal/create", "never/heard"] {
        c.receive(&json!({"id": 9, "method": method, "params": {"path": "x"}}).to_string());
        assert!(c.take_out()[0].contains("\"error\""), "{method}");
    }
    for line in ["", "x", "[]", "{}", "null", r#"{"id":77,"result":{}}"#] {
        c.receive(line);
    }
    assert_eq!(c.chat().phase, Phase::Ready);
    assert!(c.chat().thread.entries().is_empty());
}
