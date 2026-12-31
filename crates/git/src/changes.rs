//! What changed in a checkout, file by file, and the steps that take git alone: stage, unstage,
//! commit. Discarding is [`crate::discard`]'s.
//!
//! A commit takes the files that are ticked ([`crate::ticks`]). Until it is made nothing is staged for
//! it, and one that is not made leaves the index as it was.
//!
//! An agent may work in the same checkout. So a step that goes by what was on screen gets the rows
//! that were shown, reads again, and refuses when they are not the same any more: by their ids,
//! never by their place in a list.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::diff::{BINARY, DIFF_ARGS, new_file};
use crate::operation::Kind;
use crate::run::{Call, Failed, HOOKS, LOCAL, Output, SCAN, Watch, one_line};
use crate::service::{Disk, Git, RepoAt, failure, lock, not_run};
use crate::status::{RepoStatus, parse_status_v2};
use crate::ticks::{Tick, Ticked, over_all};

/// The most rows that are kept. git names new files last, so a cut loses those first.
pub const MAX_ROWS: usize = 5_000;

/// Above this many rows no lines are counted.
pub const COUNT_ROWS: usize = 2_000;
/// How much of the new files is read for that at most: they are read here, not by git.
const NEW_BYTES: usize = 16 * 1024 * 1024;

/// A status that takes longer than this no longer looks into new folders.
const SLOW: Duration = Duration::from_secs(5);

/// `ignore-submodules=dirty`: a repository inside this one has a config of its own, so git must not
/// look into it. A moved one still shows.
pub(crate) const STATUS: [&str; 8] = [
    "--no-optional-locks",
    "-c",
    "core.quotepath=false",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--ignore-submodules=dirty",
];

pub(crate) const BAD_NAME: &str = "its name is not valid text";
pub(crate) const OWN_REPOSITORY: &str = "a repository of its own";
pub(crate) const CONFLICT: &str = "resolve its conflict first";
const GONE: &str = "gone meanwhile";

const STAGED_MOVED: &str = "The files changed. Look again";
/// Nothing is ticked, and the commit is no merge and changes no message either.
pub const NONE_TICKED: &str = "Tick the files to commit";
pub const BRANCH_MOVED: &str = "The branch moved on. Look again";
/// Said behind the rest where something could not be staged again as it was.
pub const INDEX_MOVED: &str = "What is staged is not as it was";
/// git knows nobody to write down as the one who commits ([`Git::set_identity`]).
pub const NO_IDENTITY: &str = "Set your git name and email first";

/// A checkout's state and its files that differ from the last commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub status: RepoStatus,
    /// By path: tracked files, then conflicts, then new files.
    pub entries: Vec<Entry>,
    /// There are more than `entries` holds.
    pub cut: bool,
}

/// One file. Two compare equal when nothing git knows about it changed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// From the checkout's root, with `/`. Never drawn as it is: a name may hold any character.
    pub path: String,
    /// A rename's old path.
    pub from: Option<String>,
    /// What is staged (git's letters `MTADRC`), `.` for nothing, `?` for a file git does not track.
    pub index: char,
    /// What is not staged, as `index`.
    pub tree: char,
    /// The id of the staged version, all three of a conflict. Empty for a file git does not track.
    pub index_id: String,
    pub kind: EntryKind,
    pub conflict: Option<Conflict>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    File,
    /// A repository git keeps as a commit of this one.
    Submodule,
    /// A new folder in one row, where new folders are too large to look into. Its path ends in `/`.
    Folder,
    /// A new folder that is a repository of its own, its path as a [`Self::Folder`]'s.
    Repository,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Conflict {
    BothChanged,
    BothAdded,
    BothDeleted,
    AddedHere,
    AddedThere,
    DeletedHere,
    DeletedThere,
}

impl Entry {
    /// Whether a commit would take something of it. A conflict is in neither group.
    pub fn is_staged(&self) -> bool {
        self.conflict.is_none() && !matches!(self.index, '.' | '?')
    }

    /// Whether there is something to stage. A file can be in both groups.
    pub fn is_unstaged(&self) -> bool {
        self.conflict.is_none() && self.tree != '.'
    }

    pub fn is_new(&self) -> bool {
        self.tree == '?'
    }

    /// Whether no commit has it yet, staged or not.
    pub fn is_uncommitted(&self) -> bool {
        self.conflict.is_none() && matches!(self.index, '?' | 'A')
    }

    /// Whether its names are text. Another one (Linux allows any bytes) reaches the app with its
    /// unreadable part replaced, so it would name no file, or the wrong one.
    pub fn has_valid_name(&self) -> bool {
        !std::iter::once(&self.path).chain(&self.from).any(|p| p.contains('\u{fffd}'))
    }
}

/// How many lines were added and removed. `None`: a binary file.
pub type Lines = Option<(u32, u32)>;

/// The lines of each file by its path, for both groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub unstaged: HashMap<String, Lines>,
    pub staged: HashMap<String, Lines>,
}

/// A file a step over several left as it is, and why: `app.rs: changed meanwhile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    pub path: String,
    pub why: String,
}

impl Left {
    pub(crate) fn new(path: &str, why: impl Into<String>) -> Left {
        Left { path: path.to_owned(), why: why.into() }
    }
}

