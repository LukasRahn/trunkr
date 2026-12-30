//! A folder of Markdown notes: a note's id, its frontmatter, the graph of its `[[wikilinks]]`, and
//! reading, searching, saving, creating and deleting a note by its id. The memory panel
//! ([`crate::memory`]) is the user; it resolves and guards the folder, this takes it.
//!
//! A note's id is its file name normalized to a kebab slug, so a note is found by SCANNING the
//! folder for the file whose name normalizes to it, never by building `<slug>.md`: `My Note.md` is
//! the note `my-note`. Only a real file is a note, never a symlink or a folder. Two files with one
//! slug: the first in [`compare_note_sort_keys`] order wins everywhere.

use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_properties::{CodePointSetData, props::Diacritic};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::js::js_space;
use trunkr_core::sftp::{collate, safe_local_name};

/// The largest note the panel saves, in bytes (the Files editor's cap).
pub const MAX_NOTE_BYTES: usize = 2 * 1024 * 1024;

/// Whether a file name is an index, never a note: a memory bucket's `MEMORY.md` or the old vault's
/// `INDEX.md`. ONE rule for both: when each module reserved only its own, a bucket's index became
/// the note `memory`, and moving that note deleted the index.
pub fn is_reserved_index(name: &str) -> bool {
    name.eq_ignore_ascii_case("index.md") || name.eq_ignore_ascii_case("memory.md")
}

/// Why `<slug>.md` cannot be a new note's file, `None` when it can: an index's name (by name: the
/// resolver cannot see an index, so `memory` would look free), or on Windows a device's (`con.md`
/// is the console: the note would never land, and `MEMORY.md` would list it).
pub fn slug_refusal(slug: &str) -> Option<&'static str> {
    let name = format!("{slug}.md");
    if is_reserved_index(&name) {
        return Some("That name is reserved for the index");
    }
    (!safe_local_name(&name, cfg!(windows))).then_some("Invalid note name")
}

/// Whether the store lists a file of this name: any `*.md` but an index.
pub fn is_note_file(name: &str) -> bool {
    has_suffix_ci(name, ".md") && !is_reserved_index(name)
}

