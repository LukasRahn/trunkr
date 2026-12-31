//! The Files panel's side of the disk: one folder level for the tree, a strict read, a save that
//! keeps the line endings and refuses to replace a newer file, create / rename / move / delete, and
//! which paths printed in a pane may link here. Everything takes an absolute `root` and a path
//! relative to it; the root comes from the workspace id ([`files_root`]), never from the view.
//!
//! Two guards stand before every file system call: [`safe_resolve`] (lexical: `..` cannot climb
//! out) and [`safe_resolve_real`] (a symlink inside the root cannot point out). Containment is
//! always [`within_root`]. A link to a share is not even looked through ([`leads_to_a_share`]).

use crate::file_save::{self, Unsaved};
use crate::file_stamp::{FileStamp, SaveExpect};
use crate::path_links::{effective_path, ws_link_key};
use crate::sftp::collate;
use crate::share_links::leads_to_a_share;
use crate::text_eol::{Eol, apply_eol, detect_eol};
use crate::workspaces::find;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

/// The largest file the editor opens or saves, in bytes.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Entries per listing, so a huge folder cannot stall the tree (it opens one level at a time).
pub const MAX_ENTRIES: usize = 2000;

/// Printed paths deeper than this below the root are never linked.
pub const MAX_TERMINAL_PATH_SEGMENTS: usize = 64;

/// Longer printed strings are never paths worth linking (UTF-16 units, as JavaScript counts).
const MAX_TERMINAL_PATH_LEN: usize = 1024;

/// One row of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    /// A folder, or a symlink to one on this device.
    pub dir: bool,
}

/// One folder level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileList {
    pub entries: Vec<FileEntry>,
    /// More than [`MAX_ENTRIES`] were there.
    pub truncated: bool,
}

impl FileList {
    /// `entries` in the tree's order: folders first, then by name without case or accents. Without
    /// `.git`: nobody works in there, and a change made there breaks the repository.
    pub fn new(mut entries: Vec<FileEntry>, truncated: bool) -> FileList {
        entries.retain(|e| e.name != ".git");
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| collate(&a.name, &b.name, false)));
        FileList { entries, truncated }
    }
}

/// An opened file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileText {
    /// The bytes as UTF-8, verbatim: line terminators and a BOM included.
    pub content: String,
    /// The terminator a save puts back (see `text_eol`).
    pub eol: Eol,
    pub mixed_eol: bool,
    /// Which version this is; the save hands it back.
    pub stamp: FileStamp,
}

/// A byte order mark, in front of a file's text.
pub const BOM: char = '\u{feff}';

impl FileText {
    /// The text behind a byte order mark, and whether there was one. An editor holds only the
    /// text and puts the mark back on save: a character typed at the very start would otherwise
    /// land in front of the mark, and the file would lose it.
    pub fn without_bom(&self) -> (&str, bool) {
        match self.content.strip_prefix(BOM) {
            Some(text) => (text, true),
            None => (self.content.as_str(), false),
        }
    }
}

/// Why [`read_file`] did not open a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// Not there, not a regular file, or outside the root.
    Missing,
    /// Holds a NUL byte.
    Binary,
    /// Not valid UTF-8.
    Encoding,
    TooLarge,
    Error,
}

/// Why a change was refused. Its text is what the panel shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// Outside the root, or the root itself where an entry inside it is needed.
    InvalidPath,
    Exists,
    Gone,
    TooLarge,
    /// The file changed on disk since it was read; nothing was written.
    Conflict,
    Io(String),
    /// Writing it broke off: a part of it may be there, or all.
    CutOff(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FileError::InvalidPath => "Invalid path",
            FileError::Exists => "A file or folder with that name already exists",
            FileError::Gone => "The file no longer exists",
            FileError::TooLarge => "File too large to save",
            FileError::Conflict => "The file changed on disk since you opened it",
            FileError::Io(message) | FileError::CutOff(message) => message,
        })
    }
}

impl From<io::Error> for FileError {
    fn from(e: io::Error) -> Self {
        FileError::Io(e.to_string())
    }
}

impl From<Unsaved> for FileError {
    fn from(why: Unsaved) -> Self {
        match why {
            Unsaved::Changed => FileError::Conflict,
            Unsaved::Untouched(e) => e.into(),
            Unsaved::Cut(e) => FileError::CutOff(e.to_string()),
        }
    }
}

// ---- the root -----------------------------------------------------------------------------------

/// The folder the Files panel browses for workspace `id`: the session's browse-root override (a
/// folder picked in the app's own dialog), else this device's re-link of the workspace's `rootCwd`.
/// `None` for an unknown id, override or not, so a deleted workspace's folder is no longer
/// reachable through it.
pub fn files_root(
    config: &Map<String, Value>,
    id: &str,
    overrides: &HashMap<String, PathBuf>,
) -> Option<PathBuf> {
    let ws = find(config, id)?;
    if let Some(over) = overrides.get(id) {
        return Some(over.clone());
    }
    let canonical = ws.get("rootCwd").and_then(Value::as_str).unwrap_or("");
    let root = effective_path(config, canonical, &ws_link_key(id));
    (!root.is_empty()).then(|| PathBuf::from(root))
}

// ---- the guards ---------------------------------------------------------------------------------

/// Node's `path.resolve`: absolute (against the working folder if need be), with `.` and `..`
/// folded lexically; `..` stops at the filesystem root.
pub fn resolve(p: &Path) -> PathBuf {
    let absolute;
    let p = if p.is_absolute() {
        p
    } else {
        absolute = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        &absolute
    };
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// `p` is `base` or lies inside it. Compared by components, so `/ws-evil` is not inside `/ws`, and
/// a filesystem root (`/`, `C:\`) holds its children: the `base + sep` prefix test this replaces
/// demanded a doubled separator there (#153, #518).
pub fn within_root(base: &Path, p: &Path) -> bool {
    p.starts_with(base)
}

/// `rel` under `root`, or `None` when it escapes; the root itself (`""`, `"."`) is allowed.
/// Lexical only.
pub fn safe_resolve(root: &Path, rel: &str) -> Option<PathBuf> {
    let base = resolve(root);
    let abs = resolve(&base.join(rel));
    within_root(&base, &abs).then_some(abs)
}

/// The spelling of the folded, absolute path `p` ([`resolve`]) to hand the file system: every file
/// system call here goes through it. On Windows a plain path is rewritten before it is opened: a
/// trailing dot or space goes (`ws\...` is `ws` itself, `notes.` is `notes`), and `nul`, `con`, …
/// name devices in every folder. A namespaced path (`\\?\`) reaches the very entry the tree shows.
/// It path takes each component literally, `/` included, which is why `p` must already be folded.
/// Elsewhere `p` itself.
#[cfg(windows)]
pub fn on_disk(p: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Prefix;
    let Some(Component::Prefix(prefix)) = p.components().next() else { return p.to_path_buf() };
    let wide = p.as_os_str().encode_wide();
    let namespaced: Vec<u16> = match prefix.kind() {
        Prefix::Disk(_) if p.has_root() => r"\\?\".encode_utf16().chain(wide).collect(),
        // `\\server\share\x` is `\\?\UNC\server\share\x`.
        Prefix::UNC(..) => r"\\?\UNC".encode_utf16().chain(wide.skip(1)).collect(),
        _ => return p.to_path_buf(),
    };
    OsString::from_wide(&namespaced).into()
}

#[cfg(not(windows))]
pub fn on_disk(p: &Path) -> PathBuf {
    p.to_path_buf()
}

/// The root with every link resolved.
fn real_root(root: &Path) -> Option<PathBuf> {
    fs::canonicalize(on_disk(&resolve(root))).ok()
}

/// [`safe_resolve`], then the same check with symlinks resolved: a link inside the root (the file,
/// or a folder on the way) would otherwise send a read, write or delete outside it. The nearest
/// existing ancestor is canonicalised and the not-yet-created rest re-appended (a new file cannot
/// be a link). A link that stays inside the root is fine. Returns the lexical path; callers act on
/// its [`on_disk`] spelling.
pub fn safe_resolve_real(root: &Path, rel: &str) -> Option<PathBuf> {
    real_target(root, rel).map(|(abs, _, _)| abs)
}

/// [`safe_resolve_real`]'s check: the lexical path, where it really lands, and the real root.
fn real_target(root: &Path, rel: &str) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let abs = safe_resolve(root, rel)?;
    let real_root = real_root(root)?;
    if leads_to_a_share(&real_root, abs.strip_prefix(resolve(root)).ok()?) {
        return None;
    }
    let mut cur = abs.as_path();
    let mut tail = Vec::new();
    loop {
        if let Ok(real) = fs::canonicalize(on_disk(cur)) {
            let target = tail.iter().rev().fold(real, |p, seg| p.join(seg));
            return within_root(&real_root, &target).then_some((abs.clone(), target, real_root));
        }
        tail.push(cur.file_name()?);
        cur = cur.parent()?;
    }
}

