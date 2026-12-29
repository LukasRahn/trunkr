//! What the user pinned in a conversation, kept on this device: which message it is, never what it
//! says.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trunkr_chat::model::{Chat, Kind};

/// Conversations and pins of each that are kept; the oldest go first.
const TALKS: usize = 300;
const EACH: usize = 200;
/// An agent's own notes tell a message's time a little later than it was sent.
const NEAR: u64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pin {
    hash: String,
    at: Option<u64>,
}

/// The pins of one conversation.
#[derive(Default)]
pub(super) struct Pins {
    file: Option<PathBuf>,
    /// The conversation they are of.
    talk: Option<String>,
    all: Vec<Pin>,
    /// How often they changed.
    pub turned: u64,
}

fn hash(text: &str) -> String {
    let sum = Sha256::digest(text.trim().as_bytes());
    sum.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn words(kind: &Kind) -> Option<&str> {
    match kind {
        Kind::User { text, .. } | Kind::Text { text, .. } => Some(text),
        _ => None,
    }
}

impl Pin {
    fn is(&self, hash: &str, at: Option<u64>) -> bool {
        let near = match (self.at, at) {
            (Some(a), Some(b)) => a.abs_diff(b) <= NEAR,
            _ => true,
        };
        near && self.hash == hash
    }
}

fn read(file: &Path) -> Vec<(String, Vec<Pin>)> {
    let all = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let pin = |v: &Value| {
        Some(Pin {
            hash: v.get("hash")?.as_str()?.to_owned(),
            at: v.get("at").and_then(Value::as_u64),
        })
    };
    let talk = |v: &Value| {
        let pins = v.get("pins")?.as_array()?.iter().filter_map(pin).take(EACH).collect();
        Some((v.get("talk")?.as_str()?.to_owned(), pins))
    };
    all.and_then(|v| v.as_array().map(|a| a.iter().filter_map(talk).collect())).unwrap_or_default()
}

impl Pins {
    /// Those of conversation `talk`, if they are not here yet. Reads the disk once for each.
    pub(super) fn follow(&mut self, talk: Option<&str>, folder: Option<&Path>) {
        if self.talk.as_deref() == talk {
            return;
        }
        let Some(talk) = talk else { return };
        self.file = folder.map(|f| f.join("chat-pins.json"));
        let known = self.file.as_deref().map(read).unwrap_or_default();
        let known = known.into_iter().find(|(id, _)| id == talk).map(|(_, pins)| pins);
        // What was pinned before the agent named its conversation comes along.
        let early = if self.talk.is_none() { std::mem::take(&mut self.all) } else { Vec::new() };
        self.all = known.unwrap_or_default();
        let new = early.into_iter().filter(|p| !self.all.contains(p)).collect::<Vec<_>>();
        self.talk = Some(talk.to_owned());
        self.turned += 1;
        if !new.is_empty() {
            self.all.extend(new);
            self.save();
        }
    }

    pub(super) fn has(&self, chat: &Chat, id: u64) -> bool {
        if self.all.is_empty() {
            return false;
        }
        let Some(e) = chat.thread.entry(id) else { return false };
        words(&e.kind).is_some_and(|text| {
            let hash = hash(text);
            self.all.iter().any(|p| p.is(&hash, e.at))
        })
    }

    pub(super) fn toggle(&mut self, chat: &Chat, id: u64) {
        let Some(e) = chat.thread.entry(id) else { return };
        let Some(hash) = words(&e.kind).map(hash) else { return };
        let before = self.all.len();
        self.all.retain(|p| !p.is(&hash, e.at));
        if self.all.len() == before && before < EACH {
            self.all.push(Pin { hash, at: e.at });
        }
        self.turned += 1;
        self.save();
    }

    /// The entries pinned, in order.
    pub(super) fn entries(&self, chat: &Chat) -> Vec<u64> {
        if self.all.is_empty() {
            return Vec::new();
        }
        let all = chat.thread.entries().iter().map(|e| e.id);
        all.filter(|id| self.has(chat, *id)).collect()
    }

    fn save(&self) {
        let Some((file, talk)) = self.file.as_ref().zip(self.talk.as_ref()) else { return };
        let mut all = read(file);
        all.retain(|(id, _)| id != talk);
        if !self.all.is_empty() {
            all.push((talk.clone(), self.all.clone()));
        }
        let from = all.len().saturating_sub(TALKS);
        let pin = |p: &Pin| json!({ "hash": p.hash, "at": p.at });
        let talks = all[from..].iter().map(
            |(id, pins)| json!({ "talk": id, "pins": pins.iter().map(pin).collect::<Vec<_>>() }),
        );
        let text = Value::Array(talks.collect()).to_string();
        if let Err(e) = trunkr_config::atomic::write_atomic(file, text.as_bytes()) {
            log::warn!("chat: the pins were not kept: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_chat::model::Sent;

    fn chat(at: u64) -> Chat {
        let mut chat = Chat::default();
        chat.thread.begin(Some(at));
        let says = |text: &str| Kind::User { text: text.into(), images: vec![], sent: Sent::Read };
        chat.thread.push(Some(at), "", says("Never touch the invoices"));
        chat.thread.push(Some(at + 200_000), "", says("Never touch the invoices"));
        chat
    }

    /// WHEN a message is pinned THEN it still is after a restart, and the file does not say what
    /// it says.
    #[test]
    fn a_pin_outlives_a_restart_and_keeps_no_words() {
        let dir = tempfile::tempdir().unwrap();
        let mut pins = Pins::default();
        let before = chat(1_000_000);
        pins.toggle(&before, 1);
        pins.follow(Some("talk-1"), Some(dir.path()));
        assert_eq!(pins.entries(&before), [1]);
        let file = std::fs::read_to_string(dir.path().join("chat-pins.json")).unwrap();
        assert!(!file.contains("invoices"), "{file}");

        let mut again = Pins::default();
        again.follow(Some("talk-1"), Some(dir.path()));
        // The agent's notes have it a second later.
        let after = chat(1_001_000);
        assert_eq!(again.entries(&after), [1]);
        again.follow(Some("talk-2"), Some(dir.path()));
        assert!(again.entries(&after).is_empty());
        again.follow(Some("talk-1"), Some(dir.path()));
        again.toggle(&after, 1);
        assert!(again.entries(&after).is_empty());
    }
}
