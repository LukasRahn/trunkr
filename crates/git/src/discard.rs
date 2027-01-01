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

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use trunkr_config::atomic::write_atomic;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::workspace_files::same_file;

use crate::changes::{
    BAD_NAME, CONFLICT, Entry, EntryKind, Left, OWN_REPOSITORY, and_index, nul_ended, say_left,
};
use crate::preflight;
use crate::run::{Call, HOOKS, Watch};
use crate::service::{Disk, Git, NOT_ON_A_SERVER, RepoAt, failure, lock, not_run};
use crate::status::RepoStatus;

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
    /// What was staged and stays could not be staged again ([`crate::changes::INDEX_MOVED`]).
    pub index_moved: bool,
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
    /// Only what was staged of it goes: the file itself is as git has it, or is not there.
    Staged,
}

impl What {
    const ALL: [(What, &'static str); 4] = [
        (What::Changed, "changed"),
        (What::New, "new"),
        (What::Deleted, "deleted"),
        (What::Staged, "staged"),
    ];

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
    /// Something of it was staged, and is again once it is back ([`Before`]).
    staged: bool,
    /// It is back where it was: nothing left to undo.
    back: bool,
}

impl Item {
    fn new(path: &str, what: What) -> Item {
        Item { path: path.to_owned(), what, wrote: None, staged: false, back: false }
    }
}

/// What was staged before a discard, for its way back: the index as a tree, and the commit then.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Before {
    tree: String,
    head: String,
}

/// One discard in the store.
struct Shelf {
    folder: PathBuf,
    id: String,
    /// The checkout the files were in. The store is all worktrees' of a repository.
    root: String,
    branch: Option<String>,
    items: Vec<Item>,
    before: Option<Before>,
}

/// Rows whose staging is gone, on their way to be discarded.
#[derive(Default)]
struct Unstaged {
    before: Option<Before>,
    /// As they are listed now.
    rows: Vec<Entry>,
    /// Where nothing but the staging was.
    alone: Vec<Item>,
    /// What was shown of them, with the staging.
    shown: Vec<Entry>,
}

impl Git {
    /// Takes `shown` back to the last commit: a changed or deleted file becomes git's version again,
    /// staged or not, a new one goes. A row that is not as it was shown any more stays as it is, and
    /// so does a file that cannot be moved. `Err` when nothing was discarded.
    pub fn discard(&self, at: &RepoAt, shown: &[Entry]) -> Result<Discarded, String> {
        self.gate(&at.root)?;
        only_here(at)?;
        let _one = lock(&IN_USE);
        let now = self.changes(at, &Watch::default())?;
        let as_shown: HashSet<&Entry> = now.entries.iter().collect();
        let (mut rows, mut staged, mut left) = (Vec::new(), Vec::new(), Vec::new());
        for row in shown {
            match if as_shown.contains(row) { can_go(row) } else { Err(CHANGED) } {
                Err(why) => left.push(Left::new(&row.path, why)),
                Ok(()) if row.is_staged() => staged.push(row.clone()),
                Ok(()) => rows.push(row.clone()),
            }
        }
        let unstaged = self.unstage_first(at, &now.status, staged, &mut left)?;
        let (before, was) = (unstaged.before.clone(), unstaged.shown.clone());
        let done = self.discard_rows(at, now.status.branch, rows, unstaged, left);
        let Some(before) = before else { return done };
        // What stays is staged as it was.
        let stays = |row: &&Entry| match &done {
            Ok(done) => done.left.iter().any(|left| left.path == row.path),
            Err(_) => true,
        };
        let stays: Vec<Entry> = was.iter().filter(stays).cloned().collect();
        let back = self.put_back(at, &before.tree, &stays);
        match done {
            // What is gone can be brought back all the same.
            Ok(done) => Ok(Discarded { index_moved: back.is_err(), ..done }),
            Err(why) => Err(and_index(why, &back)),
        }
    }