/// A commit that was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// Empty where git did not say.
    pub id: String,
    /// What was staged and stayed out of it could not be staged again ([`INDEX_MOVED`]).
    pub index_moved: bool,
}

/// `why`, and what came of making the index what it was.
pub(crate) fn and_index(why: String, back: &Result<(), String>) -> String {
    if back.is_ok() { why } else { format!("{why}. {INDEX_MOVED}") }
}

/// One line about the files that were left. `None` for none.
pub fn say_left(left: &[Left]) -> Option<String> {
    let first = left.first()?;
    if left.len() == 1 {
        let name = first.path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        return Some(format!("{}: {}", one_line(name), first.why));
    }
    let same = left.iter().all(|l| l.why == first.why);
    let why = if same { first.why.as_str() } else { "left as they are" };
    Some(format!("{} files: {why}", left.len()))
}

/// Parses `git status --porcelain=v2 --branch -z`. Fields are split at blanks up to the path, which
/// may hold some itself. A record that cannot be read is skipped, and so is one cut in half: every
/// whole one ends in a NUL. A file that is staged as deleted and still there comes in two records,
/// and is one row here.
pub fn parse(raw: &str) -> Changes {
    let raw = &raw[..raw.rfind('\0').map_or(0, |end| end + 1)];
    let mut fields = raw.split_terminator('\0');
    let mut found = Changes { status: parse_status_v2(raw), ..Changes::default() };
    let mut deleted: HashMap<String, usize> = HashMap::new();
    while let Some(record) = fields.next() {
        let from = if record.starts_with("2 ") {
            let Some(from) = fields.next() else { break };
            Some(from.to_owned())
        } else {
            None
        };
        let Some(entry) = entry(record) else { continue };
        if let Some(row) = deleted.get(&entry.path).filter(|_| entry.is_new()) {
            found.entries[*row].tree = '?';
            continue;
        }
        if (entry.index, entry.tree) == ('D', '.') {
            deleted.insert(entry.path.clone(), found.entries.len());
        }
        if found.entries.len() == MAX_ROWS {
            found.cut = true;
            break;
        }
        found.entries.push(Entry { from, ..entry });
    }
    found
}

fn entry(record: &str) -> Option<Entry> {
    // How many fields there are before the path.
    let before = match record.split_once(' ')?.0 {
        "1" => 8,
        "2" => 9,
        "u" => 10,
        "?" => 1,
        _ => return None,
    };
    let fields: Vec<&str> = record.splitn(before + 1, ' ').collect();
    let path = fields.get(before).filter(|path| !path.is_empty())?.to_string();
    let kind = if path.ends_with('/') { EntryKind::Folder } else { EntryKind::File };
    let new = Entry {
        path,
        from: None,
        index: '?',
        tree: '?',
        index_id: String::new(),
        kind,
        conflict: None,
    };
    if fields[0] == "?" {
        return Some(new);
    }
    let mut xy = fields[1].chars();
    let (index, tree) = (xy.next()?, xy.next()?);
    let kind = if fields[2].starts_with('S') { EntryKind::Submodule } else { kind };
    if fields[0] == "u" {
        let conflict = match (index, tree) {
            ('A', 'A') => Conflict::BothAdded,
            ('D', 'D') => Conflict::BothDeleted,
            ('A', 'U') => Conflict::AddedHere,
            ('U', 'A') => Conflict::AddedThere,
            ('D', 'U') => Conflict::DeletedHere,
            ('U', 'D') => Conflict::DeletedThere,
            _ => Conflict::BothChanged,
        };
        let index_id = fields[7..10].join(" ");
        return Some(Entry { index, tree, index_id, kind, conflict: Some(conflict), ..new });
    }
    Some(Entry { index, tree, index_id: fields[7].to_owned(), kind, ..new })
}

/// Parses `git diff --numstat -z`: `added TAB removed TAB path NUL`, for a rename an empty path with
/// the old and the new one behind it as fields of their own.
pub(crate) fn parse_counts(raw: &str) -> HashMap<String, Lines> {
    let raw = &raw[..raw.rfind('\0').map_or(0, |end| end + 1)];
    let mut fields = raw.split_terminator('\0');
    let mut found = HashMap::new();
    while let Some(record) = fields.next() {
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() { fields.nth(1) } else { Some(path) };
        let Some(path) = path else { break };
        let lines = added.parse().ok().zip(removed.parse().ok());
        found.insert(path.to_owned(), lines);
    }
    found
}

/// The lines of the new files, which git does not count: all of them added. A file that is not
/// looked into (a link, a very large one) has none, and nothing has beyond [`NEW_BYTES`].
pub(crate) fn new_lines(root: &str, changes: &Changes, watch: &Watch) -> HashMap<String, Lines> {
    let mut counts = HashMap::new();
    let root = Path::new(root);
    let mut real_root = None;
    let mut read = 0;
    for entry in &changes.entries {
        if !entry.is_new() || entry.kind != EntryKind::File {
            continue;
        }
        if watch.cancelled() || read > NEW_BYTES {
            break;
        }
        let real_root = real_root.get_or_insert_with(|| fs::canonicalize(root));
        let Ok(real_root) = real_root else { break };
        let lines = match new_file(real_root, root, &entry.path) {
            Ok(text) => {
                read += text.len();
                Some((u32::try_from(text.lines().count()).unwrap_or(u32::MAX), 0))
            }
            Err(BINARY) => None,
            Err(_) => continue,
        };
        counts.insert(entry.path.clone(), lines);
    }
    counts
}