/// Whether `s` ends in the ASCII `suffix`, ignoring ASCII case (`/\.md$/i`).
pub(crate) fn has_suffix_ci(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

fn strip_md(s: &str) -> &str {
    // The last three bytes are ASCII when they match, so the cut is a char boundary.
    if has_suffix_ci(s, ".md") { &s[..s.len() - 3] } else { s }
}

/// Whether `s` is a slug as the panel hands one back: `[a-z0-9-]+`, nothing else.
pub(crate) fn is_slug(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A note's id from its file name (or a bare `[[link]]` target): trimmed, `.md` dropped,
/// lowercased, accents folded (NFD, then every `\p{Diacritic}` dropped, so `Größe` and `Grüße` stay
/// apart), and every run of anything else but `a-z0-9` one `-`. `ß` stays a separator. A name with
/// nothing left gets `note-<hash>` of what it was, never an empty id: the same name always gives
/// the same one.
pub fn normalize_slug(raw: &str) -> String {
    let lower = strip_md(raw.trim_matches(js_space)).to_lowercase();
    let diacritic = CodePointSetData::new::<Diacritic>();
    let folded: String = DecomposingNormalizerBorrowed::new_nfd()
        .normalize_iter(lower.chars())
        .filter(|&c| !diacritic.contains(c))
        .collect();
    let mut slug = String::with_capacity(folded.len());
    for c in folded.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    match slug.trim_matches('-') {
        "" => format!("note-{}", fnv1a36(&folded)),
        s => s.to_string(),
    }
}

/// FNV-1a (32 bit) over the UTF-16 units, in base 36.
fn fnv1a36(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for unit in s.encode_utf16() {
        h = (h ^ u32::from(unit)).wrapping_mul(0x0100_0193);
    }
    let mut digits = Vec::new();
    loop {
        digits.extend(char::from_digit(h % 36, 36));
        h /= 36;
        if h == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// `pty-spawn` as `Pty spawn`, the title of a note without one.
fn humanize(slug: &str) -> String {
    let words = slug.split('-').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => slug.to_string(),
    }
}

/// `localeCompare` at its default strength: [`collate`] for the letters, then accents, then case
/// with lowercase first.
// shortcut: accents and case are compared code point by code point, not by ICU's weights, so a
// precomposed and a decomposed `é` differ here and are equal there. Only two names that differ in
// nothing but such marks can sort differently.
pub(crate) fn locale_compare(a: &str, b: &str) -> Ordering {
    collate(a, b, false)
        .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
        .then_with(|| a.chars().map(char::is_uppercase).cmp(b.chars().map(char::is_uppercase)))
}

/// The order that decides which of two files with one slug is the note: their names without
/// `.md`, by `localeCompare`. The graph, the resolver and the search all use it, so they never
/// disagree on which file a slug means.
pub fn compare_note_sort_keys(a: &str, b: &str) -> Ordering {
    locale_compare(strip_md(a), strip_md(b))
}

/// The frontmatter (between a leading `---` line and the next `---`) and the body after it, split
/// as `/^---\r?\n([\s\S]*?)\r?\n---\r?\n?/` splits them. No frontmatter: all body.
fn split_frontmatter(md: &str) -> (&str, &str) {
    let Some(start) = md.strip_prefix("---\n").or_else(|| md.strip_prefix("---\r\n")) else {
        return ("", md);
    };
    let Some(i) = start.find("\n---") else { return ("", md) };
    let front = &start[..i];
    let body = &start[i + 4..];
    let body = body.strip_prefix('\r').unwrap_or(body);
    (front.strip_suffix('\r').unwrap_or(front), body.strip_prefix('\n').unwrap_or(body))
}

/// The note without its frontmatter, for the preview.
pub fn strip_frontmatter(md: &str) -> &str {
    split_frontmatter(md).1
}

/// A frontmatter value as the flat parser reads it: trimmed, and one quote dropped at each end.
pub(crate) fn unquote(s: &str) -> &str {
    let s = s.trim_matches(js_space);
    let s = s.strip_prefix(['"', '\'']).unwrap_or(s);
    s.strip_suffix(['"', '\'']).unwrap_or(s)
}

/// `key: value` on one frontmatter line (`/^(\w+)\s*:\s*(.*)$/`).
fn key_value(line: &str) -> Option<(&str, &str)> {
    let end = line.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(line.len());
    let (key, rest) = line.split_at(end);
    let value = rest.trim_start_matches(js_space).strip_prefix(':')?.trim_start_matches(js_space);
    // `.` stops at a line terminator, and `$` is the end of the line here.
    let one_line = !value.contains(['\r', '\u{2028}', '\u{2029}']);
    (!key.is_empty() && one_line).then_some((key, value))
}

/// `[a, b]`, `a, b` or one value.
fn parse_tags(value: &str) -> Vec<String> {
    let v = value.strip_prefix('[').unwrap_or(value);
    let v = v.strip_suffix(']').unwrap_or(v);
    v.split(',').map(unquote).filter(|t| !t.is_empty()).map(str::to_string).collect()
}

/// The slugs of a body's `[[target]]` and `[[target|alias]]` links, each once, in order.
fn wikilinks(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("[[") {
        let inner = &rest[i + 2..];
        let end = inner.find(']').unwrap_or(inner.len());
        if end > 0 && inner[end..].starts_with("]]") {
            let slug = normalize_slug(inner[..end].split('|').next().unwrap_or_default());
            if !out.contains(&slug) {
                out.push(slug);
            }
            rest = &inner[end + 2..];
        } else {
            rest = &rest[i + 1..];
        }
    }
    out
}

/// What a note says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedNote {
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    /// The normalized slugs its `[[links]]` point at.
    pub links: Vec<String>,
}

/// A note's title, description and tags from flat `key: value` frontmatter lines (no YAML), and
/// its links. The title is `title:` or, without one, Claude Code's `name:`, which notes created
/// since #667 carry. Never fails on junk.
pub fn parse_note(md: &str) -> ParsedNote {
    let (front, body) = split_frontmatter(md);
    let mut note = ParsedNote { links: wikilinks(body), ..ParsedNote::default() };
    for line in front.split('\n') {
        let Some((key, value)) = key_value(line.strip_suffix('\r').unwrap_or(line)) else {
            continue;
        };
        let text = || Some(unquote(value).to_string()).filter(|v| !v.is_empty());
        match key.to_ascii_lowercase().as_str() {
            "title" => note.title = text(),
            "name" if note.title.is_none() => note.title = text(),
            "tags" => note.tags = parse_tags(value),
            "description" => note.description = text(),
            _ => {}
        }
    }
    note
}

/// A node of the graph: a note, or a ghost a `[[link]]` points at with no file behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub slug: String,
    /// The note's own title, else its slug made readable.
    pub title: String,
    /// What it says in one line, where its frontmatter has that.
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub ghost: bool,
    pub mtime: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub from: String,
    pub to: String,
}

/// A second file whose name normalizes to a slug another file already has. It is left out of the
/// notes, and reported here so the panel can say so instead of losing it without a word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collision {
    pub slug: String,
    pub kept: String,
    pub dropped: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub notes: Vec<Note>,
    pub links: Vec<Link>,
    pub collisions: Vec<Collision>,
}

/// One file for [`build_graph`], under its real name (`.md` included).
pub struct NoteFile {
    pub name: String,
    pub markdown: String,
    pub mtime: Option<SystemTime>,
}

/// The notes, their links and the ghosts those links name. Files go in [`compare_note_sort_keys`]
/// order, not as listed, so which of two files wins a slug does not depend on the OS. A link
/// resolves by slug, or by a note's title when no note has that slug.
pub fn build_graph(mut files: Vec<NoteFile>) -> Graph {
    files.sort_by(|a, b| compare_note_sort_keys(&a.name, &b.name));
    let mut graph = Graph::default();
    let mut by_slug: HashMap<String, usize> = HashMap::new();
    let mut file_of: HashMap<String, String> = HashMap::new();
    let mut outgoing = Vec::new();
    for f in files {
        let slug = normalize_slug(&f.name);
        if let Some(kept) = file_of.get(&slug) {
            graph.collisions.push(Collision { slug, kept: kept.clone(), dropped: f.name });
            continue;
        }
        file_of.insert(slug.clone(), f.name);
        let p = parse_note(&f.markdown);
        // A real slug takes its key even from a title that got there first; a title never takes
        // one that is taken.
        by_slug.insert(slug.clone(), graph.notes.len());
        if let Some(title) = &p.title {
            by_slug.entry(normalize_slug(title)).or_insert(graph.notes.len());
        }
        let title = p.title.unwrap_or_else(|| humanize(&slug));
        graph.notes.push(Note {
            slug: slug.clone(),
            title,
            description: p.description,
            tags: p.tags,
            ghost: false,
            mtime: f.mtime,
        });
        outgoing.push((slug, p.links));
    }
    let mut seen = HashSet::new();
    for (from, links) in outgoing {
        for target in links {
            let to = match by_slug.get(&target) {
                Some(&i) => graph.notes[i].slug.clone(),
                None => {
                    by_slug.insert(target.clone(), graph.notes.len());
                    let title = humanize(&target);
                    graph.notes.push(Note {
                        slug: target.clone(),
                        title,
                        description: None,
                        tags: Vec::new(),
                        ghost: true,
                        mtime: None,
                    });
                    target
                }
            };
            if seen.insert((from.clone(), to.clone())) {
                graph.links.push(Link { from: from.clone(), to });
            }
        }
    }
    graph
}

