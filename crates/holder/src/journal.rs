//! What was said between a chat's agent and the app since the agent started: each line of the
//! agent's, when it came, and each thing the app did between them. A new app has nothing else to
//! go by: it reads it all into an engine of its own and stands where the one before stood. It is
//! kept in the holder's memory alone, as it has the whole conversation in it.

use serde_json::Value;

/// The bytes kept at most: past that it is let go, and the next app has the conversation go on
/// with a new program, as after any other end.
pub const MOST: usize = 64 << 20;
/// A line longer than this may hold a copy of a file or a picture that no app reads.
const LONG: usize = 32 * 1024;
/// A text longer than this goes from such a copy.
const COPY: usize = 4 * 1024;

/// One thing that happened, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// The agent's line, the `n`th, at `at` (ms since the epoch).
    Line { n: u64, at: u64, text: String },
    /// What the app did, as it wrote it down for itself.
    Did(String),
    /// The program ended, and why.
    Ended { at: u64, why: String },
}

const LINE: u8 = 1;
const DID: u8 = 2;
const ENDED: u8 = 3;

impl Entry {
    pub fn bytes(&self) -> Vec<u8> {
        let (kind, n, at, text) = match self {
            Entry::Line { n, at, text } => (LINE, *n, *at, text),
            Entry::Did(text) => (DID, 0, 0, text),
            Entry::Ended { at, why } => (ENDED, 0, *at, why),
        };
        let mut out = Vec::with_capacity(17 + text.len());
        out.push(kind);
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(text.as_bytes());
        out
    }

    /// `None`: no entry, or one of a kind this app does not know.
    pub fn read(bytes: Vec<u8>) -> Option<Entry> {
        let number =
            |from: usize| Some(u64::from_le_bytes(bytes.get(from..from + 8)?.try_into().ok()?));
        let (kind, n, at) = (*bytes.first()?, number(1)?, number(9)?);
        let text = String::from_utf8(bytes[17..].to_vec()).ok()?;
        match kind {
            LINE => Some(Entry::Line { n, at, text }),
            DID => Some(Entry::Did(text)),
            ENDED => Some(Entry::Ended { at, why: text }),
            _ => None,
        }
    }

    fn len(&self) -> usize {
        match self {
            Entry::Line { text, .. } | Entry::Did(text) | Entry::Ended { why: text, .. } => {
                text.len()
            }
        }
    }
}

/// A piece of a text that is being written: a line of its own for each word. Neighbours that differ
/// in nothing else are kept as one.
struct Piece {
    /// The line without its text, which tells whether the next piece goes on with it.
    rest: Value,
    place: &'static str,
    said: String,
}

/// Where a piece of a text stands in each protocol's line.
const PLACES: [&str; 5] = [
    "/event/delta/text",
    "/event/delta/thinking",
    "/event/delta/partial_json",
    "/params/delta",
    "/params/update/content/text",
];

impl Piece {
    fn of(line: &str) -> Option<Piece> {
        let may = ["_delta\"", "elta\"", "_chunk\""].iter().any(|word| line.contains(word));
        if !may || line.len() > LONG {
            return None;
        }
        let mut rest: Value = serde_json::from_str(line).ok()?;
        // Each line's own name says nothing of the text.
        if let Some(all) = rest.as_object_mut() {
            all.remove("uuid");
        }
        let place = PLACES.into_iter().find(|at| rest.pointer(at).is_some_and(Value::is_string))?;
        let Value::String(said) = rest.pointer_mut(place)?.take() else { return None };
        Some(Piece { rest, place, said })
    }

    fn line(mut self) -> String {
        if let Some(text) = self.rest.pointer_mut(self.place) {
            *text = Value::String(self.said);
        }
        self.rest.to_string()
    }
}