/// [`safe_resolve_real`], refusing the root itself, under any name (a link or junction onto it
/// included): these ops need an entry inside it. Answers the [`on_disk`] path to act on.
pub fn entry_path(root: &Path, rel: &str) -> Result<PathBuf, FileError> {
    match real_target(root, rel) {
        Some((abs, real, real_root)) if abs != resolve(root) && real != real_root => {
            Ok(on_disk(&abs))
        }
        _ => Err(FileError::InvalidPath),
    }
}

/// `p` below `base` as a `/`-separated relative path.
fn rel_slash(base: &Path, p: &Path) -> Option<String> {
    let parts = p.strip_prefix(base).ok()?.components().map(|c| c.as_os_str().to_str());
    Some(parts.collect::<Option<Vec<_>>>()?.join("/"))
}

// ---- paths printed in a pane --------------------------------------------------------------------

/// Where a path printed in a pane's output points, relative to `root` with `/`, or `None` for
/// anywhere else (#848). Lexical, so a hostile string costs no file system call: on Windows a stat
/// of `\\host\share\x` is an SMB connect to a host the output chose, and such a path is simply
/// outside a local root. `base` is the pane's cwd as the app records it; it only anchors a relative
/// path (none: a relative path points nowhere), the result is contained in `root` regardless.
/// `~` is `home`. The root itself is no file, and more than [`MAX_TERMINAL_PATH_SEGMENTS`] below
/// it is refused. The root part compares case-sensitively, the drive letter aside (`c:` is `C:`).
pub fn terminal_path_target(
    root: &Path,
    base: Option<&Path>,
    home: &Path,
    raw: &str,
) -> Option<String> {
    if raw.is_empty()
        || raw.encode_utf16().count() > MAX_TERMINAL_PATH_LEN
        || raw.chars().any(|c| c < ' ')
    {
        return None;
    }
    let expanded = match raw.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            let mut s = home.as_os_str().to_owned();
            s.push(rest);
            PathBuf::from(s)
        }
        _ => PathBuf::from(raw),
    };
    let abs = match base {
        _ if expanded.is_absolute() => resolve(&expanded),
        Some(base) => resolve(&base.join(&expanded)),
        None => return None,
    };
    let r = resolve(root);
    if abs == r || !within_root(&r, &abs) {
        return None;
    }
    let rel = rel_slash(&r, &abs)?;
    (rel.split('/').count() <= MAX_TERMINAL_PATH_SEGMENTS).then_some(rel)
}

/// A resolver for one batch of printed paths: [`terminal_path_target`] first, then the real check:
/// no entry on the way below the root is a link (#506: a repository's symlink to `\\host\share`
/// would connect there at the first look through it, so each is looked at without following it,
/// and a link, a junction included, is never followed), and a regular file is there (folders are
/// not linked). The pane runs it off the UI thread, one batch at a time (a share that hangs must
/// not freeze the window), and its cost is bounded: a look per segment and one canonicalisation
/// per candidate, the real root once per batch and only once a candidate passed the lexical check,
/// and a repeated string answered once. The answer carries the on-disk spelling (`SRC/A.TS` on a
/// case-insensitive disk is `src/a.ts`), the key the panel already holds for that file.
pub fn terminal_path_resolver<'a>(
    root: &'a Path,
    base: Option<&'a Path>,
    home: &'a Path,
) -> impl FnMut(&str) -> Option<String> + 'a {
    let mut real_root: Option<Option<PathBuf>> = None;
    let mut answered: HashMap<String, Option<String>> = HashMap::new();
    move |raw: &str| {
        if let Some(hit) = answered.get(raw) {
            return hit.clone();
        }
        let out = terminal_path_target(root, base, home, raw).and_then(|rel| {
            let real_root = real_root.get_or_insert_with(|| self::real_root(root)).as_ref()?;
            let mut at = resolve(root);
            let mut file = false;
            for segment in rel.split('/') {
                at.push(segment);
                // Never through a link: `is_symlink` is a junction too on Windows.
                let meta = fs::symlink_metadata(on_disk(&at)).ok()?;
                if meta.file_type().is_symlink() {
                    return None;
                }
                file = meta.is_file();
            }
            let real = fs::canonicalize(on_disk(&at)).ok()?;
            if !file || real == *real_root || !within_root(real_root, &real) {
                return None;
            }
            rel_slash(real_root, &real)
        });
        answered.insert(raw.to_owned(), out.clone());
        out
    }
}

// ---- reading ------------------------------------------------------------------------------------

/// One folder level; `None` when the target is missing, not a folder, outside the root or
/// unreadable. A name that is not UTF-8 is left out: the tree could not name it back.
pub fn list_dir(root: &Path, rel: &str) -> Option<FileList> {
    list_but(root, rel, &leads_to_a_share)
}

/// [`list_dir`], with `away` answering whether a link in a folder leads to a share.
fn list_but(root: &Path, rel: &str, away: &dyn Fn(&Path, &Path) -> bool) -> Option<FileList> {
    let (abs, real, _) = real_target(root, rel)?;
    let dir = on_disk(&abs);
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in fs::read_dir(&dir).ok()? {
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        // A listing that fails ends here (Windows' ReadDir may repeat the error for good)...
        let Ok(entry) = entry else { break };
        // ...but one entry gone between the listing and its stat (a temp file) is left out, not
        // the whole folder.
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(kind) = entry.file_type() else { continue };
        // A link counts as a folder only if it reaches one; a broken one is a file, and so is one
        // that leads to a share.
        let dir = if kind.is_symlink() {
            !away(&real, Path::new(&name)) && fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
        } else {
            kind.is_dir()
        };
        entries.push(FileEntry { name, dir });
    }
    Some(FileList::new(entries, truncated))
}

/// A text file's content. UTF-8 is decoded strictly, BOM kept: a cp1252 file holds no NUL, and
/// decoding it lossily put U+FFFD into the editor that the next save wrote back for real (#504).
/// An unopenable file is recoverable, a silently re-encoded one is not.
pub fn read_file(root: &Path, rel: &str) -> Result<FileText, Unreadable> {
    let abs = on_disk(&safe_resolve_real(root, rel).ok_or(Unreadable::Missing)?);
    let meta = fs::metadata(&abs).map_err(|_| Unreadable::Missing)?;
    if !meta.is_file() {
        return Err(Unreadable::Missing);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(Unreadable::TooLarge);
    }
    // Stamped from the stat BEFORE the read. A rewrite between the two then pairs the old stamp
    // with the new content (the next save reports a conflict that is none: noisy, safe), never the
    // new stamp with the old content (the next save would replace the newer file unseen).
    let stamp = FileStamp::of(&meta);
    let bytes = fs::read(&abs).map_err(|_| Unreadable::Error)?;
    if bytes.contains(&0) {
        return Err(Unreadable::Binary);
    }
    let content = String::from_utf8(bytes).map_err(|_| Unreadable::Encoding)?;
    let info = detect_eol(&content);
    Ok(FileText { content, eol: info.eol, mixed_eol: info.mixed, stamp })
}

/// All bytes of a file of at most `max`, of any kind, with the version they are of.
pub fn read_bytes(root: &Path, rel: &str, max: u64) -> Result<(Vec<u8>, FileStamp), Unreadable> {
    let abs = on_disk(&safe_resolve_real(root, rel).ok_or(Unreadable::Missing)?);
    let meta = fs::metadata(&abs).map_err(|_| Unreadable::Missing)?;
    if !meta.is_file() {
        return Err(Unreadable::Missing);
    }
    if meta.len() > max {
        return Err(Unreadable::TooLarge);
    }
    // Stamped before the read, as `read_file` does it.
    let stamp = FileStamp::of(&meta);
    let mut bytes = Vec::new();
    let file = fs::File::open(&abs).map_err(|_| Unreadable::Error)?;
    file.take(max + 1).read_to_end(&mut bytes).map_err(|_| Unreadable::Error)?;
    if bytes.len() as u64 > max { Err(Unreadable::TooLarge) } else { Ok((bytes, stamp)) }
}

