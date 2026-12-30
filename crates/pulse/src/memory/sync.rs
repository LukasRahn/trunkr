//! Memory sync's side of a bucket on this device (#280): which memory folder a synced bucket
//! is here, its notes as the sync sees them, and writing into it while Claude Code may write the
//! same files at any time, under no lock this app could honour. UI-free; the merge is not here.
//!
//! A bucket's folder is found on disk, never only computed: Claude Code made it, or the bucket
//! waits and nothing is read, written or deleted there. Nothing is written through a link, and
//! nothing over what changed since the round read it.

use super::{
    BucketRef, MEMORY_INDEX, Profile, append_row, index_line_matches, index_row_fields,
    mangle_project_dir, memory_dir_for,
};
use crate::notes::{has_suffix_ci, is_note_file};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trunkr_config::atomic::write_atomic;
use trunkr_core::memory_note::{MAX_NOTE_BYTES, MAX_ROW_BYTES, is_note_name, note_key, row_ok};
use trunkr_core::names;
use trunkr_core::path_links::{effective_path, is_under, remap_path, ws_link_key};
use trunkr_git::agent_folder::checkout_of;

/// Larger than any `MEMORY.md` Claude Code keeps; a larger one leaves the bucket as it is.
const MAX_INDEX_BYTES: usize = 4 << 20;
/// A write's temporary file in a memory folder: no `.md`, so neither this app nor Claude Code
/// takes a leftover for a note.
const PART_PREFIX: &str = names::PART_PREFIX;
/// How old a temporary file is before [`sweep_parts`] takes it for a leftover.
const PART_LIFE: Duration = Duration::from_secs(24 * 60 * 60);

// ---- which folder ------------------------------------------------------------------------------

/// A synced bucket's key: a saved workspace by its id, or a memory folder the user picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    Workspace(&'a str),
    /// `~`, `~/…` under the home folder, else absolute; `/` between segments.
    Folder(&'a str),
}

impl<'a> Key<'a> {
    /// `ws:<id>`, or `folder:<path>` in its grammar; `None` for any other key, which the payload
    /// passes on untouched and this device never uses.
    pub fn parse(key: &'a str) -> Option<Key<'a>> {
        if let Some(id) = key.strip_prefix("ws:") {
            return (!id.is_empty() && !id.contains(char::is_control))
                .then_some(Key::Workspace(id));
        }
        key.strip_prefix("folder:").filter(|p| folder_grammar(p)).map(Key::Folder)
    }
}

/// A `folder:` key's path: `~`, `~/a`, `/a` or `C:/a`, its segments neither empty (so no network
/// path and no `/` at the end) nor `.` or `..`, and without `\`, `:` or a control character.
fn folder_grammar(path: &str) -> bool {
    let b = path.as_bytes();
    let rest = if path == "~" {
        return true;
    } else if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix('/')) {
        rest
    } else if b.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":/" {
        &path[3..]
    } else {
        return false;
    };
    let segment = |s: &str| {
        let odd = s.contains(['\\', ':']) || s.contains(char::is_control);
        !s.is_empty() && s != "." && s != ".." && !odd
    };
    rest.split('/').all(segment)
}

/// The `folder:` key of the folder `path` on this device: under `home` as `~/…`, so every device
/// maps it to its own home folder. `None` where the grammar refuses it (a network path, a `..`).
pub fn folder_key(path: &str, home: &str) -> Option<String> {
    let under_home = !home.is_empty() && is_under(path, home);
    let path = if under_home { remap_path(path, home, "~") } else { path.replace('\\', "/") };
    let path = path.trim_end_matches('/');
    folder_grammar(path).then(|| format!("folder:{path}"))
}

/// Where a picked folder is on this device: its re-link (`memory:<path>` in the device-local
/// `pathLinks`), else the key's path with this device's home folder for `~`. `None` for a `~` path
/// while the home folder is not known.
pub fn picked_folder(config: &Map<String, Value>, path: &str, home: &str) -> Option<String> {
    let linked = effective_path(config, path, &format!("memory:{path}"));
    if linked != path {
        return Some(linked.to_owned());
    }
    if path == "~" || path.starts_with("~/") {
        return (!home.is_empty()).then(|| remap_path(path, "~", home));
    }
    Some(path.to_owned())
}

