//! All that a branch changed since it left the one it goes to, committed or not; and in the same way
//! what a commit changed and what is put aside: the files, and the diffs of all of them with as few
//! calls of git as they need.
//!
//! A file is looked at once. What it was looked at as is kept as a number ([`Read::seal`]) over the
//! lines that changed, not their numbers: a change further up in the file, or in the branch below,
//! leaves it as it is.

use crate::changes::{Changes, Entry, EntryKind, Lines, new_lines};
use crate::diff::{BINARY, FileDiff, Side, blob_ids, file_diff};
use crate::history::{CommitFile, MAX_FILES};
use crate::run::{Call, LOCAL, SCAN, Watch};
use crate::service::{Disk, Git, RepoAt, not_run};
use crate::stash::Stash;
use trunkr_core::diff_lines::DiffKind;

/// A file with more changed lines is read only once somebody wants to see them.
pub const LARGE: u32 = 4_000;
/// The same for all files behind so many lines.
const ALL: u32 = 80_000;
/// A line that is longer counts as the lines it would fill.
const LINE: usize = 400;
/// On a server each new file is asked for by itself: so many of them.
const FAR_CALLS: usize = 60;

/// So much one call of git is asked for: lines, files, and the length of their names, which Windows
/// takes no more than 32,767 of.
const CALL_LINES: u32 = 20_000;
const CALL_FILES: usize = 200;
const CALL_NAMES: usize = 16_000;

/// Where a branch began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The branch it goes to, `main`.
    pub name: String,
    /// The last commit it has in common with that one.
    pub from: String,
}

/// One file of many, and which two versions of it are compared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WholeFile {
    /// Its letter is the index's, as that of a commit's file.
    pub entry: Entry,
    pub side: Side,
    /// `None`: nobody counted them.
    pub lines: Option<Lines>,
}

/// The files, by their path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WholeFiles {
    pub files: Vec<WholeFile>,
    /// There are more.
    pub more: bool,
}

/// What may still be read of many files in one go.
struct Room {
    lines: u32,
    /// Files that are asked for by themselves.
    calls: usize,
}

impl Room {
    /// Whether the file `changed` has room, which it takes up then.
    fn let_in(&mut self, changed: u32) -> bool {
        let fits = self.lines > 0 && changed <= LARGE.min(self.lines);
        self.lines -= if fits { changed } else { 0 };
        fits
    }

    /// Nobody counts the lines of every file before, nor how long they are.
    fn weigh(&mut self, changed: u32, read: &Result<Read, String>) {
        let Ok(read) = read else { return };
        let lines = read.diff.rows.iter().filter(|row| is_changed(row.kind));
        let lines: usize = lines.map(|row| 1 + row.text.len() / LINE).sum();
        let more = u32::try_from(lines).unwrap_or(u32::MAX).saturating_sub(changed);
        self.lines = self.lines.saturating_sub(more);
    }
}

fn is_changed(kind: DiffKind) -> bool {
    matches!(kind, DiffKind::Add | DiffKind::Del)
}

/// A diff, and what it is known by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub diff: FileDiff,
    pub seal: u64,
}

impl WholeFile {
    /// Its old path, of a file that has a new one.
    pub fn from(&self) -> Option<&str> {
        self.entry.from.as_deref().filter(|_| self.entry.index == 'R')
    }

    /// How many lines it changed, as far as that is known.
    pub fn changed(&self) -> u32 {
        let (added, removed) = self.lines.flatten().unwrap_or_default();
        added.saturating_add(removed)
    }
}

impl WholeFiles {
    /// The lines added and removed in all of them.
    pub fn lines(&self) -> (u32, u32) {
        let each = self.files.iter().filter_map(|file| file.lines.flatten());
        each.fold((0, 0), |(a, r), (added, removed)| {
            (a.saturating_add(added), r.saturating_add(removed))
        })
    }
}

impl Git {
    /// Where the branch checked out began: at the branch `against`, given by its full name, where there
    /// is one, else at the one everybody's work goes to. `None`: `branch` is that one itself, nothing
    /// is checked out, or the two have nothing in common.
    pub fn base_of(
        &self,
        at: &RepoAt,
        branch: Option<&str>,
        against: Option<&str>,
    ) -> Result<Option<Base>, String> {
        let Some(branch) = branch else { return Ok(None) };
        self.gate(&at.root)?;
        let given = against.and_then(|full| {
            let name = full.strip_prefix("refs/remotes/")?.split_once('/')?.1;
            let commit = format!("{full}^{{commit}}");
            let args = ["rev-parse", "--verify", "-q", "--end-of-options", &commit];
            let out = self.run(&Call::new(&args, &at.root, &LOCAL)).ok()?;
            (out.code == 0).then(|| (name.to_owned(), out.stdout.trim().to_owned()))
        });
        let onto = match given {
            Some(given) => Some(given),
            None => self.trunk(&at.root)?.map(|trunk| (trunk.name, trunk.tip)),
        };
        let Some((name, tip)) = onto.filter(|(name, _)| name != branch) else { return Ok(None) };
        let args = ["merge-base", &tip, "HEAD"];
        let out = self.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
        let from = out.stdout.lines().next().filter(|_| out.code == 0);
        Ok(from.map(|from| Base { name, from: from.to_owned() }))
    }

