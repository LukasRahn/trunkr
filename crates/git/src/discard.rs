//! Discarding changes, and taking that back.
//!
//! A file that goes is moved, not deleted: into a store inside git's own folder
//! (`<common git folder>/trunkr-discarded/<unix ms>/`), on the same disk, outside the work tree,
//! never pushed and never synced. Then git writes the version it has. So what is kept is exactly
//! what went, whatever its size, and even while an agent writes to it. The other way round is the
//! same: what stands where a file goes back to is moved into the store first. Nothing here deletes
//! a file of the user's but [`Git::clean_discarded`], after [`KEEP_MS`].
//!
//! git writes with `checkout-index` and without its `-f`: `git restore` deletes what stands in a
//! file's way, a whole new folder too, and this never does, however late somebody puts it there.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::home::same_path;

use crate::changes::{
    BAD_NAME, CONFLICT, Entry, EntryKind, Left, OWN_REPOSITORY, nul_ended, say_left,
};
use crate::preflight;
use crate::run::{Call, HOOKS, Watch};
use crate::service::{Disk, Git, NOT_ON_A_SERVER, RepoAt, failure, lock, not_run};

/// The store's name in git's folder. Each discard is a folder in it, named by its time.
const STORE: &str = "trunkr-discarded";
/// In a discard's folder: which files it holds, and where they were.
const LIST: &str = "items.json";
/// The files, under the paths they had.
const FILES: &str = "files";
/// What stood in the place of a file that went back.
const REPLACED: &str = "replaced";

/// A list longer than this is not one the app wrote.
const MAX_LIST: u64 = 64 << 20;

/// How long a discarded file can be brought back.
pub const KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Above this the oldest discards go earlier, but never the last one.
const KEEP_BYTES: u64 = 1 << 30;

/// Files from the index into the checkout, and their times into the index. The names come on stdin,
/// each as it is and not as a pattern.
const CHECKOUT: [&str; 4] = ["checkout-index", "-u", "-z", "--stdin"];

const CHANGED: &str = "changed meanwhile";
const CHANGED_SINCE: &str = "changed since";

/// One at a time in this app: a clean-up must not meet an undo.
static IN_USE: Mutex<()> = Mutex::new(());

/// What [`Git::discard`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discarded {
    /// For [`Git::undo_discard`].
    pub id: String,
    pub files: usize,
    pub left: Vec<Left>,
}

/// A discard that can still be taken back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub id: String,
    /// When it was, in ms since the epoch.
    pub at_ms: u64,
    pub branch: Option<String>,
    pub files: usize,
    /// The path of one of them, to tell this discard from the others.
    pub first: String,
}

/// What [`Git::undo_discard`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undone {
    pub files: usize,
    /// These changed since. Their copies stay in `folder`.
    pub left: Vec<Left>,
    pub folder: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// git has a version of it, which takes its place.
    Changed,
    /// git has none: it only goes.
    New,
    /// It was deleted: git's version comes back, and there is nothing to keep.
    Deleted,
}

impl What {
    const ALL: [(What, &'static str); 3] =
        [(What::Changed, "changed"), (What::New, "new"), (What::Deleted, "deleted")];

    fn name(self) -> &'static str {
        What::ALL.iter().find(|(what, _)| *what == self).map_or("", |(_, name)| name)
    }

    fn from_name(name: &str) -> Option<What> {
        What::ALL.iter().find(|(_, n)| *n == name).map(|(what, _)| *what)
    }
}

/// A file's length and when it was last written, in ns since the epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Written {
    len: u64,
    at: u64,
}

