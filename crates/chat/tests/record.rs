//! An agent that runs on without the app: whenever the app goes, the next one reads from the holder's
//! journal what was said and done, and its conversation is the one that a single app would show.

use std::collections::VecDeque;

use serde_json::{Value, json};
use trunkr_chat::command::Protocol;
use trunkr_chat::engine::{Done, Edit, Engine, Image, Message};
use trunkr_chat::model::{Answer, AskKind, Chat, Kind, Phase, Sent, TaskStatus};
use trunkr_chat::record::{Begin, Recorder, Was, replay};
use trunkr_holder::journal::{Entry, Journal};

mod outline;
use outline::outline;

fn begin(protocol: Protocol) -> Begin {
    let folder = "C:/demo/work".into();
    Begin { protocol, mode: None, model: None, resume: None, folder, pages: true, past: None }
}

fn lines(file: &str) -> Vec<String> {
    let path = format!("{}/tests/{file}.jsonl", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap().lines().map(str::to_owned).collect()
}

fn state(chat: &Chat) -> String {
    let asks: Vec<_> = chat.asks.iter().map(|ask| (ask.number, &ask.task)).collect();
    let turns: Vec<_> = chat.thread.turns().iter().map(|t| (t.id, t.outcome)).collect();
    let rest = (&chat.session, &chat.model, &chat.mode, &chat.effort, &chat.limit, chat.signed_out);
    let more = (&chat.todos, &chat.title, &chat.cwd, chat.models.len(), chat.commands.len());
    format!("{:?}\n{asks:?}\n{turns:?}\n{rest:?}\n{more:?}", chat.phase)
}

fn next(begin: &Begin, journal: &mut Journal) -> Option<Recorder> {
    let was = journal.whole().unwrap().iter().map(|entry| match entry {
        Entry::Line { n, at, text } => Was::Line { n: *n, at: *at, text },
        Entry::Did(note) => Was::Did(note),
        Entry::Ended { at, why } => Was::Ended { at: *at, why },
    });
    // As the next app reads how it began.
    let (agent, begin) = Begin::read(&begin.text("claude")).unwrap();
    assert_eq!(agent, "claude");
    replay(&begin, was)
}

/// A conversation as a capture has it, and what the user does in it.
struct Play {
    begin: Begin,
    engine: Recorder,
    journal: Journal,
    /// Our requests that the agent has not answered, and our messages that it has not read.
    waits: VecDeque<String>,
    unread: VecDeque<String>,
    /// What the app sent the holder and that did not get yet: lines the agent says meanwhile come
    /// before it in the journal.
    way: VecDeque<Done>,
    /// How many lines pass before the holder has what the app sent.
    late: usize,
    now: u64,
}

impl Play {
    fn new(protocol: Protocol, late: usize) -> Play {
        let mut begin = begin(protocol);
        let (engine, past) = begin.first(None);
        past.unwrap();
        let engine = Recorder::new(engine);
        let (journal, way) = (Journal::default(), VecDeque::new());
        let (waits, unread) = (VecDeque::new(), VecDeque::new());
        let mut play = Play { begin, engine, journal, waits, unread, way, late, now: 1_000 };
        play.changed();
        play
    }

    fn changed(&mut self) {
        let Some(done) = self.engine.take_done() else { return };
        for line in &done.lines {
            let m: Value = serde_json::from_str(line).unwrap();
            let text = |key: &str| m[key].as_str().map(str::to_owned);
            if m["type"] == "control_request" {
                self.waits.extend(text("request_id"));
            } else if m["type"] == "user" {
                self.unread.extend(text("uuid"));
            } else if m.get("method").is_some() {
                self.waits.extend(text("id"));
            }
        }
        self.way.push_back(done);
        while self.way.len() > self.late {
            self.arrives();
        }
    }

    fn arrives(&mut self) {
        let Some(done) = self.way.pop_front() else { return };
        done.forget.into_iter().for_each(|n| self.journal.forget(n));
        if !done.note.is_empty() {
            self.journal.did(done.note);
        }
    }

    /// What the agent says in a capture, where each answer goes by the name that this conversation
    /// asked it by.
    fn says(&mut self, line: &str) -> String {
        let Ok(mut m) = serde_json::from_str::<Value>(line) else { return line.to_owned() };
        let (name, own) = match &m {
            m if m["type"] == "control_response" => ("/response/request_id", &mut self.waits),
            m if m["isReplay"] == true => ("/uuid", &mut self.unread),
            m if m.get("method").is_none() && m.get("id").is_some() => ("/id", &mut self.waits),
            _ => return line.to_owned(),
        };
        if let (Some(at), Some(own)) = (m.pointer_mut(name), own.pop_front()) {
            *at = json!(own);
        }
        m.to_string()
    }

    /// The `i`th line comes, and the user does something now and then.
    fn hears(&mut self, i: usize, line: &str) {
        self.now += 100;
        let says = self.says(line);
        let n = self.journal.line(self.now, &says);
        self.engine.set_now(self.now);
        self.engine.hears(n);
        self.engine.receive(&says);
        self.does(i);
        self.changed();
    }

    fn does(&mut self, i: usize) {
        self.engine.set_now(self.now + 7);
        let first = self.engine.chat().asks.first().map(|ask| (ask.number, ask.kind.clone()));
        match first {
            Some((number, AskKind::Questions(all))) if i.is_multiple_of(2) => {
                let given = all.iter().map(|q| vec![q.options[0].0.clone()]).collect();
                self.engine.answer(number, Answer::Questions(given));
            }
            Some((number, AskKind::Permission { choices, .. } | AskKind::Plan { choices, .. }))
                if i.is_multiple_of(3) =>
            {
                let (id, words) = (choices[0].id.clone(), "yes".into());
                self.engine.answer(number, Answer::Choice { id, words });
            }
            Some((number, _)) if i.is_multiple_of(7) => self.engine.answer(number, Answer::Dismiss),
            _ => {}
        }
        match i % 31 {
            5 => {
                let base64 = "aGk=".into();
                let path = Some("C:/demo/a.png".into());
                let image = Image { mime: "image/png".into(), base64, path };
                let images = if self.engine.takes_images() { vec![image] } else { Vec::new() };
                self.engine.send(Message {
                    text: format!("say {i} \"ä\""),
                    images,
                    ..Message::default()
                });
            }
            9 => self.engine.set_model("opus"),
            11 => self.engine.set_mode("plan"),
            13 => self.engine.set_effort("high"),
            17 => self.engine.refresh(),
            19 => self.engine.edit(Edit::Waited(40), None),
            21 => self.engine.edit(Edit::Warns("careful".into()), Some(self.now)),
            23 => self.engine.interrupt(),
            _ => {}
        }
        if let Some(task) = self.engine.chat().tasks.last().map(|task| task.id.clone()) {
            self.engine.read_task(&task);
            if i.is_multiple_of(29) {
                self.engine.stop_task(&task);
            }
        }
    }

    /// Everything that shows. Not how often it was drawn, nor what a command wrote: that is asked for
    /// anew. Of a message that was still on its way the next app only knows that it came somewhere in
    /// a text, which it has as one.
    fn shows(&self) -> String {
        let chat = self.engine.chat();
        let all = if self.late == 0 { outline(chat) } else { String::new() };
        format!("{all}\n{}", state(chat))
    }

    /// The app goes, with all on its way delivered, and the next one comes.
    fn restarts(&mut self) {
        while !self.way.is_empty() {
            self.arrives();
        }
        let before = self.shows();
        self.engine = next(&self.begin, &mut self.journal).expect("it cannot be read");
        assert_eq!(self.shows(), before);
        // What commands wrote is in no journal: that alone it asks for.
        let asks = self.engine.take_done().unwrap_or_default();
        let output = asks.lines.iter().all(|line| line.contains("get_task_output"));
        assert!(output && asks.note.is_empty(), "it says something anew: {asks:?}");
    }
}

const CAPTURES: [(Protocol, &str); 14] = [
    (Protocol::Claude, "claude/basic"),
    (Protocol::Claude, "claude/compact"),
    (Protocol::Claude, "claude/errors"),
    (Protocol::Claude, "claude/limit"),
    (Protocol::Claude, "claude/logged-out"),
    (Protocol::Claude, "claude/permissions"),
    (Protocol::Claude, "claude/plan"),
    (Protocol::Claude, "claude/queue"),
    (Protocol::Claude, "claude/tasks"),
    (Protocol::Codex, "codex/agents"),
    (Protocol::Codex, "codex/approvals"),
    (Protocol::Codex, "codex/basic"),
    (Protocol::Codex, "codex/resume"),
    (Protocol::Acp, "acp/basic"),
];

/// Plays capture `file` with an app that goes after every `every` lines; what shows at the end.
fn play(protocol: Protocol, file: &str, late: usize, every: usize) -> String {
    let mut play = Play::new(protocol, late);
    for (i, line) in lines(file).iter().enumerate() {
        play.hears(i, line);
        if i % every == every - 1 {
            play.restarts();
        }
    }
    play.shows()
}

/// WHEN the app goes at any moment and the next one comes THEN that shows the same, asks the agent
/// nothing twice, and the conversation ends as it would have with one app.
#[test]
fn whenever_the_app_goes_the_next_one_goes_on() {
    std::thread::scope(|all| {
        for (protocol, file) in CAPTURES {
            all.spawn(move || {
                for late in [0, 1, 4] {
                    let one = play(protocol, file, late, usize::MAX);
                    for every in [1, 7] {
                        let many = play(protocol, file, late, every);
                        assert_eq!(many, one, "{file}, {late} late, every {every}");
                    }
                }
            });
        }
    });
}

/// A conversation in the middle of it: the journal and how it began.
fn halfway(protocol: Protocol, file: &str) -> Play {
    let mut play = Play::new(protocol, 0);
    let all = lines(file);
    all[..all.len() / 2].iter().enumerate().for_each(|(i, line)| play.hears(i, line));
    play
}

/// WHEN the app goes before it answered what the agent asked of it THEN the next one does.
#[test]
fn what_was_not_written_yet_goes_out_once() {
    let mut play = halfway(Protocol::Claude, "claude/basic");
    let asks = r#"{"type":"control_request","request_id":"r9","request":{"subtype":"unheard_of"}}"#;
    let n = play.journal.line(9_000, asks);
    let mut one = next(&play.begin, &mut play.journal).unwrap();
    let done = one.take_done().expect("the agent waits for ever");
    assert!(done.lines.len() == 1 && done.lines[0].contains("r9"), "{done:?}");
    play.journal.did(done.note);
    let mut two = next(&play.begin, &mut play.journal).unwrap();
    assert_eq!(two.take_done(), None, "{n} is answered twice");
}

/// WHEN the user said no to Codex with words of their own and the app goes THEN the next one still
/// knows these words as they come back read, and shows them once.
#[test]
fn words_behind_a_no_are_known_again() {
    let mut play = Play::new(Protocol::Codex, 0);
    for line in lines("codex/approvals") {
        let says = play.says(&line);
        play.now += 100;
        let n = play.journal.line(play.now, &says);
        play.engine.set_now(play.now);
        play.engine.hears(n);
        play.engine.receive(&says);
        play.changed();
        if !play.engine.chat().asks.is_empty() {
            break;
        }
    }
    let ask = play.engine.chat().asks[0].clone();
    let AskKind::Permission { choices, .. } = &ask.kind else { panic!("{:?}", ask.kind) };
    let no = choices.iter().find(|choice| !choice.allows).unwrap();
    let answer = Answer::Choice { id: no.id.clone(), words: "not this one".into() };
    play.engine.answer(ask.number, answer);
    let done = play.engine.take_done().unwrap();
    let sent = done.lines.iter().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let sent = sent.filter_map(|m| m["params"]["clientUserMessageId"].as_str().map(str::to_owned));
    let [id] = &sent.collect::<Vec<_>>()[..] else { panic!("the words did not go out") };
    play.journal.did(done.note);

    let mut one = next(&play.begin, &mut play.journal).unwrap();
    let thread = one.chat().session.clone().unwrap();
    let item = json!({"type": "userMessage", "id": "u9", "clientId": id,
        "content": [{"type": "text", "text": "not this one"}]});
    let params = json!({"threadId": thread, "turnId": "t9", "item": item});
    one.receive(&json!({"method": "item/started", "params": params}).to_string());
    let said = one.chat().thread.entries().iter().filter_map(|entry| match &entry.kind {
        Kind::User { text, sent, .. } if text == "not this one" => Some(*sent),
        _ => None,
    });
    assert_eq!(said.collect::<Vec<_>>(), [Sent::Read]);
}

/// WHEN a step of a workflow was stopped, which only an app that had its page open knows, THEN the
/// next one goes on with the agent all the same.
#[test]
fn a_stopped_step_of_a_workflow_loses_no_agent() {
    let mut play = Play::new(Protocol::Claude, 0);
    for (i, line) in lines("claude/tasks").iter().enumerate() {
        play.hears(i, line);
    }
    let mut step = play.engine.chat().tasks[0].clone();
    (step.id, step.status) = ("step-1".into(), TaskStatus::Running);
    play.engine.chat_mut().tasks.push(step);
    play.engine.stop_task("step-1");
    play.engine.stop_task("step-1");
    let done = play.engine.take_done().unwrap();
    assert_eq!(done.lines.len(), 1, "{:?}", done.lines);
    play.journal.did(done.note);
    assert!(next(&play.begin, &mut play.journal).is_some());
}

/// WHEN the agent ended while no app was there THEN the next one shows that and why.
#[test]
fn an_agent_that_ended_alone_shows_as_ended() {
    let mut play = halfway(Protocol::Claude, "claude/basic");
    play.journal.ended(9_000, "exited with code 3");
    let one = next(&play.begin, &mut play.journal).unwrap();
    assert!(matches!(&one.chat().phase, Phase::Ended(why) if why.contains("code 3")));
}

/// WHEN what the last app did is nothing this one would have done, or nothing it knows THEN it goes
/// on with no such agent.
#[test]
fn another_apps_doings_are_refused() {
    let notes = [
        r#"{"did":[],"wrote":["get_context_usage t77"]}"#,
        r#"{"did":[[0,1,{"dance":true}]],"wrote":[]}"#,
        r#"{"did":[[0,1]],"wrote":[]}"#,
        "nothing",
    ];
    for note in notes {
        let mut play = halfway(Protocol::Claude, "claude/basic");
        play.journal.did(note.into());
        assert!(next(&play.begin, &mut play.journal).is_none(), "{note}");
    }
    let text = begin(Protocol::Claude).text("claude");
    assert!(Begin::read(&text).is_some());
    assert!(Begin::read(&text.replace("\"v\":1", "\"v\":2")).is_none());
}

/// WHEN Trunkr is updated while a chat's agent runs THEN the newer one reads what an older one wrote
/// down of it. The files are from the version in their names: where this fails, chats that run over
/// the update end and begin anew. `TRUNKR_WRITE_RECORDS=1` writes those of this version, for a change
/// that [`Begin`] gives a new number.
#[test]
fn what_an_older_version_wrote_still_reads() {
    for (protocol, file, name) in [
        (Protocol::Claude, "claude/permissions", "claude-0.75.2"),
        (Protocol::Codex, "codex/approvals", "codex-0.75.2"),
    ] {
        let folder = format!("{}/tests/record", env!("CARGO_MANIFEST_DIR"));
        let (journal, shows) = (format!("{folder}/{name}.jsonl"), format!("{folder}/{name}.txt"));
        if std::env::var_os("TRUNKR_WRITE_RECORDS").is_some() {
            let mut play = Play::new(protocol, 0);
            lines(file).iter().enumerate().for_each(|(i, line)| play.hears(i, line));
            let rows = play.journal.whole().unwrap().iter().map(|entry| match entry {
                Entry::Line { n, at, text } => json!({"n": n, "at": at, "line": text}),
                Entry::Did(note) => json!({ "did": note }),
                Entry::Ended { at, why } => json!({"at": at, "ended": why}),
            });
            let first = json!({"begin": play.begin.text("claude")});
            let rows: Vec<String> =
                std::iter::once(first).chain(rows).map(|row| row.to_string() + "\n").collect();
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(&journal, rows.concat()).unwrap();
            std::fs::write(&shows, outline(play.engine.chat()) + "\n").unwrap();
        }
        let text = std::fs::read_to_string(&journal).unwrap();
        let rows: Vec<Value> = text.lines().map(|row| serde_json::from_str(row).unwrap()).collect();
        let (_, begin) = Begin::read(rows[0]["begin"].as_str().unwrap()).expect("how it began");
        let was = rows[1..].iter().map(|row| {
            let at = row["at"].as_u64().unwrap_or_default();
            match (row["line"].as_str(), row["did"].as_str()) {
                (Some(text), _) => Was::Line { n: row["n"].as_u64().unwrap(), at, text },
                (_, Some(note)) => Was::Did(note),
                _ => Was::Ended { at, why: row["ended"].as_str().unwrap() },
            }
        });
        let mut engine = replay(&begin, was).expect("what it did");
        let shown = std::fs::read_to_string(&shows).unwrap().replace('\r', "");
        assert_eq!(outline(engine.chat()), shown.trim_end_matches('\n'), "{name}");
        assert_eq!(engine.take_done().unwrap_or_default().lines, [""; 0], "{name}: said anew");
    }
}