    /// Unstages the rows `staged`, and says what is left to discard of them then.
    fn unstage_first(
        &self,
        at: &RepoAt,
        status: &RepoStatus,
        staged: Vec<Entry>,
        left: &mut Vec<Left>,
    ) -> Result<Unstaged, String> {
        if staged.is_empty() {
            return Ok(Unstaged::default());
        }
        // Without them the merge would come out as if the other side had not touched these files.
        if let Some(open) = self.operation(at)? {
            left.extend(staged.iter().map(|row| Left::new(&row.path, open.kind.came_with())));
            return Ok(Unstaged::default());
        }
        let watch = Watch::default();
        let tree = self.ask_tree(at, &watch)?;
        let before = Before { tree, head: status.oid.clone() };
        let then = self.unstage(at, &staged, &watch).and_then(|_| self.changes(at, &watch));
        let then = then.map_err(|why| and_index(why, &self.put_back(at, &before.tree, &staged)))?;
        let row_of = |path: &str| then.entries.iter().find(|row| row.path == path).cloned();
        let (mut rows, mut alone) = (Vec::new(), Vec::new());
        let respelled = respelled(Path::new(&at.root), &staged);
        for row in &staged {
            if let Some((from, _)) = respelled.iter().find(|(_, to)| *to == row.path) {
                // The old name first: an undo makes room there before the new one comes back.
                alone.extend([Item::new(from, What::Deleted), Item::new(&row.path, What::New)]);
                continue;
            }
            if respelled.iter().any(|(from, _)| *from == row.path) {
                continue;
            }
            let came = matches!(row.index, 'A' | 'C' | 'R');
            let file = look(Path::new(&at.root), &row.path);
            match row_of(&row.path) {
                Some(row) => rows.push(row),
                // git ignores it, and knew it only as it was staged.
                None if came && matches!(file, Ok(Some(_))) => {
                    rows.push(Entry { index: '?', tree: '?', from: None, ..row.clone() });
                }
                None => alone.push(Item::new(&row.path, What::Staged)),
            }
            // Its old name, unless somebody made another file of that name.
            let from = row.from.as_deref().filter(|_| row.index == 'R');
            rows.extend(from.and_then(row_of).filter(|row| row.tree == 'D'));
        }
        Ok(Unstaged { before: Some(before), rows, alone, shown: staged })
    }

