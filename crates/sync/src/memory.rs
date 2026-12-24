//! Claude Code's memory notes through Settings Sync (#280), UI-free: the memory payload, what of it
//! this build takes, and the merge of one bucket's notes against this device's base.
//! The notes' own
//! key and envelope are `vault::seal_memory` and `vault::open_memory`.
//!
//! A note is user data: the merge never deletes a note on its own. Only a delete marker deletes,
//! an edit beats a delete, two edits are merged line by line (`diffy`) or, where they clash, both
//! kept (the other as a copy whose description tells Claude to merge the two), and a round that
//! would delete many notes of a bucket at once holds those deletes back for the user.
//!
//! Reading the folder, writing into it and the round itself are the callers' (spec steps 3 and 4).

use manifold_core::memory_index::index_line_matches;
// The note rules the bucket's reader and writer (`manifold_pulse::memory::sync`) hold too: one rule.
pub use manifold_core::memory_note::{
    MAX_NAME_BYTES, MAX_NOTE_BYTES, MAX_ROW_BYTES, is_note_name, note_key, row_ok,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The payload's format this build reads and writes; a higher one stops the round.
pub const SCHEMA: u64 = 1;
/// How long a delete marker lives: after it, a device that still has the note brings it back.
pub const MARKER_LIFE_MS: i64 = 365 * 24 * 60 * 60 * 1000;
/// More deletes of one bucket in one round than this wait for the user.
pub const HOLD_OVER: usize = 3;
/// What a conflict copy's description and row tell Claude, after "Another version of <name>".
const MERGE_HINT: &str = ": merge it there, then delete this file";

/// A note's line in its origin's `MEMORY.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// One line of at most [`MAX_ROW_BYTES`], a list item whose first link names the note.
    Line(String),
    /// The index has no row for the note.
    None,
    /// The index has a row the rule refuses (too long, say): never replaced, never compared, and
    /// the note's row passes on as the vault has it. Only ever this device's reading.
    NotTaken,
}

/// The row `index_md` has for the note `name`: its first matching line.
pub fn read_row(index_md: &str, name: &str) -> Row {
    let line = index_md
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .find(|l| index_line_matches(l, name));
    match line {
        Some(l) if row_ok(l, name) => Row::Line(l.to_owned()),
        Some(_) => Row::NotTaken,
        None => Row::None,
    }
}

/// A note as one device read it, or as the payload carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub name: String,
    pub text: String,
    pub row: Row,
    /// The file's modified time where the text was read (ms). It only decides which version keeps
    /// the name when both changed.
    pub at: i64,
}

/// A note deleted on some device, with the SHA-256 of the text it removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub name: String,
    pub deleted: i64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Note(Note),
    Deleted(Marker),
}

impl Entry {
    pub fn name(&self) -> &str {
        match self {
            Entry::Note(n) => &n.name,
            Entry::Deleted(m) => &m.name,
        }
    }

    /// The entry under `name` as this build takes it; `None` for one it cannot (a name its rules
    /// refuse, a field it does not know, a value out of its bounds), which is then passed on
    /// untouched.
    pub fn from_json(name: &str, value: &Value) -> Option<Entry> {
        if !is_note_name(name) {
            return None;
        }
        let obj = value.as_object()?;
        if obj.contains_key("deleted") {
            if obj.keys().any(|k| k != "deleted" && k != "sha256") {
                return None;
            }
            let sha256 = obj.get("sha256")?.as_str()?;
            let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
            if sha256.len() != 64 || !sha256.bytes().all(hex) {
                return None;
            }
            let deleted = obj.get("deleted")?.as_i64()?;
            return Some(Entry::Deleted(Marker {
                name: name.to_owned(),
                deleted,
                sha256: sha256.into(),
            }));
        }
        if obj.keys().any(|k| !matches!(k.as_str(), "text" | "row" | "at")) {
            return None;
        }
        let text = obj.get("text")?.as_str()?;
        let row = match obj.get("row") {
            None => Row::None,
            Some(Value::String(r)) if row_ok(r, name) => Row::Line(r.clone()),
            Some(_) => return None,
        };
        if text.len() > MAX_NOTE_BYTES {
            return None;
        }
        let at = obj.get("at")?.as_i64()?;
        Some(Entry::Note(Note { name: name.to_owned(), text: text.to_owned(), row, at }))
    }