    /// The files that differ from the commit `base` as they are now, with the new ones of `changes`.
    pub fn files_since(
        &self,
        at: &RepoAt,
        base: &str,
        changes: &Changes,
        watch: &Watch,
    ) -> Result<WholeFiles, String> {
        let side = Side::Since(base.to_owned());
        let mut whole = self.whole_files(at, &side, watch)?;
        // git compares with what it knows of; a new file it does not know is in the list alone.
        let mut counts = match at.disk {
            Disk::Here => new_lines(&at.root, changes, watch),
            Disk::Server(_) => Default::default(),
        };
        for entry in changes.entries.iter().filter(|entry| entry.is_new()) {
            if entry.kind != EntryKind::File {
                whole.more |= entry.kind == EntryKind::Folder;
                continue;
            }
            // Taken out of the index and still there: git calls it deleted.
            whole.files.retain(|file| file.entry.path != entry.path);
            let lines = counts.remove(&entry.path);
            whole.files.push(WholeFile { entry: entry.clone(), side: Side::New, lines });
        }
        whole.more |= changes.cut;
        Ok(whole.sorted())
    }

    /// The files of a commit.
    pub fn files_in(
        &self,
        at: &RepoAt,
        id: &str,
        parent: Option<&str>,
        watch: &Watch,
    ) -> Result<WholeFiles, String> {
        let parent = parent.map(str::to_owned);
        self.whole_files(at, &Side::Commit { id: id.to_owned(), parent }, watch)
    }

    /// The files that are put aside in `stash`, the new ones too.
    pub fn files_aside(
        &self,
        at: &RepoAt,
        stash: &Stash,
        watch: &Watch,
    ) -> Result<WholeFiles, String> {
        self.gate(&at.root)?;
        // Its parents: the commit it was made on, what was staged, and the new files, where there
        // were any.
        let args = ["rev-parse", "--verify", "-q", "--end-of-options", ""];
        let parent = |n: usize| {
            let name = format!("{}^{n}", stash.id);
            let args = [&args[..4], &[&name]].concat();
            let out = self.run(&Call::new(&args, &at.root, &LOCAL)).map_err(not_run)?;
            Ok::<_, String>((out.code == 0).then(|| out.stdout.trim().to_owned()))
        };
        let Some(before) = parent(1)? else {
            return Err("git does not have it any more".into());
        };
        let mut whole = self.files_in(at, &stash.id, Some(&before), watch)?;
        if let Some(new) = parent(3)? {
            let new = self.files_in(at, &new, None, watch)?;
            whole.files.extend(new.files);
            whole.more |= new.more;
        }
        Ok(whole.sorted())
    }

    fn whole_files(&self, at: &RepoAt, side: &Side, watch: &Watch) -> Result<WholeFiles, String> {
        let (found, more) = self.files_of(at, side, watch)?;
        let mut files: Vec<WholeFile> = Vec::with_capacity(found.len());
        for CommitFile { entry, lines } in found {
            // A file in conflict comes as that first, and then as it lies there.
            match files.last_mut().filter(|last| last.entry.path == entry.path) {
                Some(last) => last.entry = Entry { index: 'U', ..entry },
                None => files.push(WholeFile { entry, side: side.clone(), lines }),
            }
        }
        Ok(WholeFiles { files, more })
    }

    /// The diffs of `files`, each in its place. `None`: it is large, or there is too much before it,
    /// and it is read once somebody asks for it ([`Self::read_one`]).
    pub fn read_all(
        &self,
        at: &RepoAt,
        files: &[WholeFile],
        watch: &Watch,
    ) -> Vec<Option<Result<Read, String>>> {
        let mut read: Vec<Option<Result<Read, String>>> = files.iter().map(|_| None).collect();
        let calls = if at.disk == Disk::Here { usize::MAX } else { FAR_CALLS };
        let mut room = Room { lines: ALL, calls };
        let mut call: Vec<usize> = Vec::new();
        for (n, file) in files.iter().enumerate() {
            let changed = file.changed();
            // Those git does not compare by itself are read one by one.
            let alone = file.side == Side::New || file.entry.index == 'U';
            if alone && room.calls == 0 || watch.cancelled() || !room.let_in(changed) {
                continue;
            }
            if alone {
                let one = self.read_one(at, file, watch);
                room.weigh(changed, &one);
                room.calls -= 1;
                read[n] = Some(one);
                continue;
            }
            let fits = |with: &[usize]| {
                let names = |n: &usize| {
                    files[*n].entry.path.len() + files[*n].from().map_or(0, str::len) + 2
                };
                files[with[0]].side == file.side
                    && with.len() <= CALL_FILES
                    && with.iter().map(names).sum::<usize>() <= CALL_NAMES
                    && with.iter().map(|n| files[*n].changed()).sum::<u32>() <= CALL_LINES
            };
            call.push(n);
            if !fits(&call) {
                call.pop();
                let full = std::mem::replace(&mut call, vec![n]);
                self.read_call(at, files, &full, &mut read, &mut room, watch);
            }
        }
        self.read_call(at, files, &call, &mut read, &mut room, watch);
        read
    }