    fn discard_rows(
        &self,
        at: &RepoAt,
        branch: Option<String>,
        rows: Vec<Entry>,
        unstaged: Unstaged,
        mut left: Vec<Left>,
    ) -> Result<Discarded, String> {
        let root = Path::new(&at.root);
        let (mut items, mut added) = (Vec::new(), Vec::new());
        let own = rows.iter().map(|row| (row, false));
        for (row, staged) in own.chain(unstaged.rows.iter().map(|row| (row, true))) {
            match plan(root, row) {
                Ok(found) => {
                    items.extend(found.into_iter().map(|item| Item { staged, ..item }));
                    // Known to git by name only (`add -N`): it has no version to write there.
                    added.extend((!row.is_new() && "ACR".contains(row.tree)).then_some(&*row.path));
                }
                Err(why) => left.push(Left::new(&row.path, why)),
            }
        }
        let nothing = |left: &[Left]| {
            Err(say_left(left).unwrap_or_else(|| "There is nothing to discard".into()))
        };
        items.extend(unstaged.alone.into_iter().map(|item| Item { staged: true, ..item }));
        if items.is_empty() {
            return nothing(&left);
        }
        // From here on they are new files.
        self.over_paths(at, &["reset", "-q"], &added, &Watch::default())?;

        // The list is on the disk before the first file moves.
        let mut shelf = Shelf::make(at, branch, items, unstaged.before)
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
        clean(&at.common_dir.join(STORE), epoch_now_ms());
        match shelf.items.iter().filter(|item| !item.back).count() {
            0 => nothing(&left),
            files => Ok(Discarded { id: shelf.id, files, left, index_moved: false }),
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
        let written = |item: &&Item| matches!(item.what, What::Changed | What::Deleted);
        let tracked = shelf.items.iter().filter(written);
        let paths: Vec<&str> = tracked.map(|item| item.path.as_str()).collect();
        if paths.is_empty() {
            return Ok(());
        }
        // The long time of a hook: a filter may fetch the file from a server first, and git ended
        // half way would leave half a file.
        let list = nul_ended(&paths);
        let lock = at.index_lock();
        let call = Call {
            stdin: Some(&list),
            lock: lock.as_deref(),
            ..Call::new(&CHECKOUT, &at.root, &HOOKS)
        };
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
                if !written(&&*item) {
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
        let (mut files, mut left, mut staged) = (0, Vec::new(), Vec::new());
        let mut items = std::mem::take(&mut shelf.items);
        for item in items.iter_mut().filter(|item| !item.back) {
            match shelf.undo(root, item) {
                Ok(moved) => {
                    item.back = true;
                    files += usize::from(moved);
                    staged.extend((moved && item.staged).then_some(&*item.path));
                }
                Err(why) => left.push(Left::new(&item.path, why)),
            }
        }
        if let Some(before) = &shelf.before {
            self.stage_as_before(at, before, &staged)?;
        }
        shelf.items = items;
        // Should this fail, the next undo finds the copies gone and says the same.
        let _ = shelf.write();
        Ok(Undone { files, left, folder: shelf.folder.join(FILES) })
    }

    /// Stages `paths` as they were before they were discarded: only while that commit is still the
    /// last one and nobody staged anything of them since.
    fn stage_as_before(&self, at: &RepoAt, before: &Before, paths: &[&str]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let now = self.changes(at, &Watch::default())?;
        let taken = |row: &Entry| {
            (row.is_staged() || row.conflict.is_some()) && {
                let from = row.from.as_deref().unwrap_or(&row.path);
                paths.contains(&&*row.path) || paths.contains(&from)
            }
        };
        if now.status.oid != before.head || now.entries.iter().any(taken) {
            return Ok(());
        }
        self.over_paths(at, &["reset", "-q", &before.tree], paths, &Watch::default())
    }

    /// Deletes what was discarded more than [`KEEP_MS`] ago. Every discard does this too; so once a
    /// checkout is shown the first time will do.
    pub fn clean_discarded(&self, at: &RepoAt) {
        if self.is_trusted(&at.root) && only_here(at).is_ok() {
            let _one = lock(&IN_USE);
            clean(&at.common_dir.join(STORE), epoch_now_ms());
        }
    }
}

impl Git {
    /// Puts each of `files` into the store while `write` puts another in its place, or none (`true`).
    /// When that fails they go back. A conflict's file is kept this way: it may hold the better part of
    /// an hour's work, and git has no copy of it. With what is kept now: `None` where none was there.
    pub(crate) fn keep_while<T>(
        &self,
        at: &RepoAt,
        branch: Option<String>,
        files: &[(&str, bool)],
        write: impl FnOnce() -> Result<T, String>,
    ) -> Result<(T, Option<Kept>), String> {
        self.gate(&at.root)?;
        only_here(at)?;
        let _one = lock(&IN_USE);
        let root = Path::new(&at.root);
        // Of one file the caller says which it is.
        let named = |path: &str, why: String| match files.len() {
            1 => why,
            _ => say_left(&[Left::new(path, why.as_str())]).unwrap_or(why),
        };
        let mut items = Vec::new();
        for &(path, goes) in files {
            if look(root, path).map_err(|why| named(path, why.into()))?.is_some() {
                items.push(Item::new(path, if goes { What::New } else { What::Changed }));
            }
        }
        let Some(first) = items.first().map(|item| item.path.clone()) else {
            return Ok((write()?, None));
        };
        let mut shelf = Shelf::make(at, branch.clone(), items.clone(), None)
            .map_err(|_| "Could not keep a copy, so nothing was changed".to_owned())?;
        let mut moved = 0;
        let all = items.iter().try_for_each(|item| {
            shelf.keep(root, item).map_err(|why| named(&item.path, why))?;
            moved += 1;
            Ok(())
        });
        let done = all.and_then(|()| write());
        for (at, item) in items.iter_mut().enumerate() {
            if done.is_err() && at < moved {
                let _ = shelf.bring_back(root, item);
            }
            let path = root.join(&item.path);
            // Nothing to undo, unless it could not go back.
            item.back = done.is_err() && fs::symlink_metadata(shelf.copy(&item.path)).is_err();
            item.wrote = fs::symlink_metadata(path).ok().map(|meta| Written::of(&meta));
        }
        shelf.items = items;
        let _ = shelf.write();
        clean(&at.common_dir.join(STORE), epoch_now_ms());
        let (at_ms, files) = (shelf.id.parse().unwrap_or(0), shelf.items.len());
        done.map(|done| (done, Some(Kept { id: shelf.id, at_ms, branch, files, first })))
    }
}

/// The files among `staged` with a new name that differs from the old one only in case, on a disk that
/// takes the two for one: the old name of each and the new one. git finds the file under either, so it
/// says of neither that anything is left to do.
fn respelled<'a>(root: &Path, staged: &'a [Entry]) -> Vec<(&'a str, &'a str)> {
    // One that was rewritten as well is no rename to git.
    let gone = staged.iter().filter(|row| row.index == 'D');
    let gone: HashMap<String, &str> =
        gone.map(|row| (row.path.to_lowercase(), row.path.as_str())).collect();
    let of = |row: &'a Entry| {
        let from = match row.index {
            'R' => row.from.as_deref(),
            'A' => gone.get(&row.path.to_lowercase()).copied(),
            _ => None,
        }?;
        let same = from.to_lowercase() == row.path.to_lowercase()
            && same_file(&root.join(from), &root.join(&row.path));
        same.then_some((from, row.path.as_str()))
    };
    staged.iter().filter_map(of).collect()
}

