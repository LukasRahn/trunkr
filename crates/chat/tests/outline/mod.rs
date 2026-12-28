//! A conversation in a few lines a person can check.

use std::fmt::Write;

use trunkr_chat::model::{Chat, Kind, Thread};

pub fn outline(chat: &Chat) -> String {
    let mut out = String::new();
    thread(&chat.thread, "", &mut out);
    for t in &chat.tasks {
        let (kind, status) = (t.kind, t.status);
        let _ = writeln!(out, "task {kind:?} {status:?} {:?} background={}", t.title, t.background);
        thread(&t.thread, "    ", &mut out);
    }
    for a in &chat.asks {
        let _ = writeln!(out, "ask {:?}", a.kind);
    }
    let _ = write!(out, "{:?} context={}", chat.phase, chat.context.is_some());
    out
}

pub fn short(text: &str) -> String {
    let text = text.replace('\r', "").replace('\n', "|");
    text.chars().take(60).collect()
}

fn thread(t: &Thread, pad: &str, out: &mut String) {
    let mut turn = 0;
    for e in t.entries() {
        if e.turn != turn {
            turn = e.turn;
            let outcome = t.turn(turn).and_then(|t| t.outcome);
            let _ = writeln!(out, "{pad}-- {turn} {outcome:?}");
        }
        let line = match &e.kind {
            Kind::User { text, sent, .. } => format!("user {sent:?} {}", short(text)),
            Kind::Text { text, open } => {
                format!("text{} {}", if *open { "…" } else { "" }, short(text))
            }
            Kind::Thought { text, .. } => format!("thought {}", short(text)),
            Kind::Tool(t) => format!(
                "{:?} {:?} {} => {} [{}]",
                t.kind,
                t.status,
                short(&t.title),
                short(&t.output),
                t.changes.len()
            ),
            Kind::Notice { text, level } => format!("{level:?} {}", short(text)),
            Kind::Compacted { before, after } => format!("compacted {before:?} {after:?}"),
        };
        let _ = writeln!(out, "{pad}{line}");
    }
}