    /// The entry as the payload carries it. A row not taken is left out (callers resolve it
    /// first: [`merge_bucket`] never returns one).
    pub fn to_json(&self) -> Value {
        match self {
            Entry::Note(n) => {
                let mut obj = Map::new();
                obj.insert("text".into(), n.text.clone().into());
                if let Row::Line(r) = &n.row {
                    obj.insert("row".into(), r.clone().into());
                }
                obj.insert("at".into(), n.at.into());
                Value::Object(obj)
            }
            Entry::Deleted(m) => json!({ "deleted": m.deleted, "sha256": m.sha256 }),
        }
    }
}

/// The hex SHA-256 of a note's text, as a delete marker carries it.
pub fn text_sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayloadError {
    /// A format above [`SCHEMA`]: this build has to be updated.
    Schema(u64),
    /// Not a memory payload at all.
    Malformed,
}

/// The memory payload as pulled, its buckets kept as they came: `buckets[bucket][profile][name]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Payload {
    pub updated_at: i64,
    /// Which making of the notes this is: new whenever a device makes them anew (none on the
    /// server, "Use this device's notes", "Replace"), kept by every push after. A base of another
    /// making is no ancestor of these notes.
    pub lineage: Option<String>,
    /// Each device's last push within this lineage, by its id: a copy without this device's last
    /// push is no descendant of what it synced (a server restored from a backup, or one that keeps
    /// a push from the others).
    pub devices: BTreeMap<String, i64>,
    pub buckets: Map<String, Value>,
}

impl Payload {
    pub fn parse(value: &Value) -> Result<Payload, PayloadError> {
        let obj = value.as_object().ok_or(PayloadError::Malformed)?;
        let schema = obj.get("schema").and_then(Value::as_u64).ok_or(PayloadError::Malformed)?;
        if schema > SCHEMA {
            return Err(PayloadError::Schema(schema));
        }
        let updated_at = match obj.get("updatedAt") {
            None => 0,
            Some(v) => v.as_i64().ok_or(PayloadError::Malformed)?,
        };
        let buckets = match obj.get("buckets") {
            None => Map::new(),
            Some(Value::Object(b)) => b.clone(),
            Some(_) => return Err(PayloadError::Malformed),
        };
        let lineage = match obj.get("lineage") {
            None => None,
            Some(v) => Some(v.as_str().ok_or(PayloadError::Malformed)?.to_owned()),
        };
        let mut devices = BTreeMap::new();
        if let Some(v) = obj.get("devices") {
            for (id, at) in v.as_object().ok_or(PayloadError::Malformed)? {
                devices.insert(id.clone(), at.as_i64().ok_or(PayloadError::Malformed)?);
            }
        }
        Ok(Payload { updated_at, lineage, devices, buckets })
    }

    /// The notes of one bucket and profile as they came (empty when there are none, or when the
    /// value there is not an object, which [`Payload::set_notes`] would then replace).
    pub fn notes(&self, bucket: &str, profile: &str) -> Map<String, Value> {
        let notes = self.buckets.get(bucket).and_then(|b| b.get(profile));
        notes.and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// The payload with one bucket and profile's notes replaced; every other entry as it was.
    pub fn set_notes(&mut self, bucket: &str, profile: &str, notes: Map<String, Value>) {
        let slot = self.buckets.entry(bucket).or_insert_with(|| Value::Object(Map::new()));
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        if let Value::Object(profiles) = slot {
            profiles.insert(profile.to_owned(), Value::Object(notes));
        }
    }

    /// The payload to push, stamped `now` but never below what was pulled, so a device whose
    /// clock runs behind never makes the others stop.
    pub fn to_json(&self, now: i64, pulled_at: i64) -> Value {
        let mut out = json!({ "schema": SCHEMA, "updatedAt": now.max(pulled_at) });
        if let Some(lineage) = &self.lineage {
            out["lineage"] = lineage.as_str().into();
        }
        if !self.devices.is_empty() {
            out["devices"] = json!(self.devices);
        }
        out["buckets"] = Value::Object(self.buckets.clone());
        out
    }
}

/// What this device and the server last agreed on for one bucket and profile: per note what was
/// read or written here, and the deletes the user made in Manifold's memory panel (`meant`), which
/// never wait for the user's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Base {
    /// By [`note_key`].
    pub notes: BTreeMap<String, Note>,
    /// [`note_key`]s.
    pub meant: BTreeSet<String>,
}

