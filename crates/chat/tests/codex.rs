//! Codex's side of real conversations, captured from the program talking to a made-up model
//! (`tests/codex/*.jsonl`, its lines only), and what the view shows of them.

use std::fmt::Write;

use serde_json::{Value, json};
use trunkr_chat::codex::Codex;
use trunkr_chat::engine::{Engine, Message};
use trunkr_chat::model::{Answer, AskKind, Phase, Sent, ToolStatus};
use trunkr_chat::page::NOTE;

mod outline;
use outline::{outline, short};

fn lines(file: &str) -> Vec<String> {
    let path = format!("{}/tests/codex/{file}.jsonl", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap().lines().map(str::to_owned).collect()
}

/// What `c` asks for by `method`, answered with `result`.
fn reply(c: &mut Codex, out: &[String], method: &str, result: Value) {
    let asked = out.iter().map(|l| serde_json::from_str::<Value>(l).unwrap());
    let asked = asked.into_iter().find(|m| m["method"] == method).unwrap_or_else(|| {
        panic!("no {method} in {out:?}");
    });
    c.receive(&json!({"id": asked["id"], "result": result}).to_string());
}

/// `c` past its greeting, with settings of the user's that say `own`; what it asks for then.
fn greet(c: &mut Codex, own: Value) -> Vec<String> {
    let out = c.take_out();
    reply(c, &out, "initialize", json!({}));
    let out = c.take_out();
    assert!(out[0].contains("\"initialized\""), "first the greeting: {out:?}");
    reply(c, &out, "config/read", json!({"config": {"developer_instructions": own}}));
    c.take_out()
}

fn play(file: &str) -> String {
    let mut c = Codex::new("C:/demo/work", None, None, None);
    greet(&mut c, Value::Null);
    let (mut now, mut seen, mut asked) = (1_000, 0, String::new());
    for line in lines(file) {
        now += 100;
        c.set_now(now);
        c.receive(&line);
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
    ($($name:ident $file:literal;)*) => {$(
        #[test]
        fn $name() {
            let want = include_str!(concat!("codex/", $file, ".txt"));
            let got = play($file);
            assert_eq!(got.trim(), want.replace("\r\n", "\n").trim(), "\n--- got\n{got}\n---");
        }
    )*};
}

plays! {
    a_first_message "basic";
    approvals_questions_and_a_plan "approvals";
    steering_subagents_and_errors "agents";
}

fn ready() -> Codex {
    let mut c = Codex::new("C:/demo/work", None, None, None);
    let out = greet(&mut c, Value::Null);
    let v = json!({"thread": {"id": "main"}, "model": "gpt-x", "reasoningEffort": "medium",
        "approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite", "writableRoots":
        ["C:/more"], "networkAccess": false}});
    reply(&mut c, &out, "thread/start", v);
    c.take_out();
    c
}

fn say(c: &mut Codex, text: &str) {
    c.send(Message::says(text));
}

fn tell(c: &mut Codex, method: &str, mut p: Value) {
    p["threadId"] = json!("main");
    c.receive(&json!({"method": method, "params": p}).to_string());
}

fn ask(c: &mut Codex, method: &str, mut p: Value) -> u64 {
    p["threadId"] = json!("main");
    c.receive(&json!({"id": 7, "method": method, "params": p}).to_string());
    c.chat().asks.last().unwrap().number
}

fn pick(id: &str, words: &str) -> Answer {
    Answer::Choice { id: id.into(), words: words.into() }
}

#[test]
fn a_conversation_from_before_shows_again() {
    let mut c = Codex::new("C:/demo/work", Some("t"), None, None);
    let out = greet(&mut c, Value::Null);
    let mut answers =
        lines("resume").into_iter().map(|l| serde_json::from_str::<Value>(&l).unwrap());
    let past = answers.rfind(|m| m.pointer("/result/sandbox").is_some()).unwrap();
    reply(&mut c, &out, "thread/resume", past["result"].clone());
    let chat = c.chat();
    assert_eq!(chat.phase, Phase::Ready);
    assert_eq!(chat.title.as_deref(), Some("Invented name"));
    assert!(chat.thread.entries().len() > 5, "{}", outline(chat));
    assert!(chat.thread.open_turn().is_none());
    assert_eq!(chat.running(), (0, 0), "nothing of it runs any more");
}

/// WHEN a conversation goes on that had Full access in the run before THEN it asks first again,
/// before anything is said to it; one whose user set that for good or turned it on now keeps it.
#[test]
fn full_access_does_not_come_back_by_itself() {
    let back = |mode: Option<&str>, own: Value| {
        let mut c = Codex::new("C:/demo/work", Some("t"), None, mode);
        let out = c.take_out();
        reply(&mut c, &out, "initialize", json!({}));
        let out = c.take_out();
        reply(&mut c, &out, "config/read", json!({"config": own}));
        let out = c.take_out();
        let thread = json!({"thread": {"id": "t", "turns": []}, "cwd": "C:/demo/work",
            "approvalPolicy": "never", "sandbox": {"type": "dangerFullAccess"}});
        reply(&mut c, &out, "thread/resume", thread);
        let said = c.take_out().join("\n");
        let mode = c.chat().mode.clone().unwrap();
        assert_eq!(said.contains("thread/settings/update"), mode == "ask", "{said}");
        mode
    };
    let set = |asks: &str, sandbox: &str| json!({"approval_policy": asks, "sandbox_mode": sandbox});
    assert_eq!(back(None, json!({})), "ask");
    assert_eq!(back(None, set("on-request", "workspace-write")), "ask");
    assert_eq!(back(None, set("never", "workspace-write")), "ask");
    assert_eq!(back(Some("full"), json!({})), "full");
    assert_eq!(back(None, set("never", "danger-full-access")), "full");
    let profile = json!({"profile": "all", "approval_policy": "on-request",
        "profiles": {"all": set("never", "danger-full-access")}});
    assert_eq!(back(None, profile), "full");
}

/// WHEN a conversation begins THEN the agent hears of pages, and what the user's own settings tell
/// it stays; one that cannot say what they are is told nothing.
#[test]
fn the_users_own_instructions_stay() {
    let told = |out: &[String]| -> Value {
        let begin = out.iter().find(|l| l.contains("thread/start")).unwrap();
        serde_json::from_str::<Value>(begin).unwrap()["params"]["developerInstructions"].clone()
    };
    let new = || Codex::new("C:/demo/work", None, None, None);
    assert_eq!(told(&greet(&mut new(), Value::Null)), NOTE);
    let out = greet(&mut new(), json!("Be brief."));
    assert_eq!(told(&out), format!("Be brief.\n\n{NOTE}"));
    // Where the user wants no pages, their own words come from their settings as ever.
    let out = greet(&mut new().without_pages(), json!("Be brief."));
    assert_eq!(told(&out), Value::Null);

    let mut old = new();
    let out = old.take_out();
    reply(&mut old, &out, "initialize", json!({}));
    let out = old.take_out();
    let asked: Vec<Value> = out.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
    let id = &asked.iter().find(|m| m["method"] == "config/read").unwrap()["id"];
    old.receive(&json!({"id": id, "error": {"code": -32601, "message": "no"}}).to_string());
    assert_eq!(told(&old.take_out()), Value::Null);
}

#[test]
fn what_the_thread_answers_is_the_mode_shown() {
    let mut c = ready();
    assert_eq!(c.chat().mode.as_deref(), Some("ask"));
    c.set_mode("full");
    let out = c.take_out().join("\n");
    assert!(out.contains("thread/settings/update") && out.contains("dangerFullAccess"), "{out}");
    c.set_mode("ask");
    assert!(c.take_out()[0].contains("C:/more"), "the user's own folders stay");
}

#[test]
fn a_message_is_read_when_the_agent_says_so() {
    let mut c = ready();
    say(&mut c, "a\nb");
    let out: Value = serde_json::from_str(&c.take_out()[0]).unwrap();
    assert_eq!(out["params"]["input"][0]["text"], "a\nb");
    let id = out["params"]["clientUserMessageId"].clone();
    let sent = |c: &Codex| outline(c.chat()).contains(&format!("user {:?}", Sent::Read));
    assert!(!sent(&c));
    let item = json!({"type": "userMessage", "id": "u", "clientId": id, "content": []});
    tell(&mut c, "item/completed", json!({"item": item}));
    assert!(sent(&c));
    assert_eq!(c.chat().thread.entries().len(), 1, "shown once");
}

#[test]
fn a_stop_before_the_turn_has_a_name_is_not_lost() {
    let mut c = ready();
    say(&mut c, "go");
    c.interrupt();
    let out = c.take_out();
    assert!(!out.iter().any(|l| l.contains("turn/interrupt")));
    reply(&mut c, &out, "turn/start", json!({"turn": {"id": "t1"}}));
    assert_eq!(c.take_out().iter().filter(|l| l.contains("turn/interrupt")).count(), 1);
    tell(&mut c, "turn/started", json!({"turn": {"id": "t1"}}));
    assert!(c.take_out().is_empty(), "asked for once");
    tell(&mut c, "turn/completed", json!({"turn": {"id": "t1", "status": "interrupted"}}));
    assert_eq!(c.chat().phase, Phase::Ready);
}

#[test]
fn only_the_answer_picked_goes_back() {
    let mut c = ready();
    say(&mut c, "go");
    c.take_out();
    let command = json!({"command": "sh -c 'rm x'", "itemId": "i",
        "proposedExecpolicyAmendment": ["rm"],
        "availableDecisions": ["accept", {"acceptWithExecpolicyAmendment": {}}, "cancel"]});
    let method = "item/commandExecution/requestApproval";
    let n = ask(&mut c, method, command.clone());
    let AskKind::Permission { what, choices, .. } = &c.chat().asks[0].kind else { panic!() };
    assert_eq!(what, "sh -c 'rm x'", "the whole command, with its shell");
    assert!(!choices.iter().any(|c| c.id == "acceptForSession"), "not offered here");
    c.answer(n, pick("acceptForSession", ""));
    assert!(c.take_out().is_empty() && c.chat().asks.len() == 1);
    c.answer(n, pick("accept", ""));
    assert_eq!(c.take_out(), [r#"{"id":7,"result":{"decision":"accept"}}"#]);
    c.answer(n, pick("accept", ""));
    assert!(c.take_out().is_empty(), "once");
    let n = ask(&mut c, method, command.clone());
    c.answer(n, pick("deny", ""));
    assert!(c.take_out()[0].contains("cancel"));
    let n = ask(&mut c, method, command);
    c.answer(n, pick("deny", "use trash"));
    let out = c.take_out();
    assert!(out[0].contains("decline") && out[1].contains("use trash"), "{out:?}");
}

/// The question that comes up when Codex wants to make `changes`, as `p` says besides.
fn asks_to_change(changes: Value, p: Value) -> AskKind {
    let mut c = ready();
    say(&mut c, "go");
    let item = json!({"type": "fileChange", "id": "i", "status": "inProgress",
        "changes": changes});
    tell(&mut c, "item/started", json!({"turnId": "t", "item": item}));
    let mut p = p;
    p["itemId"] = json!("i");
    ask(&mut c, "item/fileChange/requestApproval", p);
    c.chat().asks[0].kind.clone()
}

/// WHEN a change moves a file or takes one away THEN the question says so and names both places.
#[test]
fn a_question_names_where_a_file_goes() {
    let of = |changes: Value| {
        let AskKind::Permission { title, what, changes, .. } = asks_to_change(changes, json!({}))
        else {
            panic!()
        };
        (title, what, changes)
    };
    let to = "C:/demo/work/hooks/pre-commit";
    let goes = |diff: &str| {
        json!({"path": "C:/demo/work/notes.txt", "diff": format!("{diff}\n\nMoved to: {to}"),
            "kind": {"type": "update", "move_path": to}})
    };
    let (title, what, changes) = of(json!([goes("")]));
    assert_eq!(title, "Move this file?");
    assert_eq!(what, format!("C:/demo/work/notes.txt \u{2192} {to}"));
    assert_eq!(changes[0].moved_to.as_deref(), Some(to));
    assert!(!changes[0].cut && changes[0].lines.is_empty(), "{changes:?}");
    let (title, _, changes) = of(json!([goes("@@ -1 +1 @@\n-a\n+b")]));
    assert_eq!(title, "Move and change this file?");
    assert_eq!((changes[0].added, changes[0].removed, changes[0].cut), (1, 1, false));
    let gone = json!({"path": "a.rs", "diff": "a\n", "kind": {"type": "delete"}});
    let stays = json!({"path": "b.rs", "diff": "@@ -1 +1 @@\n-a\n+b", "kind": {"type": "update"}});
    assert_eq!(of(json!([gone])).0, "Delete this file?");
    let (title, what, _) = of(json!([gone, stays]));
    assert_eq!((title.as_str(), what.as_str()), ("Change these files?", "a.rs (deleted)\nb.rs"));
}

/// WHEN a change is too large to show whole THEN that is said, and there is no yes to it.
#[test]
fn a_change_that_does_not_show_whole_is_cut() {
    let cut = |changes: Value| {
        let AskKind::Permission { changes, .. } = asks_to_change(changes, json!({})) else {
            panic!()
        };
        changes.iter().any(|change| change.cut)
    };
    // Few rows, so that only the size tells.
    let rows = |sign: &str| format!("{sign}{}\n", "x".repeat(4000)).repeat(70);
    let add = |text: String| json!([{"path": "a", "diff": text, "kind": {"type": "add"}}]);
    let update = |text: String| {
        let diff = format!("@@ -0,0 +1,70 @@\n{text}");
        json!([{"path": "a", "diff": diff, "kind": {"type": "update"}}])
    };
    assert!(cut(add(rows(""))) && cut(update(rows("+"))));
    assert!(!cut(add("x\n".repeat(70))) && !cut(update("+x\n".repeat(70))));
    let many = |n: usize| {
        let one = |n: usize| json!({"path": n.to_string(), "diff": "a", "kind": {"type": "add"}});
        Value::from((0..n).map(one).collect::<Vec<_>>())
    };
    assert!(cut(many(257)) && !cut(many(256)));
}

/// WHEN Codex does not say what it changes THEN there is no yes to it.
#[test]
fn what_is_not_said_cannot_be_agreed_to() {
    let asked = asks_to_change(json!([]), json!({"grantRoot": "C:/other"}));
    let AskKind::Permission { what, choices, .. } = asked else { panic!() };
    assert!(what.starts_with("It did not say what changes") && what.ends_with("C:/other"));
    assert!(choices.iter().all(|choice| !choice.allows), "{choices:?}");
}

/// WHEN a command runs in another folder, or types into a program that runs, THEN the question says
/// so.
#[test]
fn a_command_says_where_it_runs() {
    let mut c = ready();
    say(&mut c, "go");
    let mut of = |p: Value| {
        ask(&mut c, "item/commandExecution/requestApproval", p);
        let AskKind::Permission { title, what, .. } = c.chat().asks.last().unwrap().kind.clone()
        else {
            panic!()
        };
        (title, what)
    };
    let here = json!({"command": "ls", "itemId": "i", "cwd": "C:/demo/work"});
    assert_eq!(of(here), ("Run this command?".into(), "ls".into()));
    let there = json!({"command": "ls", "itemId": "i", "cwd": "C:/other"});
    assert_eq!(of(there).1, "ls\nIn: C:/other");
    let types = json!({"command": "y", "itemId": "i", "kind": "writeStdin"});
    assert_eq!(of(types).0, "Type this into its terminal?");
}

#[test]
fn a_question_the_agent_takes_back_goes() {
    let mut c = ready();
    say(&mut c, "go");
    ask(&mut c, "item/fileChange/requestApproval", json!({"itemId": "i"}));
    tell(&mut c, "serverRequest/resolved", json!({"requestId": 7}));
    assert!(c.chat().asks.is_empty());
}

#[test]
fn a_plan_is_asked_about_and_goes_on_in_the_mode_picked() {
    let mut c = ready();
    c.set_mode("plan");
    say(&mut c, "plan it");
    c.take_out();
    let plan = json!({"type": "plan", "id": "p", "text": "1. Do"});
    tell(&mut c, "item/completed", json!({"item": plan}));
    tell(&mut c, "turn/completed", json!({"turn": {"id": "t", "status": "completed"}}));
    let ask = c.chat().asks[0].clone();
    assert!(matches!(ask.kind, AskKind::Plan { .. }));
    c.answer(ask.number, pick("ask", ""));
    let out = c.take_out();
    assert!(out[0].contains("\"mode\":\"default\""), "{out:?}");
    assert!(out[1].contains("Implement the plan."), "{out:?}");
    assert_eq!(c.chat().mode.as_deref(), Some("ask"));
}

#[test]
fn a_command_that_outlives_its_turn_is_listed_and_can_be_stopped() {
    let mut c = ready();
    say(&mut c, "go");
    let item = json!({"type": "commandExecution", "id": "i", "command": "serve",
        "status": "inProgress"});
    tell(&mut c, "item/started", json!({"item": item}));
    tell(&mut c, "item/commandExecution/outputDelta", json!({"itemId": "i", "delta": "up\n"}));
    c.take_out();
    tell(&mut c, "turn/completed", json!({"turn": {"id": "t", "status": "completed"}}));
    let out = c.take_out();
    let list = json!({"data": [{"itemId": "i", "processId": "9", "command": "serve"}]});
    reply(&mut c, &out, "thread/backgroundTerminals/list", list);
    assert_eq!(c.chat().running(), (0, 1));
    assert_eq!(c.chat().thread.tool("i").unwrap().status, ToolStatus::Done);
    assert_eq!(c.chat().task("i").unwrap().output, "up\n");
    c.stop_task("i");
    assert!(c.take_out()[0].contains("\"processId\":\"9\""));
    let item = json!({"type": "commandExecution", "id": "i", "command": "serve",
        "status": "failed"});
    tell(&mut c, "item/completed", json!({"item": item}));
    assert_eq!(c.chat().running(), (0, 0));
}

#[test]
fn garbage_changes_nothing_and_an_unknown_question_is_refused() {
    let mut c = ready();
    for line in [
        "",
        "x",
        "[]",
        "{}",
        "null",
        r#"{"method":"turn/started"}"#,
        r#"{"id":1}"#,
        r#"{"method":"item/started","params":{"item":3}}"#,
    ] {
        c.receive(line);
    }
    assert_eq!(c.chat().phase, Phase::Ready);
    assert!(c.chat().thread.entries().is_empty() && c.take_out().is_empty());
    c.receive(r#"{"id":3,"method":"never/heard","params":{}}"#);
    assert!(c.take_out()[0].contains("\"error\""));
}