impl Git {
    /// What changed in the checkout `at`. A folder with very many new files makes one row from then
    /// on, for the rest of this run: with each of them the list would be cut, or too slow to follow.
    pub fn changes(&self, at: &RepoAt, watch: &Watch) -> Result<Changes, String> {
        self.gate(&at.root)?;
        let whole = lock(&self.whole_folders).contains(&at.root);
        let started = Instant::now();
        let read = self.read_changes(at, whole, watch);
        let cut = read.as_ref().is_ok_and(|changes| changes.cut);
        // One that failed says nothing of the list, and a wait for a server's line is not git's.
        let ran = watch.began().unwrap_or(started).elapsed();
        let slow = ran > SLOW && read.is_ok();
        if whole || !(cut || slow) {
            return read.map_err(Failure::text);
        }
        lock(&self.whole_folders).insert(at.root.clone());
        // One that was only slow has all there is to show.
        if cut {
            self.read_changes(at, true, watch).map_err(Failure::text)
        } else {
            read.map_err(Failure::text)
        }
    }

    fn read_changes(&self, at: &RepoAt, whole: bool, watch: &Watch) -> Result<Changes, Failure> {
        let new = if whole { "--untracked-files=normal" } else { "--untracked-files=all" };
        let args: Vec<&str> = STATUS.into_iter().chain([new]).collect();
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) };
        let out = self.run(&call).map_err(Failure::Run)?;
        if out.code != 0 {
            return Err(Failure::Git(failure(&out.stderr, "git status failed")));
        }
        let mut changes = parse(&out.stdout);
        changes.cut |= out.cut;
        for entry in changes.entries.iter_mut().filter(|e| e.kind == EntryKind::Folder) {
            // git lists each file of a new folder, unless that is a repository.
            let is_one = |path| fs::symlink_metadata(Path::new(&at.root).join(path)).is_ok();
            if !whole || at.disk == Disk::Here && is_one(format!("{}.git", entry.path)) {
                entry.kind = EntryKind::Repository;
            }
        }
        Ok(changes)
    }

    /// The lines added and removed in each file of `changes`. Nothing above [`COUNT_ROWS`] rows, and
    /// nothing for a conflict.
    pub fn counts(&self, at: &RepoAt, changes: &Changes, watch: &Watch) -> Result<Counts, String> {
        self.gate(&at.root)?;
        if changes.entries.len() > COUNT_ROWS {
            return Ok(Counts::default());
        }
        let side = |side: &[&str]| {
            let args = [&DIFF_ARGS[..], &["--numstat", "-z", "-M"], side, &["--"]].concat();
            let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) };
            let out = self.run(&call).map_err(not_run)?;
            if out.code != 0 {
                return Err(failure(&out.stderr, "git diff failed"));
            }
            Ok(parse_counts(&out.stdout))
        };
        let mut counts = Counts::default();
        if changes.entries.iter().any(|e| e.is_unstaged() && !e.is_new()) {
            counts.unstaged = side(&[])?;
        }
        if changes.entries.iter().any(Entry::is_staged) {
            counts.staged = side(&["--cached"])?;
        }
        // git does not count a new file, and a server's is not read for this.
        if at.disk == Disk::Here {
            counts.unstaged.extend(new_lines(&at.root, changes, watch));
        }
        for conflict in changes.entries.iter().filter(|e| e.conflict.is_some()) {
            counts.unstaged.remove(&conflict.path);
            counts.staged.remove(&conflict.path);
        }
        Ok(counts)
    }

    /// Stages what is not staged of `rows`, as the files are now. Answers the ones left out: a
    /// repository of its own would be kept as a link to nowhere, and staging a conflict would call it
    /// resolved.
    pub fn stage(&self, at: &RepoAt, rows: &[Entry], watch: &Watch) -> Result<Vec<Left>, String> {
        self.gate(&at.root)?;
        let (mut paths, mut left) = (Vec::new(), Vec::new());
        for row in rows.iter().filter(|r| r.is_unstaged() || r.conflict.is_some()) {
            match self.why_not_staged(at, row) {
                Some(why) => left.push(Left::new(&row.path, why)),
                None => {
                    paths.push(row.path.as_str());
                    // The old name of a file that was moved by hand: gone with it.
                    paths.extend(row.from.as_deref().filter(|_| row.tree == 'R'));
                }
            }
        }
        self.over_paths(at, &["add", "-A"], &paths, watch)?;
        Ok(left)
    }

    fn why_not_staged(&self, at: &RepoAt, row: &Entry) -> Option<&'static str> {
        if row.conflict.is_some() {
            return Some(CONFLICT);
        }
        if !row.has_valid_name() {
            return Some(BAD_NAME);
        }
        let here = at.disk == Disk::Here;
        let path = Path::new(&at.root).join(&row.path);
        // One name git finds nothing under fails the whole call.
        if here && row.is_new() && fs::symlink_metadata(&path).is_err() {
            return Some(GONE);
        }
        match row.kind {
            EntryKind::File | EntryKind::Submodule => return None,
            EntryKind::Repository => return Some(OWN_REPOSITORY),
            EntryKind::Folder => {}
        }
        // git lists a repository further down as a folder.
        let args = ["ls-files", "-z", "--others", "--exclude-standard", "--", &row.path];
        let args = [&["--literal-pathspecs"], &args[..]].concat();
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).ok()?;
        let nested = out.stdout.split_terminator('\0').any(|path| path.ends_with('/'));
        nested.then_some("it holds a repository of its own")
    }

    /// Takes back what is staged of `rows`. The files stay as they are. A conflict stays one: this
    /// would only forget it.
    pub fn unstage(&self, at: &RepoAt, rows: &[Entry], watch: &Watch) -> Result<Vec<Left>, String> {
        self.gate(&at.root)?;
        let (mut paths, mut left) = (Vec::new(), Vec::new());
        for row in rows.iter().filter(|r| r.is_staged()) {
            if row.has_valid_name() {
                paths.push(row.path.as_str());
                paths.extend(row.from.as_deref().filter(|_| row.index == 'R'));
            } else {
                left.push(Left::new(&row.path, BAD_NAME));
            }
        }
        // Not `restore --staged`, which wants a commit to restore from.
        self.over_paths(at, &["reset", "-q"], &paths, watch)?;
        Ok(left)
    }

    /// Runs `git <verb>` over `paths`, handed over on its stdin: any number of them, one write of the
    /// index, and each a plain name (`*.rs`, `:(top)x`, `-x`). Without one nothing runs: git would
    /// take the whole checkout. The long time of a hook: git reads every byte of a new file, through a
    /// filter too.
    pub(crate) fn over_paths(
        &self,
        at: &RepoAt,
        verb: &[&str],
        paths: &[&str],
        watch: &Watch,
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let from_stdin = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        let args = [&["--literal-pathspecs"], verb, &from_stdin].concat();
        let (list, lock) = (nul_ended(paths), at.index_lock());
        let call = Call {
            stdin: Some(&list),
            watch: Some(watch),
            lock: lock.as_deref(),
            ..Call::new(&args, &at.root, &HOOKS)
        };
        let out = self.write(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, &format!("git {} failed", verb[0])));
        }
        Ok(())
    }

    /// Commits what is ticked in `shown`: the files with a whole tick as they are now, those with a
    /// half one as they are staged, and nothing else, whatever an agent staged or made since. With
    /// `amend` it replaces the last commit; without a tick only its message then. Hooks and signing
    /// run as git runs them.
    ///
    /// What was staged and is not ticked is staged again behind it. When no commit is made the index
    /// becomes what it was.
    pub fn commit(
        &self,
        at: &RepoAt,
        message: &str,
        shown: &Ticked,
        amend: bool,
        watch: &Watch,
    ) -> Result<Made, String> {
        let list = &shown.changes;
        let now = self.ready_to_commit(at, message, list, watch)?;
        if !same_staged(&now, list) {
            return Err(STAGED_MOVED.into());
        }
        // A merge has something to say even when it changes no file.
        let merging = self.operation(at)?.is_some();
        if shown.count() == 0 && !amend && !merging {
            return Err(NONE_TICKED.into());
        }
        let rows = |is: fn(&Entry, Tick) -> bool| -> Vec<Entry> {
            shown.rows().filter(|(entry, tick)| is(entry, *tick)).map(|(e, _)| e.clone()).collect()
        };
        let goes_in = rows(|entry, tick| tick == Tick::On && entry.is_unstaged());
        let goes_out = rows(|entry, tick| tick == Tick::Off && entry.is_staged());
        if merging && !goes_out.is_empty() {
            return Err("A merge takes in all that came with it".into());
        }
        // Tracked files come first: what is not on the list is new, unless even those are cut.
        let hidden = list.cut && list.entries.last().is_some_and(|last| !last.is_new());
        if hidden || list.cut && over_all(shown) == Tick::On {
            return Err("Too many files for one commit. Untick some".into());
        }
        if goes_in.is_empty() && goes_out.is_empty() {
            let id = self.record(at, message, amend, &now, watch)?;
            return Ok(Made { id, index_moved: false });
        }

        let before = self.ask_tree(at, watch)?;
        let done = self.stage_ticked(at, shown, &goes_in, &goes_out, watch).and_then(|staged| {
            if !staged.entries.iter().any(Entry::is_staged) && !amend && !merging {
                return Err("Nothing to commit".into());
            }
            self.record(at, message, amend, &staged, watch)
        });
        let again = if done.is_ok() { &goes_out[..] } else { &[&goes_in[..], &goes_out].concat() };
        let back = self.put_back(at, &before, again);
        match done {
            Ok(id) => Ok(Made { id, index_moved: back.is_err() }),
            Err(why) => Err(and_index(why, &back)),
        }
    }

    /// The index as a tree, to have it back later.
    pub(crate) fn ask_tree(&self, at: &RepoAt, watch: &Watch) -> Result<String, String> {
        let call = Call { watch: Some(watch), ..Call::new(&["write-tree"], &at.root, &SCAN) };
        let out = self.write(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git write-tree failed"));
        }
        Ok(out.stdout.trim().to_owned())
    }

    /// Makes the index what `shown` has ticked, and looks whether that is all there is in it.
    fn stage_ticked(
        &self,
        at: &RepoAt,
        shown: &Ticked,
        goes_in: &[Entry],
        goes_out: &[Entry],
        watch: &Watch,
    ) -> Result<Changes, String> {
        let left = [self.unstage(at, goes_out, watch)?, self.stage(at, goes_in, watch)?].concat();
        if left.iter().any(|left| left.why == GONE) {
            return Err(STAGED_MOVED.into());
        }
        if let Some(line) = say_left(&left) {
            return Err(format!("{line}. Untick it"));
        }
        let now = self.changes(at, watch)?;
        same_head(&now, &shown.changes)?;
        let asked: HashSet<&str> =
            goes_in.iter().flat_map(|e| [Some(&*e.path), e.from.as_deref()]).flatten().collect();
        let is_asked = |path: &str| {
            asked.contains(path)
                || asked.iter().any(|folder| folder.ends_with('/') && path.starts_with(folder))
        };
        let as_staged = |(entry, tick): &(&Entry, Tick)| {
            *tick == Tick::Half || *tick == Tick::On && !entry.is_unstaged()
        };
        let mut kept: HashMap<&str, &str> = shown
            .rows()
            .filter(as_staged)
            .filter(|(entry, _)| entry.is_staged())
            .flat_map(|(entry, _)| staged_paths(entry))
            .collect();
        for (path, id) in now.entries.iter().filter(|e| e.is_staged()).flat_map(staged_paths) {
            if kept.remove(path) != Some(id) && !is_asked(path) {
                return Err(STAGED_MOVED.into());
            }
        }
        if kept.is_empty() { Ok(now) } else { Err(STAGED_MOVED.into()) }
    }

    /// Stages the files of `rows` as the tree `before` has them. It runs whatever was cancelled.
    pub(crate) fn put_back(&self, at: &RepoAt, before: &str, rows: &[Entry]) -> Result<(), String> {
        let paths: Vec<&str> =
            rows.iter().flat_map(|e| [Some(&*e.path), e.from.as_deref()]).flatten().collect();
        self.over_paths(at, &["reset", "-q", before], &paths, &Watch::default())
    }

    /// What holds for every commit, and what the checkout looks like now.
    fn ready_to_commit(
        &self,
        at: &RepoAt,
        message: &str,
        shown: &Changes,
        watch: &Watch,
    ) -> Result<Changes, String> {
        self.gate(&at.root)?;
        if message.trim().is_empty() {
            return Err("Write a message first".into());
        }
        if let Some(open) = self.operation(at)?.filter(|open| open.kind != Kind::Merge) {
            return Err(open.kind.finish_first().into());
        }
        let now = self.changes(at, watch)?;
        if now.status.conflicts > 0 {
            return Err("Resolve the conflicts first".into());
        }
        same_head(&now, shown)?;
        // Before anything is staged for it: git itself would say so only then.
        self.who_commits(at)?;
        Ok(now)
    }

    /// [`NO_IDENTITY`] where git was told no name and address. Asked before anything that makes a
    /// commit: where the computer's name has a domain git would not refuse, but commit as somebody it
    /// made up, root@srv1.example.net.
    pub(crate) fn who_commits(&self, at: &RepoAt) -> Result<(), String> {
        let who = ["-c", "user.useConfigOnly=true", "var", "GIT_COMMITTER_IDENT"];
        let who = Call::new(&who, &at.root, &LOCAL);
        match self.run(&who).is_ok_and(|out| is_nobody(&out)) {
            true => Err(NO_IDENTITY.into()),
            false => Ok(()),
        }
    }

    /// Whose name and email the commits of this user carry from now on, in every repository on the
    /// computer `at` is on.
    pub fn set_identity(&self, at: &RepoAt, name: &str, email: &str) -> Result<(), String> {
        self.gate(&at.root)?;
        let (name, email) = (name.trim(), email.trim());
        if let Some(why) = identity_error(name, email) {
            return Err(why.into());
        }
        for (key, value) in [("user.name", name), ("user.email", email)] {
            let args = ["config", "--global", "--replace-all", key, value];
            let out = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
            if out.code != 0 {
                return Err(failure(&out.stderr, "Git did not keep it"));
            }
        }
        Ok(())
    }

    /// The commit itself, of what `now` has staged on the branch it shows. The message goes in on
    /// stdin: it stands in no list of processes, and it may start with a `#` or a `-`.
    fn record(
        &self,
        at: &RepoAt,
        message: &str,
        amend: bool,
        now: &Changes,
        watch: &Watch,
    ) -> Result<String, String> {
        let args = ["commit", "-F", "-", "--cleanup=whitespace", "--amend"];
        let args = if amend { &args[..] } else { &args[..4] };
        let call = Call {
            stdin: Some(message.as_bytes()),
            watch: Some(watch),
            ..Call::new(args, &at.root, &HOOKS)
        };
        // Whoever held the index may have committed or staged something.
        let still = || {
            let then = self.changes(at, watch)?;
            same_head(&then, now)?;
            if same_staged(&then, now) { Ok(()) } else { Err(STAGED_MOVED.to_owned()) }
        };
        match self.write_while(&call, still)? {
            Ok(out) if out.code == 0 => Ok(self.head(at).unwrap_or_default()),
            Ok(out) => Err(why_no_commit(&out)),
            // Ended while it ran. A commit it made before that stands: then only what comes behind
            // one (a hook) did not end.
            Err(failed) => match self.head(at) {
                Some(id) if id != now.status.oid => Ok(id),
                _ => Err(not_run(failed)),
            },
        }
    }

    /// The commit checked out in `at`. `None` before the first one.
    pub(crate) fn head(&self, at: &RepoAt) -> Option<String> {
        let args = ["rev-parse", "--verify", "-q", "HEAD"];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL)).ok()?;
        (out.code == 0).then(|| out.stdout.trim().to_owned())
    }

    /// The last commit's message, to be changed with an amend.
    pub fn last_message(&self, at: &RepoAt) -> Result<String, String> {
        self.gate(&at.root)?;
        let args = ["log", "-1", "--no-show-signature", "--encoding=UTF-8", "--format=%B"];
        let out = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git log failed"));
        }
        Ok(out.stdout.trim_end().to_owned())
    }
}