/// One bucket and profile as this device read it this round.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mine {
    pub notes: Vec<Note>,
    /// The [`note_key`]s of files that are not notes this round (over the cap, not UTF-8, two of
    /// one identity): they say nothing, get no marker, and their entries pass on untouched.
    pub unseen: BTreeSet<String>,
}

/// Whose note keeps the name when two texts with no common one clash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// The server's (the default join, and every merge with a base).
    Theirs,
    /// This device's: "Use this device's notes", "Replace with this device's notes".
    Mine,
}

/// One bucket and profile after the merge.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    /// The bucket's entries to push, by name: what this build cannot take passes on as it came.
    pub notes: Map<String, Value>,
    /// The conflict copies this round made.
    pub copies: Vec<String>,
    /// Notes whose delete waits for the user: neither pushed nor written here; their base
    /// entries stay.
    pub held: Vec<String>,
}

impl Merged {
    /// Whether the merge changed nothing against what was pulled: then there is nothing to push.
    pub fn same_as(&self, theirs: &Map<String, Value>) -> bool {
        &self.notes == theirs
    }
}

/// `row` with its link spelt `name`; as it came where that cannot be done.
fn spelt(row: &Row, name: &str) -> Row {
    match row {
        Row::Line(r) => Row::Line(respelt(r, name).unwrap_or_else(|| r.clone())),
        other => other.clone(),
    }
}

/// Whether two versions of one note have the same row. Their links are compared under one
/// spelling of the name: a device that has `Foo.md` where the vault has `foo.md` would otherwise
/// read every row of the vault's as changed, and lose its own row changes and deletes to it. A row
/// not taken is not compared.
fn same_row(a: &Note, b: &Note) -> bool {
    let key = note_key(&a.name);
    let taken = a.row != Row::NotTaken && b.row != Row::NotTaken;
    !taken || spelt(&a.row, &key) == spelt(&b.row, &key)
}

/// Two notes are the same when their texts and rows are.
fn same_note(a: &Note, b: &Note) -> bool {
    a.text == b.text && same_row(a, b)
}

fn same(a: &Entry, b: &Entry) -> bool {
    match (a, b) {
        (Entry::Note(a), Entry::Note(b)) => same_note(a, b),
        (Entry::Deleted(_), Entry::Deleted(_)) => true,
        _ => false,
    }
}

fn same_as_base(e: &Entry, base: Option<&Note>) -> bool {
    matches!((e, base), (Entry::Note(n), Some(b)) if same_note(n, b))
}

/// The name of the copy that keeps `other` beside `name` on a clash:
/// `<stem>-conflict-<first 8 hex of the SHA-256 of its text>.md`, the stem cut to fit. A cut stem
/// can be two notes': the hash is then of the note's name and the text, so two such notes that
/// clash with the same other text keep a copy each.
pub fn conflict_name(name: &str, other_text: &str) -> String {
    let stem = &name[..name.len() - 3];
    let tail = |hashed: &str| format!("-conflict-{}.md", &text_sha256(hashed)[..8]);
    let whole = tail(other_text);
    if stem.len() + whole.len() <= MAX_NAME_BYTES {
        return format!("{stem}{whole}");
    }
    let cut = tail(&format!("{}\n{other_text}", note_key(name)));
    format!("{}{cut}", &stem[..MAX_NAME_BYTES - cut.len()])
}

/// Whether `name` is a conflict copy, and of which note's stem.
fn copy_of(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".md")?;
    let (of, hash) = stem.rsplit_once("-conflict-")?;
    (hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(of)
}

/// Whether the conflict copy `copy` is one of the note `note`: its stem, or the start of it where
/// [`conflict_name`] cut the stem to fit.
fn copies_note(copy: &str, note: &str) -> bool {
    let (Some(of), Some(stem)) = (copy_of(copy), note.get(..note.len().saturating_sub(3))) else {
        return false;
    };
    let cut = copy.len() == MAX_NAME_BYTES;
    note_key(stem) == note_key(of) || (cut && note_key(stem).starts_with(&note_key(of)))
}

