//! Claude Code's own memory notes, across every profile. Claude Code keeps them in
//! `<profile>/projects/<mangled cwd>/memory/*.md`, with `MEMORY.md` as the index it loads at a
//! session start. Trunkr owns the profiles (System and every Claude account), so it alone can
//! show them side by side and move or copy a note between them. The notes themselves are
//! [`crate::notes`].
//!
//! A bucket (profile × project) is addressed by a [`BucketRef`], never by a path:
//! [`memory_dir_for`] is the one place a ref becomes a folder. The mangling of a cwd into a project
//! name is Claude Code's convention, not ours, and is used for the active pane's bucket only, where
//! a mismatch shows nothing rather than something wrong. The bucket list reads what is on disk.

use crate::accounts::profile_dir;
use crate::notes::{
    NoteError, create_note_in_dir, delete_note_in_dir, failed, has_suffix_ci, io_failed,
    is_note_file, is_slug, locale_compare, names, note_path_in, read_lossy, slug_refusal, unquote,
};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;
use trunkr_config::atomic::write_atomic;
use trunkr_config::format::parse;
use trunkr_core::folder_move::Past;
use trunkr_core::js::js_space;
use trunkr_core::memory_index::index_line_matches;

pub mod sync;

/// A bucket's index: Claude Code maintains it, the panel lists it, it is never a note.
pub const MEMORY_INDEX: &str = "MEMORY.md";

/// How much of a session transcript is read for the project's real cwd: it rides on the first
/// lines, and a transcript can run to megabytes.
const JSONL_PREFIX_BYTES: u64 = 64 * 1024;

/// A profile Trunkr looks across, with its Claude folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// `default` for System, else the account's id.
    pub id: String,
    pub label: String,
    pub root: PathBuf,
}

/// The profiles to look across: System first, in `system_dir`, then every Claude account in config
/// order under its name. ONE rule, for memory and usage alike. `system_dir` is the caller's, which
/// refuses an inherited `CLAUDE_CONFIG_DIR` inside `claude-profiles/`. An account whose id cannot
/// be a folder is left out, and so is one called `default`: that ref is System's.
pub fn memory_profiles(accounts: &[Value], system_dir: &Path, trunkr_home: &Path) -> Vec<Profile> {
    let label = trunkr_core::own_login::OWN_LOGIN.into();
    let system = Profile { id: "default".into(), label, root: system_dir.to_path_buf() };
    let account = |a: &Value| {
        let id = a.get("id").and_then(Value::as_str).filter(|id| *id != "default")?;
        let label = a.get("name").and_then(Value::as_str).unwrap_or_default();
        Some(Profile { id: id.into(), label: label.into(), root: profile_dir(trunkr_home, id)? })
    };
    std::iter::once(system).chain(accounts.iter().filter_map(account)).collect()
}

/// One profile's memory for one project; `project` is the folder name under `projects/`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BucketRef {
    pub profile: String,
    pub project: String,
}

/// Whether `name` can be a project folder: exactly what the mangling emits (letters, digits,
/// `-`). Matching the producer is what keeps `..` out; a dot here would let it back in. The list
/// uses the same rule, so it never shows a bucket that refuses to open.
fn is_project_dir(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The memory folder of a bucket, `<profile>/projects/<project>/memory`. Refuses a profile that is
/// not in `profiles` and a project name the mangling cannot produce. The one-segment check after
/// the charset is redundant with it today, and stays for the day the charset is widened.
pub fn memory_dir_for(r: &BucketRef, profiles: &[Profile]) -> Result<PathBuf, &'static str> {
    let profile = profiles.iter().find(|p| p.id == r.profile).ok_or("Unknown memory profile")?;
    let mut parts = Path::new(&r.project).components();
    let one_segment = matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None));
    if !is_project_dir(&r.project) || !one_segment {
        return Err("Invalid project directory");
    }
    Ok(profile.root.join("projects").join(&r.project).join("memory"))
}

/// Claude Code's project folder name for a cwd: every UTF-16 unit that is not an ASCII letter or
/// digit becomes `-`. Case stays, runs are NOT collapsed (`a - b` is `a---b`), and a trailing
/// separator is dropped first so a folder with and without one is one bucket.
pub fn mangle_project_dir(cwd: &str) -> String {
    let trimmed = cwd.trim_matches(js_space).trim_end_matches(['/', '\\']);
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// Whether Claude Code keeps what was said in `cwd` in the project folder `project`.
fn belongs(cwd: &str, project: &str) -> bool {
    mangle_project_dir(cwd) == project
}

/// The first `"cwd":"…"` value in the start of a session transcript. Searched, not parsed: the
/// start is cut off mid-line, which a JSON parser would refuse as a whole. Display only.
pub fn extract_cwd(jsonl_prefix: &str) -> Option<String> {
    let mut rest = jsonl_prefix;
    while let Some(i) = rest.find("\"cwd\"") {
        rest = &rest[i + 5..];
        if let Some(token) = string_token(rest) {
            return parse(token).ok()?.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        }
    }
    None
}

/// The JSON string after `\s*:\s*` at the start of `s`, quotes included.
fn string_token(s: &str) -> Option<&str> {
    let s = s.trim_start_matches(js_space).strip_prefix(':')?.trim_start_matches(js_space);
    let mut chars = s.strip_prefix('"')?.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            // `i` counts from after the opening quote.
            '"' => return Some(&s[..i + 2]),
            '\\' => match chars.next() {
                Some((_, '\n' | '\r' | '\u{2028}' | '\u{2029}')) | None => return None,
                Some(_) => {}
            },
            _ => {}
        }
    }
    None
}

/// The lines as `split(/\r?\n/)` gives them.
fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// The index without the row naming `file_name`; unchanged when no row does.
pub fn remove_index_entry(index_md: &str, file_name: &str) -> String {
    let all = lines(index_md);
    let kept: Vec<&str> =
        all.iter().copied().filter(|l| !index_line_matches(l, file_name)).collect();
    if kept.len() == all.len() { index_md.to_string() } else { kept.join("\n") }
}

