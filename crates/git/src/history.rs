//! The history of a repository: which commits it starts from, a page of them, the names that point
//! at them, and what one of them changed. The lines beside them are [`crate::graph`]'s.
//!
//! git gets the ids the refs had when they were read, on its stdin. So every page speaks about the
//! same history, and no name from the repository is ever an argument.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;

use trunkr_core::git_names::validate_branch_name;
use trunkr_core::sftp::visible_name;

use crate::changes::{Entry, EntryKind, Lines, parse_counts};
use crate::diff::{DIFF_ARGS, Side, between};
use crate::graph::Oid;
use crate::run::{Call, Failed, LOCAL, SCAN, WRITE, Watch};
use crate::service::{Disk, Git, RepoAt, failure, not_run};

/// The most files of one commit that are kept.
pub const MAX_FILES: usize = 2_000;

/// The most folders of refs [`refs_stamp`] looks at.
const MAX_REF_FOLDERS: usize = 2_000;

const HEADS: &str = "refs/heads/";
const REMOTES: &str = "refs/remotes/";
const TAGS: &str = "refs/tags/";

/// How many fields [`REFS`] asks for, each ended by a NUL.
const REF_FIELDS: usize = 6;

const REFS: [&str; 5] = [
    "for-each-ref",
    "--format=%(objectname)%00%(*objectname)%00%(refname)%00%(HEAD)%00%(symref)%00%(upstream)%00",
    "refs/heads",
    "refs/remotes",
    "refs/tags",
];

/// How many fields [`LOG`] asks for. `-z` ends the last one with a NUL too.
const FIELDS: usize = 5;

const LOG: [&str; 8] = [
    "--no-optional-locks",
    "log",
    "--stdin",
    "-z",
    "--no-show-signature",
    "--no-color",
    "--encoding=UTF-8",
    "--format=%H%x00%P%x00%an%x00%at%x00%s",
];

/// Which commits a history shows: all that can be reached from these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    /// The commit checked out, every local branch and what each of them follows. With an agent in
    /// each of several worktrees that is the question; a team's branches would bury it.
    #[default]
    Local,
    /// The commit checked out.
    Here,
    Everything,
}

/// The branches and tags of a repository, and what is checked out in one of its folders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    /// `None`: the branch checked out has no commit yet.
    pub head: Option<Oid>,
    all: Vec<Ref>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Ref {
    full: String,
    /// The commit, also where a tag has a text of its own.
    id: Oid,
    /// Checked out in the folder asked about.
    here: bool,
    /// The full ref it follows.
    upstream: Option<String>,
}

/// A name beside a commit, fit to be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    /// Short: a remote's branch beside the local one of its name is just `origin`.
    pub text: String,
    pub whole: String,
    pub kind: LabelKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelKind {
    /// What is checked out here.
    Here,
    Branch,
    Remote,
    Tag,
}

impl Label {
    fn new(text: &str, whole: &str, kind: LabelKind) -> Label {
        Label { text: visible_name(text), whole: visible_name(whole), kind }
    }
}

impl Refs {
    /// The commits a history begins with, each once.
    pub fn tips(&self, scope: Scope) -> Vec<Oid> {
        let shown = self.shown(scope);
        let start = |one: &&&Ref| match scope {
            Scope::Local => !one.full.starts_with(TAGS),
            Scope::Here => false,
            Scope::Everything => true,
        };
        let refs = shown.iter().filter(start).map(|one| one.id);
        let mut seen = HashSet::new();
        self.head.into_iter().chain(refs).filter(|id| seen.insert(*id)).collect()
    }