/// `text` with its frontmatter's `description:` set to `line`: the line replaced (with the indented
/// lines a block value continues on), or added to the frontmatter, or a frontmatter made for it
/// above a text that has none. The rest stays as it was.
pub fn with_description(text: &str, line: &str) -> String {
    let desc = format!("description: \"{line}\"");
    let nl = if text.starts_with("---\r\n") { "\r\n" } else { "\n" };
    if let Some(body) = text.strip_prefix(&format!("---{nl}")) {
        let mut out = format!("---{nl}");
        let (mut set, mut continued, mut closed) = (false, false, false);
        for piece in body.split_inclusive('\n') {
            let l = piece.strip_suffix('\n').unwrap_or(piece);
            let l = l.strip_suffix('\r').unwrap_or(l);
            if closed {
                out.push_str(piece);
            } else if l == "---" {
                if !set {
                    out.push_str(&desc);
                    out.push_str(nl);
                }
                out.push_str(piece);
                closed = true;
            } else if continued && (l.is_empty() || l.starts_with([' ', '\t'])) {
                // The rest of the replaced value (`description: >-` and its indented lines).
            } else if !set && l.starts_with("description:") {
                out.push_str(&desc);
                out.push_str(nl);
                (set, continued) = (true, true);
            } else {
                out.push_str(piece);
                continued = false;
            }
        }
        if closed {
            return out;
        }
    }
    format!("---{nl}{desc}{nl}---{nl}{text}")
}

/// The copy of `other`, kept beside the note `name`: its description and its row tell Claude to
/// merge the two. A text the description would take over the cap stays as it came, its row alone
/// telling Claude.
fn conflict_copy(name: &str, other: &Note) -> Note {
    let copy = conflict_name(name, &other.text);
    let hint = format!("Another version of {name}{MERGE_HINT}");
    let row = [
        format!("- [Another version of {name}]({copy}) — merge it there, then delete this file"),
        format!(
            "- [Another version]({copy}) — merge it into the note it copies, then delete this file"
        ),
    ]
    .into_iter()
    .find(|r| row_ok(r, &copy))
    .map_or(Row::None, Row::Line);
    let text = Some(with_description(&other.text, &hint)).filter(|t| t.len() <= MAX_NOTE_BYTES);
    Note { name: copy, text: text.unwrap_or_else(|| other.text.clone()), row, at: other.at }
}

/// The row of a note changed on both sides and merged: the side that changed it against the base
/// wins, and if both did, the newer note's. Spelt as theirs, whose name the merged note keeps.
fn merged_row(base: &Note, mine: &Note, theirs: &Note) -> Row {
    if same_row(mine, base) {
        return theirs.row.clone();
    }
    if same_row(theirs, base) || mine.at > theirs.at {
        return spelt(&mine.row, &theirs.name);
    }
    theirs.row.clone()
}

enum Pick {
    Theirs,
    Mine,
    New(Entry),
    /// Keep `keep` under the name, `other` as a conflict copy beside it.
    Clash {
        keep: Note,
        other: Note,
    },
}

/// One note's merge. `base` is `None` without a base for the bucket (a join).
fn pick(base: Option<Option<&Note>>, mine: &Entry, theirs: &Entry, join: Join) -> Pick {
    if same(mine, theirs) {
        return Pick::Theirs;
    }
    // Equal texts with no base text for them (a join, or a note both sides made) are one note
    // whatever their rows: theirs, with the row that is not "none".
    if let (Entry::Note(m), Entry::Note(t)) = (mine, theirs)
        && m.text == t.text
        && base.flatten().is_none()
    {
        let row = if t.row == Row::None && matches!(m.row, Row::Line(_)) { &m.row } else { &t.row };
        return Pick::New(Entry::Note(Note { row: row.clone(), ..t.clone() }));
    }
    let Some(base) = base else {
        return match (mine, theirs) {
            (Entry::Note(m), Entry::Note(t)) => match join {
                Join::Theirs => Pick::Clash { keep: t.clone(), other: m.clone() },
                Join::Mine => Pick::Clash { keep: m.clone(), other: t.clone() },
            },
            // That very note was deleted elsewhere; never in the user's "this device's notes".
            (Entry::Note(m), Entry::Deleted(d))
                if matches!(join, Join::Theirs) && d.sha256 == text_sha256(&m.text) =>
            {
                Pick::Theirs
            }
            (Entry::Note(_), Entry::Deleted(_)) => Pick::Mine,
            // Without a base nothing of mine is a delete; kept for safety all the same.
            (Entry::Deleted(_), _) => Pick::Theirs,
        };
    };
    if same_as_base(mine, base) {
        return Pick::Theirs;
    }
    if same_as_base(theirs, base) {
        return Pick::Mine;
    }
    match (mine, theirs) {
        (Entry::Note(m), Entry::Note(t)) => {
            let merged = base
                .and_then(|b| diffy::merge(&b.text, &m.text, &t.text).ok().map(|text| (b, text)));
            match merged {
                // Theirs already, `at` aside: kept as it came, so the round stays idle.
                Some((b, text)) if text == t.text && merged_row(b, m, t) == t.row => Pick::Theirs,
                Some((b, text)) if text.len() <= MAX_NOTE_BYTES => Pick::New(Entry::Note(Note {
                    name: t.name.clone(),
                    text,
                    row: merged_row(b, m, t),
                    at: m.at.max(t.at),
                })),
                _ if m.at > t.at => Pick::Clash { keep: m.clone(), other: t.clone() },
                _ => Pick::Clash { keep: t.clone(), other: m.clone() },
            }
        }
        // An edit is never lost to a delete; a row alone is no edit of the note (a row made here for
        // a note that came without one would otherwise bring the note back after every delete).
        (Entry::Note(m), Entry::Deleted(_)) if base.is_some_and(|b| b.text == m.text) => {
            Pick::Theirs
        }
        (Entry::Note(_), Entry::Deleted(_)) => Pick::Mine,
        (Entry::Deleted(_), Entry::Note(t)) if base.is_some_and(|b| b.text == t.text) => Pick::Mine,
        (Entry::Deleted(_), Entry::Note(_)) => Pick::Theirs,
        (Entry::Deleted(_), Entry::Deleted(_)) => Pick::Theirs,
    }
}