/// A saved workspace's folder on this device: its re-link, else its synced `rootCwd`.
pub fn workspace_folder<'a>(config: &'a Map<String, Value>, id: &str) -> Option<&'a str> {
    let list = config.get("workspaces")?.as_array()?;
    let ws = list.iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id))?;
    let root = ws.get("rootCwd")?.as_str().filter(|r| !r.is_empty())?;
    Some(effective_path(config, root, &ws_link_key(id)))
}

/// What a synced bucket is on this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Here(MemoryFolder),
    /// Not here yet: nothing is read, written or deleted for it, and the vault keeps its notes.
    Waits(Wait),
    /// Not this device's to sync: a key outside the grammar, a workspace it does not have, a
    /// Claude account it does not have (#388).
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The folder is not on this device or not read here: a network path (it may have come from
    /// another device, and a look at it would log in to that host), a `..` in it, a link or
    /// junction on the way (Claude Code reads the real path's memory), a repository `preflight`
    /// refuses.
    Folder,
    /// Claude Code has kept no memory for it here ("Waits for Claude Code in <name>"). For good
    /// where its memory folder is a link, or its path so long that Claude Code shortens the name:
    /// a limit of this version.
    Claude,
}

/// A synced bucket's memory folder on this device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFolder {
    /// The bucket's folder here: the workspace's, or the picked one.
    pub folder: String,
    /// The checkout whose memory it is: `folder` itself outside a repository.
    pub checkout: PathBuf,
    /// The memory panel's name for it.
    pub bucket: BucketRef,
    /// `<profile>/projects/<project>/memory`.
    pub dir: PathBuf,
    /// The memory folder's identity, kept in the base: another at the same path was made again.
    pub id: String,
    /// The volume it is on outside Windows: with `id`, one folder within a round. Not kept: macOS
    /// numbers its volumes as they mount.
    pub disk: String,
}

impl MemoryFolder {
    /// Whether the folder is the checkout itself, not a worktree of it or a folder inside it.
    pub fn at_checkout(&self) -> bool {
        let checkout = self.checkout.to_string_lossy();
        is_under(&self.folder, &checkout) && is_under(&checkout, &self.folder)
    }
}

/// The memory folder of the bucket `key` for the Claude profile `profile` (`default`: System) on
/// this device: the folder (a workspace's re-link or `rootCwd`, a picked folder's re-link or path,
/// `~` this device's home folder), the checkout whose memory Claude Code keeps for it
/// (`trunkr_git`'s reading, so no git runs), and that checkout's memory folder in the profile,
/// which Claude Code must have made.
pub fn find(
    key: &str,
    profile: &str,
    config: &Map<String, Value>,
    profiles: &[Profile],
    home: &str,
) -> Found {
    if !profiles.iter().any(|p| p.id == profile) {
        return Found::Skipped;
    }
    let folder = match Key::parse(key) {
        Some(Key::Workspace(id)) => workspace_folder(config, id).map(str::to_owned),
        Some(Key::Folder(path)) => match picked_folder(config, path, home) {
            Some(folder) => Some(folder),
            None => return Found::Waits(Wait::Folder),
        },
        None => None,
    };
    let Some(folder) = folder else { return Found::Skipped };
    let Some(checkout) = checkout_of(&folder) else { return Found::Waits(Wait::Folder) };
    let Some(path) = checkout.to_str() else { return Found::Waits(Wait::Folder) };
    let bucket = BucketRef { profile: profile.into(), project: mangle_project_dir(path) };
    let Ok(dir) = memory_dir_for(&bucket, profiles) else { return Found::Waits(Wait::Claude) };
    // A link is no folder here (on Windows, a junction neither).
    let real_dir = |p: &Path| fs::symlink_metadata(p).ok().filter(fs::Metadata::is_dir);
    let (Some(_), Some(meta)) = (dir.parent().and_then(real_dir), real_dir(&dir)) else {
        return Found::Waits(Wait::Claude);
    };
    let Some((id, disk)) = folder_id(&dir, &meta) else { return Found::Waits(Wait::Folder) };
    Found::Here(MemoryFolder { folder, checkout, bucket, id, disk, dir })
}