    /// The names at each commit: what is checked out first, then the other branches, each with its
    /// like at a remote, then the remotes' own, then the tags.
    pub fn labels(&self, scope: Scope) -> HashMap<Oid, Vec<Label>> {
        let mut at: HashMap<Oid, Vec<&Ref>> = HashMap::new();
        for one in self.shown(scope) {
            at.entry(one.id).or_default().push(one);
        }
        let detached = self.head.filter(|_| !self.all.iter().any(|one| one.here));
        if let Some(head) = detached {
            at.entry(head).or_default();
        }
        let named = |(id, refs): (Oid, Vec<&Ref>)| {
            let named = |start: &'static str| {
                let name =
                    move |one: &&Ref| Some((one.full.strip_prefix(start)?.to_owned(), one.here));
                refs.iter().filter_map(name).collect::<Vec<_>>()
            };
            let mut labels = Vec::new();
            if detached == Some(id) {
                labels.push(Label::new("HEAD", "HEAD, on no branch", LabelKind::Here));
            }
            let (mut heads, mut remotes) = (named(HEADS), named(REMOTES));
            heads.sort_by_key(|(_, here)| !here);
            for (name, here) in heads {
                let kind = if here { LabelKind::Here } else { LabelKind::Branch };
                labels.push(Label::new(&name, &name, kind));
                remotes.retain(|(whole, _)| {
                    let remote =
                        whole.strip_suffix(name.as_str()).and_then(|r| r.strip_suffix('/'));
                    if let Some(remote) = remote {
                        labels.push(Label::new(remote, whole, LabelKind::Remote));
                    }
                    remote.is_none()
                });
            }
            let whole = |(name, _): &(String, bool)| Label::new(name, name, LabelKind::Remote);
            labels.extend(remotes.iter().map(whole));
            let tag = |(name, _): &(String, bool)| {
                Label::new(name, &format!("tag {name}"), LabelKind::Tag)
            };
            labels.extend(named(TAGS).iter().map(tag));
            (id, labels)
        };
        at.into_iter().map(named).collect()
    }

    /// All of them, but of the remotes' branches only the ones a local branch follows, where not
    /// everything is asked for.
    fn shown(&self, scope: Scope) -> Vec<&Ref> {
        let followed: HashSet<&str> =
            self.all.iter().filter_map(|one| one.upstream.as_deref()).collect();
        let is_shown = |one: &&Ref| {
            let far = one.full.starts_with(REMOTES);
            !far || scope == Scope::Everything || followed.contains(one.full.as_str())
        };
        self.all.iter().filter(is_shown).collect()
    }
}

/// One commit, its texts fit to be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    /// When it was written, in unix seconds.
    pub when: i64,
    pub subject: String,
}

/// Which part of a history to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub skip: usize,
    pub count: usize,
    /// Ordered by date alone: a parent can come before its child then. For a repository where git
    /// takes too long to order it by lines.
    pub by_date: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// The part it holds. Not the one asked for when that took too long: the whole history down to
    /// there, by date.
    pub part: Part,
    pub commits: Vec<Commit>,
    /// There are more behind these.
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoPage {
    /// A commit the history starts from is gone: it was rewritten and cleaned up. The refs say what
    /// there is now.
    Gone,
    Failed(String),
}

/// What a commit says and changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    /// All of the message, as it was written.
    pub message: String,
    pub files: Vec<CommitFile>,
    /// There are more files than `files` holds.
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    /// As a staged one, with the commit's letter.
    pub entry: Entry,
    /// `None`: they were not counted. git was too slow to.
    pub lines: Option<Lines>,
}

/// The commits `git log <args>` lists. `args` are the app's own, or refs it knows.
pub(crate) fn log_of(git: &Git, at: &RepoAt, args: &[&str]) -> Result<Vec<Commit>, String> {
    let own = LOG.iter().filter(|arg| **arg != "--stdin");
    let args: Vec<&str> = own.chain(args).copied().collect();
    let out = git.run(&Call::new(&args, &at.root, &SCAN)).map_err(not_run)?;
    if out.code != 0 {
        return Err(failure(&out.stderr, "git log failed"));
    }
    Ok(parse(&out.stdout))
}

impl Git {
    /// The refs as they are now. `head`: the commit checked out, for where no branch says it.
    pub fn refs(&self, at: &RepoAt, head: Option<Oid>, watch: &Watch) -> Result<Refs, String> {
        self.gate(&at.root)?;
        let call = Call { watch: Some(watch), ..Call::new(&REFS, &at.root, &SCAN) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git for-each-ref failed"));
        }
        Ok(parse_refs(&out.stdout, head))
    }