/// The index with a row for `file_name` appended (`- [Title](file.md) — hook`); unchanged when it
/// is listed already, so a repeated move adds no duplicate. An empty index gets the heading too.
pub fn add_index_entry(index_md: &str, file_name: &str, title: &str, hook: &str) -> String {
    if lines(index_md).iter().any(|l| index_line_matches(l, file_name)) {
        return index_md.to_string();
    }
    let hook = if hook.is_empty() { String::new() } else { format!(" — {hook}") };
    append_row(index_md, &format!("- [{title}]({file_name}){hook}"))
}

/// The index with `row` after its last line, in the index's own line end; an empty index gets the
/// heading too.
fn append_row(index_md: &str, row: &str) -> String {
    if index_md.trim_matches(js_space).is_empty() {
        return format!("# Memory Index\n\n{row}\n");
    }
    let nl = if index_md.contains("\r\n") { "\r\n" } else { "\n" };
    format!("{}{nl}{row}{nl}", index_md.trim_end_matches(js_space))
}

/// One bucket on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Bucket {
    pub id: BucketRef,
    pub profile_label: String,
    /// The real project folder, from the newest session transcript; `None` when none was readable.
    pub cwd: Option<String>,
    pub note_count: usize,
    /// The newest note's modification time; `None` when none could be read.
    pub newest: Option<SystemTime>,
}

/// The newest session transcript's cwd in a project folder; `None` when there is none to read.
/// Display only: nothing is decided from it. Usage asks the same question and must use this.
pub fn recover_cwd(project_dir: &Path) -> Option<String> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for name in names(project_dir)?.into_iter().filter(|n| has_suffix_ci(n, ".jsonl")) {
        let path = project_dir.join(name);
        let Some(modified) = fs::metadata(&path).ok().and_then(|m| m.modified().ok()) else {
            continue;
        };
        // Strictly newer: of two with one time, the first listed stays.
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    extract_cwd(&read_prefix(&newest?.1, JSONL_PREFIX_BYTES))
}

/// At most `max` bytes from the start of a file, as text; empty on any error.
fn read_prefix(path: &Path, max: u64) -> String {
    let mut buf = Vec::new();
    match File::open(path).and_then(|f| f.take(max).read_to_end(&mut buf)) {
        Ok(_) => String::from_utf8_lossy(&buf).into_owned(),
        Err(_) => String::new(),
    }
}

/// Every bucket on disk with at least one note, across all profiles, including projects no pane
/// is open on: that view is what this module is for. A folder name the mangling cannot produce is
/// left out rather than listed and refused when opened. Newest first, then by project name.
/// `past`: a transcript names a folder that was renamed since by its old name.
pub fn list_memory_buckets(profiles: &[Profile], past: &Past) -> Vec<Bucket> {
    let mut out = Vec::new();
    for p in profiles {
        let projects_root = p.root.join("projects");
        let Some(projects) = names(&projects_root) else { continue };
        for project in projects.into_iter().filter(|n| is_project_dir(n)) {
            let project_dir = projects_root.join(&project);
            let memory = project_dir.join("memory");
            let Some(listed) = names(&memory) else { continue };
            let notes: Vec<String> = listed.into_iter().filter(|n| is_note_file(n)).collect();
            if notes.is_empty() {
                continue;
            }
            let modified = |n: &String| fs::metadata(memory.join(n)).ok()?.modified().ok();
            let cwd = recover_cwd(&project_dir).map(|was| {
                let now = past.now(&was, 0);
                if !belongs(&was, &project) && belongs(&now, &project) { now } else { was }
            });
            out.push(Bucket {
                id: BucketRef { profile: p.id.clone(), project },
                profile_label: p.label.clone(),
                cwd,
                note_count: notes.len(),
                newest: notes.iter().filter_map(modified).max(),
            });
        }
    }
    let by_name = |a: &Bucket, b: &Bucket| locale_compare(&a.id.project, &b.id.project);
    out.sort_by(|a, b| b.newest.cmp(&a.newest).then_with(|| by_name(a, b)));
    out
}

/// One bucket as a menu row: the folder's own name first, then the folder it sits in,
/// `~`-shortened under the home folder, which tells two folders of one name apart. Without a cwd
/// both are the mangled name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketRow {
    pub id: BucketRef,
    pub name: String,
    pub parent: String,
    pub full: String,
    pub note_count: usize,
}

/// One account's rows, in the order the buckets came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketGroup {
    pub profile_label: String,
    pub rows: Vec<BucketRow>,
}

/// The buckets grouped by profile id, so two accounts with one label stay apart.
pub fn group_buckets(buckets: &[Bucket], home: Option<&str>) -> Vec<BucketGroup> {
    let mut groups: Vec<(&str, BucketGroup)> = Vec::new();
    for b in buckets {
        let i = match groups.iter().position(|(id, _)| *id == b.id.profile) {
            Some(i) => i,
            None => {
                let group = BucketGroup { profile_label: b.profile_label.clone(), rows: vec![] };
                groups.push((b.id.profile.as_str(), group));
                groups.len() - 1
            }
        };
        groups[i].1.rows.push(bucket_row(b, home));
    }
    groups.into_iter().map(|(_, g)| g).collect()
}

fn bucket_row(b: &Bucket, home: Option<&str>) -> BucketRow {
    let row = |name: &str, parent: String, full: &str| BucketRow {
        id: b.id.clone(),
        name: name.into(),
        parent,
        full: full.into(),
        note_count: b.note_count,
    };
    let Some(full) = b.cwd.as_deref() else {
        return row(&b.id.project, String::new(), &b.id.project);
    };
    let trimmed = full.trim_end_matches(['/', '\\']);
    if home.is_some_and(|h| path_key(trimmed) == path_key(h)) {
        return row("~", String::new(), full);
    }
    let cut = trimmed.rfind(['/', '\\']);
    let name = cut.map_or(trimmed, |i| &trimmed[i + 1..]);
    let parent = match cut {
        Some(0) => tildify("/", home),
        Some(i) => tildify(&trimmed[..i], home),
        None => String::new(),
    };
    row(if name.is_empty() { full } else { name }, parent, full)
}