impl Written {
    fn of(meta: &fs::Metadata) -> Written {
        let at = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        Written { len: meta.len(), at: at.map_or(0, |at| at.as_nanos() as u64) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    path: String,
    what: What,
    /// The file git wrote in its place. An undo replaces that one and no other.
    wrote: Option<Written>,
    /// It is back where it was: nothing left to undo.
    back: bool,
}

impl Item {
    fn new(path: &str, what: What) -> Item {
        Item { path: path.to_owned(), what, wrote: None, back: false }
    }
}

/// One discard in the store.
struct Shelf {
    folder: PathBuf,
    id: String,
    /// The checkout the files were in. The store is all worktrees' of a repository.
    root: String,
    branch: Option<String>,
    items: Vec<Item>,
}

impl Git {
    /// Takes back what is not staged of `shown`: a changed or deleted file becomes the staged
    /// version again, a new one goes. A row that is not as it was shown any more stays as it is, and
    /// so does a file that cannot be moved. `Err` when nothing was discarded.
    pub fn discard(&self, at: &RepoAt, shown: &[Entry]) -> Result<Discarded, String> {
        self.gate(&at.root)?;
        only_here(at)?;
        let _one = lock(&IN_USE);
        let root = Path::new(&at.root);
        let now = self.changes(at, &Watch::default())?;
        let as_shown: HashSet<&Entry> = now.entries.iter().collect();
        let (mut items, mut left, mut added) = (Vec::new(), Vec::new(), Vec::new());
        for row in shown {
            let planned = if as_shown.contains(row) { plan(root, row) } else { Err(CHANGED) };
            match planned {
                Ok(found) => {
                    items.extend(found);
                    // Known to git by name only (`add -N`): it has no version to write there.
                    added.extend((!row.is_new() && "ACR".contains(row.tree)).then_some(&*row.path));
                }
                Err(why) => left.push(Left::new(&row.path, why)),
            }
        }
        let nothing = |left: &[Left]| {
            Err(say_left(left).unwrap_or_else(|| "There is nothing to discard".into()))
        };
        if items.is_empty() {
            return nothing(&left);
        }
        // From here on they are new files.
        self.over_paths(at, &["reset", "-q"], &added)?;

        // The list is on the disk before the first file moves.
        let mut shelf = Shelf::make(at, now.status.branch.clone(), items)
            .map_err(|_| "Could not keep a copy, so nothing was discarded".to_owned())?;
        for item in std::mem::take(&mut shelf.items) {
            match shelf.keep(root, &item) {
                Ok(()) => shelf.items.push(item),
                Err(why) => left.push(Left::new(&item.path, why)),
            }
        }
        self.write_kept_versions(at, &mut shelf, &mut left)?;
        // Without the times of what git wrote an undo keeps its hands off those files.
        let _ = shelf.write();
        clean(&at.common_dir.join(STORE), epoch_now_ms(), KEEP_BYTES);
        match shelf.items.iter().filter(|item| !item.back).count() {
            0 => nothing(&left),
            files => Ok(Discarded { id: shelf.id, files, left }),
        }
    }

    /// git writes its versions where files went or were gone. When it fails, everything goes back:
    /// what it wrote until then moves aside for that.
    fn write_kept_versions(
        &self,
        at: &RepoAt,
        shelf: &mut Shelf,
        left: &mut Vec<Left>,
    ) -> Result<(), String> {
        let root = Path::new(&at.root);
        let tracked = shelf.items.iter().filter(|item| item.what != What::New);
        let paths: Vec<&str> = tracked.map(|item| item.path.as_str()).collect();
        if paths.is_empty() {
            return Ok(());
        }
        // The long time of a hook: a filter may fetch the file from a server first, and git ended
        // half way would leave half a file.
        let list = nul_ended(&paths);
        let call = Call { stdin: Some(&list), ..Call::new(&CHECKOUT, &at.root, &HOOKS) };
        let ran = self.write(&call);
        let said = ran.as_ref().map(|out| out.stderr.as_str()).unwrap_or_default();
        let is_error = |line: &str| line.starts_with("fatal:") || line.starts_with("error:");
        let failed = match &ran {
            Ok(out) if out.code == 0 || !said.lines().any(is_error) => None,
            Ok(out) => Some(failure(&out.stderr, "git checkout-index failed")),
            Err(failed) => Some(not_run(*failed)),
        };
        // Somebody made a new file there after the old one went. That one is theirs.
        let taken: HashSet<&str> = said
            .lines()
            .filter_map(|line| line.strip_suffix(" already exists, no checkout"))
            .collect();

        let mut stuck = 0;
        let mut items = std::mem::take(&mut shelf.items);
        for item in &mut items {
            if taken.contains(item.path.as_str()) {
                // What went from here stays in the store.
                if item.what == What::Deleted {
                    item.back = true;
                    left.push(Left::new(&item.path, CHANGED));
                }
                continue;
            }
            if failed.is_none() {
                if item.what == What::New {
                    continue;
                }
                item.wrote =
                    fs::symlink_metadata(root.join(&item.path)).ok().map(|m| Written::of(&m));
                if item.wrote.is_some() {
                    continue;
                }
                // Not in the index any more: git had no version to write.
                left.push(Left::new(&item.path, CHANGED));
            }
            item.back = shelf.bring_back(root, item).is_ok();
            stuck += usize::from(!item.back);
        }
        shelf.items = items;
        let Some(failed) = failed else { return Ok(()) };
        let _ = shelf.write();
        if stuck == 0 {
            return Err(failed);
        }
        let files = if stuck == 1 { "1 file is".to_owned() } else { format!("{stuck} files are") };
        Err(format!("{failed}. {files} kept in {}", shelf.folder.join(FILES).display()))
    }

    /// The discards of the checkout `at` that can be taken back, the last one first.
    pub fn discarded(&self, at: &RepoAt) -> Vec<Kept> {
        if !self.is_trusted(&at.root) || only_here(at).is_err() {
            return Vec::new();
        }
        let store = at.common_dir.join(STORE);
        let shelves = ids(&store).into_iter().filter_map(|id| Shelf::read(&store, id, &at.root));
        let kept = shelves.filter_map(|shelf| {
            let mut there = shelf.items.iter().filter(|item| !item.back);
            Some(Kept {
                first: there.next()?.path.clone(),
                files: there.count() + 1,
                at_ms: shelf.id.parse().unwrap_or(0),
                branch: shelf.branch,
                id: shelf.id,
            })
        });
        kept.collect()
    }

    /// Brings the files of a discard back, each where nothing changed since: the version git wrote is
    /// still there as it was, or nothing is. The others stay in the store.
    pub fn undo_discard(&self, at: &RepoAt, id: &str) -> Result<Undone, String> {
        self.gate(&at.root)?;
        only_here(at)?;
        let _one = lock(&IN_USE);
        let store = at.common_dir.join(STORE);
        let shelf = id.parse().ok().and_then(|id| Shelf::read(&store, id, &at.root));
        let Some(mut shelf) = shelf else {
            return Err("These files are not kept any more".into());
        };
        let root = Path::new(&at.root);
        let (mut files, mut left) = (0, Vec::new());
        let mut items = std::mem::take(&mut shelf.items);
        for item in items.iter_mut().filter(|item| !item.back) {
            match shelf.undo(root, item) {
                Ok(moved) => {
                    item.back = true;
                    files += usize::from(moved);
                }
                Err(why) => left.push(Left::new(&item.path, why)),
            }
        }
        shelf.items = items;
        // Should this fail, the next undo finds the copies gone and says the same.
        let _ = shelf.write();
        Ok(Undone { files, left, folder: shelf.folder.join(FILES) })
    }

    /// Deletes what was discarded more than [`KEEP_MS`] ago, and the oldest of a store that has grown
    /// too large. Every discard does this too; so once a checkout is shown the first time will do.
    pub fn clean_discarded(&self, at: &RepoAt) {
        if self.is_trusted(&at.root) && only_here(at).is_ok() {
            let _one = lock(&IN_USE);
            clean(&at.common_dir.join(STORE), epoch_now_ms(), KEEP_BYTES);
        }
    }
}

impl Git {
    /// Puts the file at `path` into the store while `write` puts another in its place, or none
    /// (`goes`). When that fails it goes back. A conflict's file is kept this way: it may hold the
    /// better part of an hour's work, and git has no copy of it.
    pub(crate) fn keep_while(
        &self,
        at: &RepoAt,
        branch: Option<String>,
        path: &str,
        goes: bool,
        write: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.gate(&at.root)?;
        only_here(at)?;
        let _one = lock(&IN_USE);
        let root = Path::new(&at.root);
        if look(root, path)?.is_none() {
            return write();
        }
        let mut item = Item::new(path, if goes { What::New } else { What::Changed });
        let mut shelf = Shelf::make(at, branch, vec![item.clone()])
            .map_err(|_| "Could not keep a copy, so nothing was changed".to_owned())?;
        let done = shelf.keep(root, &item).and_then(|()| {
            write().inspect_err(|_| {
                let _ = shelf.bring_back(root, &item);
            })
        });
        // Nothing to undo, unless it could not go back.
        item.back = done.is_err() && fs::symlink_metadata(shelf.copy(path)).is_err();
        item.wrote = fs::symlink_metadata(root.join(path)).ok().map(|meta| Written::of(&meta));
        shelf.items = vec![item];
        let _ = shelf.write();
        clean(&at.common_dir.join(STORE), epoch_now_ms(), KEEP_BYTES);
        done
    }
}

/// The store moves files on this disk: on a server there is none, so nothing that needs a copy is
/// done there.
fn only_here(at: &RepoAt) -> Result<(), String> {
    if at.disk == Disk::Here { Ok(()) } else { Err(NOT_ON_A_SERVER.into()) }
}

/// What has to go and come for one row. `Err`: why it stays as it is.
fn plan(root: &Path, row: &Entry) -> Result<Vec<Item>, &'static str> {
    if row.conflict.is_some() {
        return Err(CONFLICT);
    }
    if !row.has_valid_name() {
        return Err(BAD_NAME);
    }
    match row.kind {
        EntryKind::File => {}
        EntryKind::Submodule => return Err(OWN_REPOSITORY),
        EntryKind::Folder => return Err("a whole folder"),
    }
    let item = |path: &str, what: What| {
        // The status is a moment old.
        let there = look(root, path)?.is_some();
        if there == (what == What::Deleted) { Err(CHANGED) } else { Ok(Item::new(path, what)) }
    };
    match row.tree {
        '?' | 'A' | 'C' => Ok(vec![item(&row.path, What::New)?]),
        // Moved by hand, and the new name made known with `add -N`.
        'R' => {
            let from = row.from.as_deref().ok_or(CHANGED)?;
            Ok(vec![item(&row.path, What::New)?, item(from, What::Deleted)?])
        }
        'D' => Ok(vec![item(&row.path, What::Deleted)?]),
        'M' | 'T' => Ok(vec![item(&row.path, What::Changed)?]),
        _ => Err("unstage it first"),
    }
}

/// What stands at `path` below `root`, a link as the link it is, `None` for nothing. `Err` where no
/// file is moved from or to: a path that leads out of the checkout or into git's folder, one with a
/// link or a file on its way, and a folder.
fn look(root: &Path, path: &str) -> Result<Option<fs::Metadata>, &'static str> {
    if !is_plain_path(path) {
        return Err("not a path in here");
    }
    let mut at = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        let meta = match fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("it cannot be looked at"),
        };
        match (parts.peek().is_some(), meta.is_dir()) {
            (true, true) => {}
            (true, false) => return Err("its folder is none any more"),
            (false, true) => return Err("a folder stands in its place"),
            (false, false) => return Ok(Some(meta)),
        }
    }
    Ok(None)
}