    /// The diffs of the files number `call` in one call of git. Where its answer is not one diff for
    /// each of them, each is asked for by itself.
    fn read_call(
        &self,
        at: &RepoAt,
        files: &[WholeFile],
        call: &[usize],
        read: &mut [Option<Result<Read, String>>],
        room: &mut Room,
        watch: &Watch,
    ) {
        let Some(first) = call.first() else { return };
        if watch.cancelled() {
            return;
        }
        let own: Vec<&WholeFile> = call.iter().map(|n| &files[*n]).collect();
        let paths: Vec<&str> =
            own.iter().flat_map(|file| [Some(&*file.entry.path), file.from()]).flatten().collect();
        let out = self.patch(at, &files[*first].side, &[], &paths, &SCAN, watch);
        let parts = out.ok().filter(|out| !out.cut).and_then(|out| {
            let parts = parts_of(&out.stdout, &own)?;
            Some(parts.into_iter().map(read_of).collect::<Vec<_>>())
        });
        let mut parts = parts.map(Vec::into_iter);
        for &n in call {
            let one = match &mut parts {
                Some(parts) => parts.next().map(Ok),
                None if room.lines == 0 || watch.cancelled() => None,
                None => Some(self.read_one(at, &files[n], watch)),
            };
            if let Some(one) = &one {
                room.weigh(files[n].changed(), one);
            }
            read[n] = one;
        }
    }

    /// The diff of one of them, however large it is.
    pub fn read_one(&self, at: &RepoAt, file: &WholeFile, watch: &Watch) -> Result<Read, String> {
        let path = &file.entry.path;
        let (diff, id) = self.file_diff_and_id(at, &file.side, path, file.from(), watch)?;
        let id = id.or_else(|| {
            let new = file.side == Side::New && diff.note == Some(BINARY);
            new.then(|| self.id_of(at, path, watch)).flatten()
        });
        let seal = seal(&diff, id.as_deref());
        Ok(Read { diff, seal })
    }

    /// What git would call the new file at `path`, which was seen to be a plain one.
    fn id_of(&self, at: &RepoAt, path: &str, watch: &Watch) -> Option<String> {
        let args = ["hash-object", "--no-filters", "--", path];
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) };
        let out = self.run(&call).ok()?;
        (out.code == 0).then(|| out.stdout.trim().to_owned())
    }
}

impl WholeFiles {
    fn sorted(mut self) -> WholeFiles {
        self.files.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
        self.more |= self.files.len() > MAX_FILES;
        self.files.truncate(MAX_FILES);
        self
    }
}

fn read_of(text: &str) -> Read {
    let id = blob_ids(text).map(|(_, new)| new.to_owned());
    let diff = FileDiff { patch: None, ..file_diff(text.to_owned()) };
    let seal = seal(&diff, id.as_deref());
    Read { diff, seal }
}

/// git's answer for several files, cut into the part of each. `None`: it is not one for each of
/// `files`, in their order.
fn parts_of<'a>(text: &'a str, files: &[&WholeFile]) -> Option<Vec<&'a str>> {
    // At column 0: every line of a diff has a sign.
    let begins = |line: &str| line.starts_with("diff --git ") || line.starts_with("* Unmerged");
    let (mut starts, mut at) = (Vec::new(), 0);
    for line in text.split_inclusive('\n') {
        if begins(line) {
            starts.push(at);
        }
        at += line.len();
    }
    starts.push(text.len());
    let (mut parts, mut next) = (Vec::with_capacity(files.len()), 0);
    for file in files {
        // A file that became a link is taken away and made anew.
        let takes = if file.entry.index == 'T' { 2 } else { 1 };
        let part = text.get(*starts.get(next)?..*starts.get(next + takes)?)?;
        let head = part.lines().next().unwrap_or_default();
        let path = &file.entry.path;
        // git quotes an odd name.
        let odd = |c: char| c == '"' || c == '\\' || c.is_control();
        if !path.contains(odd) && !head.ends_with(&format!(" b/{path}")) {
            return None;
        }
        parts.push(part);
        next += takes;
    }
    (next + 1 == starts.len()).then_some(parts)
}