    /// A page of what can be reached from `tips`. The newest first, and no commit before its
    /// children.
    pub fn commits(
        &self,
        at: &RepoAt,
        tips: &[Oid],
        part: Part,
        watch: &Watch,
    ) -> Result<Page, NoPage> {
        self.gate(&at.root).map_err(NoPage::Failed)?;
        // git would take the commit checked out.
        if tips.is_empty() {
            return Ok(Page { part, commits: Vec::new(), more: false });
        }
        let tips: String = tips.iter().map(|id| format!("{id}\n")).collect();
        let ask = |part: Part| {
            let (skip, count) =
                (format!("--skip={}", part.skip), format!("--max-count={}", part.count));
            let order: &[&str] = if part.by_date { &[] } else { &["--topo-order"] };
            let args = [&LOG[..], &[&skip, &count], order].concat();
            let call = Call::new(&args, &at.root, &SCAN);
            self.run(&Call { stdin: Some(tips.as_bytes()), watch: Some(watch), ..call })
        };
        let (mut part, mut out) = (part, ask(part));
        if out == Err(Failed::TimedOut) && !part.by_date {
            // In another order the pages before this one say nothing about it.
            part = Part { skip: 0, count: part.skip + part.count, by_date: true };
            out = ask(part);
        }
        let out = out.map_err(|failed| NoPage::Failed(not_run(failed)))?;
        if out.code != 0 {
            return Err(if out.stderr.contains("bad object") {
                NoPage::Gone
            } else {
                NoPage::Failed(failure(&out.stderr, "git log failed"))
            });
        }
        let commits = parse(&out.stdout);
        let more = out.cut || commits.len() == part.count;
        Ok(Page { part, commits, more })
    }

    /// All of a commit's message, as it was written.
    pub fn message(&self, at: &RepoAt, id: Oid, watch: &Watch) -> Result<String, String> {
        self.gate(&at.root)?;
        let id = id.to_string();
        let args = [
            "log",
            "-1",
            "--no-show-signature",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%B",
            &id,
        ];
        let call = Call { watch: Some(watch), ..Call::new(&args, &at.root, &LOCAL) };
        let out = self.run(&call).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git log failed"));
        }
        Ok(out.stdout.replace("\r\n", "\n").trim_end().to_owned())
    }

    /// What a commit says and changed, against `parent`, its first one. `None`: it has none.
    pub fn details(
        &self,
        at: &RepoAt,
        id: Oid,
        parent: Option<Oid>,
        watch: &Watch,
    ) -> Result<Details, String> {
        let message = self.message(at, id, watch)?;
        let (id, parent) = (id.to_string(), parent.map(|id| id.to_string()));
        let (files, more) = self.files_of(at, &Side::Commit { id, parent }, watch)?;
        Ok(Details { message, files, more })
    }

    /// The files that differ on `side`, and whether there are more than are kept.
    pub(crate) fn files_of(
        &self,
        at: &RepoAt,
        side: &Side,
        watch: &Watch,
    ) -> Result<(Vec<CommitFile>, bool), String> {
        self.gate(&at.root)?;
        let between = between(side)?;
        let ask = |count: &[&str]| {
            let args = [&DIFF_ARGS[..], &["--raw"], count, &["-z", "-M"], &between, &["--"]];
            let args = args.concat();
            self.run(&Call { watch: Some(watch), ..Call::new(&args, &at.root, &SCAN) })
        };
        let mut out = ask(&["--numstat"]);
        // To count the lines git reads every version; what changed is in the trees alone.
        let counted = out != Err(Failed::TimedOut);
        if !counted {
            out = ask(&[]);
        }
        let out = out.map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git diff failed"));
        }
        let (files, more) = parse_files(&out.stdout, counted);
        Ok((files, more || out.cut))
    }

    /// Makes the branch `name` at a commit, and stays on the one checked out.
    pub fn branch_at(&self, at: &RepoAt, name: &str, id: Oid) -> Result<(), String> {
        self.gate(&at.root)?;
        if let Some(invalid) = validate_branch_name(name) {
            return Err(invalid.into());
        }
        let args = ["branch", "--", name, &id.to_string()];
        let out = self.write(&Call::new(&args, &at.root, &WRITE)).map_err(not_run)?;
        if out.code != 0 {
            return Err(failure(&out.stderr, "git branch failed"));
        }
        Ok(())
    }
}