/// Whether a path from git, or from a list on the disk, names something below the checkout and not
/// in a git folder, and is the same name to the system: Windows reads some characters its own way.
pub(crate) fn is_plain_path(path: &str) -> bool {
    let plain = |part: &str| {
        let git = [".git", "git~1"].iter().any(|name| part.eq_ignore_ascii_case(name));
        let odd = cfg!(windows) && (part.contains(['\\', ':']) || part.ends_with(['.', ' ']));
        // The system reads over a `.` without a word.
        !part.is_empty() && part != "." && !git && !odd
    };
    path.split('/').all(plain)
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(_)))
}

impl Shelf {
    /// A new folder in the store with the list of `items`, none of which is there yet.
    fn make(at: &RepoAt, branch: Option<String>, items: Vec<Item>) -> io::Result<Shelf> {
        let store = at.common_dir.join(STORE);
        match fs::create_dir(&store) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ if !is_folder(&store) => return Err(io::ErrorKind::NotADirectory.into()),
            _ => {}
        }
        let mut id = epoch_now_ms();
        let folder = loop {
            let folder = store.join(id.to_string());
            match fs::create_dir(&folder) {
                Ok(()) => break folder,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => id += 1,
                Err(e) => return Err(e),
            }
        };
        let shelf = Shelf { folder, id: id.to_string(), root: at.root.clone(), branch, items };
        shelf.write()?;
        Ok(shelf)
    }

    /// `None` when it is not there, cannot be read, or holds files of another checkout than `root`.
    fn read(store: &Path, id: u64, root: &str) -> Option<Shelf> {
        let id = id.to_string();
        let folder = store.join(&id);
        if !is_folder(store) || !is_folder(&folder) {
            return None;
        }
        let list = preflight::read(&folder.join(LIST), MAX_LIST).ok()?;
        let list: Value = serde_json::from_slice(&list).ok()?;
        let its_root = list["root"].as_str()?.to_owned();
        if !same_path(&its_root, root, cfg!(windows)) {
            return None;
        }
        let item = |v: &Value| {
            let wrote = v["length"].as_u64().zip(v["written"].as_u64());
            Some(Item {
                path: v["path"].as_str()?.to_owned(),
                what: What::from_name(v["what"].as_str()?)?,
                wrote: wrote.map(|(len, at)| Written { len, at }),
                back: v["back"] == true,
            })
        };
        let items = list["items"].as_array()?.iter().filter_map(item).collect();
        let branch = list["branch"].as_str().map(str::to_owned);
        Some(Shelf { folder, id, root: its_root, branch, items })
    }

    fn write(&self) -> io::Result<()> {
        let item = |item: &Item| {
            json!({
                "path": item.path,
                "what": item.what.name(),
                "length": item.wrote.map(|w| w.len),
                "written": item.wrote.map(|w| w.at),
                "back": item.back,
            })
        };
        let items: Vec<Value> = self.items.iter().map(item).collect();
        let list =
            json!({ "version": 1, "root": self.root, "branch": self.branch, "items": items });
        write_atomic(&self.folder.join(LIST), list.to_string().as_bytes())
    }

    /// Where the store keeps the file that was at `path`.
    fn copy(&self, path: &str) -> PathBuf {
        self.folder.join(FILES).join(path)
    }

    /// Moves one file here from the checkout.
    fn keep(&self, root: &Path, item: &Item) -> Result<(), String> {
        if item.what == What::Deleted {
            return Ok(());
        }
        look(root, &item.path)?;
        take(&root.join(&item.path), &self.copy(&item.path)).map_err(why_not_moved)
    }

    /// Brings one file back, if what stands in its place is what the discard left there. False:
    /// there was nothing to move.
    fn undo(&self, root: &Path, item: &Item) -> Result<bool, String> {
        let there = look(root, &item.path)?.map(|meta| Written::of(&meta));
        // The app ended before it was moved.
        if item.what != What::Deleted && fs::symlink_metadata(self.copy(&item.path)).is_err() {
            return Ok(false);
        }
        if there.is_some() && there != item.wrote {
            return Err(CHANGED_SINCE.into());
        }
        self.bring_back(root, item).map_err(why_not_moved)?;
        Ok(true)
    }

    /// Puts the checkout at this path back to how it was. What stands there moves into the store.
    fn bring_back(&self, root: &Path, item: &Item) -> io::Result<()> {
        let path = root.join(&item.path);
        let aside = self.folder.join(REPLACED).join(&item.path);
        let there = fs::symlink_metadata(&path).is_ok();
        if there {
            take(&path, &aside)?;
        }
        if item.what == What::Deleted {
            return Ok(());
        }
        put(&self.copy(&item.path), &path).inspect_err(|_| {
            if there {
                let _ = put(&aside, &path);
            }
        })
    }
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Moves a file into the store. A rename, in one step: who writes to this name from now on makes a
/// new file, and who has it open writes to the one that is kept.
fn take(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    // Two files whose names differ in case only may be one name here.
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    match patiently(|| fs::rename(from, to)) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => take_across(from, to),
        done => done,
    }
}