// ---- the folder ---------------------------------------------------------------------------------

/// The names in `dir`; `None` when it cannot be listed. A name that is not UTF-8 is left out: no
/// slug can reach it.
pub(crate) fn names(dir: &Path) -> Option<Vec<String>> {
    let entries = fs::read_dir(dir).ok()?;
    Some(entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
}

/// A file as text the way Node's `readFileSync(…, 'utf8')` reads it: invalid bytes become U+FFFD.
pub(crate) fn read_lossy(path: &Path) -> io::Result<String> {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Not following a symlink: a note must physically live in the folder.
fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// The note files in `dir` in [`compare_note_sort_keys`] order.
fn sorted_notes(dir: &Path) -> Option<Vec<String>> {
    let mut notes: Vec<String> = names(dir)?.into_iter().filter(|n| is_note_file(n)).collect();
    notes.sort_by(|a, b| compare_note_sort_keys(a, b));
    Some(notes)
}

/// The file of the note `slug` in `dir`: the first real file, in sort order, whose name normalizes
/// to it. `None` for an unsafe slug or no such file. Only ever a direct child the listing named, so
/// a slug cannot leave the folder.
pub fn note_path_in(dir: &Path, slug: &str) -> Option<PathBuf> {
    if !is_slug(slug) {
        return None;
    }
    // A symlink that sorts first is passed over, not taken as "no note": the graph skips it too,
    // so its note for this slug is the real file behind.
    sorted_notes(dir)?
        .into_iter()
        .filter(|n| normalize_slug(n) == slug)
        .map(|n| dir.join(n))
        .find(|p| is_regular_file(p))
}

/// Every note in `dir` as a graph; a missing folder is an empty one. Symlinks are skipped.
pub fn read_graph_from_dir(dir: &Path) -> Graph {
    let Some(listed) = names(dir) else { return Graph::default() };
    let file = |name: String| {
        let path = dir.join(&name);
        let meta = fs::symlink_metadata(&path).ok().filter(fs::Metadata::is_file)?;
        // The raw name, `.md` included: the slug strips it once, as the resolver does (#519).
        Some(NoteFile { markdown: read_lossy(&path).ok()?, mtime: meta.modified().ok(), name })
    };
    build_graph(listed.into_iter().filter(|n| is_note_file(n)).filter_map(file).collect())
}

/// Which version of a file the panel holds: its modification time and length when it was read.
/// Compared for equality only. It misses a change that keeps the length within one tick of the
/// file system's clock; hashing at every save was judged not worth that window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Stamp {
        Stamp { modified: meta.modified().ok(), len: meta.len() }
    }

    /// Of no file there is: a save that expects it asks.
    pub fn of_none() -> Stamp {
        Stamp { modified: None, len: u64::MAX }
    }

    /// The version as it is kept over a restart, to be compared with another one from here.
    pub fn kept(&self) -> FileStamp {
        let since = self.modified.and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
        let mtime_us = since.map_or(0, |since| since.as_micros() as i64);
        FileStamp::Seen { mtime_us, size: self.len }
    }
}

/// What a save asserts about the file it replaces. There is no default on purpose: the one value
/// that writes regardless is `Overwrite`, and it has to be asked for by name (the conflict dialog).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    Version(Stamp),
    Overwrite,
}

/// Why a note operation was refused. Nothing was written in any case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteError {
    /// A save found another version on disk than the one it was opened as ("The note changed on
    /// disk since you opened it").
    Conflict,
    /// A move or copy found the name taken in the target ("A note with that name already exists
    /// there"): for the user to resolve, never merged.
    Collision,
    /// Anything else, as the one line the panel shows.
    Failed(String),
}

pub(crate) fn failed(e: &str) -> NoteError {
    NoteError::Failed(e.to_string())
}

pub(crate) fn io_failed(e: io::Error) -> NoteError {
    NoteError::Failed(e.to_string())
}

/// The note `slug` and the stamp of what was read; `None` when there is no such note.
pub fn read_note_from_dir(dir: &Path, slug: &str) -> Option<(String, Stamp)> {
    let path = note_path_in(dir, slug)?;
    // The stamp comes from a stat BEFORE the read. A rewrite between the two then pairs the old
    // identity with the new text (the next save reports a false conflict: safe), never the new
    // identity with the old text (the next save silently overwrites the newer note).
    let stamp = Stamp::of(&fs::metadata(&path).ok().filter(fs::Metadata::is_file)?);
    Some((read_lossy(&path).ok()?, stamp))
}