/// What a tool brought, without the second copy that came along for the agent's own screen: a file as
/// it was before, a picture, the whole output once more.
fn without_copies(line: String) -> String {
    if line.len() <= LONG || !line.contains("\"tool_use_result\"") {
        return line;
    }
    let Ok(mut all) = serde_json::from_str::<Value>(&line) else { return line };
    let Some(result) = all.get_mut("tool_use_result") else { return line };
    // Of a new file this is the only text there is.
    let new = result.get("originalFile").is_none_or(Value::is_null)
        && result.get("structuredPatch").is_some_and(Value::is_array);
    let own = result.get_mut("content").filter(|_| new).map(Value::take);
    let patch = result.get_mut("structuredPatch").map(Value::take);
    empty_long(result);
    for (key, kept) in [("content", own), ("structuredPatch", patch)] {
        if let Some(kept) = kept {
            result[key] = kept;
        }
    }
    all.to_string()
}

fn empty_long(value: &mut Value) {
    match value {
        Value::String(text) if text.len() > COPY => text.clear(),
        Value::Array(all) => all.iter_mut().for_each(empty_long),
        Value::Object(all) => all.values_mut().for_each(empty_long),
        _ => {}
    }
}

pub struct Journal {
    entries: Vec<Entry>,
    /// The text that is being written: the last entry, whose line it is not yet.
    piece: Option<Piece>,
    bytes: usize,
    /// How many lines came.
    n: u64,
    most: usize,
    /// It was too much: what there was is gone.
    full: bool,
}

impl Default for Journal {
    fn default() -> Journal {
        Journal::of(MOST)
    }
}

impl Journal {
    pub fn of(most: usize) -> Journal {
        Journal { entries: Vec::new(), piece: None, bytes: 0, n: 0, most, full: false }
    }

    /// The agent said `text` at `at`: the line's number.
    pub fn line(&mut self, at: u64, text: &str) -> u64 {
        self.n += 1;
        if self.full {
            return self.n;
        }
        let next = Piece::of(text);
        if let (Some(open), Some(next)) = (&mut self.piece, &next)
            && open.place == next.place
            && open.rest == next.rest
            && let Some(Entry::Line { n, .. }) = self.entries.last_mut()
        {
            *n = self.n;
            open.said.push_str(&next.said);
            self.grew(next.said.len());
            return self.n;
        }
        self.settle();
        let text = match next {
            Some(piece) => {
                self.grew(piece.said.len());
                self.piece = Some(piece);
                String::new()
            }
            None => without_copies(text.to_owned()),
        };
        self.push(Entry::Line { n: self.n, at, text });
        self.n
    }

    /// The app did what `text` says.
    pub fn did(&mut self, text: String) {
        self.settle();
        self.push(Entry::Did(text));
    }

    /// Nobody will want the agent's `n`th line again.
    pub fn forget(&mut self, n: u64) {
        let is = |e: &Entry| matches!(e, Entry::Line { n: own, .. } if *own == n);
        // One that is written on is none of these.
        let last = self.entries.len() - usize::from(self.piece.is_some());
        if let Some(at) = self.entries[..last].iter().rposition(is) {
            self.bytes -= self.entries.remove(at).len() + size_of::<Entry>();
        }
    }

    pub fn ended(&mut self, at: u64, why: &str) {
        self.settle();
        // However much there was: that it ended is told.
        self.entries.push(Entry::Ended { at, why: why.to_owned() });
    }

    /// All of it. `None`: it was too much.
    pub fn whole(&mut self) -> Option<&[Entry]> {
        self.settle();
        (!self.full).then_some(&self.entries)
    }

    /// It was too much, and nothing of it is left.
    pub fn full(&self) -> bool {
        self.full
    }

    /// Why the program ended, once it did.
    pub fn end(&self) -> Option<&Entry> {
        self.entries.last().filter(|last| matches!(last, Entry::Ended { .. }))
    }

    fn push(&mut self, entry: Entry) {
        if self.full {
            return;
        }
        // An empty one takes room as well.
        let len = entry.len() + size_of::<Entry>();
        self.entries.push(entry);
        self.grew(len);
    }

    /// The text that was being written is a line now.
    fn settle(&mut self) {
        let Some(piece) = self.piece.take() else { return };
        let line = piece.line();
        if let Some(Entry::Line { text, .. }) = self.entries.last_mut() {
            *text = line;
        }
    }