/// A folder's identity beside its path. On Windows its volume and file index (NTFS hands an index
/// out again only with a new sequence number in its high bits) and its creation time, which alone
/// repeats within a clock tick.
/// `None` when the folder cannot be opened for its index: the creation time alone could be two
/// folders'.
#[cfg(windows)]
fn folder_id(dir: &Path, meta: &fs::Metadata) -> Option<(String, String)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
    };
    // No access right asked: the file index needs none, and a program holding the folder unshared
    // cannot then make it look made again.
    let open = OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir);
    let index = open.ok().and_then(|folder| {
        // SAFETY: a plain-data struct the call fills, and a handle that lives through the call.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(folder.as_raw_handle(), &mut info) } != 0;
        let (volume, high, low) =
            (info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow);
        ok.then(|| format!("{volume:x}:{high:x}:{low:x}"))
    });
    Some((format!("{} created {}", index?, meta.creation_time()), String::new()))
}

/// A folder's identity beside its path: its inode, with its birth time where the file system keeps
/// one (a freed inode is often handed out again at once); and apart from it, its device.
// shortcut: a folder wiped and made again within one tick of the file system's clock, on an inode
// handed out again at once (or where there is no birth time), keeps its identity; the mass-delete
// hold still covers a bucket of more than one note. Add the inode's generation if that is met.
#[cfg(unix)]
fn folder_id(_dir: &Path, meta: &fs::Metadata) -> Option<(String, String)> {
    use std::os::unix::fs::MetadataExt;
    let since = |t: SystemTime| t.duration_since(UNIX_EPOCH).ok();
    let born = meta.created().ok().and_then(since).map_or(0, |d| d.as_nanos());
    Some((format!("{}:{born}", meta.ino()), meta.dev().to_string()))
}

/// A saved workspace whose memory folder here is one that several share (a repository and its
/// worktrees), as [`owner`] weighs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sharer<'a> {
    pub id: &'a str,
    /// It has a base read from this very memory folder: it synced it before.
    pub has_base: bool,
    /// The vault holds its key for this profile.
    pub in_vault: bool,
    /// Its folder is the checkout itself ([`MemoryFolder::at_checkout`]).
    pub at_checkout: bool,
}

/// Which of the saved workspaces (on or off) sharing one memory folder syncs it; the others say
/// "Synced through" it. One with a base keeps it, so a workspace saved later never takes it over;
/// then one whose key the vault holds, so a device that joins later syncs it under that key; then
/// the one on the checkout itself. The smallest id among equals: the same on every device, whatever
/// order each keeps its workspaces in.
pub fn owner<'a>(sharers: &[Sharer<'a>]) -> Option<&'a str> {
    let first = |pick: fn(&Sharer) -> bool| sharers.iter().filter(|s| pick(s)).map(|s| s.id).min();
    first(|s| s.has_base)
        .or_else(|| first(|s| s.in_vault))
        .or_else(|| first(|s| s.at_checkout))
        .or_else(|| first(|_| true))
}

// ---- reading -----------------------------------------------------------------------------------

/// Which version of a file a round read: its modified time, its length and a hash of its bytes,
/// so a rewrite of the same length within the file system's time step (exFAT: 2 seconds) is still
/// seen. Compared for equality only, within one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    hash: u64,
}

/// A note as this device read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadNote {
    /// Its file name as this device spells it.
    pub name: String,
    pub text: String,
    /// Its modified time, in ms since the epoch.
    pub at: i64,
    pub stamp: Stamp,
}

/// A bucket's memory folder as memory sync sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadBucket {
    pub notes: Vec<ReadNote>,
    /// The `.md` files that are not notes this round (a link, too large, not UTF-8, a name not
    /// every system can hold, one of two names that differ only in case): they say nothing, and
    /// are never written over nor deleted.
    pub unseen: Vec<String>,
    /// `MEMORY.md` ("" while there is none), where each note's row is read.
    pub index: String,
}

/// Reads the memory folder `dir` as [`find`] found it. An error where it cannot be listed or its
/// index cannot be read: a note missed would count as deleted, so the round leaves the bucket.
pub fn read_bucket(dir: &Path) -> io::Result<ReadBucket> {
    let index = read_index(dir)?.0;
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        // A name that is not UTF-8 can be no synced note.
        if let Ok(name) = entry?.file_name().into_string() {
            names.extend(Some(name).filter(|n| is_note_file(n)));
        }
    }
    names.sort();
    let mut per_key: HashMap<String, usize> = HashMap::new();
    for name in &names {
        *per_key.entry(note_key(name)).or_default() += 1;
    }
    let text = |name: &str| {
        let (bytes, stamp) = read_plain(&dir.join(name), MAX_NOTE_BYTES).ok()??;
        Some((String::from_utf8(bytes).ok()?, stamp))
    };
    let mut out = ReadBucket { index, ..ReadBucket::default() };
    for name in names {
        let one = per_key[&note_key(&name)] == 1 && is_note_name(&name);
        match one.then(|| text(&name)).flatten() {
            Some((text, stamp)) => out.notes.push(ReadNote { name, text, at: ms(stamp), stamp }),
            None => out.unseen.push(name),
        }
    }
    Ok(out)
}