/// A path's form for comparing, never for showing: one `/` between segments, none at the end, and
/// case folded for a drive-letter path only (Windows paths ignore case, POSIX ones do not).
fn path_key(p: &str) -> String {
    let mut key = String::with_capacity(p.len());
    for c in p.chars().map(|c| if c == '\\' { '/' } else { c }) {
        if c != '/' || !key.ends_with('/') {
            key.push(c);
        }
    }
    let key = key.trim_end_matches('/');
    let b = key.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if drive { key.to_lowercase() } else { key.to_string() }
}

/// `dir` with the home folder as `~`, the rest in the path's own spelling. The `/` in the prefix
/// test keeps `C:\Users\meyer` from counting as inside `C:\Users\me`.
// shortcut: cut at the home's length in bytes, so a home spelled with doubled separators (or a
// case fold that changes the length) keeps the full path: it loses the `~`, never shows a wrong
// one.
pub fn tildify(dir: &str, home: Option<&str>) -> String {
    let Some(home) = home else { return dir.to_string() };
    let (d, h) = (path_key(dir), path_key(home));
    if d == h {
        return "~".into();
    }
    let rest = dir.get(home.trim_end_matches(['/', '\\']).len()..);
    match rest {
        Some(rest) if d.starts_with(&format!("{h}/")) => format!("~{rest}"),
        _ => dir.to_string(),
    }
}

/// A note's frontmatter as the index-row reader sees it, where the closing `---` must end its line
/// (`/^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/`).
fn row_frontmatter(md: &str) -> Option<&str> {
    let start = md.strip_prefix("---\n").or_else(|| md.strip_prefix("---\r\n"))?;
    let mut from = 0;
    while let Some(i) = start[from..].find("\n---").map(|i| i + from) {
        let after = &start[i + 4..];
        if after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n") {
            let front = &start[..i];
            return Some(front.strip_suffix('\r').unwrap_or(front));
        }
        from = i + 1;
    }
    None
}

/// `s` after the ASCII `prefix`, ignoring ASCII case.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

/// JavaScript's line terminators: where `.` stops and a multiline `^` starts.
const LINE_ENDS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// `/^\s*<key>:\s*(.+)$/mi` over the frontmatter. `\s*` crosses line ends, so `name:` with nothing
/// after it takes the next line's text.
fn front_value<'a>(front: &'a str, key: &str) -> Option<&'a str> {
    let starts = std::iter::once(0).chain(front.match_indices(LINE_ENDS).map(|(i, m)| i + m.len()));
    for start in starts {
        let line = front[start..].trim_start_matches(js_space);
        let Some(tail) = strip_prefix_ci(line, key).and_then(|t| t.strip_prefix(':')) else {
            continue;
        };
        let value = tail.trim_start_matches(js_space);
        if !value.is_empty() {
            return Some(&value[..value.find(LINE_ENDS).unwrap_or(value.len())]);
        }
        // Only whitespace to the end: `.+` backs into it when any of it is not a line end.
        if tail.chars().any(|c| !LINE_ENDS.contains(&c)) {
            return Some("");
        }
    }
    None
}

/// A note's title and hook for its index row: Claude Code's `name:` and `description:`, else the
/// slug and no hook, so a note without frontmatter is still listed.
fn index_row_fields(md: &str, slug: &str) -> (String, String) {
    let front = row_frontmatter(md).unwrap_or_default();
    let field = |key| front_value(front, key).map(|v| unquote(v).to_string());
    (field("name").unwrap_or_else(|| slug.to_string()), field("description").unwrap_or_default())
}

/// `MEMORY.md`, empty when there is none yet. `None` when it cannot be read: an index built from
/// nothing would replace every row of the real one.
fn read_index(dir: &Path) -> Option<String> {
    match read_lossy(&dir.join(MEMORY_INDEX)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Some(String::new()),
        read => read.ok(),
    }
}

/// Best effort: the note landed either way, and Claude Code re-derives the index.
// shortcut: a read-modify-write, so a Claude session rewriting MEMORY.md in the same instant can
// lose rows (never a note). Take a file stamp around it if that is ever seen.
fn write_index(dir: &Path, index: &str) {
    let _ = write_atomic(&dir.join(MEMORY_INDEX), index.as_bytes());
}

