//! What the user wrote in a chat and no agent has read: the words in the field, the messages that
//! wait, and those sent whose agent went before it read them. As one text to be kept until the next
//! start. A picture is named there by what is in it and kept beside it, so typing on writes none
//! anew.

use std::sync::Arc;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::engine::{Image, Message};

const VERSION: u64 = 1;
/// Chats that no pane shows, and how long theirs is kept.
const LOOSE: usize = 100;
const DAYS: u64 = 30 * 24 * 3_600_000;
/// Messages of one chat.
const WAITING: usize = 200;
/// Bytes of pictures in all of them: past that those of the oldest go.
const PICTURES: usize = 64_000_000;

/// What one chat has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unsent {
    pub draft: Message,
    pub queue: Vec<Message>,
    /// So many of the queue, its first, went out by themselves: with an agent that ran on they still
    /// do.
    pub flows: usize,
    /// Sent then, and not read as far as anybody knows.
    pub out: Vec<(u64, Message)>,
}

impl Unsent {
    pub fn is_empty(&self) -> bool {
        self.draft.is_empty() && self.queue.is_empty() && self.out.is_empty()
    }

    fn messages(&self) -> impl Iterator<Item = &Message> {
        let out = self.out.iter().map(|(_, message)| message);
        std::iter::once(&self.draft).chain(&self.queue).chain(out)
    }

    pub fn images(&self) -> impl Iterator<Item = &Image> {
        self.messages().flat_map(|message| &message.images)
    }

    fn size(&self) -> usize {
        self.images().map(|image| image.base64.len()).sum()
    }

    fn drop_images(&mut self) {
        self.draft.images.clear();
        let out = self.out.iter_mut().map(|(_, message)| message);
        self.queue.iter_mut().chain(out).for_each(|message| message.images.clear());
    }
}

/// Whose it is, and what there is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// The pane that shows the chat, or did.
    pub pane: String,
    pub agent: String,
    /// The conversation, once the agent named it.
    pub talk: Option<String>,
    /// When it was seen last.
    pub at: u64,
    pub what: Unsent,
}

impl Kept {
    /// Whether it belongs to the chat of `agent` in `pane`, or to conversation `talk` wherever that
    /// shows. In a pane with another conversation it is not that one's.
    pub fn is_of(&self, pane: &str, agent: &str, talk: Option<&str>) -> bool {
        let same = self.talk.as_deref().zip(talk).map(|(a, b)| a == b);
        self.agent == agent && same.unwrap_or(self.pane == pane)
    }
}

/// Leaves of `all` what is worth it: nothing empty, and of the chats that no pane shows (`open` says
/// which one does) only those with a conversation to come back to, the newest first to stay.
pub fn tidy(all: &mut Vec<Kept>, open: impl Fn(&str) -> bool, now: u64) {
    all.retain(|kept| {
        let loose = kept.talk.is_some() && now.saturating_sub(kept.at) < DAYS;
        !kept.what.is_empty() && (loose || open(&kept.pane))
    });
    all.sort_by_key(|kept| (!open(&kept.pane), std::cmp::Reverse(kept.at)));
    let shown = all.iter().filter(|kept| open(&kept.pane)).count();
    all.truncate(shown + LOOSE);
    let mut room = PICTURES;
    for kept in all {
        match room.checked_sub(kept.what.size()) {
            Some(left) => room = left,
            None => kept.what.drop_images(),
        }
    }
}