fn ms(stamp: Stamp) -> i64 {
    let since = |t: SystemTime| t.duration_since(UNIX_EPOCH).ok();
    stamp.modified.and_then(since).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The bytes of the plain file at `path`, at most `max` of them (`None` for more), with the stamp
/// of what was read. A link, a reparse point or anything but a plain file is an error: it is opened
/// without following a link and without waiting (a FIFO would hold the round).
fn read_plain(path: &Path, max: usize) -> io::Result<Option<(Vec<u8>, Stamp)>> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link itself, refused below.
        open.custom_flags(0x0020_0000);
    }
    let file = open.open(path)?;
    // The stat before the read: a rewrite between the two pairs the old time with the new bytes,
    // which the next check sees as changed.
    let meta = file.metadata()?;
    if !meta.is_file() || reparse_point(&meta) {
        return Err(io::Error::other("not a plain file"));
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Ok(None);
    }
    // Being written in place as it was read (the memory panel saves so): half a text is no version.
    if bytes.len() as u64 != meta.len() {
        return Err(io::Error::other("changed while read"));
    }
    let mut hash = DefaultHasher::new();
    hash.write(&bytes);
    let stamp = Stamp { modified: meta.modified().ok(), len: meta.len(), hash: hash.finish() };
    Ok(Some((bytes, stamp)))
}

#[cfg(windows)]
fn reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse_point(_: &fs::Metadata) -> bool {
    false
}

/// The stamp of the note at `path` now; `None` where there is no plain file of a note's size.
fn note_stamp(path: &Path) -> Option<Stamp> {
    read_plain(path, MAX_NOTE_BYTES).ok().flatten().map(|(_, stamp)| stamp)
}