/// A note with its row made concrete: a row not taken here passes on as theirs (else the base's)
/// has it. A row that came with another spelling of the note's name (`Foo.md` here, `foo.md`
/// there) links the kept name, or is none: every device must take the entry as its row's own.
fn resolve(mut e: Entry, theirs: Option<&Entry>, base: Option<&Note>) -> Entry {
    if let Entry::Note(n) = &mut e {
        if n.row == Row::NotTaken {
            n.row = match (theirs, base) {
                (Some(Entry::Note(t)), _) => t.row.clone(),
                (_, Some(b)) => b.row.clone(),
                _ => Row::None,
            };
        }
        n.row = match std::mem::replace(&mut n.row, Row::None) {
            Row::Line(r) if row_ok(&r, &n.name) => Row::Line(r),
            Row::Line(r) => respelt(&r, &n.name).map_or(Row::None, Row::Line),
            Row::None | Row::NotTaken => Row::None,
        };
    }
    e
}

/// `row` with its link to another spelling of `name` (ASCII case aside) spelt `name`; `None` where
/// that does not make it `name`'s row. A write here goes to the note as this device spells it, so
/// its row is spelt so too.
pub fn respelt(row: &str, name: &str) -> Option<String> {
    // Names are ASCII: the lower-cased row keeps every byte's offset.
    let at = row.to_ascii_lowercase().find(&format!("]({})", note_key(name)))? + 2;
    let out = format!("{}{name}{}", &row[..at], &row[at + name.len()..]);
    row_ok(&out, name).then_some(out)
}