/// [`take`] from another disk than the store's, where a worktree may be: a copy, and the file goes
/// once that is whole and on the disk. It gets another name first, so that nobody writes to it
/// between the two.
fn take_across(from: &Path, to: &Path) -> io::Result<()> {
    let near = near(from);
    patiently(|| fs::rename(from, &near))?;
    copy(&near, to).and_then(|()| fs::remove_file(&near)).inspect_err(|_| {
        if fs::symlink_metadata(&near).is_ok() {
            let _ = fs::remove_file(to);
            let _ = put(&near, from);
        }
    })
}

/// Moves a file out of the store to where nothing stands. A rename would take the place of a file
/// somebody makes there in this moment, so it gets the name as a second one, which the system
/// refuses when it is taken, and loses the first.
fn put(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    match fs::hard_link(from, to) {
        Ok(()) => {
            // One that stays is a second name in a folder that is cleaned up.
            let _ = fs::remove_file(from);
            return Ok(());
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        // A disk or a kind of file that has no second names.
        Err(_) => {}
    }
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    match patiently(|| fs::rename(from, to)) {
        // The copy in the store stays there.
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let near = near(to);
            copy(from, &near).and_then(|()| put(&near, to)).inspect_err(|_| {
                let _ = fs::remove_file(&near);
            })
        }
        done => done,
    }
}