/// What the refs of a repository look like on the disk. Another number than before: one of them
/// moved, in whatever worktree. No git process, and no look at each ref: git writes a new version
/// beside the old one and renames it, so the folder's own time says it. Always the same number for
/// a server's checkout.
pub fn refs_stamp(at: &RepoAt) -> u64 {
    let mut found = DefaultHasher::new();
    if at.disk != Disk::Here {
        return found.finish();
    }
    let mut look = |path: &Path| {
        let meta = fs::symlink_metadata(path).ok();
        meta.map(|meta| (meta.modified().ok(), meta.len())).hash(&mut found);
    };
    look(&at.git_dir.join("HEAD"));
    ["packed-refs", "reftable/tables.list"].iter().for_each(|name| look(&at.common_dir.join(name)));
    let mut folders = [HEADS, REMOTES, TAGS].map(|refs| at.common_dir.join(refs)).to_vec();
    let mut left = MAX_REF_FOLDERS;
    while let Some(folder) = folders.pop().filter(|_| left > 0) {
        left -= 1;
        look(&folder);
        let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
        let inner = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        folders.extend(inner.map(|entry| entry.path()));
    }
    found.finish()
}

/// A message without its first paragraph, which is the subject, fit to be shown.
pub fn rest_of(message: &str) -> String {
    let is_blank = |line: &&str| line.trim().is_empty();
    let rest = message.lines().skip_while(|line| !is_blank(line)).skip_while(is_blank);
    rest.map(|line| visible_name(&line.replace('\t', "    "))).collect::<Vec<_>>().join("\n")
}

fn parse_refs(raw: &str, head: Option<Oid>) -> Refs {
    let fields: Vec<&str> = raw.split('\0').collect();
    // An answer cut short ends in half a record, which is left out.
    let (records, _) = fields.as_chunks::<REF_FIELDS>();
    let mut refs = Refs { head, all: Vec::new() };
    for [id, peeled, full, here, symref, upstream] in records {
        // `origin/HEAD` is no branch, but the name of the remote's default one.
        if full.starts_with(REMOTES) && !symref.is_empty() {
            continue;
        }
        let peeled = Oid::parse(peeled);
        let Some(id) = peeled.or_else(|| Oid::parse(id.trim_start_matches('\n'))) else { continue };
        let here = *here == "*";
        if here {
            refs.head = Some(id);
        }
        let upstream = Some(*upstream).filter(|full| !full.is_empty()).map(str::to_owned);
        refs.all.push(Ref { full: (*full).to_owned(), id, here, upstream });
    }
    refs
}

/// The commits of [`LOG`]'s answer. What is left at the end of one that was cut short is no whole
/// commit.
fn parse(raw: &str) -> Vec<Commit> {
    let raw = &raw[..raw.rfind('\0').unwrap_or(0)];
    let fields: Vec<&str> = raw.split('\0').collect();
    let (records, _) = fields.as_chunks::<FIELDS>();
    let commit = |[id, parents, author, when, subject]: &[&str; FIELDS]| {
        Some(Commit {
            id: Oid::parse(id)?,
            parents: parents.split(' ').filter_map(Oid::parse).collect(),
            author: visible_name(author),
            when: when.parse().unwrap_or(0),
            subject: visible_name(subject),
        })
    };
    records.iter().filter_map(commit).collect()
}