// ---- changing ----------------------------------------------------------------------------------

/// Saves `content` with every line ending `eol`, but only if the file is still the version
/// `expect` names; returns the stamp of what it wrote, for the next save. Creates the file if
/// absent, not its folder. `eol` and `expect` have no default on purpose: a default `eol` is the
/// whole-file CRLF rewrite (#504), a default `expect` the silent clobber (#503). The size limit
/// applies to the converted text, since a CRLF file gains a byte per line.
///
/// Written where the file really is, so a link that stays inside the root still saves (#263), and
/// from there on no link is followed: one swapped in after the check cannot send the write outside
/// (#159). The old text goes only once the new one is whole, where that can be ([`file_save`]).
pub fn write_file(
    root: &Path,
    rel: &str,
    content: &str,
    eol: Eol,
    expect: SaveExpect,
) -> Result<FileStamp, FileError> {
    let (_, real, _) = real_target(root, rel).ok_or(FileError::InvalidPath)?;
    let text = apply_eol(content, eol);
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    let still = || expect.allows(current_stamp(&real));
    if !still() {
        return Err(FileError::Conflict);
    }
    let saved = file_save::save(&real, text.as_bytes(), still);
    saved.map(|meta| FileStamp::of(&meta)).map_err(FileError::from)
}

/// The stamp of what is at `abs` now; `Absent` for nothing there or no regular file.
fn current_stamp(abs: &Path) -> FileStamp {
    match fs::metadata(abs) {
        Ok(meta) if meta.is_file() => FileStamp::of(&meta),
        _ => FileStamp::Absent,
    }
}

/// The version of file `rel` that a save of `content` left when it broke off
/// ([`FileError::CutOff`]): the start of it, down to nothing, or all of it. `None`: something else is
/// there.
pub fn left_of(root: &Path, rel: &str, content: &str, eol: Eol) -> Option<FileStamp> {
    let abs = on_disk(&safe_resolve_real(root, rel)?);
    let sent = apply_eol(content, eol);
    let meta = fs::metadata(&abs).ok()?;
    if !meta.is_file() || meta.len() > sent.len() as u64 {
        return None;
    }
    let left = fs::read(&abs).ok()?;
    sent.as_bytes().starts_with(&left).then(|| FileStamp::of(&meta))
}

/// A new, empty file, with any missing folders on the way. Never replaces an existing entry.
pub fn create_file(root: &Path, rel: &str) -> Result<(), FileError> {
    let abs = entry_path(root, rel)?;
    if taken(&abs) {
        return Err(FileError::Exists);
    }
    if let Some(dir) = abs.parent() {
        fs::create_dir_all(dir)?;
    }
    // `create_new` also refuses what got there since the check.
    match OpenOptions::new().write(true).create_new(true).open(&abs) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(FileError::Exists),
        other => other.map(drop).map_err(FileError::from),
    }
}

/// Something is there, a dangling link included (which `exists` calls nothing).
fn taken(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// A new, empty folder, with any missing parents. Never replaces an existing entry.
pub fn create_folder(root: &Path, rel: &str) -> Result<(), FileError> {
    let abs = entry_path(root, rel)?;
    if taken(&abs) {
        return Err(FileError::Exists);
    }
    fs::create_dir_all(&abs)?;
    Ok(())
}

/// Renames or moves a file or folder, creating missing folders at the destination. Refuses when
/// the source is gone or the destination exists, except a case-only rename of the same entry: on
/// a case-insensitive disk the destination "exists" as the source itself, while on a
/// case-sensitive one a different `A.txt` must not be clobbered.
pub fn rename(root: &Path, from_rel: &str, to_rel: &str) -> Result<(), FileError> {
    let from = entry_path(root, from_rel)?;
    let to = entry_path(root, to_rel)?;
    if !from.exists() {
        return Err(FileError::Gone);
    }
    if to.exists() && !same_file(&from, &to) {
        return Err(FileError::Exists);
    }
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::rename(&from, &to)?;
    Ok(())
}

/// Whether two paths are one entry, as for a case-only rename. A link and what it points at are two:
/// renamed onto its target, the link would replace it. A failed stat says no.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let link = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    !link(a) && !link(b) && same_target(a, b)
}

#[cfg(unix)]
fn same_target(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => same_file_stat((a.dev(), a.ino()), (b.dev(), b.ino())),
        _ => false,
    }
}

/// Stable Rust reads no file index on Windows. Both paths canonicalise to the on-disk spelling
/// there, so a case-only rename of one file compares equal and two files do not.
#[cfg(not(unix))]
fn same_target(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// (device, inode) identity. An inode of 0 means the filesystem reports none (FAT32, exFAT, some
/// shares say 0 for every file): unknown, never "same", so the clobber guard stays on (#155).
pub fn same_file_stat(a: (u64, u64), b: (u64, u64)) -> bool {
    a.1 != 0 && b.1 != 0 && a == b
}

/// Deletes a file, or a folder with everything in it. Already gone counts as done (the tree may
/// be stale). A symlink is removed itself, never what it points at.
pub fn delete(root: &Path, rel: &str) -> Result<(), FileError> {
    let abs = entry_path(root, rel)?;
    match fs::symlink_metadata(&abs) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(meta) if meta.is_dir() => Ok(fs::remove_dir_all(&abs)?),
        Ok(meta) if is_folder_link(&meta) => Ok(fs::remove_dir(&abs)?),
        Ok(_) => Ok(fs::remove_file(&abs)?),
    }
}

/// A junction or a symlink to a folder: Windows removes that as a folder, not as a file.
#[cfg(windows)]
fn is_folder_link(meta: &fs::Metadata) -> bool {
    std::os::windows::fs::FileTypeExt::is_symlink_dir(&meta.file_type())
}