/// A name beside `path` that nobody uses.
fn near(path: &Path) -> PathBuf {
    path.with_file_name(format!(".trunkr-{}-{}", std::process::id(), epoch_now_ms()))
}

/// A copy with the same rights, on the disk when this returns. A link is copied as one.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if !meta.is_file() {
        return copy_link(from, to);
    }
    let write = || {
        let mut new = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
        let copied = io::copy(&mut fs::File::open(from)?, &mut new)?;
        if copied != meta.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        new.set_permissions(meta.permissions())?;
        new.sync_all()
    };
    write().inspect_err(|e| {
        if e.kind() != io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(to);
        }
    })
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

/// Windows has several kinds of links, and most need a right to make one: such a file stays where
/// it is.
#[cfg(not(unix))]
fn copy_link(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// On Windows a virus scanner or the search index holds a file for a moment after it was written.
fn patiently(mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for wait in [10, 20, 40] {
        match step() {
            Err(e) if cfg!(windows) && (is_open(&e) || is_denied(&e)) => {
                thread::sleep(Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    step()
}

/// ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
fn is_open(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

fn is_denied(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
}

fn why_not_moved(e: io::Error) -> String {
    let why = match e.kind() {
        _ if is_open(&e) => "open in another program",
        io::ErrorKind::PermissionDenied => "no permission to move it",
        io::ErrorKind::NotFound => CHANGED,
        io::ErrorKind::AlreadyExists => "a file of its name is there already",
        io::ErrorKind::StorageFull => "the disk is full",
        _ => "it could not be moved",
    };
    why.into()
}

/// The discards in the store, the last one first: folders named by a number, no link.
fn ids(store: &Path) -> Vec<u64> {
    if !is_folder(store) {
        return Vec::new();
    }
    let names = fs::read_dir(store).into_iter().flatten().flatten().map(|entry| entry.file_name());
    let id = |name: std::ffi::OsString| {
        let id: u64 = name.to_str()?.parse().ok()?;
        (name.to_str() == Some(&id.to_string()) && is_folder(&store.join(&name))).then_some(id)
    };
    let mut ids: Vec<u64> = names.filter_map(id).collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids
}

/// Deletes the discards older than [`KEEP_MS`], then the oldest while all together are larger than
/// `most`, but not the last one.
fn clean(store: &Path, now_ms: u64, most: u64) {
    let mut size = 0u64;
    for (n, id) in ids(store).into_iter().enumerate() {
        let folder = store.join(id.to_string());
        size = size.saturating_add(size_of(&folder));
        // A clock that was set back makes one from the future: that is not old.
        if now_ms.saturating_sub(id) > KEEP_MS || (n > 0 && size > most) {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

/// How much the files below `folder` hold. No link is followed.
fn size_of(folder: &Path) -> u64 {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let sizes = entries.map(|entry| match entry.metadata() {
        Ok(meta) if meta.is_dir() => size_of(&entry.path()),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    });
    sizes.fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_leads_elsewhere_moves_nothing() {
        for path in ["a.rs", "src/a b.rs", ".gitignore", ".github/x", "a..b", "-x"] {
            assert!(is_plain_path(path), "{path}");
        }
        for path in
            ["", "/etc/x", "../x", "a/../x", "a/./x", "a//x", "a/", ".git/config", "a/.GIT/x", "."]
        {
            assert!(!is_plain_path(path), "{path}");
        }
        for path in ["C:/x", "C:x", "a\\..\\x", "a:stream", "git~1/config", "a.txt.", "a "] {
            assert!(!is_plain_path(path) || cfg!(unix), "{path}");
        }
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("dir")).unwrap();
        fs::write(tmp.path().join("file"), "x").unwrap();
        let look = |path: &str| look(tmp.path(), path).map(|found| found.is_some());
        assert_eq!(look("file"), Ok(true));
        assert_eq!(
            (look("gone"), look("gone/x"), look("dir/x")),
            (Ok(false), Ok(false), Ok(false))
        );
        assert_eq!(look("dir"), Err("a folder stands in its place"));
        assert_eq!(look("file/x"), Err("its folder is none any more"));
        assert_eq!(look("../file"), Err("not a path in here"));
    }

    #[test]
    fn a_file_never_takes_another_one_s_place() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        fs::write(at("a"), "a").unwrap();
        fs::write(at("b"), "b").unwrap();
        for moved in [take, put] {
            assert_eq!(moved(&at("a"), &at("b")).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(at("a")).unwrap(), b"a");
            assert_eq!(fs::read(at("b")).unwrap(), b"b");
        }
        put(&at("a"), &at("new/folder/a")).unwrap();
        take(&at("new/folder/a"), &at("store/a")).unwrap();
        assert!(!at("a").exists() && !at("new/folder/a").exists());
        assert_eq!(fs::read(at("store/a")).unwrap(), b"a");
    }

    #[test]
    fn a_file_on_another_disk_goes_only_when_its_copy_is_whole() {
        // On one disk here: what differs is only how the copy is made.
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        let bytes: Vec<u8> = (0..3_000_000u32).map(|n| (n * 7) as u8).collect();
        fs::write(at("a.bin"), &bytes).unwrap();
        fs::create_dir(at("store")).unwrap();
        take_across(&at("a.bin"), &at("store/a.bin")).unwrap();
        assert!(!at("a.bin").exists());
        assert!(fs::read(at("store/a.bin")).unwrap() == bytes);
        // No room for a copy: the file is where it was, and nothing lies about.
        fs::write(at("b.bin"), "b").unwrap();
        assert!(take_across(&at("b.bin"), &at("no-folder/b.bin")).is_err());
        assert_eq!(fs::read(at("b.bin")).unwrap(), b"b");
        let mut names: Vec<_> =
            fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["b.bin", "store"]);
    }

    #[test]
    fn old_discards_go_and_the_last_one_stays_however_large() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join(STORE);
        let now = 100 * KEEP_MS;
        let make = |name: &str, bytes: usize| {
            fs::create_dir_all(store.join(name).join(FILES)).unwrap();
            fs::write(store.join(name).join(FILES).join("a"), "x".repeat(bytes)).unwrap();
        };
        let there = || ids(&store);
        make(&(now - 3).to_string(), 500);
        make(&(now - 2).to_string(), 50);
        make(&(now - 1).to_string(), 40);
        make(&(now - KEEP_MS - 1).to_string(), 1);
        make("mine", 1);
        make("007", 1);
        clean(&store, now, 100);
        assert_eq!(there(), [now - 1, now - 2]);
        clean(&store, now, 10);
        assert_eq!(there(), [now - 1], "the last one, though it is larger");
        clean(&store, now + KEEP_MS - 1, 10);
        assert_eq!(there(), [now - 1], "for 7 days");
        clean(&store, 0, 10);
        assert_eq!(there(), [now - 1], "the clock was set back");
        clean(&store, now + KEEP_MS, 10);
        assert!(there().is_empty());
        assert!(store.join("mine").exists() && store.join("007").exists(), "not the app's");
    }
}