/// Parses `git diff --raw --numstat -z`: every file's `:mode mode id id letter NUL path NUL`, a
/// renamed one's with both paths, and behind them all the lines of each.
fn parse_files(raw: &str, counted: bool) -> (Vec<CommitFile>, bool) {
    let mut rest = &raw[..raw.rfind('\0').map_or(0, |end| end + 1)];
    let mut found: Vec<Entry> = Vec::new();
    let mut more = false;
    let next = |rest: &mut &str| {
        let (head, after) = rest.strip_prefix(':')?.split_once('\0')?;
        let (first, mut after) = after.split_once('\0')?;
        let letter = head.rsplit(' ').next()?.chars().next()?;
        let (mut from, mut path) = (None, first);
        if matches!(letter, 'R' | 'C') {
            from = Some(first.to_owned());
            (path, after) = after.split_once('\0')?;
        }
        *rest = after;
        let is_module = head.split(' ').take(2).any(|mode| mode == "160000");
        let kind = if is_module { EntryKind::Submodule } else { EntryKind::File };
        let path = path.to_owned();
        let index_id = String::new();
        Some(Entry { path, from, index: letter, tree: '.', index_id, kind, conflict: None })
    };
    while let Some(entry) = next(&mut rest) {
        if found.len() == MAX_FILES {
            more = true;
        } else {
            found.push(entry);
        }
    }
    let counts = if counted { parse_counts(rest) } else { HashMap::new() };
    let lines = |entry: Entry| CommitFile { lines: counts.get(&entry.path).copied(), entry };
    (found.into_iter().map(lines).collect(), more)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn oid(digit: char) -> Oid {
        Oid::parse(&id(digit)).unwrap()
    }

    /// One record as git prints it: id, what a tag is of, name, `*` where checked out, what it
    /// follows.
    fn record(at: char, peeled: &str, full: &str, here: &str, upstream: &str) -> String {
        format!("{}\0{peeled}\0{full}\0{here}\0\0{upstream}\0\n", id(at))
    }

    fn refs() -> Refs {
        let raw = [
            record('a', "", "refs/heads/feat/x", " ", "refs/remotes/origin/feat/x"),
            record('b', "", "refs/heads/main", "*", "refs/remotes/origin/main"),
            record('b', "", "refs/heads/old", " ", ""),
            format!("{}\0\0refs/remotes/origin/HEAD\0 \0refs/remotes/origin/main\0\0\n", id('b')),
            record('c', "", "refs/remotes/origin/feat/x", " ", ""),
            record('b', "", "refs/remotes/origin/main", " ", ""),
            record('b', "", "refs/remotes/origin/their", " ", ""),
            record('d', "", "refs/remotes/me/fork/main", " ", ""),
            record('e', &id('b'), "refs/tags/v1", " ", ""),
            record('f', "", "refs/tags/light", " ", ""),
        ];
        parse_refs(&raw.concat(), Some(oid('9')))
    }

    #[test]
    fn a_history_starts_from_the_branches_that_were_asked_for() {
        let refs = refs();
        assert_eq!(refs.head, Some(oid('b')), "the branch checked out says it better");
        assert_eq!(refs.tips(Scope::Here), [oid('b')]);
        assert_eq!(refs.tips(Scope::Local), [oid('b'), oid('a'), oid('c')]);
        let all = ['b', 'a', 'c', 'd', 'f'].map(oid);
        assert_eq!(refs.tips(Scope::Everything), all);

        // A detached HEAD, and a repository without a commit.
        let raw = record('a', "", "refs/heads/main", " ", "");
        assert_eq!(parse_refs(&raw, Some(oid('9'))).tips(Scope::Local), [oid('9'), oid('a')]);
        assert_eq!(parse_refs("", None).tips(Scope::Everything), []);
        assert_eq!(parse_refs(&raw[..raw.len() - 3], None), Refs::default(), "half a record");
    }

    #[test]
    fn the_names_at_a_commit_begin_with_what_is_checked_out() {
        let refs = refs();
        let said = |scope: Scope, at: char| {
            let labels = refs.labels(scope);
            let labels = labels.get(&oid(at)).cloned().unwrap_or_default();
            labels.iter().map(|label| label.text.clone()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(said(Scope::Local, 'b'), "main origin old v1");
        assert_eq!(said(Scope::Everything, 'b'), "main origin old origin/their v1");
        assert_eq!(
            (said(Scope::Local, 'a'), said(Scope::Local, 'c')),
            ("feat/x".into(), "origin/feat/x".into())
        );
        assert_eq!(
            (said(Scope::Local, 'd'), said(Scope::Everything, 'd')),
            (String::new(), "me/fork/main".into())
        );
        let labels = &refs.labels(Scope::Local)[&oid('b')];
        let kinds: Vec<_> = labels.iter().map(|label| (label.kind, &*label.whole)).collect();
        let want = [
            (LabelKind::Here, "main"),
            (LabelKind::Remote, "origin/main"),
            (LabelKind::Branch, "old"),
            (LabelKind::Tag, "tag v1"),
        ];
        assert_eq!(kinds, want);

        let raw = record('a', "", "refs/heads/m\u{202e}ain", " ", "");
        let labels = parse_refs(&raw, Some(oid('a'))).labels(Scope::Local);
        let texts: Vec<_> = labels[&oid('a')].iter().map(|label| &*label.text).collect();
        assert_eq!(texts, ["HEAD", "m\\u{202E}ain"]);
    }

    #[test]
    fn a_commit_reads_with_any_text_and_half_a_one_is_dropped() {
        let raw = format!(
            "{}\0{} {}\0Jane\u{202e} Doe\0{}\0\0{}\0\0\0x\0a\tb\0{}\0\0Jane\0",
            id('a'),
            id('b'),
            id('c'),
            1_700_000_000,
            id('b'),
            id('c')
        );
        let found = parse(&raw);
        let first = Commit {
            id: oid('a'),
            parents: vec![oid('b'), oid('c')],
            author: "Jane\\u{202E} Doe".into(),
            when: 1_700_000_000,
            subject: String::new(),
        };
        let second = Commit {
            id: oid('b'),
            parents: Vec::new(),
            author: String::new(),
            when: 0,
            subject: "a\u{2409}b".into(),
        };
        assert_eq!(found, [first, second]);
        // Cut in the middle of its subject it would read as a whole one.
        assert_eq!(parse(&format!("{}\0\0Jane\01\0Half a sub", id('a'))), []);
        assert_eq!(parse(""), []);
    }

    #[test]
    fn a_commit_s_files_carry_their_letter_and_their_lines() {
        let raw = ":100644 100644 a b M\0src/a.rs\0:000000 100644 0 b A\0b\nc\0\
                   :100644 100644 a b R090\0old.rs\0:new.rs\0:100644 100644 a b M\0x.png\0\
                   :160000 160000 a b M\0lib\0\
                   3\t1\tsrc/a.rs\0\
                   9\t0\tb\nc\0\
                   1\t1\t\0old.rs\0:new.rs\0-\t-\tx.png\0\
                   1\t1\tlib\0";
        let (files, more) = parse_files(raw, true);
        let said: Vec<_> = files
            .iter()
            .map(|file| {
                (file.entry.index, &*file.entry.path, file.entry.from.as_deref(), file.lines)
            })
            .collect();
        let want = [
            ('M', "src/a.rs", None, Some(Some((3, 1)))),
            ('A', "b\nc", None, Some(Some((9, 0)))),
            ('R', ":new.rs", Some("old.rs"), Some(Some((1, 1)))),
            ('M', "x.png", None, Some(None)),
            ('M', "lib", None, Some(Some((1, 1)))),
        ];
        assert_eq!(said, want);
        assert!(!more && files[4].entry.kind == EntryKind::Submodule);

        let many = ":100644 100644 a b M\0x\0".repeat(MAX_FILES + 1);
        let (files, more) = parse_files(&many, false);
        assert_eq!((files.len(), more, files[0].lines), (MAX_FILES, true, None));
        assert_eq!(parse_files(":100644 100644 a b M\0src/a", true), (Vec::new(), false));
    }

    #[test]
    fn the_rest_of_a_message_begins_after_its_subject() {
        assert_eq!(rest_of("One\ntwo\n \n\nThree\n\n\tfour\u{202e}"), "Three\n\n    four\\u{202E}");
        assert_eq!(rest_of("One"), "");
    }
}