/// Why a read gave nothing: git did not run to its end, or what it said.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Run(Failed),
    Git(String),
}

impl Failure {
    fn text(self) -> String {
        match self {
            Failure::Run(failed) => not_run(failed),
            Failure::Git(line) => line,
        }
    }
}

/// The list git reads on its stdin.
pub(crate) fn nul_ended(paths: &[&str]) -> Vec<u8> {
    paths.iter().flat_map(|path| [path.as_bytes(), b"\0"].concat()).collect()
}

/// `Err` where the two were read on another branch or at another commit.
fn same_head(a: &Changes, b: &Changes) -> Result<(), String> {
    let head = |changes: &Changes| (changes.status.branch.clone(), changes.status.oid.clone());
    if head(a) == head(b) { Ok(()) } else { Err(BRANCH_MOVED.into()) }
}

/// Whether both have the same versions of the same files staged.
fn same_staged(a: &Changes, b: &Changes) -> bool {
    fn staged(changes: &Changes) -> impl Iterator<Item = (&str, &Option<String>, char, &str)> {
        let staged = changes.entries.iter().filter(|e| e.is_staged());
        staged.map(|e| (e.path.as_str(), &e.from, e.index, e.index_id.as_str()))
    }
    staged(a).eq(staged(b))
}

/// The paths a staged row is about, each with the id of what is staged there. A file that was moved
/// is gone from its old place, and which one it came from is only git's guess.
fn staged_paths(entry: &Entry) -> impl Iterator<Item = (&str, &str)> {
    let from = entry.from.as_deref().filter(|_| entry.index == 'R');
    let gone = if entry.index == 'D' { "" } else { entry.index_id.as_str() };
    [Some((entry.path.as_str(), gone)), from.map(|from| (from, ""))].into_iter().flatten()
}