/// `MEMORY.md` and its stamp: `("", None)` while there is none. Not UTF-8 is an error: its rows
/// cannot be read, and a rewrite would damage it.
fn read_index(dir: &Path) -> io::Result<(String, Option<Stamp>)> {
    match read_plain(&dir.join(MEMORY_INDEX), MAX_INDEX_BYTES) {
        Ok(Some((bytes, stamp))) => match String::from_utf8(bytes) {
            Ok(text) => Ok((text, Some(stamp))),
            Err(_) => Err(io::Error::new(ErrorKind::InvalidData, "index is not UTF-8")),
        },
        Ok(None) => Err(io::Error::other("index too large")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok((String::new(), None)),
        Err(e) => Err(e),
    }
}

// ---- writing -----------------------------------------------------------------------------------

/// Why a write into a memory folder did not happen. Nothing was written over in any case.
#[derive(Debug)]
pub enum WriteError {
    /// The note, a file that took a new note's name, or the index changed since this round read
    /// it: left for the next round.
    Changed,
    /// Not what memory sync writes: a name not every system can hold, a text over the cap, a row
    /// that is not the note's own one line.
    Refused,
    Io(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> Self {
        WriteError::Io(e)
    }
}

/// Writes `text` as the note `name` (as this device spells it): over the version `expect` names,
/// or as a new note while it is `None`. Its row lands in `MEMORY.md` first, and the note only once
/// it did: `row` in place of the note's row there (or after the last line), or with `row` `None` for
/// a new note one made from its frontmatter while the index has none (a note already here keeps
/// the index as it is: a row the user removed is not put back). `row` links `name` as spelt here: a
/// caller re-spells a row that came with another device's spelling, or passes `None`. What changed
/// since this round read it is left as it is: the note, a file that took a new note's name in any
/// case, the index. The text goes into a temporary file beside the note first, so Claude Code never
/// reads half of it. Written, it answers the note's row the index now has, if any (what a round's
/// base keeps, as it is on disk).
pub fn put_note(
    dir: &Path,
    name: &str,
    text: &str,
    row: Option<&str>,
    expect: Option<Stamp>,
) -> Result<Option<String>, WriteError> {
    // A row is only ever its own note's one line: it cannot add lines to the index Claude loads.
    let own_row = row.is_none_or(|r| row_ok(r, name));
    if !is_note_name(name) || text.len() > MAX_NOTE_BYTES || !own_row {
        return Err(WriteError::Refused);
    }
    let path = dir.join(name);
    let unchanged = || -> io::Result<bool> {
        match expect {
            Some(stamp) => Ok(note_stamp(&path) == Some(stamp)),
            None => Ok(!name_taken(dir, name)?),
        }
    };
    if !unchanged()? {
        return Err(WriteError::Changed);
    }
    let part = Part::write(dir, text.as_bytes())?;
    let (index, seen) = read_index(dir)?;
    let (next, kept) = match (row, row_of(&index, name)) {
        (Some(row), _) => (set_row(&index, name, row), Some(row.to_owned())),
        (None, Some(there)) => (index.clone(), Some(there.to_owned())),
        (None, None) if expect.is_none() => {
            let made = frontmatter_row(text, name);
            (append_row(&index, &made), Some(made))
        }
        (None, None) => (index.clone(), None),
    };
    if next != index {
        write_index_if(dir, &next, seen)?;
    }
    // shortcut: between this check and the rename there are microseconds in which a write of
    // Claude Code's is lost (the index's too); no file system offers a compare-and-swap rename.
    // On Windows the move also replaces a note a program holds open with every sharing allowed
    // (Rust's std and Node open files so), whose later write then goes to the replaced file: a
    // window as long as it holds the note. Narrow it with an unshared open of the note right before
    // the move if that is ever seen.
    if !unchanged()? {
        return Err(WriteError::Changed);
    }
    // A move Windows refuses while another program holds the note is not tried again: the note
    // waits for the next round, which reads it afresh.
    match expect {
        Some(_) => part.replace(&path).map_err(WriteError::from),
        None => part.create(&path, text.as_bytes()),
    }
    .map(|()| kept)
}

/// Deletes the note `name` while it is still the version `expect` names: its row first, then the
/// note, so a crash between the two leaves a note the next round deletes again. A note that
/// changed meanwhile stays, and so does its row (put back where it went already): an edit beats a
/// delete.
pub fn remove_note(dir: &Path, name: &str, expect: Stamp) -> Result<(), WriteError> {
    if !is_note_name(name) {
        return Err(WriteError::Refused);
    }
    let path = dir.join(name);
    if note_stamp(&path) != Some(expect) {
        return Err(WriteError::Changed);
    }
    let (index, seen) = read_index(dir)?;
    let row = row_of(&index, name).map(str::to_owned);
    if row.is_some() {
        let kept: String =
            pieces(&index).filter(|(_, l)| !index_line_matches(l, name)).map(|p| p.0).collect();
        write_index_if(dir, &kept, seen)?;
    }
    let gone = if note_stamp(&path) == Some(expect) {
        fs::remove_file(&path).map_err(WriteError::from)
    } else {
        Err(WriteError::Changed)
    };
    if let (Err(_), Some(row)) = (&gone, &row) {
        // Best effort: an index that changed again keeps what it has.
        if let Ok((index, seen)) = read_index(dir) {
            let _ = write_index_if(dir, &set_row(&index, name, row), seen);
        }
    }
    gone
}

/// The index's lines, each with its line end and without it.
fn pieces(index: &str) -> impl Iterator<Item = (&str, &str)> {
    index.split_inclusive('\n').map(|piece| {
        let line = piece.strip_suffix('\n').unwrap_or(piece);
        (piece, line.strip_suffix('\r').unwrap_or(line))
    })
}

/// The note `name`'s row in the index, its first.
fn row_of<'a>(index: &'a str, name: &str) -> Option<&'a str> {
    pieces(index).map(|(_, line)| line).find(|line| index_line_matches(line, name))
}

/// The index with `row` in place of the note `name`'s row, its line end kept, or after the last
/// line where it has none.
fn set_row(index: &str, name: &str, row: &str) -> String {
    let mut out = String::with_capacity(index.len() + row.len() + 1);
    let mut done = false;
    for (piece, line) in pieces(index) {
        if !done && index_line_matches(line, name) {
            out.push_str(row);
            out.push_str(&piece[line.len()..]);
            done = true;
        } else {
            out.push_str(piece);
        }
    }
    if done { out } else { append_row(index, row) }
}