/// FNV-1a over the lines that changed; of a file without any over what is said and the id of its new
/// version. Kept on the disk, so it is the same in every version of the app.
fn seal(diff: &FileDiff, id: Option<&str>) -> u64 {
    let mut seal = 0xcbf2_9ce4_8422_2325_u64;
    let mut take = |text: &str| {
        for byte in text.bytes().chain(*b"\n") {
            seal = (seal ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    if diff.rows.is_empty() {
        take(diff.note.unwrap_or_default());
        take(id.unwrap_or_default());
    }
    diff.rows.iter().filter(|row| is_changed(row.kind)).for_each(|row| take(&row.text));
    seal
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_core::diff_lines::diff_lines;

    fn file(path: &str, letter: char) -> WholeFile {
        let entry = Entry {
            path: path.into(),
            from: None,
            index: letter,
            tree: '.',
            index_id: String::new(),
            kind: EntryKind::File,
            conflict: None,
        };
        WholeFile { entry, side: Side::Since("a".repeat(40)), lines: Some(Some((1, 1))) }
    }

    fn part(path: &str, line: &str) -> String {
        format!(
            "diff --git a/{path} b/{path}\nindex 1..2 100644\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-{line}\n+{line}!\n"
        )
    }

    /// WHEN git answers for several files at once, THEN each gets its own part, and an answer that is
    /// not one for each is taken for none.
    #[test]
    fn an_answer_for_many_is_cut_into_the_part_of_each() {
        // A line that reads as the head of a file is a line: it has its sign.
        let (a, b) = (part("a.rs", "diff --git a/b b/b"), part("ä \"b\".rs", "x"));
        let text = format!("{a}{b}");
        let (one, two, link) = (file("a.rs", 'M'), file("ä \"b\".rs", 'M'), file("a.rs", 'T'));
        assert_eq!(parts_of(&text, &[&one, &two]), Some(vec![&*a, &*b]));
        assert_eq!(parts_of(&text, &[&one]), None);
        assert_eq!(parts_of(&text, &[&two, &one]), None);
        assert_eq!(parts_of(&text, &[&one, &two, &one]), None);
        let twice = format!("{a}{a}");
        assert_eq!(parts_of(&twice, &[&link]), Some(vec![&*twice]));
        assert_eq!(parts_of("", &[]), Some(vec![]));
        assert_eq!(parts_of("", &[&one]), None);
    }

    /// WHEN nobody counted the lines of many files, or they are long, THEN what is read ends all the
    /// same.
    #[test]
    fn what_is_read_at_once_has_an_end() {
        let of = |lines: usize, long: usize| {
            let text =
                format!("@@ -0,0 +1 @@\n{}", format!("+{}\n", "x".repeat(long)).repeat(lines));
            let diff = FileDiff { rows: diff_lines(&text), ..FileDiff::default() };
            Ok(Read { diff, seal: 0 })
        };
        let mut room = Room { lines: 100, calls: 9 };
        assert!(room.let_in(60) && !room.let_in(50) && room.let_in(40) && !room.let_in(0));
        let mut room = Room { lines: 100, calls: 9 };
        // Counted: what it weighs is known.
        assert!(room.let_in(60));
        room.weigh(60, &of(60, 10));
        assert_eq!(room.lines, 40);
        assert!(room.let_in(0));
        room.weigh(0, &of(30, 10));
        assert_eq!(room.lines, 10);
        room.weigh(0, &of(1, 1_000_000));
        assert_eq!(room.lines, 0);
    }

    /// WHEN lines came in above a change, THEN it is still the one that was looked at; WHEN one of its
    /// lines is another, THEN it is not.
    #[test]
    fn a_change_is_known_by_its_lines_alone() {
        let of = |text: &str, id: &str| {
            seal(&FileDiff { rows: diff_lines(text), ..FileDiff::default() }, Some(id))
        };
        let seen = of("@@ -1,2 +1,2 @@\n a\n-b\n+c\n", "1");
        assert_eq!(seen, of("@@ -9,2 +12,3 @@ fn x\n-b\n+c\n d\n", "2"));
        assert_ne!(seen, of("@@ -1,2 +1,2 @@\n a\n-b\n+cc\n", "1"));
        assert_ne!(seen, of("@@ -1,2 +1,2 @@\n a\n-c\n+b\n", "1"));
        let noted = |id| seal(&FileDiff { note: Some(BINARY), ..FileDiff::default() }, Some(id));
        assert_ne!(noted("1"), noted("2"));
        assert_eq!(noted("1"), noted("1"));
    }
}