/// The slugs of the notes whose title, description, tags or body contain `query`, ignoring case.
/// A blank query matches nothing (the panel shows every note instead).
pub fn search_notes_in_dir(dir: &Path, query: &str) -> Vec<String> {
    let q = query.trim_matches(js_space).to_lowercase();
    let Some(notes) = sorted_notes(dir).filter(|_| !q.is_empty()) else { return Vec::new() };
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for name in notes {
        let slug = normalize_slug(&name);
        let path = dir.join(name);
        // Only a real file claims its slug: a symlink first in line must not hide the note behind
        // it, nor a shadowed duplicate answer for the note the user can open.
        if seen.contains(&slug) || !is_regular_file(&path) {
            continue;
        }
        seen.insert(slug.clone());
        let Ok(md) = read_lossy(&path) else { continue };
        let p = parse_note(&md);
        let fields =
            [p.title.unwrap_or_default(), p.description.unwrap_or_default(), p.tags.join(" ")];
        let haystack = format!("{}\n{}", fields.join("\n"), strip_frontmatter(&md)).to_lowercase();
        if haystack.contains(&q) {
            hits.push(slug);
        }
    }
    hits
}

/// Overwrites the note `slug` with `markdown` (frontmatter included, as the editor holds it), but
/// only while it is still the version `expect` names: otherwise [`NoteError::Conflict`] and nothing
/// written. Returns the stamp of what it wrote, so the next save needs no re-read. A note whose
/// file is gone stays refused even with `Overwrite`: there is no name to recreate.
///
/// Conflict DETECTION for a human, not a lock: another writer can still land between the check and
/// the write.
pub fn write_note_in_dir(
    dir: &Path,
    slug: &str,
    markdown: &str,
    expect: Expect,
) -> Result<Stamp, NoteError> {
    let path = note_path_in(dir, slug).ok_or_else(|| failed("Note no longer exists"))?;
    if markdown.len() > MAX_NOTE_BYTES {
        return Err(failed("Note is too large to save"));
    }
    // A stat that fails is no file, never "unchanged".
    let current = fs::metadata(&path).ok().filter(fs::Metadata::is_file).map(|m| Stamp::of(&m));
    let allowed = match expect {
        Expect::Overwrite => true,
        Expect::Version(v) => current == Some(v),
    };
    if !allowed {
        return Err(NoteError::Conflict);
    }
    let mut file = open_for_save(&path).map_err(io_failed)?;
    file.write_all(markdown.as_bytes()).map_err(io_failed)?;
    // From the handle written through: nothing swapped in at the path afterwards can redirect it.
    file.metadata().map(|m| Stamp::of(&m)).map_err(io_failed)
}

/// Opened for an in-place save. On Unix the last component is not followed: `note_path_in` saw a
/// real file, but a symlink swapped in since would send the save out of the folder.
fn open_for_save(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    options.open(path)
}

/// One line for a frontmatter value that the flat parser reads back as written: line breaks
/// folded to one space, `"` swapped for `'` (a backslash escape would come back as backslashes).
pub(crate) fn clean_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_break = false;
    for c in s.chars() {
        let line_break = c == '\r' || c == '\n';
        if !line_break {
            out.push(if c == '"' { '\'' } else { c });
        } else if !in_break {
            out.push(' ');
        }
        in_break = line_break;
    }
    out.trim_matches(js_space).to_string()
}

/// Creates the note `<slug>.md` with Claude Code's frontmatter keys: `name:`, and `description:`
/// when there is one (#667). `metadata.type` is never written: Trunkr cannot know it, and a
/// guessed type misleads. Refuses a slug that is not one, an index's name, and a slug a note
/// already has; never overwrites (the file is created exclusively). Creates the folder if needed.
pub fn create_note_in_dir(
    dir: &Path,
    slug: &str,
    title: &str,
    description: &str,
) -> Result<(), NoteError> {
    if !is_slug(slug) {
        return Err(failed("Invalid note name"));
    }
    if let Some(why) = slug_refusal(slug) {
        return Err(failed(why));
    }
    if note_path_in(dir, slug).is_some() {
        return Err(failed("A note with that name already exists"));
    }
    let title = Some(clean_field(title)).filter(|t| !t.is_empty()).unwrap_or_else(|| slug.into());
    let description = clean_field(description);
    let mut content = format!("---\nname: \"{title}\"\n");
    if !description.is_empty() {
        content += &format!("description: \"{description}\"\n");
    }
    content += "---\n\n";
    if content.len() > MAX_NOTE_BYTES {
        return Err(failed("Note is too large to save"));
    }
    let create = || {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{slug}.md"));
        OpenOptions::new().write(true).create_new(true).open(path)?.write_all(content.as_bytes())
    };
    create().map_err(io_failed)
}