/// The store moves files on this disk: on a server there is none, so nothing that needs a copy is
/// done there.
fn only_here(at: &RepoAt) -> Result<(), String> {
    if at.disk == Disk::Here { Ok(()) } else { Err(NOT_ON_A_SERVER.into()) }
}

/// Whether a row can go at all, or why not.
fn can_go(row: &Entry) -> Result<(), &'static str> {
    if row.conflict.is_some() {
        return Err(CONFLICT);
    }
    if !row.has_valid_name() {
        return Err(BAD_NAME);
    }
    match row.kind {
        EntryKind::File => Ok(()),
        EntryKind::Submodule | EntryKind::Repository => Err(OWN_REPOSITORY),
        EntryKind::Folder => Err("a whole folder"),
    }
}

/// What has to go and come for one row with nothing staged of it. `Err`: why it stays as it is.
fn plan(root: &Path, row: &Entry) -> Result<Vec<Item>, &'static str> {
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
        _ => Err(CHANGED),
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
    fn make(
        at: &RepoAt,
        branch: Option<String>,
        items: Vec<Item>,
        before: Option<Before>,
    ) -> io::Result<Shelf> {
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
        let (id, root) = (id.to_string(), at.root.clone());
        let shelf = Shelf { folder, id, root, branch, items, before };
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
                staged: v["staged"] == true,
                back: v["back"] == true,
            })
        };
        let items = list["items"].as_array()?.iter().filter_map(item).collect();
        let branch = list["branch"].as_str().map(str::to_owned);
        let before = &list["before"];
        let before = before["tree"].as_str().zip(before["head"].as_str());
        // They go to git as arguments.
        let is_id = |id: &str| id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit());
        let before = before.filter(|(tree, _)| is_id(tree));
        let before = before.map(|(tree, head)| Before { tree: tree.into(), head: head.into() });
        Some(Shelf { folder, id, root: its_root, branch, items, before })
    }

    fn write(&self) -> io::Result<()> {
        let item = |item: &Item| {
            json!({
                "path": item.path,
                "what": item.what.name(),
                "length": item.wrote.map(|w| w.len),
                "written": item.wrote.map(|w| w.at),
                "staged": item.staged,
                "back": item.back,
            })
        };
        let items: Vec<Value> = self.items.iter().map(item).collect();
        let before = self.before.as_ref().map(|it| json!({ "tree": it.tree, "head": it.head }));
        let list = json!({
            "version": 1, "root": self.root, "branch": self.branch, "items": items,
            "before": before,
        });
        write_atomic(&self.folder.join(LIST), list.to_string().as_bytes())
    }

    /// Where the store keeps the file that was at `path`.
    fn copy(&self, path: &str) -> PathBuf {
        self.folder.join(FILES).join(path)
    }

    /// Moves one file here from the checkout.
    fn keep(&self, root: &Path, item: &Item) -> Result<(), String> {
        if matches!(item.what, What::Deleted | What::Staged) {
            return Ok(());
        }
        look(root, &item.path)?;
        take(&root.join(&item.path), &self.copy(&item.path)).map_err(why_not_moved)
    }

    /// Brings one file back, if what stands in its place is what the discard left there. False:
    /// there was nothing to move.
    fn undo(&self, root: &Path, item: &Item) -> Result<bool, String> {
        if item.what == What::Staged {
            return Ok(true);
        }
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
        if item.what == What::Staged {
            return Ok(());
        }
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

/// The discards of the checkouts in the folders of `moves` are theirs under the new names too, in the
/// repository whose git folder is at `common` by now. `Err`: one could not be written, and is not offered
/// until it is; its files are where they were.
pub fn move_roots(common: &Path, moves: &Moves) -> io::Result<()> {
    let _one = lock(&IN_USE);
    let store = common.join(STORE);
    let mut all = Ok(());
    for id in ids(&store) {
        let file = store.join(id.to_string()).join(LIST);
        // What does not read is no list, and offered to nobody.
        let Ok(text) = preflight::read(&file, MAX_LIST) else { continue };
        let Ok(mut list) = serde_json::from_slice::<Value>(&text) else { continue };
        let Some(root) = list["root"].as_str().and_then(|root| moves.to(root)) else { continue };
        list["root"] = root.into();
        if let Err(e) = write_atomic(&file, list.to_string().as_bytes()) {
            all = Err(e);
        }
    }
    all
}

/// Deletes the discards older than [`KEEP_MS`]. No other goes, however large the store is: the app
/// says that it keeps them that long.
fn clean(store: &Path, now_ms: u64) {
    // A clock that was set back makes one from the future: that is not old.
    for id in ids(store).into_iter().filter(|id| now_ms.saturating_sub(*id) > KEEP_MS) {
        let _ = fs::remove_dir_all(store.join(id.to_string()));
    }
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
    fn a_discard_stays_for_7_days_however_large() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join(STORE);
        let now = 100 * KEEP_MS;
        // The two newest are more than 1 GB together, without a byte of it written.
        for (ago, size) in [(1, 600 << 20), (2, 600 << 20), (3, 1), (KEEP_MS + 1, 1)] {
            let files = store.join((now - ago).to_string()).join(FILES);
            fs::create_dir_all(&files).unwrap();
            fs::File::create(files.join("a")).unwrap().set_len(size).unwrap();
        }
        for other in ["mine", "007"] {
            fs::create_dir_all(store.join(other)).unwrap();
        }
        let there = || ids(&store);
        clean(&store, now);
        assert_eq!(there(), [now - 1, now - 2, now - 3]);
        clean(&store, now + KEEP_MS - 2);
        assert_eq!(there(), [now - 1, now - 2]);
        clean(&store, 0);
        assert_eq!(there(), [now - 1, now - 2], "the clock was set back");
        clean(&store, now + KEEP_MS);
        assert!(there().is_empty());
        assert!(store.join("mine").exists() && store.join("007").exists(), "not the app's");
    }
}