#[cfg(not(windows))]
fn is_folder_link(_: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn tmp() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    fn put(dir: &Path, rel: &str, bytes: impl AsRef<[u8]>) {
        fs::write(dir.join(rel), bytes).unwrap();
    }

    fn text(dir: &Path, rel: &str) -> String {
        fs::read_to_string(dir.join(rel)).unwrap()
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    /// What the editor itself sends: the stamp its last read reported, or `Absent` for a file not
    /// there yet. Deliberately not `Overwrite`: with that everywhere, every save test below would
    /// still pass with the conflict guard deleted.
    fn seen(dir: &Path, rel: &str) -> SaveExpect {
        SaveExpect::Stamp(read_file(dir, rel).map_or(FileStamp::Absent, |f| f.stamp))
    }

    /// A read without its stamp.
    fn read(dir: &Path, rel: &str) -> Result<(String, Eol, bool), Unreadable> {
        read_file(dir, rel).map(|f| (f.content, f.eol, f.mixed_eol))
    }

    fn opened(content: &str, eol: Eol, mixed: bool) -> Result<(String, Eol, bool), Unreadable> {
        Ok((content.to_owned(), eol, mixed))
    }

    fn save(dir: &Path, rel: &str, content: &str, eol: Eol) -> Result<FileStamp, FileError> {
        write_file(dir, rel, content, eol, seen(dir, rel))
    }

    fn names(list: &FileList) -> Vec<&str> {
        list.entries.iter().map(|e| e.name.as_str()).collect()
    }

    // ---- guards ----

    #[test]
    fn safe_resolve_allows_a_child_and_the_root_itself() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "hi");
        assert_eq!(safe_resolve(d, "a.txt"), Some(d.join("a.txt")));
        assert_eq!(safe_resolve(d, ""), Some(d.to_path_buf()));
        assert_eq!(safe_resolve(d, "."), Some(d.to_path_buf()));
    }

    #[test]
    fn safe_resolve_refuses_paths_that_escape() {
        let d = tmp();
        let d = d.path();
        assert_eq!(safe_resolve(d, "../escape"), None);
        assert_eq!(safe_resolve(d, s(&d.join("..").join("escape"))), None);
        assert_eq!(safe_resolve(d, "a/../../b"), None);
    }

    #[test]
    fn a_filesystem_root_workspace_holds_its_children() {
        // #153: `/` and `C:\` end in a separator already; a `base + sep` boundary refused them all.
        let d = tmp();
        let fs_root = d.path().ancestors().last().unwrap();
        assert_eq!(safe_resolve(fs_root, "some-file.txt"), Some(fs_root.join("some-file.txt")));
        assert_eq!(safe_resolve(fs_root, ""), Some(fs_root.to_path_buf()));
        assert_eq!(safe_resolve(fs_root, "."), Some(fs_root.to_path_buf()));
    }

    #[test]
    fn within_root_takes_the_base_and_children_but_no_sibling_or_prefix_alike() {
        let base = std::path::absolute("/ws").unwrap();
        assert!(within_root(&base, &base));
        assert!(within_root(&base, &base.join("a").join("b.txt")));
        assert!(!within_root(&base, &std::path::absolute("/other").unwrap()));
        // Why a boundary exists at all: `/ws-evil` is not inside `/ws`.
        assert!(!within_root(&base, &std::path::absolute("/ws-evil/x").unwrap()));
    }

    #[test]
    fn within_root_of_a_filesystem_root_takes_its_children() {
        let fs_root = std::path::absolute("/").unwrap();
        assert!(within_root(&fs_root, &fs_root.join("home").join("user").join("note.md")));
        assert!(within_root(&fs_root, &fs_root));
    }

    #[test]
    fn safe_resolve_real_takes_a_child_the_root_and_a_path_not_created_yet() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "hi");
        assert_eq!(safe_resolve_real(d, "a.txt"), Some(d.join("a.txt")));
        assert_eq!(safe_resolve_real(d, ""), Some(d.to_path_buf()));
        // A new nested path (its folders do not exist yet) is a create or write target.
        assert_eq!(safe_resolve_real(d, "sub/deep/new.txt"), Some(d.join("sub/deep/new.txt")));
        assert_eq!(safe_resolve_real(d, "../escape"), None);
    }

    // ---- the root from the workspace ----

    #[test]
    fn the_root_comes_from_the_workspace_id() {
        let config = json!({
            "workspaces": [{"id": "w1", "rootCwd": "/src/app"}, {"id": "w2", "rootCwd": ""}],
            "pathLinks": {"links": {"workspace:w3": "/local/three"}}
        });
        let config = config.as_object().unwrap();
        let none = HashMap::new();
        assert_eq!(files_root(config, "w1", &none), Some(PathBuf::from("/src/app")));
        assert_eq!(files_root(config, "w2", &none), None);
        assert_eq!(files_root(config, "nope", &none), None);

        // This device's re-link wins over the synced folder.
        let mut relinked = config.clone();
        relinked.insert("pathLinks".into(), json!({"links": {"workspace:w1": "/local/app"}}));
        assert_eq!(files_root(&relinked, "w1", &none), Some(PathBuf::from("/local/app")));

        // The browse-root override wins over both, but not for a workspace that is gone.
        let picked = HashMap::from([
            ("w1".to_owned(), PathBuf::from("/picked")),
            ("gone".to_owned(), PathBuf::from("/old")),
        ]);
        assert_eq!(files_root(&relinked, "w1", &picked), Some(PathBuf::from("/picked")));
        assert_eq!(files_root(config, "gone", &picked), None);
    }

    // ---- listing ----

    #[test]
    fn lists_folders_first_then_names_without_case() {
        let d = tmp();
        let d = d.path();
        put(d, "b.txt", "");
        put(d, "A.txt", "");
        fs::create_dir(d.join("zsub")).unwrap();
        fs::create_dir(d.join("Asub")).unwrap();
        // Git's own folder is not one of them.
        fs::create_dir(d.join(".git")).unwrap();
        let list = list_dir(d, "").unwrap();
        assert!(!list.truncated);
        assert_eq!(names(&list), ["Asub", "zsub", "A.txt", "b.txt"]);
        let dirs: Vec<bool> = list.entries.iter().map(|e| e.dir).collect();
        assert_eq!(dirs, [true, true, false, false]);
    }

    #[test]
    fn lists_nothing_for_a_missing_escaping_or_file_target() {
        let d = tmp();
        let d = d.path();
        put(d, "f.txt", "hi");
        assert_eq!(list_dir(d, "nope"), None);
        assert_eq!(list_dir(d, "../escape"), None);
        assert_eq!(list_dir(d, "f.txt"), None);
    }

    #[test]
    fn a_huge_folder_is_cut_and_says_so() {
        let d = tmp();
        let d = d.path();
        for i in 0..=MAX_ENTRIES {
            put(d, &format!("f{i}"), "");
        }
        let list = list_dir(d, "").unwrap();
        assert!(list.truncated);
        assert_eq!(list.entries.len(), MAX_ENTRIES);
    }

    // ---- reading ----

    #[test]
    fn reads_a_utf8_file() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "hello world");
        assert_eq!(read(d, "a.txt"), opened("hello world", Eol::Lf, false));
    }

    #[test]
    fn read_refusals() {
        let d = tmp();
        let d = d.path();
        assert_eq!(read(d, "nope.txt"), Err(Unreadable::Missing));
        assert_eq!(read(d, "../escape.txt"), Err(Unreadable::Missing));
        put(d, "bin.dat", [0x61u8, 0x00, 0x62]);
        assert_eq!(read(d, "bin.dat"), Err(Unreadable::Binary));
        put(d, "big.txt", vec![b'a'; MAX_FILE_BYTES as usize + 1]);
        assert_eq!(read(d, "big.txt"), Err(Unreadable::TooLarge));
        fs::create_dir(d.join("adir")).unwrap();
        assert_eq!(read(d, "adir"), Err(Unreadable::Missing));
    }

    #[test]
    fn refuses_a_non_utf8_file_instead_of_opening_mojibake() {
        // "Grüße" in cp1252: no NUL, so the binary check lets it through.
        let d = tmp();
        let d = d.path();
        put(d, "legacy.csv", [0x47u8, 0x72, 0xfc, 0xdf, 0x65, 0x0a]);
        assert_eq!(read(d, "legacy.csv"), Err(Unreadable::Encoding));
    }

    #[test]
    fn opens_valid_multi_byte_utf8() {
        let d = tmp();
        let d = d.path();
        let content = "Gr\u{fc}\u{df}e \u{1F600}\n";
        put(d, "utf8.txt", content);
        assert_eq!(read(d, "utf8.txt"), opened(content, Eol::Lf, false));
    }

    #[test]
    fn keeps_a_bom_so_a_save_writes_it_back() {
        let d = tmp();
        let d = d.path();
        put(d, "bom.txt", [0xef, 0xbb, 0xbf, b'h', b'i', b'\n']);
        assert_eq!(read(d, "bom.txt"), opened("\u{feff}hi\n", Eol::Lf, false));
        let content = read_file(d, "bom.txt").unwrap().content;
        assert!(save(d, "bom.txt", &content, Eol::Lf).is_ok());
        assert_eq!(fs::read(d.join("bom.txt")).unwrap()[..3], [0xef, 0xbb, 0xbf]);
    }

    #[test]
    fn an_editor_gets_the_text_behind_the_bom() {
        let d = tmp();
        let d = d.path();
        put(d, "bom.txt", [0xef, 0xbb, 0xbf, b'h', b'i']);
        assert_eq!(read_file(d, "bom.txt").unwrap().without_bom(), ("hi", true));
        put(d, "plain.txt", "hi");
        assert_eq!(read_file(d, "plain.txt").unwrap().without_bom(), ("hi", false));
        // Only a mark at the very start is one.
        put(d, "inside.txt", "h\u{feff}i");
        assert_eq!(read_file(d, "inside.txt").unwrap().without_bom(), ("h\u{feff}i", false));
    }

    #[test]
    fn reports_the_line_endings_with_the_content() {
        let d = tmp();
        let d = d.path();
        put(d, "win.bat", "echo one\r\necho two\r\n");
        assert_eq!(read(d, "win.bat"), opened("echo one\r\necho two\r\n", Eol::Crlf, false));
        put(d, "unix.sh", "echo one\necho two\n");
        assert_eq!(read(d, "unix.sh"), opened("echo one\necho two\n", Eol::Lf, false));
        put(d, "mixed.txt", "one\r\ntwo\nthree\r\n");
        assert_eq!(read(d, "mixed.txt"), opened("one\r\ntwo\nthree\r\n", Eol::Crlf, true));
    }

    // ---- saving ----

    #[test]
    fn writes_and_reads_back_equal() {
        let d = tmp();
        let d = d.path();
        assert!(save(d, "new.txt", "content here", Eol::Lf).is_ok());
        assert_eq!(text(d, "new.txt"), "content here");
        assert_eq!(read(d, "new.txt"), opened("content here", Eol::Lf, false));
    }

    #[test]
    fn a_save_outside_the_root_is_refused() {
        let d = tmp();
        let d = d.path();
        assert_eq!(save(d, "../escape.txt", "bad", Eol::Lf), Err(FileError::InvalidPath));
    }

    #[test]
    fn writes_crlf_from_the_lf_only_text_an_editor_hands_back() {
        let d = tmp();
        let d = d.path();
        put(d, "win.bat", "one\r\ntwo\r\n");
        assert!(save(d, "win.bat", "one\ntwo\nthree\n", Eol::Crlf).is_ok());
        assert_eq!(text(d, "win.bat"), "one\r\ntwo\r\nthree\r\n");
    }

    #[test]
    fn an_lf_file_never_gains_crlf_and_crlf_text_does_not_double_the_cr() {
        let d = tmp();
        let d = d.path();
        assert!(save(d, "unix.sh", "one\ntwo\n", Eol::Lf).is_ok());
        assert_eq!(text(d, "unix.sh"), "one\ntwo\n");
        assert!(save(d, "x.txt", "one\r\ntwo\r\n", Eol::Crlf).is_ok());
        assert_eq!(text(d, "x.txt"), "one\r\ntwo\r\n");
    }

    #[test]
    fn a_crlf_file_round_trips_through_the_editor_byte_for_byte() {
        let d = tmp();
        let d = d.path();
        let original = "alpha\r\nbeta\r\ngamma\r\n";
        put(d, "rt.txt", original);
        let file = read_file(d, "rt.txt").unwrap();
        let through_editor = file.content.replace("\r\n", "\n").replace('\r', "\n");
        let expect = SaveExpect::Stamp(file.stamp);
        assert!(write_file(d, "rt.txt", &through_editor, file.eol, expect).is_ok());
        assert_eq!(text(d, "rt.txt"), original);
    }

    #[test]
    fn the_size_limit_applies_to_the_converted_text() {
        // Fits as LF, and only the CRLF expansion pushes it over.
        let d = tmp();
        let d = d.path();
        let content = "a\n".repeat(MAX_FILE_BYTES as usize / 2);
        assert!(save(d, "big.txt", &content, Eol::Lf).is_ok());
        assert_eq!(save(d, "big2.txt", &content, Eol::Crlf), Err(FileError::TooLarge));
        assert!(!d.join("big2.txt").exists());
    }

    // ---- save conflicts (#503) ----

    /// Opens foo.ts, then someone else rewrites it; returns what the editor opened.
    fn open_then_external_edit(d: &Path) -> FileText {
        put(d, "foo.ts", "original\n");
        let file = read_file(d, "foo.ts").unwrap();
        put(d, "foo.ts", "AN AGENT WROTE A WHOLE FEATURE HERE\n");
        file
    }

    #[test]
    fn refuses_a_save_over_a_file_that_changed_and_writes_nothing() {
        let d = tmp();
        let d = d.path();
        let file = open_then_external_edit(d);
        let edited = file.content + "x";
        let res = write_file(d, "foo.ts", &edited, Eol::Lf, SaveExpect::Stamp(file.stamp));
        assert_eq!(res, Err(FileError::Conflict));
        assert_eq!(text(d, "foo.ts"), "AN AGENT WROTE A WHOLE FEATURE HERE\n");
    }

    #[test]
    fn writes_when_the_file_is_still_the_version_read() {
        // The control for the refusal above: the same call, nothing in between.
        let d = tmp();
        let d = d.path();
        put(d, "foo.ts", "original\n");
        let file = read_file(d, "foo.ts").unwrap();
        let edited = file.content + "x";
        assert!(write_file(d, "foo.ts", &edited, Eol::Lf, SaveExpect::Stamp(file.stamp)).is_ok());
        assert_eq!(text(d, "foo.ts"), "original\nx");
    }

    #[test]
    fn what_a_save_that_broke_off_left_is_told_from_another_text() {
        let d = tmp();
        let d = d.path();
        let left = |content: &str| {
            put(d, "a.txt", content);
            left_of(d, "a.txt", "one\ntwo\n", Eol::Crlf)
        };
        for content in ["", "one", "one\r\ntwo\r\n"] {
            let stamp = left(content).expect(content);
            assert_eq!(SaveExpect::Stamp(stamp), seen(d, "a.txt"), "{content:?}");
        }
        for other in ["One", "one\ntwo\n", "one\r\ntwo\r\nthree"] {
            assert_eq!(left(other), None, "{other:?}");
        }
        assert_eq!(left_of(d, "gone.txt", "one", Eol::Lf), None);
        assert_eq!(left_of(d, "../a.txt", "one", Eol::Lf), None);
    }

    #[test]
    fn overwrite_saves_anyway() {
        let d = tmp();
        let d = d.path();
        let edited = open_then_external_edit(d).content + "x";
        assert!(write_file(d, "foo.ts", &edited, Eol::Lf, SaveExpect::Overwrite).is_ok());
        assert_eq!(text(d, "foo.ts"), "original\nx");
    }

    #[test]
    fn the_stamp_a_save_returns_lets_the_next_save_through() {
        let d = tmp();
        let d = d.path();
        put(d, "foo.ts", "original\n");
        let file = read_file(d, "foo.ts").unwrap();
        let opened = SaveExpect::Stamp(file.stamp);
        let first = write_file(d, "foo.ts", "one\n", Eol::Lf, opened).unwrap();
        assert_ne!(first, file.stamp);
        // A different size, not only different text: two writes this close can share one mtime
        // tick, and equal sizes would then give equal stamps (#601).
        let after_first = SaveExpect::Stamp(first);
        let second = write_file(d, "foo.ts", "two two\n", Eol::Lf, after_first).unwrap();
        assert_eq!(text(d, "foo.ts"), "two two\n");
        assert_ne!(second, first);
        // The superseded stamp is refused, so the returned one does real work.
        let third = write_file(d, "foo.ts", "three\n", Eol::Lf, after_first);
        assert_eq!(third, Err(FileError::Conflict));
    }

    #[test]
    fn a_file_deleted_on_disk_is_a_conflict_and_is_not_recreated() {
        let d = tmp();
        let d = d.path();
        put(d, "gone.ts", "original\n");
        let file = read_file(d, "gone.ts").unwrap();
        fs::remove_file(d.join("gone.ts")).unwrap();
        let res = write_file(d, "gone.ts", "edited\n", Eol::Lf, SaveExpect::Stamp(file.stamp));
        assert_eq!(res, Err(FileError::Conflict));
        assert!(!d.join("gone.ts").exists());
    }

    #[test]
    fn expecting_no_file_creates_one_but_not_over_one_that_appeared() {
        let d = tmp();
        let d = d.path();
        let absent = SaveExpect::Stamp(FileStamp::Absent);
        assert!(write_file(d, "fresh.txt", "hello\n", Eol::Lf, absent).is_ok());
        assert_eq!(text(d, "fresh.txt"), "hello\n");
        assert_eq!(write_file(d, "fresh.txt", "mine\n", Eol::Lf, absent), Err(FileError::Conflict));
        assert_eq!(text(d, "fresh.txt"), "hello\n");
    }

    #[test]
    fn a_folder_in_the_way_is_refused_never_written_through() {
        let d = tmp();
        let d = d.path();
        fs::create_dir(d.join("adir")).unwrap();
        let absent = SaveExpect::Stamp(FileStamp::Absent);
        assert!(write_file(d, "adir", "x", Eol::Lf, absent).is_err());
        assert!(d.join("adir").is_dir());
    }

    // ---- create, rename, delete ----

    #[test]
    fn creates_an_empty_file_with_its_folders() {
        let d = tmp();
        let d = d.path();
        assert_eq!(create_file(d, "sub/deep/new.txt"), Ok(()));
        assert_eq!(text(d, "sub/deep/new.txt"), "");
    }

    #[test]
    fn create_file_refuses_to_clobber_to_escape_and_the_root() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "keep");
        assert_eq!(create_file(d, "a.txt"), Err(FileError::Exists));
        assert_eq!(text(d, "a.txt"), "keep");
        assert_eq!(create_file(d, "../escape.txt"), Err(FileError::InvalidPath));
        assert_eq!(create_file(d, ""), Err(FileError::InvalidPath));
    }

    #[test]
    fn renames_and_moves_files_and_folders() {
        let d = tmp();
        let d = d.path();
        put(d, "old.txt", "body");
        assert_eq!(rename(d, "old.txt", "new.txt"), Ok(()));
        assert!(!d.join("old.txt").exists());
        assert_eq!(text(d, "new.txt"), "body");
        assert_eq!(rename(d, "new.txt", "sub/moved.txt"), Ok(()));
        assert_eq!(text(d, "sub/moved.txt"), "body");
        fs::create_dir(d.join("old")).unwrap();
        put(d, "old/inner.txt", "x");
        assert_eq!(rename(d, "old", "renamed"), Ok(()));
        assert!(!d.join("old").exists());
        assert_eq!(text(d, "renamed/inner.txt"), "x");
    }

    #[test]
    fn rename_refuses_an_existing_destination_and_a_missing_source() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "a");
        put(d, "b.txt", "b");
        assert_eq!(rename(d, "a.txt", "b.txt"), Err(FileError::Exists));
        assert_eq!(text(d, "a.txt"), "a");
        assert_eq!(text(d, "b.txt"), "b");
        assert_eq!(rename(d, "nope.txt", "x.txt"), Err(FileError::Gone));
    }

    #[test]
    fn rename_allows_a_case_only_rename_of_the_same_file() {
        let d = tmp();
        let d = d.path();
        put(d, "readme.txt", "body");
        assert_eq!(rename(d, "readme.txt", "README.txt"), Ok(()));
        assert_eq!(text(d, "README.txt"), "body");
    }

    #[test]
    fn rename_refuses_escapes_and_the_root() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "a");
        assert_eq!(rename(d, "a.txt", "../escape.txt"), Err(FileError::InvalidPath));
        assert_eq!(rename(d, "../escape.txt", "a.txt"), Err(FileError::InvalidPath));
        assert_eq!(rename(d, "", "x"), Err(FileError::InvalidPath));
        assert_eq!(rename(d, "a.txt", ""), Err(FileError::InvalidPath));
    }

    #[test]
    fn an_inode_of_zero_is_unknown_never_the_same_file() {
        // #155: FAT32 and exFAT say 0 for every file.
        assert!(!same_file_stat((0, 0), (0, 0)));
        assert!(!same_file_stat((5, 0), (5, 42)));
        assert!(!same_file_stat((5, 42), (5, 0)));
        assert!(same_file_stat((5, 42), (5, 42)));
        assert!(!same_file_stat((5, 42), (5, 43)));
        assert!(!same_file_stat((5, 42), (6, 42)));
    }

    #[test]
    fn creates_folders_but_never_over_an_entry() {
        let d = tmp();
        let d = d.path();
        assert_eq!(create_folder(d, "a/b/c"), Ok(()));
        assert!(d.join("a/b/c").is_dir());
        put(d, "f.txt", "keep");
        fs::create_dir(d.join("d")).unwrap();
        assert_eq!(create_folder(d, "f.txt"), Err(FileError::Exists));
        assert_eq!(create_folder(d, "d"), Err(FileError::Exists));
        assert_eq!(text(d, "f.txt"), "keep");
        assert_eq!(create_folder(d, "../escape"), Err(FileError::InvalidPath));
        assert_eq!(create_folder(d, ""), Err(FileError::InvalidPath));
    }

    #[test]
    fn deletes_files_and_folders_and_takes_gone_as_done() {
        let d = tmp();
        let d = d.path();
        put(d, "a.txt", "x");
        assert_eq!(delete(d, "a.txt"), Ok(()));
        assert!(!d.join("a.txt").exists());
        fs::create_dir_all(d.join("sub/deep")).unwrap();
        put(d, "sub/deep/f.txt", "x");
        assert_eq!(delete(d, "sub"), Ok(()));
        assert!(!d.join("sub").exists());
        assert_eq!(delete(d, "gone.txt"), Ok(()));
    }

    #[test]
    fn never_deletes_the_root_or_outside_it() {
        let d = tmp();
        let d = d.path();
        assert_eq!(delete(d, ""), Err(FileError::InvalidPath));
        assert_eq!(delete(d, "."), Err(FileError::InvalidPath));
        assert_eq!(delete(d, "../escape"), Err(FileError::InvalidPath));
        assert!(d.exists());
    }

    // ---- symlinks (always run on the Linux CI; no silent skip) ----

    #[cfg(unix)]
    mod links {
        use super::*;
        use std::os::unix::fs::symlink;

        /// A workspace, and a folder outside it holding secrets.
        fn setup() -> (TempDir, TempDir) {
            let (ws, outside) = (tmp(), tmp());
            put(outside.path(), "secret.txt", "TOP SECRET");
            fs::create_dir(outside.path().join("sub")).unwrap();
            put(outside.path(), "sub/inner.txt", "INNER SECRET");
            (ws, outside)
        }

        #[test]
        fn a_link_out_of_the_root_is_refused_everywhere() {
            let (ws, outside) = setup();
            let (d, out) = (ws.path(), outside.path());
            symlink(out.join("secret.txt"), d.join("leak.txt")).unwrap();
            assert_eq!(safe_resolve_real(d, "leak.txt"), None);
            assert_eq!(read(d, "leak.txt"), Err(Unreadable::Missing));
            let res = write_file(d, "leak.txt", "PWNED", Eol::Lf, SaveExpect::Overwrite);
            assert_eq!(res, Err(FileError::InvalidPath));
            assert_eq!(delete(d, "leak.txt"), Err(FileError::InvalidPath));
            assert_eq!(text(out, "secret.txt"), "TOP SECRET");
        }

        #[test]
        fn a_linked_folder_out_of_the_root_is_neither_listed_nor_read_through() {
            let (ws, outside) = setup();
            let d = ws.path();
            symlink(outside.path().join("sub"), d.join("linkdir")).unwrap();
            assert_eq!(list_dir(d, "linkdir"), None);
            assert_eq!(read(d, "linkdir/inner.txt"), Err(Unreadable::Missing));
        }

        #[test]
        fn a_link_inside_the_root_reads_and_saves_through() {
            // #263: a bare O_NOFOLLOW open fails ELOOP on the link, so the file would open and
            // edit but never save.
            let d = tmp();
            let d = d.path();
            fs::create_dir(d.join("docs")).unwrap();
            put(d, "real.txt", "old");
            symlink(d.join("real.txt"), d.join("docs/link.txt")).unwrap();
            assert_eq!(read(d, "docs/link.txt"), opened("old", Eol::Lf, false));
            assert!(save(d, "docs/link.txt", "new", Eol::Lf).is_ok());
            assert_eq!(text(d, "real.txt"), "new");
        }

        #[test]
        fn the_no_follow_write_takes_an_inner_link_and_refuses_an_escaping_one() {
            // #159: the check and the write are separate calls; the checked real path, and
            // O_NOFOLLOW from there on, keep a link swapped in between from redirecting the write.
            let (ws, outside) = setup();
            let (d, out) = (ws.path(), outside.path());
            put(d, "real.txt", "ORIGINAL");
            symlink(d.join("real.txt"), d.join("alias.txt")).unwrap();
            assert!(save(d, "alias.txt", "THROUGH LINK", Eol::Lf).is_ok());
            assert_eq!(text(d, "real.txt"), "THROUGH LINK");
            // The open itself, with the escaping link already in place past the path check.
            symlink(out.join("secret.txt"), d.join("escape.txt")).unwrap();
            assert!(file_save::save(&d.join("escape.txt"), b"PWNED", || true).is_err());
            assert_eq!(text(out, "secret.txt"), "TOP SECRET");
        }

        #[test]
        fn a_link_is_never_renamed_onto_what_it_points_at() {
            // The two stat as one file, but the rename would put the link in its target's place.
            let d = tmp();
            let d = d.path();
            put(d, "real.txt", "content");
            symlink(d.join("real.txt"), d.join("link.txt")).unwrap();
            assert_eq!(rename(d, "link.txt", "real.txt"), Err(FileError::Exists));
            assert_eq!(text(d, "real.txt"), "content");
        }

        #[test]
        fn nothing_is_created_over_a_dangling_link() {
            let d = tmp();
            let d = d.path();
            symlink(d.join("missing"), d.join("broken")).unwrap();
            assert_eq!(create_file(d, "broken"), Err(FileError::Exists));
            assert_eq!(create_folder(d, "broken"), Err(FileError::Exists));
            assert!(!d.join("missing").exists());
        }

        #[test]
        fn a_listing_follows_an_inner_link_to_a_folder() {
            let d = tmp();
            let d = d.path();
            fs::create_dir(d.join("real")).unwrap();
            symlink(d.join("real"), d.join("alias")).unwrap();
            symlink(d.join("missing"), d.join("broken")).unwrap();
            let list = list_dir(d, "").unwrap();
            assert_eq!(names(&list), ["alias", "real", "broken"]);
        }

        #[test]
        fn a_printed_path_through_a_link_out_of_the_root_is_not_linked() {
            let (ws, outside) = setup();
            let d = ws.path();
            symlink(outside.path().join("sub"), d.join("linked")).unwrap();
            assert_eq!(terminal_path_resolver(d, Some(d), d)("linked/inner.txt"), None);
            // The link itself works: the file is readable through it.
            assert_eq!(text(d, "linked/inner.txt"), "INNER SECRET");
        }

        /// #506: a printed path is never looked up through a link, not even one that stays in the
        /// root: a repository's link to `\\host\share` connects there at the first look through it.
        #[test]
        fn a_printed_path_through_any_link_in_the_root_is_not_linked() {
            let d = tmp();
            let d = d.path();
            fs::create_dir(d.join("src")).unwrap();
            put(d, "src/a.ts", "x");
            symlink(d.join("src"), d.join("alias")).unwrap();
            symlink(d.join("src/a.ts"), d.join("a.ts")).unwrap();
            let mut resolve_one = terminal_path_resolver(d, Some(d), d);
            assert_eq!(resolve_one("src/a.ts").as_deref(), Some("src/a.ts"));
            assert_eq!(resolve_one("alias/a.ts"), None, "through a folder link");
            assert_eq!(resolve_one("a.ts"), None, "a link to a file");
        }

        #[test]
        fn printed_paths_answer_against_the_real_root_of_a_linked_workspace() {
            let parent = tmp();
            let p = parent.path();
            fs::create_dir_all(p.join("ws/src")).unwrap();
            put(p, "ws/src/a.ts", "x");
            put(p, "secret.txt", "outside");
            symlink(p.join("ws"), p.join("ws-link")).unwrap();
            let via = p.join("ws-link");
            let mut resolve_one = terminal_path_resolver(&via, Some(&via), p);
            assert_eq!(resolve_one("src/a.ts").as_deref(), Some("src/a.ts"));
            assert_eq!(resolve_one("../secret.txt"), None);
        }
    }

    // ---- Windows: names it would rewrite, devices, junctions (no privilege needed) ----

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::process::Command;

        /// A junction at `link` to the folder `target`.
        fn junction(link: &Path, target: &Path) {
            let out = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(out.status.success(), "mklink /J: {}", String::from_utf8_lossy(&out.stderr));
        }

        /// `parent/ws` holding `notes`, and a folder beside it with a secret.
        fn setup() -> (TempDir, PathBuf) {
            let parent = tmp();
            let root = parent.path().join("ws");
            fs::create_dir(&root).unwrap();
            put(&root, "notes", "keep");
            fs::create_dir(parent.path().join("outside")).unwrap();
            put(parent.path(), "outside/secret.txt", "TOP SECRET");
            (parent, root)
        }

        #[test]
        fn a_name_windows_would_trim_never_reaches_the_root_or_its_neighbour() {
            // A plain Win32 path drops trailing dots and spaces: `ws\...` IS `ws`, `notes.` IS
            // `notes`. A namespaced path (`\\?\`) deletes nothing here.
            let (_parent, root) = setup();
            for rel in ["...", " ", ". ", "notes.", "notes "] {
                assert_eq!(delete(&root, rel), Ok(()), "{rel:?}: nothing there, so done");
                assert!(root.is_dir() && text(&root, "notes") == "keep", "{rel:?}");
            }
            assert_eq!(read(&root, "notes."), Err(Unreadable::Missing));
            assert!(save(&root, "notes.", "other", Eol::Lf).is_ok());
            assert_eq!(text(&root, "notes"), "keep");
            assert_eq!(names(&list_dir(&root, "").unwrap()), ["notes", "notes."]);
            assert_eq!(read(&root, "notes."), opened("other", Eol::Lf, false));
        }

        #[test]
        fn a_file_named_like_a_device_is_a_file() {
            // Git Bash leaves `nul` files behind (`> nul`); a plain path opens the NUL device.
            let (_parent, root) = setup();
            assert_eq!(create_file(&root, "nul"), Ok(()));
            assert!(save(&root, "nul", "kept", Eol::Lf).is_ok());
            assert_eq!(read(&root, "nul"), opened("kept", Eol::Lf, false));
            assert_eq!(names(&list_dir(&root, "").unwrap()), ["notes", "nul"]);
            assert_eq!(delete(&root, "nul"), Ok(()));
            assert_eq!(names(&list_dir(&root, "").unwrap()), ["notes"]);
        }

        #[test]
        fn a_junction_out_of_the_root_is_refused_everywhere() {
            // The test that goes red without the real path's check.
            let (parent, root) = setup();
            junction(&root.join("linkdir"), &parent.path().join("outside"));
            assert_eq!(list_dir(&root, "linkdir"), None);
            assert_eq!(read(&root, "linkdir/secret.txt"), Err(Unreadable::Missing));
            let res =
                write_file(&root, "linkdir/secret.txt", "PWNED", Eol::Lf, SaveExpect::Overwrite);
            assert_eq!(res, Err(FileError::InvalidPath));
            assert_eq!(delete(&root, "linkdir/secret.txt"), Err(FileError::InvalidPath));
            assert_eq!(text(parent.path(), "outside/secret.txt"), "TOP SECRET");
        }

        #[test]
        fn a_link_to_a_share_is_listed_as_a_file_and_not_looked_through() {
            // A real link to a share needs a privilege, so the look at the link's text is told.
            let (_parent, root) = setup();
            fs::create_dir(root.join("real")).unwrap();
            junction(&root.join("alias"), &root.join("real"));
            junction(&root.join("share"), &root.join("real"));
            let real = fs::canonicalize(&root).unwrap();
            let away = |folder: &Path, link: &Path| {
                assert_eq!(folder, real, "the folder as it really is");
                link == Path::new("share")
            };
            let list = list_but(&root, "", &away).unwrap();
            let dir = |name: &str| list.entries.iter().find(|e| e.name == name).unwrap().dir;
            assert_eq!((dir("real"), dir("alias"), dir("share")), (true, true, false));
        }

        #[test]
        fn deleting_a_junction_removes_the_link_not_what_it_points_at() {
            let (_parent, root) = setup();
            fs::create_dir(root.join("real")).unwrap();
            put(&root, "real/x.txt", "x");
            junction(&root.join("alias"), &root.join("real"));
            assert_eq!(delete(&root, "alias"), Ok(()));
            assert!(fs::symlink_metadata(root.join("alias")).is_err());
            assert_eq!(text(&root, "real/x.txt"), "x");
        }

        #[test]
        fn a_junction_onto_the_root_is_never_acted_through() {
            let (_parent, root) = setup();
            junction(&root.join("loop"), &root);
            assert_eq!(delete(&root, "loop"), Err(FileError::InvalidPath));
            assert_eq!(rename(&root, "loop", "moved"), Err(FileError::InvalidPath));
            assert_eq!(text(&root, "notes"), "keep");
        }

        #[test]
        fn a_link_is_never_renamed_onto_what_it_points_at() {
            // Both canonicalise to one folder, which is no case-only rename of one entry.
            let (_parent, root) = setup();
            fs::create_dir(root.join("real")).unwrap();
            put(&root, "real/x.txt", "x");
            junction(&root.join("alias"), &root.join("real"));
            assert_eq!(rename(&root, "alias", "real"), Err(FileError::Exists));
            assert_eq!(text(&root, "real/x.txt"), "x");
        }

        #[test]
        fn printed_paths_answer_against_the_real_root_of_a_junctioned_workspace() {
            let (parent, root) = setup();
            let p = parent.path();
            put(&root, "a.ts", "x");
            junction(&p.join("ws-link"), &root);
            let via = p.join("ws-link");
            let mut resolve_one = terminal_path_resolver(&via, Some(&via), p);
            assert_eq!(resolve_one("a.ts").as_deref(), Some("a.ts"));
            assert_eq!(resolve_one("../outside/secret.txt"), None);
            assert_eq!(resolve_one("a.ts."), None);
        }

        /// #506: never through a junction inside the root, even one that stays in it.
        #[test]
        fn a_printed_path_through_a_junction_in_the_root_is_not_linked() {
            let (parent, root) = setup();
            fs::create_dir(root.join("real")).unwrap();
            put(&root, "real/x.txt", "x");
            junction(&root.join("alias"), &root.join("real"));
            let mut resolve_one = terminal_path_resolver(&root, Some(&root), parent.path());
            assert_eq!(resolve_one("real/x.txt").as_deref(), Some("real/x.txt"));
            assert_eq!(resolve_one("alias/x.txt"), None);
        }
    }

    // ---- paths printed in a pane (#848) ----

    /// A root and home as absolute paths on this platform (`C:\ws\app` on Windows).
    fn ws() -> (PathBuf, PathBuf) {
        (std::path::absolute("/ws/app").unwrap(), std::path::absolute("/ws").unwrap())
    }

    #[test]
    fn a_relative_printed_path_resolves_against_the_pane_cwd() {
        let (root, home) = ws();
        let t = |base: &Path, raw: &str| terminal_path_target(&root, Some(base), &home, raw);
        assert_eq!(t(&root, "src/main/foo.ts").as_deref(), Some("src/main/foo.ts"));
        assert_eq!(t(&root.join("src"), "main/foo.ts").as_deref(), Some("src/main/foo.ts"));
        assert_eq!(t(&root.join("src/main"), "../shared/x.ts").as_deref(), Some("src/shared/x.ts"));
        // A cwd outside the root may still point back into it.
        assert_eq!(t(&home, "app/src/x.ts").as_deref(), Some("src/x.ts"));
    }

    #[test]
    fn absolute_and_home_paths_must_land_inside_the_root() {
        let (root, home) = ws();
        let t = |raw: &str| terminal_path_target(&root, Some(&root), &home, raw);
        assert_eq!(t(s(&root.join("README.md"))).as_deref(), Some("README.md"));
        assert_eq!(t("~/app/notes.md").as_deref(), Some("notes.md"));
        assert_eq!(t("~/other/notes.md"), None);
    }

    #[test]
    fn everything_outside_the_root_is_refused() {
        let (root, home) = ws();
        let t = |base: &Path, raw: &str| terminal_path_target(&root, Some(base), &home, raw);
        assert_eq!(t(&root, s(&std::path::absolute("/etc/passwd").unwrap())), None);
        assert_eq!(t(&root, "../secret.txt"), None);
        assert_eq!(t(&root, "../../../../etc/passwd"), None);
        assert_eq!(t(&root, s(&std::path::absolute("/ws/app-evil/x.ts").unwrap())), None);
        // A pane cwd outside the root does not widen it.
        assert_eq!(t(&std::path::absolute("/elsewhere").unwrap(), "x.ts"), None);
    }

    #[test]
    fn the_root_itself_is_no_file_and_a_relative_path_needs_a_cwd() {
        let (root, home) = ws();
        assert_eq!(terminal_path_target(&root, Some(&root), &home, "."), None);
        assert_eq!(terminal_path_target(&root, Some(&root), &home, s(&root)), None);
        assert_eq!(terminal_path_target(&root, None, &home, "src/x.ts"), None);
    }

    #[test]
    fn printed_paths_are_refused_on_their_shape() {
        let (root, home) = ws();
        let t = |raw: &str| terminal_path_target(&root, Some(&root), &home, raw);
        let deep = |n: usize| format!("{}x.ts", "a/".repeat(n - 1));
        let cap = MAX_TERMINAL_PATH_SEGMENTS;
        assert_eq!(t(&deep(cap)), Some(deep(cap)));
        assert_eq!(t(&deep(cap + 1)), None);
        assert_eq!(t("//attacker/share/x.txt"), None);
        assert_eq!(t("a\u{0}.ts"), None);
        assert_eq!(t(""), None);
        assert_eq!(t(&format!("{}x.ts", "a/".repeat(600))), None);
    }

    #[cfg(windows)]
    #[test]
    fn unc_and_device_paths_are_refused_on_their_shape() {
        let (root, home) = ws();
        for p in [r"\\attacker\share\x.txt", r"\\?\C:\x.txt", r"\\.\pipe\x"] {
            assert_eq!(terminal_path_target(&root, Some(&root), &home, p), None, "{p}");
        }
        let unc_home = Path::new(r"\\attacker\share");
        assert_eq!(terminal_path_target(&root, Some(&root), unc_home, "~/x.txt"), None);
    }

    /// A workspace `parent/ws` with `src/a.ts`, and files beside it outside the root.
    fn printed_fixture() -> (TempDir, PathBuf) {
        let parent = tmp();
        let root = parent.path().join("ws");
        fs::create_dir_all(root.join("src")).unwrap();
        put(&root, "src/a.ts", "export const a = 1\n");
        put(parent.path(), "secret.txt", "outside the workspace");
        (parent, root)
    }

    #[test]
    fn links_an_existing_file_inside_the_root_but_no_folder_and_nothing_missing() {
        let (parent, root) = printed_fixture();
        let p = parent.path();
        let one = |base: &Path, raw: &str| terminal_path_resolver(&root, Some(base), p)(raw);
        assert_eq!(one(&root, "src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(one(&root.join("src"), "a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(one(&root, s(&root.join("src/a.ts"))).as_deref(), Some("src/a.ts"));
        assert_eq!(one(&root, "src/missing.ts"), None);
        assert_eq!(one(&root, "src"), None);
    }

    #[test]
    fn an_existing_file_outside_the_root_is_not_linked() {
        let (parent, root) = printed_fixture();
        let p = parent.path();
        let one = |root: &Path, raw: &str| terminal_path_resolver(root, Some(root), p)(raw);
        assert_eq!(one(&root, s(&p.join("secret.txt"))), None);
        assert_eq!(one(&root, "../secret.txt"), None);
        assert_eq!(one(&root, "~/secret.txt"), None);
        // The control: with the root widened to hold it, the same file is found.
        let widened = terminal_path_resolver(p, Some(&root), p)("../secret.txt");
        assert_eq!(widened.as_deref(), Some("secret.txt"));
    }

    #[test]
    fn a_batch_answers_a_repeated_string_the_same() {
        let (parent, root) = printed_fixture();
        let mut one = terminal_path_resolver(&root, Some(&root), parent.path());
        assert_eq!(one("src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(one("src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(one("src/missing.ts"), None);
        assert_eq!(one("src/missing.ts"), None);
    }

    #[test]
    fn a_printed_path_comes_back_in_its_on_disk_spelling() {
        // Only where the disk ignores case (Windows, macOS): there `SRC/A.TS` names `src/a.ts`,
        // and the panel keys the open file by that string.
        let probe = tmp();
        put(probe.path(), "probe.txt", "");
        if !probe.path().join("PROBE.TXT").exists() {
            return;
        }
        let (parent, root) = printed_fixture();
        let one = |raw: &str| terminal_path_resolver(&root, Some(&root), parent.path())(raw);
        assert_eq!(one("SRC/A.TS").as_deref(), Some("src/a.ts"));
        assert_eq!(one(s(&root.join("Src").join("A.ts"))).as_deref(), Some("src/a.ts"));
    }
}