/// Deletes the note `slug`, found the way a read finds it (`My Note.md` for `my-note`). Knows
/// nothing of an index: [`crate::memory::delete_memory_note`] keeps `MEMORY.md` in step.
pub fn delete_note_in_dir(dir: &Path, slug: &str) -> Result<(), NoteError> {
    let path = note_path_in(dir, slug).ok_or_else(|| failed("Note no longer exists"))?;
    fs::remove_file(path).map_err(io_failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write(dir: &Path, name: &str, body: &str) {
        fs::write(dir.join(name), body).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    /// The stamp a panel parks when it opens `slug`: what an honest save asserts.
    fn stamp_of(dir: &Path, slug: &str) -> Expect {
        Expect::Version(read_note_from_dir(dir, slug).expect("no note").1)
    }

    fn text_of(dir: &Path, slug: &str) -> String {
        read_note_from_dir(dir, slug).expect("no note").0
    }

    fn slugs(g: &Graph) -> Vec<&str> {
        let mut s: Vec<&str> = g.notes.iter().map(|n| n.slug.as_str()).collect();
        s.sort();
        s
    }

    fn file(name: &str, markdown: &str) -> NoteFile {
        NoteFile { name: name.into(), markdown: markdown.into(), mtime: None }
    }

    fn link(from: &str, to: &str) -> Link {
        Link { from: from.into(), to: to.into() }
    }

    #[test]
    fn a_slug_is_the_lowercased_name_with_one_dash_per_run() {
        assert_eq!(normalize_slug("PTY Spawn Flow.md"), "pty-spawn-flow");
        assert_eq!(normalize_slug("  Foo__Bar!! "), "foo-bar");
        assert_eq!(normalize_slug("already-slug"), "already-slug");
        assert_eq!(normalize_slug("notes.md.md"), "notes-md");
        assert_eq!(normalize_slug("x.MD"), "x");
    }

    #[test]
    fn a_slug_folds_accents_instead_of_splitting_on_them() {
        assert_ne!(normalize_slug("Größe.md"), normalize_slug("Grüße.md"));
        assert_ne!(normalize_slug("Ähre.md"), normalize_slug("Öhre.md"));
        assert_eq!(normalize_slug("Größe.md"), "gro-e");
        assert_eq!(normalize_slug("Café.md"), "cafe");
        assert_eq!(normalize_slug("über.md"), "uber");
        // `\p{Diacritic}` is wider than the combining marks: spacing accents and the middle dot.
        assert_eq!(normalize_slug("a^b`c"), "abc");
        assert_eq!(normalize_slug("l·l"), "ll");
        assert_eq!(normalize_slug("İstanbul.md"), "istanbul");
    }

    #[test]
    fn a_name_without_ascii_letters_gets_a_hash() {
        // Frozen: another value would give the note another id.
        assert_eq!(normalize_slug("日本語"), "note-nbamha");
        assert_eq!(normalize_slug("日本語.md"), "note-nbamha");
        assert_eq!(normalize_slug("!!!"), "note-ckr8de");
        assert_eq!(normalize_slug("🎉🎉🎉"), "note-1xzw5pi");
        assert!(is_slug(&normalize_slug("日本語")));
        // JavaScript's trim takes U+FEFF too.
        assert_eq!(normalize_slug("x\u{feff}"), "x");
    }

    #[test]
    fn sort_keys_drop_the_md_and_follow_locale_compare() {
        assert_eq!(compare_note_sort_keys("my-note.md", "my-note"), Ordering::Equal);
        assert_eq!(compare_note_sort_keys("My Note.MD", "My Note"), Ordering::Equal);
        let mut names = [
            "my.note.md",
            "My Note.md",
            "my-note.md",
            "zeta.md",
            "my_note.md",
            "MY NOTE.md",
            "alpha.md",
            "my note.md",
        ];
        names.sort_by(|a, b| compare_note_sort_keys(a, b));
        // V8's localeCompare: a space before `_`, `-`, `.`; lowercase before uppercase.
        let want = [
            "alpha.md",
            "my note.md",
            "My Note.md",
            "MY NOTE.md",
            "my_note.md",
            "my-note.md",
            "my.note.md",
            "zeta.md",
        ];
        assert_eq!(names, want);
        let mut words = ["résumé", "RESUME", "resume", "Resume"];
        words.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(words, ["resume", "Resume", "RESUME", "résumé"]);
    }

    #[test]
    fn frontmatter_is_stripped_from_the_body() {
        assert_eq!(strip_frontmatter("---\ntitle: Foo\ntags: [a, b]\n---\nreal body"), "real body");
        assert_eq!(strip_frontmatter("---\r\ntitle: Foo\r\n---\r\nbody"), "body");
        assert_eq!(strip_frontmatter("# Heading\ntext"), "# Heading\ntext");
    }

    #[test]
    fn a_note_gives_its_title_tags_and_links() {
        let md = "---\ntitle: PTY Spawn Flow\ntags: [architecture, pty]\n---\n\
                  How it works. See [[ipc-channels]] and [[Node PTY Factory|the factory]].";
        let p = parse_note(md);
        assert_eq!(p.title.as_deref(), Some("PTY Spawn Flow"));
        assert_eq!(p.tags, ["architecture", "pty"]);
        assert_eq!(p.links, ["ipc-channels", "node-pty-factory"]);
        let bare = parse_note("Just a body with [[a-link]] and [[a-link]].");
        assert_eq!((bare.title, bare.tags, bare.links), (None, vec![], vec!["a-link".to_string()]));
        assert_eq!(parse_note("---\n:::\n---"), ParsedNote::default());
        let hook = parse_note("---\ndescription: \"a hook\"\n---\n").description;
        assert_eq!(hook.as_deref(), Some("a hook"));
    }

    #[test]
    fn the_title_is_title_else_claude_codes_name() {
        let named = parse_note("---\nname: Alpha Note\n---\n\nbody").title;
        assert_eq!(named.as_deref(), Some("Alpha Note"));
        let both = "---\ntitle: The Title\nname: The Name\n---\n";
        assert_eq!(parse_note(both).title.as_deref(), Some("The Title"));
        // Order-independent: a `name` line above `title` does not win by coming first.
        let both = "---\nname: The Name\ntitle: The Title\n---\n";
        assert_eq!(parse_note(both).title.as_deref(), Some("The Title"));
        assert_eq!(parse_note("---\ndescription: just a hook\n---\n\nbody").title, None);
    }

    #[test]
    fn the_graph_has_notes_deduplicated_links_and_ghosts() {
        let g = build_graph(vec![
            file("a.md", "---\ntitle: Alpha\n---\nlinks [[b]] and [[b]] and [[missing]]"),
            file("b.md", "Beta body, links back [[a]]"),
        ]);
        assert_eq!(slugs(&g), ["a", "b", "missing"]);
        let ghost = |slug: &str| g.notes.iter().find(|n| n.slug == slug).unwrap().ghost;
        assert!(ghost("missing") && !ghost("a"));
        assert_eq!(g.links, [link("a", "b"), link("a", "missing"), link("b", "a")]);
        assert_eq!(g.notes.iter().find(|n| n.slug == "b").unwrap().title, "B");
    }

    #[test]
    fn a_link_resolves_by_title_but_never_takes_a_real_slug() {
        let g = build_graph(vec![
            file("node-pty-factory.md", "---\ntitle: Node PTY Factory\n---\nbody"),
            file("a.md", "see [[Node PTY Factory]]"),
        ]);
        assert!(g.notes.iter().all(|n| !n.ghost));
        assert!(g.links.contains(&link("a", "node-pty-factory")));
        let g = build_graph(vec![
            file("overview.md", "---\ntitle: Architecture\n---\nsee [[architecture]]"),
            file("architecture.md", "the real architecture note"),
        ]);
        assert_eq!(slugs(&g), ["architecture", "overview"]);
        assert_eq!(g.links, [link("overview", "architecture")]);
    }

    #[test]
    fn a_second_file_with_a_taken_slug_is_reported_whatever_the_listing_order() {
        let first = || file("My Note", "---\ntitle: First\n---\nfirst body");
        let second = || file("my-note", "---\ntitle: Second\n---\nsecond body");
        for files in [vec![first(), second()], vec![second(), first()]] {
            let g = build_graph(files);
            assert_eq!(g.notes.len(), 1);
            assert_eq!(g.notes[0].title, "First");
            let (kept, dropped) = ("My Note".to_string(), "my-note".to_string());
            assert_eq!(g.collisions, [Collision { slug: "my-note".into(), kept, dropped }]);
        }
        let g = build_graph(vec![file("Größe", "x"), file("Grüße", "y")]);
        assert_eq!((g.notes.len(), g.collisions.len()), (2, 0));
    }

    #[test]
    fn a_name_without_ascii_letters_is_a_note_a_link_reaches() {
        let g = build_graph(vec![
            file("日本語", "---\ntitle: Japanese notes\n---\nbody"),
            file("!!!", "body2"),
            file("ok", "link [[日本語]]"),
        ]);
        assert_eq!((g.notes.len(), g.collisions.len()), (3, 0));
        let jp = g.notes.iter().find(|n| n.title == "Japanese notes").unwrap();
        assert!(!jp.ghost);
        assert_eq!(g.links, [link("ok", &jp.slug)]);
    }

    #[test]
    fn a_folder_reads_into_a_graph_without_its_index() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "alpha.md", "---\ntitle: Alpha\n---\nlinks [[beta]]");
        write(d, "beta.md", "body");
        write(d, "INDEX.md", "- alpha\n- beta");
        write(d, "MEMORY.md", "# Memory Index");
        write(d, "notes.txt", "not a note");
        let g = read_graph_from_dir(d);
        assert_eq!(slugs(&g), ["alpha", "beta"]);
        assert_eq!(g.links, [link("alpha", "beta")]);
        assert!(g.notes.iter().all(|n| n.mtime.is_some()));
        assert_eq!(read_graph_from_dir(&d.join("nope")), Graph::default());
    }

    #[test]
    fn a_note_is_found_by_its_slug_and_never_outside_the_folder() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "alpha.md", "hello");
        write(d, "My Note.md", "body of my note");
        assert_eq!(text_of(d, "alpha"), "hello");
        assert_eq!(text_of(d, "my-note"), "body of my note");
        assert_eq!(note_path_in(d, "my-note"), Some(d.join("My Note.md")));
        assert!(slugs(&read_graph_from_dir(d)).contains(&"my-note"));
        assert_eq!(read_note_from_dir(d, "../secret"), None);
        assert_eq!(note_path_in(d, "..\\..\\evil"), None);
        // The index is not a note, not even under its own slug.
        write(d, "MEMORY.md", "# Memory Index");
        assert_eq!(note_path_in(d, "memory"), None);
    }

    #[test]
    fn search_matches_title_description_tags_and_body_ignoring_case() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "a.md", "---\ntitle: Auth Flow\ntags: [security]\n---\nhow login works");
        write(d, "b.md", "---\ntitle: Unrelated\n---\nsomething else entirely");
        write(d, "d.md", "---\nname: D\ndescription: \"vpn migration notes\"\n---\n\nbody\n");
        write(d, "INDEX.md", "unique-marker-xyz");
        assert_eq!(search_notes_in_dir(d, "AUTH"), ["a"]);
        assert_eq!(search_notes_in_dir(d, "security"), ["a"]);
        assert_eq!(search_notes_in_dir(d, "login works"), ["a"]);
        assert_eq!(search_notes_in_dir(d, "vpn"), ["d"]);
        // The key is not text, only its value.
        assert!(search_notes_in_dir(d, "description").is_empty());
        assert!(search_notes_in_dir(d, "nope").is_empty());
        assert!(search_notes_in_dir(d, "unique-marker-xyz").is_empty());
        assert!(search_notes_in_dir(d, "  ").is_empty());
        assert!(search_notes_in_dir(&d.join("nope"), "x").is_empty());
    }

    #[test]
    fn a_save_keeps_the_real_file_name_and_refuses_what_it_cannot_do() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "My Note.md", "old content");
        assert!(write_note_in_dir(d, "my-note", "new content", stamp_of(d, "my-note")).is_ok());
        assert_eq!(read(d, "My Note.md"), "new content");
        let gone = write_note_in_dir(d, "ghost", "content", Expect::Overwrite);
        assert_eq!(gone, Err(failed("Note no longer exists")));
        write(d, "big.md", "x");
        let big = "x".repeat(MAX_NOTE_BYTES + 1);
        let too_big = write_note_in_dir(d, "big", &big, stamp_of(d, "big"));
        assert_eq!(too_big, Err(failed("Note is too large to save")));
    }

    #[test]
    fn a_save_over_a_newer_version_is_refused_and_writes_nothing() {
        // #541: the panel opens a note, the hook rewrites it, the user types one character and
        // saves. Without the stamp, the hook's whole session of notes was gone.
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "My Note.md", "original body\n");
        let opened = stamp_of(d, "my-note");
        let hook = "THE HOOK WROTE THIS — a whole session of notes\n";
        write(d, "My Note.md", hook);
        let r = write_note_in_dir(d, "my-note", "original body + one typed char\n", opened);
        assert_eq!(r, Err(NoteError::Conflict));
        assert_eq!(read(d, "My Note.md"), hook);
    }

    #[test]
    fn an_honest_save_hands_back_the_stamp_for_the_next_one() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "note.md", "v1");
        let first = stamp_of(d, "note");
        let next = write_note_in_dir(d, "note", "a longer version two", first).unwrap();
        assert_eq!(read(d, "note.md"), "a longer version two");
        assert_eq!(Expect::Version(next), stamp_of(d, "note"));
        assert!(write_note_in_dir(d, "note", "version three!", Expect::Version(next)).is_ok());
        // The previous save's stamp is stale now.
        let again = write_note_in_dir(d, "note", "yet another, longer still", first);
        assert_eq!(again, Err(NoteError::Conflict));
    }

    #[test]
    fn overwrite_is_the_one_value_that_writes_regardless() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "note.md", "original");
        let stale = stamp_of(d, "note");
        write(d, "note.md", "a much longer external rewrite");
        assert_eq!(write_note_in_dir(d, "note", "mine", stale), Err(NoteError::Conflict));
        assert!(write_note_in_dir(d, "note", "mine", Expect::Overwrite).is_ok());
        assert_eq!(read(d, "note.md"), "mine");
        // A deleted note has no name to write to, whatever the save asserts.
        fs::remove_file(d.join("note.md")).unwrap();
        for expect in [stale, Expect::Overwrite] {
            let r = write_note_in_dir(d, "note", "x", expect);
            assert_eq!(r, Err(failed("Note no longer exists")));
        }
        assert!(!d.join("note.md").exists());
    }

    #[test]
    fn the_stamp_holds_for_an_unchanged_note_and_moves_with_a_change() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "note.md", "one");
        let a = stamp_of(d, "note");
        assert_eq!(stamp_of(d, "note"), a);
        write(d, "note.md", "a materially different body");
        assert_ne!(stamp_of(d, "note"), a);
        assert_eq!(read_note_from_dir(d, "nope"), None);
    }

    #[test]
    fn a_reshuffled_collision_conflicts_instead_of_writing_the_other_file() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "my_note.md", "underscore body");
        let stale = stamp_of(d, "my-note");
        write(d, "my-note.md", "dash body, longer than the other one");
        fs::remove_file(d.join("my_note.md")).unwrap();
        assert_eq!(note_path_in(d, "my-note"), Some(d.join("my-note.md")));
        assert_eq!(write_note_in_dir(d, "my-note", "mine", stale), Err(NoteError::Conflict));
        assert_eq!(read(d, "my-note.md"), "dash body, longer than the other one");
    }

    #[test]
    fn a_new_note_gets_claude_codes_keys_and_never_clobbers() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        assert_eq!(create_note_in_dir(d, "new-note", "New Note", ""), Ok(()));
        let g = read_graph_from_dir(d);
        assert_eq!(g.notes.iter().find(|n| n.slug == "new-note").unwrap().title, "New Note");
        assert_eq!(create_note_in_dir(d, "bare", "Bare", ""), Ok(()));
        assert_eq!(read(d, "bare.md"), "---\nname: \"Bare\"\n---\n\n");
        assert_eq!(create_note_in_dir(d, "full", "Full", " one \"line\"\r\n\nabout it "), Ok(()));
        let full = "---\nname: \"Full\"\ndescription: \"one 'line' about it\"\n---\n\n";
        assert_eq!(read(d, "full.md"), full);
        assert_eq!(create_note_in_dir(d, "quoted", "Say \"Hi\" there", ""), Ok(()));
        let g = read_graph_from_dir(d);
        assert_eq!(g.notes.iter().find(|n| n.slug == "quoted").unwrap().title, "Say 'Hi' there");
        assert_eq!(create_note_in_dir(d, "untitled", " \n ", ""), Ok(()));
        assert_eq!(read(d, "untitled.md"), "---\nname: \"untitled\"\n---\n\n");

        write(d, "taken.md", "original");
        let taken = create_note_in_dir(d, "taken", "Taken", "");
        assert_eq!(taken, Err(failed("A note with that name already exists")));
        assert_eq!(read(d, "taken.md"), "original");
        let reserved = create_note_in_dir(d, "memory", "Memory", "");
        assert_eq!(reserved, Err(failed("That name is reserved for the index")));
        let not_a_slug = create_note_in_dir(d, "Not Normalized", "x", "");
        assert_eq!(not_a_slug, Err(failed("Invalid note name")));
        // On Windows `com1.md` is a device, never a file.
        let device = create_note_in_dir(d, "com1", "Com1", "");
        assert_eq!(device.is_err(), cfg!(windows), "{device:?}");
        let big = "x".repeat(MAX_NOTE_BYTES + 1);
        let too_big = create_note_in_dir(d, "big-title", &big, "");
        assert_eq!(too_big, Err(failed("Note is too large to save")));

        let fresh = d.join("brand-new-bucket");
        assert_eq!(create_note_in_dir(&fresh, "first-note", "First Note", ""), Ok(()));
        assert!(fresh.join("first-note.md").exists());
    }

    #[test]
    fn delete_finds_the_note_like_a_read_and_stays_in_the_folder() {
        let dir = TempDir::new().unwrap();
        let vault = dir.path().join("vault");
        fs::create_dir(&vault).unwrap();
        write(&vault, "My Note.md", "body");
        write(&vault, "keep.md", "---\ntitle: Keep\n---\n");
        write(dir.path(), "outside-secret.md", "not a note in this folder");
        assert_eq!(delete_note_in_dir(&vault, "my-note"), Ok(()));
        assert!(!vault.join("My Note.md").exists());
        assert!(delete_note_in_dir(&vault, "ghost").is_err());
        let escapes = ["../outside-secret", "..\\outside-secret", "../../etc/passwd"];
        for bad in escapes.into_iter().chain(["/etc/passwd", ".."]) {
            assert!(delete_note_in_dir(&vault, bad).is_err(), "{bad}");
        }
        assert!(dir.path().join("outside-secret.md").exists());
        assert_eq!(slugs(&read_graph_from_dir(&vault)), ["keep"]);
    }

    #[test]
    fn resolver_graph_save_and_search_agree_on_a_collision() {
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "my_note.md", "---\ntitle: Kept\n---\nunderscore content");
        write(d, "my-note.md", "---\ntitle: Dash\n---\ndash content UNIQUEMARKER");
        write(d, "my.note.md", "---\ntitle: Dot\n---\ndot content");
        let g = read_graph_from_dir(d);
        assert_eq!(g.notes.iter().find(|n| n.slug == "my-note").unwrap().title, "Kept");
        assert_eq!(g.collisions.len(), 2);
        assert_eq!(note_path_in(d, "my-note"), Some(d.join("my_note.md")));
        assert!(text_of(d, "my-note").contains("underscore content"));
        // A hit only in a shadowed duplicate is no hit for the note the user can open.
        assert!(search_notes_in_dir(d, "UNIQUEMARKER").is_empty());
        assert_eq!(search_notes_in_dir(d, "underscore"), ["my-note"]);
        assert!(write_note_in_dir(d, "my-note", "EDITED", stamp_of(d, "my-note")).is_ok());
        assert_eq!(read(d, "my_note.md"), "EDITED");
        assert_eq!(read(d, "my-note.md"), "---\ntitle: Dash\n---\ndash content UNIQUEMARKER");
    }

    #[test]
    fn a_double_extension_is_stripped_once_everywhere() {
        // #519: the graph's id must lead back to the real file.
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "notes.md.md", "---\ntitle: Double Ext\n---\nbody");
        let g = read_graph_from_dir(d);
        let note = g.notes.iter().find(|n| n.title == "Double Ext").unwrap();
        assert_eq!(note_path_in(d, &note.slug), Some(d.join("notes.md.md")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_note_is_skipped_and_never_followed() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "real.md", "real body");
        write(d, "secret.txt", "SECRET");
        symlink(d.join("secret.txt"), d.join("link.md")).unwrap();
        assert_eq!(slugs(&read_graph_from_dir(d)), ["real"]);
        assert_eq!(read_note_from_dir(d, "link"), None);
        assert_eq!(note_path_in(d, "link"), None);
        // A symlink that sorts first does not hide the real note of its slug (#154).
        write(d, "a-note.md", "---\ntitle: Real\n---\ncontains FINDME");
        symlink(d.join("secret.txt"), d.join("a note.md")).unwrap();
        assert_eq!(note_path_in(d, "a-note"), Some(d.join("a-note.md")));
        assert!(text_of(d, "a-note").contains("FINDME"));
        assert_eq!(search_notes_in_dir(d, "FINDME"), ["a-note"]);
        assert!(slugs(&read_graph_from_dir(d)).contains(&"a-note"));
    }

    #[cfg(unix)]
    #[test]
    fn a_save_does_not_follow_a_symlink_swapped_in() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let d = dir.path();
        write(d, "secret.txt", "SECRET");
        write(d, "note.md", "body");
        let path = note_path_in(d, "note").unwrap();
        fs::remove_file(&path).unwrap();
        symlink(d.join("secret.txt"), &path).unwrap();
        assert!(open_for_save(&path).is_err());
        assert_eq!(read(d, "secret.txt"), "SECRET");
    }
}