/// Moves (or copies) the note `slug` between buckets, its index row with it: otherwise the source
/// keeps a dangling link and the target never lists the note. The target is written FIRST, and
/// atomically, and the source removed only after that, so a failure leaves the note where it was.
/// Never overwrites: a slug taken in the target is a [`NoteError::Collision`].
pub fn move_memory_note(
    from: &BucketRef,
    to: &BucketRef,
    slug: &str,
    copy: bool,
    profiles: &[Profile],
) -> Result<(), NoteError> {
    let from_dir = memory_dir_for(from, profiles).map_err(failed)?;
    let to_dir = memory_dir_for(to, profiles).map_err(failed)?;
    if from_dir == to_dir {
        return Err(failed("Source and target are the same"));
    }
    // Defence in depth, redundant today: the slug becomes `<slug>.md` in the target below, but the
    // source was found by scanning, so a slug that is no slug never got that far anyway.
    if !is_slug(slug) {
        return Err(failed("Invalid note name"));
    }
    // `memory_.md` is a note with the slug `memory`: written as `memory.md` it would replace the
    // target's `MEMORY.md` on a case-insensitive disk, and never be listed again on Linux.
    if let Some(why) = slug_refusal(slug) {
        return Err(failed(why));
    }
    let src = note_path_in(&from_dir, slug).ok_or_else(|| failed("Note no longer exists"))?;
    if note_path_in(&to_dir, slug).is_some() {
        return Err(NoteError::Collision);
    }
    // The bytes as they are: a note that is not UTF-8 arrives unchanged.
    let bytes = fs::read(&src).map_err(io_failed)?;
    // The target is named for the slug, but the source row names the file as it is on disk
    // (`My Note.md` for `my-note`): each side by its own name.
    let file_name = format!("{slug}.md");
    fs::create_dir_all(&to_dir)
        .and_then(|()| write_atomic(&to_dir.join(&file_name), &bytes))
        .map_err(io_failed)?;
    let (title, hook) = index_row_fields(&String::from_utf8_lossy(&bytes), slug);
    if let Some(index) = read_index(&to_dir) {
        write_index(&to_dir, &add_index_entry(&index, &file_name, &title, &hook));
    }
    if !copy {
        fs::remove_file(&src).map_err(io_failed)?;
        let index = read_index(&from_dir).unwrap_or_default();
        let src_name = src.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !index.is_empty() {
            write_index(&from_dir, &remove_index_entry(&index, src_name));
        }
    }
    Ok(())
}

/// Creates a note in a bucket AND lists it in `MEMORY.md` (#665): Claude Code loads only the index
/// at a session start, so an unlisted note is invisible to its recall. The row is read back from
/// the note just written, so index and file cannot disagree.
pub fn create_memory_note(
    r: &BucketRef,
    slug: &str,
    title: &str,
    description: &str,
    profiles: &[Profile],
) -> Result<(), NoteError> {
    let dir = memory_dir_for(r, profiles).map_err(failed)?;
    create_note_in_dir(&dir, slug, title, description)?;
    let (title, hook) = match note_path_in(&dir, slug).map(|p| read_lossy(&p)) {
        Some(Ok(md)) => index_row_fields(&md, slug),
        // A read-back that fails does not turn a note that landed into an error.
        Some(Err(_)) => return Ok(()),
        None => (slug.to_string(), String::new()),
    };
    if let Some(index) = read_index(&dir) {
        write_index(&dir, &add_index_entry(&index, &format!("{slug}.md"), &title, &hook));
    }
    Ok(())
}