/// Why git would not write `name` and `email` into a commit as they are; `None` when they are fine.
pub fn identity_error(name: &str, email: &str) -> Option<&'static str> {
    let (name, email) = (name.trim(), email.trim());
    // git drops these from a name, and a leading dash would be an option of the call.
    let odd = |text: &str| {
        text.starts_with('-') || text.contains(['<', '>']) || text.contains(char::is_control)
    };
    if name.is_empty() {
        Some("Enter your name")
    } else if odd(name) {
        Some("This name does not work")
    } else if !email.contains('@') {
        Some("Enter your email")
    } else if odd(email) || email.contains(char::is_whitespace) {
        Some("This email does not work")
    } else {
        None
    }
}

fn is_nobody(out: &Output) -> bool {
    out.stderr.contains("Please tell me who you are")
}

/// What a commit that was refused says: git's own line, else the last lines there are. A hook says
/// why at its end, and git puts everything a hook prints on its own stderr.
fn why_no_commit(out: &Output) -> String {
    if is_nobody(out) {
        return NO_IDENTITY.into();
    }
    if out.stderr.lines().any(|line| line.starts_with("fatal:") || line.starts_with("error:")) {
        return failure(&out.stderr, "git commit failed");
    }
    // git's remarks about line ends would hide the rest.
    let noise = |line: &&str| line.starts_with("warning: ") || line.starts_with("hint: ");
    let lines = [&out.stdout, &out.stderr].into_iter().flat_map(|text| text.lines()).map(str::trim);
    let lines: Vec<&str> = lines.filter(|line| !line.is_empty() && !noise(line)).collect();
    let last = &lines[lines.len().saturating_sub(3)..];
    match last {
        [] => "git commit failed".into(),
        last => last.iter().map(|line| one_line(line)).collect::<Vec<_>>().join(" \u{b7} "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Run;
    use crate::trust::TrustStore;
    use std::sync::{Arc, Mutex};
    use trunkr_config::repair::Platform;

    const ID: &str = "1111111111111111111111111111111111111111";

    fn raw(records: &[&str]) -> String {
        records.iter().map(|r| format!("{r}\0")).collect()
    }

    fn changed(xy: &str, path: &str) -> String {
        format!("1 {xy} N... 100644 100644 100644 aaa {ID} {path}")
    }

    #[test]
    fn a_name_and_an_email_git_would_not_write_as_they_are_are_refused() {
        assert_eq!(identity_error(" Ada Lovelace ", "ada@example.org"), None);
        assert_eq!(identity_error(" ", "ada@example.org"), Some("Enter your name"));
        assert_eq!(identity_error("Ada", "ada"), Some("Enter your email"));
        for (name, email) in [
            ("--add", "a@b"),
            ("Ada <x>", "a@b"),
            ("A\nb", "a@b"),
            ("Ada", "a @b"),
            ("Ada", "-a@b"),
        ] {
            assert!(identity_error(name, email).is_some(), "{name:?} {email:?}");
        }
    }

    #[test]
    fn each_kind_of_record_is_one_row() {
        let moved = format!("2 RM N... 100644 100644 100644 aaa {ID} R91 src/new name.rs");
        let both = "u UU N... 100644 100644 100644 100644 aaa bbb ccc both.rs";
        let gone = "u DU N... 100644 000000 100644 100644 aaa 000 ccc gone.rs";
        let odd = changed("MM", "a \t b\nc -> d");
        let sub = format!("1 .M SC.. 160000 160000 160000 aaa {ID} lib");
        let records = [
            "# branch.oid abc",
            "# branch.head main",
            &odd,
            &sub,
            &moved,
            // An old path that reads like a record.
            "? src/old.rs",
            "x what is this",
            both,
            gone,
            "? new file.txt",
            "? nested/",
        ];
        let found = parse(&raw(&records));
        assert_eq!(found.status.branch.as_deref(), Some("main"));
        assert!(!found.cut);
        let rows: Vec<_> =
            found.entries.iter().map(|e| (e.path.as_str(), e.index, e.tree, e.kind)).collect();
        use EntryKind::*;
        assert_eq!(
            rows,
            [
                ("a \t b\nc -> d", 'M', 'M', File),
                ("lib", '.', 'M', Submodule),
                ("src/new name.rs", 'R', 'M', File),
                ("both.rs", 'U', 'U', File),
                ("gone.rs", 'D', 'U', File),
                ("new file.txt", '?', '?', File),
                ("nested/", '?', '?', Folder),
            ]
        );
        assert_eq!(found.entries[0].index_id, ID);
        assert_eq!(found.entries[2].from.as_deref(), Some("? src/old.rs"));
        assert_eq!(found.entries[2].index_id, ID);
        assert_eq!(found.entries[3].conflict, Some(Conflict::BothChanged));
        assert_eq!(found.entries[3].index_id, "aaa bbb ccc");
        assert_eq!(found.entries[4].conflict, Some(Conflict::DeletedHere));
        // A file changed on both sides is in both groups, a conflict in none, a new one unstaged.
        let groups: Vec<_> =
            found.entries.iter().map(|e| (e.is_staged(), e.is_unstaged())).collect();
        let (both, tree, none) = ((true, true), (false, true), (false, false));
        assert_eq!(groups, [both, tree, both, none, none, tree, tree]);
    }

    #[test]
    fn an_answer_cut_short_ends_with_its_last_whole_record() {
        let whole = raw(&["# branch.head main", &changed(".M", "a.rs")]);
        let moved = format!("2 R. N... 100644 100644 100644 aaa {ID} R100 new.rs");
        for half in ["? hal", &changed(".M", "ha")[..60], &format!("{moved}\0old"), "\u{fffd}"] {
            let found = parse(&format!("{whole}{half}"));
            assert_eq!(found.entries.len(), 1, "{half}");
        }
        assert_eq!(parse("? half"), Changes::default());
        let many: String = (0..MAX_ROWS + 1).map(|n| format!("? {n}\0")).collect();
        let found = parse(&many);
        assert_eq!((found.entries.len(), found.cut), (MAX_ROWS, true));
        assert_eq!(found.status.untracked, MAX_ROWS + 1);
        assert!(!parse(&many[..many.len() - 5]).cut, "exactly as many as are kept");
    }

    #[test]
    fn a_file_deleted_in_the_index_alone_is_one_row() {
        let found = parse(&raw(&[&changed("D.", "a.rs"), &changed("D.", "b.rs"), "? a.rs", "? c"]));
        let rows: Vec<_> =
            found.entries.iter().map(|e| (e.path.as_str(), e.index, e.tree)).collect();
        assert_eq!(rows, [("a.rs", 'D', '?'), ("b.rs", 'D', '.'), ("c", '?', '?')]);
        assert!(found.entries[0].is_staged() && found.entries[0].is_unstaged());
    }

    #[test]
    fn counts_know_a_rename_a_binary_file_and_an_odd_name() {
        let records = ["12\t3\tsrc/a b.rs", "1\t0\t", "old\tname", "new.rs", "-\t-\tx.png"];
        let found = parse_counts(&format!("{}4\t", raw(&records)));
        let expected = [("src/a b.rs", Some((12, 3))), ("new.rs", Some((1, 0))), ("x.png", None)];
        assert_eq!(found, expected.map(|(path, lines)| (path.to_owned(), lines)).into());
    }

    #[test]
    fn what_was_left_is_one_line() {
        assert_eq!(say_left(&[]), None);
        let one = Left::new("src/net/a\u{202e}.rs", "changed meanwhile");
        let line = say_left(std::slice::from_ref(&one)).unwrap();
        assert_eq!(line, "a\\u{202E}.rs: changed meanwhile");
        assert_eq!(say_left(&[Left::new("x/nested/", "no")]).as_deref(), Some("nested: no"));
        let same = [one.clone(), Left::new("b", "changed meanwhile")];
        assert_eq!(say_left(&same).as_deref(), Some("2 files: changed meanwhile"));
        let other = [one, Left::new("b", "no")];
        assert_eq!(say_left(&other).as_deref(), Some("2 files: left as they are"));
    }

    type Calls = Arc<Mutex<Vec<String>>>;

    /// A trusted `/repo` on a fake git, and what it was asked, without the guard.
    fn make(
        answer: impl Fn(&[&str]) -> Result<Output, Failed> + Send + Sync + 'static,
    ) -> (Git, RepoAt, Calls) {
        let calls = Calls::default();
        let seen = calls.clone();
        let run: Run = Box::new(move |call: &Call| {
            seen.lock().unwrap().push(call.args[2..].join(" "));
            answer(&call.args[2..])
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        store.trust("/repo");
        let git_dir = Path::new("/repo/.git").to_path_buf();
        let root = "/repo".into();
        let at = RepoAt { root, common_dir: git_dir.clone(), git_dir, disk: Disk::Here };
        (Git::new(run, store), at, calls)
    }

    fn ok(stdout: &str) -> Result<Output, Failed> {
        Ok(Output { stdout: stdout.into(), ..Output::default() })
    }

    #[test]
    fn too_many_new_files_make_a_row_per_folder_from_then_on() {
        let many: String = (0..MAX_ROWS + 1).map(|n| format!("? target/{n}\0")).collect();
        let (git, at, calls) = make(move |args| {
            if args.contains(&"--untracked-files=all") { ok(&many) } else { ok("? target/\0") }
        });
        let watch = Watch::default();
        for asked in [2, 3] {
            let found = git.changes(&at, &watch).unwrap();
            assert_eq!((found.entries.len(), found.cut), (1, false));
            assert_eq!(found.entries[0].kind, EntryKind::Folder);
            assert_eq!(calls.lock().unwrap().len(), asked, "all of them were asked for once");
        }
    }

    #[test]
    fn a_step_over_no_file_never_reaches_git() {
        // `git add -A` and `git reset` without a path take the whole checkout.
        let (git, at, calls) = make(|_| ok(""));
        let watch = Watch::default();
        let staged = parse(&raw(&[&changed("M.", "a.rs")])).entries;
        let conflict = "u UU N... 100644 100644 100644 100644 aaa bbb ccc both.rs";
        let conflict = parse(&raw(&[conflict])).entries;
        let unreadable = parse(&raw(&["? b\u{fffd}.rs", &changed("M.", "\u{fffd}")])).entries;
        assert_eq!(git.stage(&at, &staged, &watch), Ok(vec![]));
        assert_eq!(git.stage(&at, &conflict, &watch), Ok(vec![Left::new("both.rs", CONFLICT)]));
        assert_eq!(git.unstage(&at, &conflict, &watch), Ok(vec![]));
        assert_eq!(
            git.stage(&at, &unreadable, &watch),
            Ok(vec![Left::new("b\u{fffd}.rs", BAD_NAME)])
        );
        assert_eq!(
            git.unstage(&at, &unreadable, &watch),
            Ok(vec![Left::new("\u{fffd}", BAD_NAME)])
        );
        assert_eq!(calls.lock().unwrap().len(), 0);
    }

    #[test]
    fn a_refused_commit_says_what_git_or_the_hook_said() {
        let why = |stdout: &str, stderr: &str| {
            let (stdout, stderr) = (stdout.into(), stderr.into());
            why_no_commit(&Output { code: 1, stdout, stderr, cut: false })
        };
        let line_ends = "warning: in the working copy of 'z', LF will be replaced by CRLF\n";
        let hook = format!("{line_ends}checking\nsrc/a.rs\n  3:1 no semicolon\n\nlint failed\n");
        assert_eq!(why("", &hook), "src/a.rs \u{b7} 3:1 no semicolon \u{b7} lint failed");
        let fatal = format!("{line_ends}fatal: cannot lock ref 'HEAD'\n");
        assert_eq!(why("", &fatal), "fatal: cannot lock ref 'HEAD'");
        let who = "Author identity unknown\n\n*** Please tell me who you are.\n\nfatal: empty\n";
        assert_eq!(why("", who), "Set your git name and email first");
        let sign = "error: cannot run gpg: No such file or directory\nerror: gpg failed to sign the \
                    data\nfatal: failed to write commit object\n";
        assert_eq!(why("", sign), "gpg was not found");
        let nothing = "On branch main\nnothing to commit, working tree clean\n";
        assert_eq!(why(nothing, ""), "On branch main \u{b7} nothing to commit, working tree clean");
        assert_eq!(why("", line_ends), "git commit failed");
    }

    #[test]
    fn a_commit_whose_hook_never_ended_stands_when_the_branch_has_it() {
        let status = raw(&["# branch.oid aaa", "# branch.head main", &changed("M.", "a.rs")]);
        let changes = parse(&status);
        let shown = Ticked { changes, ticks: vec![Tick::On] };
        let try_with = |head: &'static str| {
            let status = status.clone();
            let (git, at, _) = make(move |args| match args[0] {
                "commit" => Err(Failed::TimedOut),
                "rev-parse" => ok(head),
                _ => ok(&status),
            });
            git.commit(&at, "x", &shown, false, &Watch::default()).map(|made| made.id)
        };
        assert_eq!(try_with("bbb\n"), Ok("bbb".into()));
        assert_eq!(try_with("aaa\n"), Err("git did not finish".into()));
    }
}