    fn grew(&mut self, by: usize) {
        self.bytes += by;
        if self.bytes > self.most {
            (self.entries, self.piece, self.full) = (Vec::new(), None, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(journal: &mut Journal) -> Vec<(u64, u64, String)> {
        let line = |e: &Entry| match e {
            Entry::Line { n, at, text } => (*n, *at, text.clone()),
            Entry::Did(text) => (0, 0, text.clone()),
            Entry::Ended { at, why } => (0, *at, why.clone()),
        };
        journal.whole().unwrap().iter().map(line).collect()
    }

    fn word(text: &str, id: u32) -> String {
        serde_json::json!({"type": "stream_event", "uuid": format!("u{id}"), "event":
            {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}})
        .to_string()
    }

    #[test]
    fn an_entry_reads_back_as_it_was_written() {
        let all = [
            Entry::Line { n: 7, at: 12, text: "{\"ä\":1}".into() },
            Entry::Did("{}".into()),
            Entry::Ended { at: 9, why: "exited with code 1".into() },
        ];
        for entry in all {
            assert_eq!(Entry::read(entry.bytes()), Some(entry));
        }
        assert_eq!(Entry::read(vec![9; 20]), None, "a newer kind");
        assert_eq!(Entry::read(vec![LINE; 3]), None, "cut off");
    }

    #[test]
    fn the_words_of_one_text_are_one_line_and_the_next_text_is_another() {
        let mut journal = Journal::default();
        for (i, text) in ["Hel", "lo ", "there"].into_iter().enumerate() {
            journal.line(10 + i as u64, &word(text, i as u32));
        }
        journal.line(20, r#"{"type":"assistant"}"#);
        journal.line(21, &word("x", 9));
        let all = said(&mut journal);
        assert_eq!(all.len(), 3);
        // It counts to its last word, and began with its first.
        assert_eq!((all[0].0, all[0].1), (3, 10));
        let text: Value = serde_json::from_str(&all[0].2).unwrap();
        assert_eq!(text.pointer("/event/delta/text"), Some(&Value::from("Hello there")));
        assert_eq!((all[1].0, all[2].0), (4, 5));
    }

    #[test]
    fn what_the_app_did_in_between_keeps_its_place() {
        let mut journal = Journal::default();
        journal.line(1, &word("a", 1));
        journal.did("stop".into());
        journal.line(2, &word("b", 2));
        journal.ended(3, "ended");
        let all: Vec<String> = said(&mut journal).into_iter().map(|(.., text)| text).collect();
        assert_eq!((all.len(), all[1].as_str(), all[3].as_str()), (4, "stop", "ended"));
        assert!(journal.end().is_some());
    }

    #[test]
    fn a_change_keeps_its_rows_and_loses_the_files_second_copy() {
        let old = "x".repeat(LONG);
        let line = serde_json::json!({"type": "user", "tool_use_result":
            {"filePath": "/a", "originalFile": old, "structuredPatch": [{"lines": ["+new"]}]}});
        let mut journal = Journal::default();
        journal.line(1, &line.to_string());
        let kept: Value = serde_json::from_str(&said(&mut journal)[0].2).unwrap();
        assert_eq!(kept.pointer("/tool_use_result/originalFile"), Some(&Value::from("")));
        assert_eq!(
            kept.pointer("/tool_use_result/structuredPatch/0/lines/0"),
            Some(&Value::from("+new"))
        );
        // A new file has its text only there.
        let line = serde_json::json!({"type": "user", "tool_use_result":
            {"filePath": "/a", "originalFile": null, "content": old, "structuredPatch": []}});
        let mut journal = Journal::default();
        journal.line(1, &line.to_string());
        assert_eq!(said(&mut journal)[0].2, line.to_string());
    }

    #[test]
    fn too_much_is_let_go_but_its_end_is_told() {
        let mut journal = Journal::of(4000);
        journal.line(1, &"y".repeat(3000));
        assert!(journal.whole().is_some());
        journal.line(2, &"y".repeat(3000));
        assert!(journal.whole().is_none());
        assert_eq!(journal.line(3, "z"), 3, "the lines are counted on");
        journal.ended(4, "ended");
        assert!(journal.whole().is_none() && journal.end().is_some());
    }
}