/// The row a note gets from its own frontmatter (`- [name](file) — description`), which came from
/// another device and is held to the row rule like any row: a title that would link another file
/// is the file's stem, the hook is cut to [`MAX_ROW_BYTES`], and a row that still does not name
/// the note alone is the bare link.
fn frontmatter_row(text: &str, name: &str) -> String {
    let stem = &name[..name.len() - 3];
    let (title, hook) = index_row_fields(text, stem);
    let title = if title.is_empty() || title.contains("](") { stem } else { title.as_str() };
    let mut row = format!("- [{title}]({name})");
    if !hook.is_empty() {
        row = format!("{row} — {hook}");
    }
    let mut end = row.len().min(MAX_ROW_BYTES);
    while !row.is_char_boundary(end) {
        end -= 1;
    }
    row.truncate(end);
    if index_line_matches(&row, name) { row } else { format!("- [{stem}]({name})") }
}

/// Writes `MEMORY.md` atomically, unless it changed since it was read as `seen`.
fn write_index_if(dir: &Path, text: &str, seen: Option<Stamp>) -> Result<(), WriteError> {
    if read_index(dir)?.1 != seen {
        return Err(WriteError::Changed);
    }
    Ok(write_atomic(&dir.join(MEMORY_INDEX), text.as_bytes())?)
}

/// Whether a file of the name `name`, in any ASCII case, is in `dir`: also where the system tells
/// them apart, so no device gets two names it cannot hold apart.
fn name_taken(dir: &Path, name: &str) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        if entry?.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A write's temporary file in a memory folder, removed again when dropped.
struct Part {
    path: PathBuf,
}

impl Part {
    fn write(dir: &Path, bytes: &[u8]) -> io::Result<Part> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("{PART_PREFIX}{:x}-{nanos:x}-{n}", std::process::id());
        // Created exclusively: nothing at that name, a link neither, is written through.
        let mut file = OpenOptions::new().write(true).create_new(true).open(dir.join(&name))?;
        let part = Part { path: dir.join(name) };
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(part)
    }

    /// Moved over the note at `path`, which keeps its permissions.
    fn replace(&self, path: &Path) -> io::Result<()> {
        if let Ok(meta) = fs::symlink_metadata(path) {
            fs::set_permissions(&self.path, meta.permissions())?;
        }
        fs::rename(&self.path, path)
    }

    /// Given the new note's name `path`, which fails where a file took that name meanwhile: a
    /// hard link, so the note appears whole. Where the file system has none (exFAT, some shares),
    /// the note is created exclusively and written.
    fn create(self, path: &Path, bytes: &[u8]) -> Result<(), WriteError> {
        let taken = |e: &io::Error| e.kind() == ErrorKind::AlreadyExists;
        match fs::hard_link(&self.path, path) {
            Ok(()) => return Ok(()),
            Err(e) if taken(&e) => return Err(WriteError::Changed),
            Err(_) => {}
        }
        let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(file) => file,
            Err(e) if taken(&e) => return Err(WriteError::Changed),
            Err(e) => return Err(e.into()),
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        if written.is_err() {
            // Ours alone: created a moment ago.
            let _ = fs::remove_file(path);
        }
        Ok(written?)
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Removes the temporary files a write left in `dir` more than a day ago (a crash between writing
/// one and moving it into place); a younger one may be another run's, still writing. A name
/// ending in `.md` is a note, whatever it starts with.
pub fn sweep_parts(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = [PART_PREFIX, names::OLD_PART_PREFIX].iter().any(|p| name.starts_with(p));
        if !ours || has_suffix_ci(&name, ".md") {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).ok().filter(fs::Metadata::is_file);
        let age = meta.and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
        if age.is_some_and(|age| age > PART_LIFE) {
            let _ = fs::remove_file(path);
        }
    }
}

/// What a folder holds, enough to tell that a note changed since: every entry's name, modified
/// time and length.
pub type Signature = Vec<(String, Option<SystemTime>, u64)>;

/// `dir`'s [`Signature`] now; empty where it cannot be read.
pub fn signature(dir: &Path) -> Signature {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut out: Signature = entries
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), meta.modified().ok(), meta.len()))
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests;