/// What a picture is kept as.
pub fn name(image: &Image) -> String {
    let sum = Sha256::digest(image.base64.as_bytes());
    sum.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn is_name(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn write(message: &Message) -> Value {
    let image = |i: &Image| json!({ "name": name(i), "mime": i.mime, "path": i.path });
    json!({
        "text": message.text,
        "pasted": message.pasted,
        "images": message.images.iter().map(image).collect::<Vec<_>>(),
    })
}

/// All of `kept` as a text, without what is in the pictures.
pub fn to_json(kept: &[Kept]) -> String {
    let chat = |k: &Kept| {
        let out = k.what.out.iter().map(|(at, m)| json!({ "at": at, "message": write(m) }));
        json!({
            "pane": k.pane, "agent": k.agent, "talk": k.talk, "at": k.at,
            "draft": write(&k.what.draft),
            "queue": k.what.queue.iter().map(write).collect::<Vec<_>>(),
            "flows": k.what.flows,
            "out": out.collect::<Vec<_>>(),
        })
    };
    json!({ "version": VERSION, "chats": kept.iter().map(chat).collect::<Vec<_>>() }).to_string()
}

/// Reads what [`to_json`] wrote; `picture` finds one by its name, and a message goes without what is
/// not there. `None`: it is none of this app's, or of a later one.
pub fn read(text: &str, mut picture: impl FnMut(&str) -> Option<Arc<str>>) -> Option<Vec<Kept>> {
    let all: Value = serde_json::from_str(text).ok()?;
    if all.get("version")?.as_u64()? != VERSION {
        return None;
    }
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let list = |v: &Value, key: &str| -> Vec<Value> {
        v.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
    };
    let mut message = |v: &Value| {
        let image = |v: &Value| {
            let base64 = picture(&text(v, "name").filter(|name| is_name(name))?)?;
            Some(Image { mime: text(v, "mime")?, base64, path: text(v, "path") })
        };
        let pasted = list(v, "pasted");
        Message {
            text: text(v, "text").unwrap_or_default(),
            pasted: pasted.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            images: list(v, "images").iter().filter_map(image).collect(),
        }
    };
    let mut chat = |v: &Value| {
        let queue = list(v, "queue");
        let queue =
            queue.iter().take(WAITING).map(&mut message).filter(|m| !m.is_empty()).collect();
        let flows = v.get("flows").and_then(Value::as_u64).unwrap_or(0) as usize;
        let out = list(v, "out");
        let out = out.iter().take(WAITING).filter_map(|o| {
            let what = message(o.get("message")?);
            (!what.is_empty()).then_some((o.get("at")?.as_u64()?, what))
        });
        let out = out.collect();
        let draft = message(v.get("draft").unwrap_or(&Value::Null));
        Some(Kept {
            pane: text(v, "pane")?,
            agent: text(v, "agent")?,
            talk: text(v, "talk"),
            at: v.get("at")?.as_u64()?,
            what: Unsent { draft, queue, flows, out },
        })
    };
    Some(list(&all, "chats").iter().filter_map(&mut chat).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(base64: &str) -> Image {
        Image { mime: "image/png".into(), base64: base64.into(), path: None }
    }

    fn kept(pane: &str, talk: Option<&str>, at: u64) -> Kept {
        let draft = Message::says("a draft");
        Kept {
            pane: pane.into(),
            agent: "claude".into(),
            talk: talk.map(str::to_owned),
            at,
            what: Unsent { draft, ..Unsent::default() },
        }
    }

    /// WHEN what waits is kept THEN all of it reads as it was, the pictures by their names; one that
    /// is not there any more costs only itself.
    #[test]
    fn what_was_not_sent_reads_as_it_was() {
        let (one, two) = (image("AAAA"), image("BBBB"));
        let mut all = kept("leaf-1", Some("t-1"), 5);
        let pasted = vec!["long\ntext".to_owned()];
        all.what.draft = Message { text: "see".into(), pasted, images: vec![one.clone(), two] };
        (all.what.queue, all.what.flows) = (vec![Message::says("next")], 1);
        all.what.out = vec![(3, Message { images: vec![one.clone()], ..Message::default() })];
        let text = to_json(std::slice::from_ref(&all));
        assert!(!text.contains("AAAA"), "a picture is in the text");
        let known = name(&one);
        let back = read(&text, |name| (name == known).then(|| "AAAA".into())).unwrap();
        all.what.draft.images.truncate(1);
        assert_eq!(back, [all]);
        assert_eq!(read("{\"version\": 2, \"chats\": []}", |_| None), None);
        assert_eq!(read("no json", |_| None), None);
    }

    #[test]
    fn it_belongs_to_its_conversation_wherever_that_shows() {
        let of = kept("leaf-1", Some("t-1"), 0);
        assert!(of.is_of("leaf-1", "claude", None));
        assert!(of.is_of("leaf-9", "claude", Some("t-1")));
        assert!(!of.is_of("leaf-1", "claude", Some("t-2")), "another conversation in its pane");
        assert!(!of.is_of("leaf-1", "codex", None));
    }

    /// WHEN a pane is gone THEN what was written in it stays with its conversation for a month, and
    /// goes at once where there is none.
    #[test]
    fn what_no_pane_shows_goes_with_time() {
        let mut empty = kept("leaf-1", Some("t-0"), DAYS);
        empty.what = Unsent::default();
        let mut all = vec![
            empty,
            kept("leaf-2", None, DAYS),
            kept("leaf-3", Some("t-3"), 0),
            kept("leaf-4", Some("t-4"), 1),
            kept("leaf-5", None, 0),
        ];
        let mut large = kept("leaf-6", Some("t-6"), 2);
        large.what.draft.images = vec![image(&"A".repeat(PICTURES + 1))];
        all.push(large);
        tidy(&mut all, |pane| pane == "leaf-5", DAYS);
        let panes: Vec<&str> = all.iter().map(|k| k.pane.as_str()).collect();
        assert_eq!(panes, ["leaf-5", "leaf-6", "leaf-4"]);
        assert!(all[1].what.draft.images.is_empty() && !all[1].what.is_empty());
    }
}