/// The merge of one bucket and profile: `base` as this device last agreed with the server (`None`
/// for a join: switched on here, its folder made again, a base dropped), `mine` as read this round,
/// `theirs` as pulled. `now` stamps this device's delete markers and ages the old ones out.
pub fn merge_bucket(
    base: Option<&Base>,
    mine: &Mine,
    theirs: &Map<String, Value>,
    join: Join,
    now: i64,
) -> Merged {
    // Theirs as this build takes it, by key; two names of one key, like any entry it cannot
    // take, pass on as they came. A marker past its year is gone: a note may come back.
    let mut raw_keys: BTreeMap<String, usize> = BTreeMap::new();
    for name in theirs.keys() {
        *raw_keys.entry(note_key(name)).or_default() += 1;
    }
    let mut their: BTreeMap<String, Entry> = BTreeMap::new();
    let mut untouched: Map<String, Value> = Map::new();
    for (name, value) in theirs {
        let key = note_key(name);
        match Entry::from_json(name, value) {
            Some(Entry::Deleted(d)) if raw_keys[&key] == 1 && d.deleted < now - MARKER_LIFE_MS => {}
            Some(e) if raw_keys[&key] == 1 && !mine.unseen.contains(&key) => {
                their.insert(key, e);
            }
            _ => {
                untouched.insert(name.clone(), value.clone());
            }
        }
    }
    let blocked: BTreeSet<String> =
        untouched.keys().map(|n| note_key(n)).chain(mine.unseen.iter().cloned()).collect();

    // Mine by key; a note the base has and the folder no longer has is a delete marker.
    let mut my_counts: BTreeMap<String, usize> = BTreeMap::new();
    for n in &mine.notes {
        *my_counts.entry(note_key(&n.name)).or_default() += 1;
    }
    let mut my: BTreeMap<String, Entry> = mine
        .notes
        .iter()
        .filter(|n| is_note_name(&n.name) && my_counts[&note_key(&n.name)] == 1)
        .map(|n| (note_key(&n.name), Entry::Note(n.clone())))
        .collect();
    let mut seen_here: BTreeSet<String> = my_counts.keys().cloned().collect();
    seen_here.extend(mine.unseen.iter().cloned());
    if let Some(base) = base {
        for (key, b) in &base.notes {
            if !seen_here.contains(key) {
                let marker =
                    Marker { name: b.name.clone(), deleted: now, sha256: text_sha256(&b.text) };
                my.insert(key.clone(), Entry::Deleted(marker));
            }
        }
    }

    let keys: BTreeSet<String> =
        my.keys().chain(their.keys()).filter(|k| !blocked.contains(*k)).cloned().collect();
    let mut out: BTreeMap<String, Entry> = BTreeMap::new();
    let mut clashes: Vec<Note> = Vec::new();
    for key in &keys {
        let b = base.map(|b| b.notes.get(key));
        let t = their.get(key);
        let picked = match (my.get(key), t) {
            (Some(_), None) => Pick::Mine,
            (None, Some(_)) => Pick::Theirs,
            (Some(m), Some(t)) => pick(b, m, t, join),
            (None, None) => continue,
        };
        let entry = match picked {
            Pick::Theirs => t.cloned(),
            Pick::Mine => my.get(key).cloned(),
            Pick::New(e) => Some(e),
            Pick::Clash { keep, other } => {
                clashes.push(other);
                Some(Entry::Note(keep))
            }
        };
        if let Some(e) = entry {
            out.insert(key.clone(), resolve(e, t, b.flatten()));
        }
    }

    // The copies, each once: never where a file or a marker of its name is.
    let mut copies = Vec::new();
    for other in clashes {
        let name = out[&note_key(&other.name)].name().to_owned();
        let copy = conflict_copy(&name, &other);
        let key = note_key(&copy.name);
        let taken = out.contains_key(&key)
            || my.contains_key(&key)
            || blocked.contains(&key)
            || theirs.keys().any(|n| note_key(n) == key);
        if !taken {
            copies.push(copy.name.clone());
            out.insert(key, Entry::Note(copy));
        }
    }

    // The mass-delete hold: this device's new markers, but the user's own deletes and a conflict
    // copy Claude merged into its note (still there) as asked.
    let new_deletes: Vec<String> = out
        .iter()
        .filter(|(key, e)| {
            matches!(e, Entry::Deleted(_))
                && matches!(my.get(*key), Some(Entry::Deleted(_)))
                && !matches!(their.get(*key), Some(Entry::Deleted(_)))
                && !base.is_some_and(|b| b.meant.contains(*key))
                && !my
                    .values()
                    .any(|n| matches!(n, Entry::Note(n) if copies_note(e.name(), &n.name)))
        })
        .map(|(key, _)| key.clone())
        .collect();
    // "All of a bucket" as this device sees it: none of the base's notes is here any more, also
    // where another device deleted some of them first.
    let wiped =
        base.is_some_and(|b| b.notes.len() > 1 && b.notes.keys().all(|k| !seen_here.contains(k)));
    let hold = new_deletes.len() > HOLD_OVER || (wiped && !new_deletes.is_empty());
    let mut held = Vec::new();
    if hold {
        for key in new_deletes {
            held.push(out[&key].name().to_owned());
            match their.get(&key) {
                Some(t) => out.insert(key, t.clone()),
                None => out.remove(&key),
            };
        }
    }

    let mut notes = untouched;
    for e in out.values() {
        notes.insert(e.name().to_owned(), e.to_json());
    }
    // Theirs as it came wherever the merge kept theirs, so an idle round compares equal.
    for (name, value) in theirs {
        if let (Some(kept), Some(t)) = (notes.get(name), their.get(&note_key(name)))
            && Entry::from_json(name, kept).as_ref() == Some(t)
        {
            notes.insert(name.clone(), value.clone());
        }
    }
    Merged { notes, copies, held }
}

#[cfg(test)]
mod tests;