/// Deletes a note from a bucket AND its `MEMORY.md` row (#665), matched by the note's real file
/// name, resolved before the delete.
pub fn delete_memory_note(
    r: &BucketRef,
    slug: &str,
    profiles: &[Profile],
) -> Result<(), NoteError> {
    let dir = memory_dir_for(r, profiles).map_err(failed)?;
    let src = note_path_in(&dir, slug);
    delete_note_in_dir(&dir, slug)?;
    let index = read_index(&dir).unwrap_or_default();
    let src_name = src.as_deref().and_then(Path::file_name).and_then(|n| n.to_str());
    if let Some(name) = src_name.filter(|_| !index.is_empty()) {
        write_index(&dir, &remove_index_entry(&index, name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::{read_graph_from_dir, write_note_in_dir};
    use serde_json::json;
    use tempfile::TempDir;
    use trunkr_core::folder_move::Moves;

    #[test]
    fn an_unreadable_index_is_no_empty_index() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(read_index(tmp.path()).as_deref(), Some(""));
        // A folder in its place fails to read on every platform, as a locked file does.
        fs::create_dir(tmp.path().join(MEMORY_INDEX)).unwrap();
        assert_eq!(read_index(tmp.path()), None);
    }

    /// A home with a System profile in `dot-claude` and the login account `acct-1`.
    struct Fixture {
        home: TempDir,
        profiles: Vec<Profile>,
    }

    impl Fixture {
        fn new() -> Fixture {
            let home = TempDir::new().unwrap();
            let accounts = [json!({"id": "acct-1", "name": "Work", "kind": "login"})];
            let profiles = memory_profiles(&accounts, &home.path().join("dot-claude"), home.path());
            Fixture { home, profiles }
        }

        fn system(&self, project: &str) -> PathBuf {
            self.home.path().join("dot-claude").join("projects").join(project).join("memory")
        }

        fn account(&self, project: &str) -> PathBuf {
            let profile = self.home.path().join("claude-profiles").join("acct-1");
            profile.join("projects").join(project).join("memory")
        }

        fn buckets(&self) -> Vec<Bucket> {
            list_memory_buckets(&self.profiles, &Past::default())
        }
    }

    fn bucket(profile: &str, project: &str) -> BucketRef {
        BucketRef { profile: profile.into(), project: project.into() }
    }

    fn seed(dir: &Path, name: &str, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), body).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    #[test]
    fn system_comes_first_then_every_account_under_its_name() {
        let (sys, home) = (Path::new("sys"), Path::new("h"));
        let only = memory_profiles(&[], sys, home);
        let system = Profile {
            id: "default".into(),
            label: trunkr_core::own_login::OWN_LOGIN.into(),
            root: sys.into(),
        };
        assert_eq!(only, [system]);
        let accounts = [
            json!({"id": "acc-2", "name": "Work", "kind": "login"}),
            json!({"id": "acc-1", "name": "Key", "kind": "api-key", "apiKeyEnc": "secret"}),
            json!({"id": "../..", "name": "Bad"}),
            json!({"id": "default", "name": "Shadow"}),
        ];
        let profiles = memory_profiles(&accounts, sys, home);
        let ids: Vec<(&str, &str)> =
            profiles.iter().map(|p| (p.id.as_str(), p.label.as_str())).collect();
        assert_eq!(
            ids,
            [("default", trunkr_core::own_login::OWN_LOGIN), ("acc-2", "Work"), ("acc-1", "Key")]
        );
        assert_eq!(profiles[1].root, home.join("claude-profiles").join("acc-2"));
    }

    #[test]
    fn a_bucket_resolves_under_its_profile_and_nowhere_else() {
        let f = Fixture::new();
        assert_eq!(memory_dir_for(&bucket("default", "C--x"), &f.profiles), Ok(f.system("C--x")));
        let dir = memory_dir_for(&bucket("acct-1", "C--x"), &f.profiles).unwrap();
        assert_eq!(dir, f.account("C--x"));
        assert!(dir.starts_with(f.home.path().join("claude-profiles").join("acct-1")));
        // Both halves of the ref are guarded; each check alone would mask the other in a test.
        let unknown = memory_dir_for(&bucket("acct-nope", "C--x"), &f.profiles);
        assert_eq!(unknown, Err("Unknown memory profile"));
        for project in ["a/b", "", "..", "../..", "has.dot", "has_underscore", "C:"] {
            let r = memory_dir_for(&bucket("default", project), &f.profiles);
            assert_eq!(r, Err("Invalid project directory"), "{project}");
        }
    }

    #[test]
    fn buckets_are_found_across_profiles_and_count_notes_only() {
        let f = Fixture::new();
        seed(&f.system("C--a"), "one.md", "# one");
        seed(&f.system("C--a"), "two.md", "# two");
        seed(&f.system("C--a"), "MEMORY.md", "# Memory Index");
        seed(&f.account("C--a"), "three.md", "# three");
        fs::create_dir_all(f.home.path().join("dot-claude/projects/C--empty")).unwrap();
        seed(&f.system("C--only-index"), "MEMORY.md", "# Memory Index");
        let buckets = f.buckets();
        assert_eq!(buckets.len(), 2);
        let count = |profile: &str| buckets.iter().find(|b| b.id.profile == profile).unwrap();
        assert_eq!(count("default").note_count, 2);
        assert_eq!(count("acct-1").note_count, 1);
        assert_eq!(count("default").id.project, "C--a");
        assert_eq!(count("acct-1").profile_label, "Work");
        assert!(count("default").newest.is_some());
    }

    #[test]
    fn nothing_on_disk_is_no_bucket() {
        assert!(Fixture::new().buckets().is_empty());
    }

    #[test]
    fn the_real_cwd_comes_from_the_newest_transcript() {
        let f = Fixture::new();
        seed(&f.system("C--Users-x-Repo"), "one.md", "# one");
        let project = f.home.path().join("dot-claude/projects/C--Users-x-Repo");
        assert_eq!(f.buckets()[0].cwd, None);
        let line = "{\"cwd\":\"C:\\\\Users\\\\x\\\\Repo\",\"type\":\"user\"}\n";
        fs::write(project.join("sess.jsonl"), line).unwrap();
        assert_eq!(f.buckets()[0].cwd.as_deref(), Some("C:\\Users\\x\\Repo"));
    }

    #[test]
    fn the_notes_of_a_renamed_folder_are_shown_by_its_new_name() {
        let f = Fixture::new();
        let line = |folder: &str| format!("{}\n", json!({"cwd": folder, "type": "user"}));
        // Moved along with its folder, and one of an earlier folder of the same name.
        for (project, folder) in [("C--src-Store", r"C:\src\Shop"), ("C--src-Shop", r"C:\src\Shop")]
        {
            seed(&f.system(project), "one.md", "# one");
            let dir = f.system(project).parent().unwrap().to_owned();
            fs::write(dir.join("sess.jsonl"), line(folder)).unwrap();
        }
        let mut config = serde_json::Map::new();
        Past::note(&mut config, &Moves::rename(r"C:\src\Shop", "Store", false, true), 5);
        let buckets = list_memory_buckets(&f.profiles, &Past::load(&config, true));
        let cwd = |project: &str| {
            buckets.iter().find(|b| b.id.project == project).unwrap().cwd.clone().unwrap()
        };
        assert_eq!(cwd("C--src-Store"), r"C:\src\Store");
        assert_eq!(cwd("C--src-Shop"), r"C:\src\Shop");
    }

    #[test]
    fn every_listed_bucket_opens_and_no_refused_one_is_listed() {
        let f = Fixture::new();
        for name in ["C--a", "C--Users-x-Repo", "has_underscore", "has.dot", "ok-123"] {
            seed(&f.system(name), "one.md", "# one");
        }
        let buckets = f.buckets();
        let mut listed: Vec<&str> = buckets.iter().map(|b| b.id.project.as_str()).collect();
        listed.sort();
        assert_eq!(listed, ["C--Users-x-Repo", "C--a", "ok-123"]);
        for b in &buckets {
            let opened = memory_dir_for(&b.id, &f.profiles);
            assert!(opened.is_ok(), "listed {} but cannot open it", b.id.project);
        }
    }

    #[test]
    fn a_move_carries_the_file_and_both_index_rows() {
        let f = Fixture::new();
        // `Alpha` capitalised: the target row must come from the note's own `name:`, not the slug.
        seed(&f.system("C--a"), "alpha.md", "---\nname: Alpha\n---\n\nbody");
        seed(&f.system("C--a"), "MEMORY.md", "# Memory Index\n\n- [Alpha](alpha.md) — hook\n");
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        assert_eq!(move_memory_note(&from, &to, "alpha", false, &f.profiles), Ok(()));
        assert!(read(&f.account("C--a"), "alpha.md").contains("body"));
        assert!(!f.system("C--a").join("alpha.md").exists());
        assert!(!read(&f.system("C--a"), "MEMORY.md").contains("alpha.md"));
        assert!(read(&f.account("C--a"), "MEMORY.md").contains("- [Alpha](alpha.md)"));
    }

    #[test]
    fn a_copy_leaves_the_source_file_and_its_row() {
        let f = Fixture::new();
        seed(&f.system("C--a"), "alpha.md", "---\nname: Alpha\ndescription: the hook\n---\n");
        seed(&f.system("C--a"), "MEMORY.md", "# Memory Index\n\n- [Alpha](alpha.md) — hook\n");
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        assert_eq!(move_memory_note(&from, &to, "alpha", true, &f.profiles), Ok(()));
        assert!(f.system("C--a").join("alpha.md").exists());
        assert!(read(&f.system("C--a"), "MEMORY.md").contains("alpha.md"));
        assert!(read(&f.account("C--a"), "MEMORY.md").contains("- [Alpha](alpha.md) — the hook"));
    }

    #[test]
    fn a_move_refuses_what_it_cannot_do_and_touches_nothing() {
        let f = Fixture::new();
        seed(&f.system("C--a"), "alpha.md", "---\nname: Alpha\n---\n\nbody");
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        let mv = |from: &BucketRef, to: &BucketRef, slug: &str| {
            move_memory_note(from, to, slug, false, &f.profiles)
        };
        seed(&f.account("C--a"), "alpha.md", "PRECIOUS");
        assert_eq!(mv(&from, &to, "alpha"), Err(NoteError::Collision));
        assert_eq!(read(&f.account("C--a"), "alpha.md"), "PRECIOUS");
        fs::remove_file(f.account("C--a").join("alpha.md")).unwrap();
        assert_eq!(mv(&from, &from, "alpha"), Err(failed("Source and target are the same")));
        assert_eq!(mv(&from, &to, "nope"), Err(failed("Note no longer exists")));
        let bad = bucket("default", "..");
        assert_eq!(mv(&from, &bad, "alpha"), Err(failed("Invalid project directory")));
        // The slug is refused at this sink itself, not further down by the lookup.
        for slug in ["../escape", "a/b", "..", "", "Alpha", "a.b"] {
            assert_eq!(mv(&from, &to, slug), Err(failed("Invalid note name")), "{slug}");
        }
        assert!(f.system("C--a").join("alpha.md").exists());
    }

    /// #168: `memory_.md` is a note whose slug is `memory`. Moved, it would be written as
    /// `memory.md`: on a case-insensitive disk that replaces the target's `MEMORY.md`.
    #[test]
    fn a_note_named_like_the_index_never_becomes_the_index() {
        let f = Fixture::new();
        let src = f.system("C--a");
        seed(&src, "memory_.md", "---\nname: Old\n---\n\nbody");
        let index = "# Memory Index\n\n- [Beta](beta.md) — hook\n";
        seed(&f.account("C--a"), "MEMORY.md", index);
        assert_eq!(note_path_in(&src, "memory"), Some(src.join("memory_.md")));
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        for copy in [false, true] {
            let refused = move_memory_note(&from, &to, "memory", copy, &f.profiles);
            assert_eq!(refused, Err(failed("That name is reserved for the index")));
        }
        assert!(src.join("memory_.md").exists());
        assert_eq!(read(&f.account("C--a"), "MEMORY.md"), index);
    }

    #[test]
    fn a_failed_target_write_keeps_the_note() {
        let f = Fixture::new();
        seed(&f.system("C--a"), "alpha.md", "body");
        // A file where the target's project folder must go: creating the folder fails.
        let projects = f.home.path().join("claude-profiles/acct-1/projects");
        seed(&projects, "C--a", "not a dir");
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        assert!(move_memory_note(&from, &to, "alpha", false, &f.profiles).is_err());
        assert!(f.system("C--a").join("alpha.md").exists());
    }

    #[test]
    fn a_move_strips_the_source_row_by_the_real_file_name() {
        let f = Fixture::new();
        seed(&f.system("C--a"), "My Note.md", "---\nname: My Note\n---\n\nbody");
        seed(&f.system("C--a"), "MEMORY.md", "# Memory Index\n\n- [My Note](My Note.md) — hook\n");
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        assert_eq!(move_memory_note(&from, &to, "my-note", false, &f.profiles), Ok(()));
        assert!(!read(&f.system("C--a"), "MEMORY.md").contains("My Note.md"));
        assert!(read(&f.account("C--a"), "MEMORY.md").contains("- [My Note](my-note.md)\n"));
    }

    #[test]
    fn the_index_is_never_a_note() {
        let f = Fixture::new();
        let dir = f.system("C--a");
        seed(&dir, "MEMORY.md", "# Memory Index\n\n- [Alpha](alpha.md) — hook\n");
        seed(&dir, "alpha.md", "# Alpha");
        let g = read_graph_from_dir(&dir);
        assert_eq!(g.notes.len(), 1);
        assert_eq!(g.notes[0].slug, "alpha");
        assert_eq!(note_path_in(&dir, "memory"), None);
        let (from, to) = (bucket("default", "C--a"), bucket("acct-1", "C--a"));
        assert!(move_memory_note(&from, &to, "memory", false, &f.profiles).is_err());
        assert!(dir.join("MEMORY.md").exists(), "the move deleted the bucket index");
    }

    #[test]
    fn create_lists_the_note_and_delete_drops_its_row() {
        let f = Fixture::new();
        let (r, dir) = (bucket("default", "C--a"), f.system("C--a"));
        // A bucket without an index gets one.
        assert_eq!(create_memory_note(&r, "first", "First", "", &f.profiles), Ok(()));
        assert!(read(&dir, "MEMORY.md").contains("- [First](first.md)"));
        seed(&dir, "MEMORY.md", "# Memory Index\n\n- [Alpha](alpha.md) — hook\n");
        assert_eq!(create_memory_note(&r, "beta-note", "Beta Note", "", &f.profiles), Ok(()));
        let index = read(&dir, "MEMORY.md");
        assert!(index.contains("- [Alpha](alpha.md) — hook"));
        assert!(index.contains("- [Beta Note](beta-note.md)"));
        // The description goes into the note (Claude Code's keys) and into the row's hook (#667).
        let hook = "what gamma is about";
        assert_eq!(create_memory_note(&r, "gamma", "Gamma", hook, &f.profiles), Ok(()));
        let note = read(&dir, "gamma.md");
        assert!(note.contains("name: \"Gamma\""));
        assert!(note.contains("description: \"what gamma is about\""));
        assert!(!note.contains("title:"));
        assert!(read(&dir, "MEMORY.md").contains("- [Gamma](gamma.md) — what gamma is about"));

        seed(&dir, "My Note.md", "body");
        seed(&dir, "alpha.md", "body");
        let rows = "- [Alpha](alpha.md) — hook\n- [My Note](My Note.md) — gone\n";
        seed(&dir, "MEMORY.md", &format!("# Memory Index\n\n{rows}"));
        assert_eq!(delete_memory_note(&r, "my-note", &f.profiles), Ok(()));
        assert!(!dir.join("My Note.md").exists());
        let index = read(&dir, "MEMORY.md");
        assert!(!index.contains("My Note.md") && index.contains("- [Alpha](alpha.md) — hook"));
    }

    #[test]
    fn a_refused_create_or_delete_leaves_the_index_alone() {
        let f = Fixture::new();
        let (r, dir) = (bucket("default", "C--a"), f.system("C--a"));
        seed(&dir, "taken.md", "original");
        seed(&dir, "MEMORY.md", "# Memory Index\n");
        assert!(create_memory_note(&r, "taken", "Taken", "", &f.profiles).is_err());
        assert_eq!(read(&dir, "MEMORY.md"), "# Memory Index\n");
        seed(&dir, "MEMORY.md", "# Memory Index\n\n- [Ghost](ghost.md)\n");
        assert!(delete_memory_note(&r, "ghost", &f.profiles).is_err());
        assert!(read(&dir, "MEMORY.md").contains("- [Ghost](ghost.md)"));
        let bad = bucket("default", "..");
        let refused = delete_memory_note(&bad, "taken", &f.profiles);
        assert_eq!(refused, Err(failed("Invalid project directory")));
    }

    #[test]
    fn a_save_goes_through_the_bucket_folder() {
        let f = Fixture::new();
        let r = bucket("acct-1", "C--a");
        assert_eq!(create_memory_note(&r, "n", "N", "", &f.profiles), Ok(()));
        let dir = memory_dir_for(&r, &f.profiles).unwrap();
        let stamp = crate::notes::read_note_from_dir(&dir, "n").unwrap().1;
        let saved = write_note_in_dir(&dir, "n", "edited", crate::notes::Expect::Version(stamp));
        assert!(saved.is_ok());
        assert_eq!(read(&f.account("C--a"), "n.md"), "edited");
    }

    #[test]
    fn the_mangling_matches_claude_codes_folder_names() {
        // The shapes of three real folder names (#15a), with the names themselves replaced.
        assert_eq!(mangle_project_dir("C:\\Users\\me\\Desktop\\Repo"), "C--Users-me-Desktop-Repo");
        let worktree = "C:\\Users\\me\\Trunkr\\.claude\\worktrees\\cleanup";
        assert_eq!(mangle_project_dir(worktree), "C--Users-me-Trunkr--claude-worktrees-cleanup");
        // A space, a dash and a space are a `-` each.
        let synced = "C:\\Users\\me\\OneDrive - Example\\Desktop\\Repo";
        assert_eq!(mangle_project_dir(synced), "C--Users-me-OneDrive---Example-Desktop-Repo");
        assert_eq!(mangle_project_dir("C:\\MixedCase"), "C--MixedCase");
        assert_eq!(mangle_project_dir("C:\\Users\\x\\"), mangle_project_dir("C:\\Users\\x"));
        assert_eq!(mangle_project_dir("/home/x/"), mangle_project_dir("/home/x"));
        assert_eq!(mangle_project_dir(""), "");
        assert_eq!(mangle_project_dir("   "), "");
        // Per UTF-16 unit, as JavaScript replaces: an emoji is two.
        assert_eq!(mangle_project_dir("/a/ü🎉"), "-a----");
    }

    fn row(profile: &str, label: &str, cwd: Option<&str>, project: &str) -> Bucket {
        Bucket {
            id: bucket(profile, project),
            profile_label: label.into(),
            cwd: cwd.map(str::to_string),
            note_count: 1,
            newest: None,
        }
    }

    fn first_row(b: Bucket, home: Option<&str>) -> BucketRow {
        group_buckets(&[b], home).remove(0).rows.remove(0)
    }

    const HOME: Option<&str> = Some("C:\\Users\\me");

    #[test]
    fn buckets_group_by_account_in_the_order_they_came() {
        let groups = group_buckets(
            &[
                row("default", "System", Some("C:\\Users\\me\\one"), "one"),
                row("acct-1", "Work", Some("C:\\Users\\me\\two"), "two"),
                row("default", "System", Some("C:\\Users\\me\\three"), "three"),
            ],
            HOME,
        );
        let labels: Vec<&str> = groups.iter().map(|g| g.profile_label.as_str()).collect();
        assert_eq!(labels, ["System", "Work"]);
        let names: Vec<&str> = groups[0].rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["one", "three"]);
        let twins =
            [row("acct-1", "Work", Some("C:\\a"), "p"), row("acct-2", "Work", Some("C:\\b"), "p")];
        assert_eq!(group_buckets(&twins, HOME).len(), 2);
    }

    #[test]
    fn a_row_is_the_folder_name_then_its_parent_shortened_under_home() {
        let buckets = [
            row("default", "System", Some("C:\\Users\\me\\Desktop\\VCS"), "p"),
            row("default", "System", Some("C:\\Users\\me\\Trunkr"), "p"),
            row("default", "System", Some("D:\\work\\app"), "p"),
        ];
        let groups = group_buckets(&buckets, HOME);
        let rows = &groups[0].rows;
        let pairs: Vec<(&str, &str)> =
            rows.iter().map(|r| (r.name.as_str(), r.parent.as_str())).collect();
        assert_eq!(pairs, [("VCS", "~\\Desktop"), ("Trunkr", "~"), ("app", "D:\\work")]);
        assert_eq!(rows[0].full, "C:\\Users\\me\\Desktop\\VCS");
        let at_home = first_row(row("default", "System", Some("C:\\Users\\me"), "p"), HOME);
        assert_eq!((at_home.name.as_str(), at_home.parent.as_str()), ("~", ""));
    }

    #[test]
    fn home_folds_case_on_windows_only_and_never_takes_a_sibling() {
        let parent =
            |cwd: &str, home: Option<&str>| first_row(row("d", "S", Some(cwd), "p"), home).parent;
        assert_eq!(parent("c:\\users\\ME\\x", HOME), "~");
        assert_eq!(parent("/home/me/x", Some("/home/me")), "~");
        assert_eq!(parent("/Home/me/x", Some("/home/me")), "/Home/me");
        assert_eq!(parent("C:\\Users\\meyer\\x", HOME), "C:\\Users\\meyer");
        assert_eq!(parent("C:\\Users\\me\\x", None), "C:\\Users\\me");
        assert_eq!(parent("/x", None), "/");
        let mangled = first_row(row("default", "System", None, "C--Users-me-x"), HOME);
        assert_eq!(
            (mangled.name.as_str(), mangled.parent.as_str(), mangled.full.as_str()),
            ("C--Users-me-x", "", "C--Users-me-x")
        );
    }

    #[test]
    fn the_cwd_is_read_out_of_a_transcripts_start() {
        let line = "{\"parentUuid\":null,\"cwd\":\"C:\\\\Users\\\\me\\\\Repo\",\"type\":\"user\"}";
        assert_eq!(extract_cwd(line).as_deref(), Some("C:\\Users\\me\\Repo"));
        let two = "{\"type\":\"mode\"}\n{\"cwd\":\"/a\"}\n{\"cwd\":\"/b\"}";
        assert_eq!(extract_cwd(two).as_deref(), Some("/a"));
        // A `"cwd"` that is no string does not stop the search for the next one.
        assert_eq!(extract_cwd("{\"cwd\":1}\n{\"cwd\" : \"/b\"}").as_deref(), Some("/b"));
        let junk = ["{\"type\":\"mode\"}", "", "not json at all {{{", "{\"cwd\":\"\"}"];
        for junk in junk.into_iter().chain(["{\"cwd\":\"/cut"]) {
            assert_eq!(extract_cwd(junk), None, "{junk}");
        }
    }

    const INDEX: &str =
        "# Memory Index\n\n- [Alpha](alpha.md) — the first one\n- [Beta](beta.md) — the second one";

    #[test]
    fn removing_a_row_takes_exactly_that_file_s_row() {
        let out = remove_index_entry(INDEX, "alpha.md");
        assert_eq!(out, "# Memory Index\n\n- [Beta](beta.md) — the second one");
        assert_eq!(remove_index_entry(INDEX, "gamma.md"), INDEX);
        let tricky = "- [Not it](not-alpha.md) — hook";
        assert_eq!(remove_index_entry(tricky, "alpha.md"), tricky);
        // Only list rows: a heading or a sentence that mentions the link stays (#665).
        let rows = "- [Alpha](alpha.md) — hook\n- [B](b.md)\n";
        let prose = format!("## Notes\n\nStart with [Alpha](alpha.md).\n\n{rows}");
        let kept = "## Notes\n\nStart with [Alpha](alpha.md).\n\n- [B](b.md)\n";
        assert_eq!(remove_index_entry(&prose, "alpha.md"), kept);
        // The row's FIRST link counts, so a link in a hook cannot take it.
        let linked = "- [Alpha](alpha.md) — see [Beta](beta.md)\n- [Beta](beta.md)\n";
        let alpha = "- [Alpha](alpha.md) — see [Beta](beta.md)\n";
        assert_eq!(remove_index_entry(linked, "beta.md"), alpha);
        assert_eq!(remove_index_entry("* [B](b.md)\r\n- [A](a.md)\r\n", "a.md"), "* [B](b.md)\n");
        assert_eq!(remove_index_entry("-[A](a.md)", "a.md"), "-[A](a.md)");
    }

    #[test]
    fn adding_a_row_appends_it_once() {
        let out = add_index_entry(INDEX, "gamma.md", "Gamma", "the third one");
        assert_eq!(out, format!("{INDEX}\n- [Gamma](gamma.md) — the third one\n"));
        assert_eq!(add_index_entry(INDEX, "alpha.md", "Alpha", "the first one"), INDEX);
        let fresh = "# Memory Index\n\n- [Gamma](gamma.md) — hook\n";
        assert_eq!(add_index_entry("", "gamma.md", "Gamma", "hook"), fresh);
        let linked = "- [Alpha](alpha.md) — see [Beta](beta.md)\n";
        let both = format!("{linked}- [Beta](beta.md)\n");
        assert_eq!(add_index_entry(linked, "beta.md", "Beta", ""), both);
    }

    #[test]
    fn a_row_takes_name_and_description_from_closed_frontmatter() {
        let fields = |md: &str| index_row_fields(md, "slug");
        let pair = |t: &str, h: &str| (t.to_string(), h.to_string());
        let quoted = "---\nname: \"Alpha\"\ndescription: 'the hook'\n---\nbody";
        assert_eq!(fields(quoted), pair("Alpha", "the hook"));
        assert_eq!(fields("---\r\nNAME: Alpha\r\n---"), pair("Alpha", ""));
        assert_eq!(fields("no frontmatter"), pair("slug", ""));
        // The closing `---` has to end its line: `----` does not close it.
        assert_eq!(fields("---\nname: A\n----\ndescription: d\n---\n"), pair("A", "d"));
        // `\s*` crosses a line end, as the regex does.
        assert_eq!(fields("---\nname:\nnext line\n---\n"), pair("next line", ""));
        assert_eq!(fields("---\nname: \n---\n"), pair("", ""));
    }
}
