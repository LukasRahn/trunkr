//! Many files in the one document, each under its name: everything a branch changed, what a commit
//! did, what is put aside. Which file is folded, which one was looked at, and the way from one to the
//! next are here; how it looks is in [`draw`].
//!
//! The files are listed and read off the UI thread, all in one go, and read again whenever the
//! checkout is. A large one waits until somebody asks for it. What a file shows is its own
//! [`Sheet`], as in a diff of that file alone, so notes, marks and the search work as they do there.

mod draw;

pub(super) use draw::{dot, sums};

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{Context, ScrollStrategy, UniformListScrollHandle};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::diff_more::{Gap, More};
use trunkr_core::sftp::visible_name;
use trunkr_git::diff::Side;
use trunkr_git::graph::Oid;
use trunkr_git::notes::InCommit;
use trunkr_git::run::Watch;
use trunkr_git::service::{Git, RepoAt};
use trunkr_git::stash::Stash;
use trunkr_git::whole::{Base, Read, WholeFile, WholeFiles};
use trunkr_ui::mono_ms;

use super::changes::split;
use super::diff::{Both, DiffDoc, DiffOut, LINE, Sheet};
use super::marked::Marked;
use super::notes;
use super::rows::{Place, Rows, Shows};
use super::{GitPanel, pictures, stash};
use crate::finder;
use crate::picture::is_picture;
use crate::workspace::git_on;
use crate::workspace::side_panel::DocEvent;

/// What the files are of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Of {
    /// All that the branch checked out has and its base has not, committed or not.
    Branch {
        branch: String,
        base: Base,
    },
    Commit {
        id: Oid,
        /// What it is compared with. `None`: it is the first of all.
        parent: Option<Oid>,
        subject: String,
    },
    Aside(Stash),
}

impl Of {
    /// Whether both are the same thing to look at: a branch stays that while its base moves on.
    fn is(&self, other: &Of) -> bool {
        match (self, other) {
            (Of::Branch { branch, base }, Of::Branch { branch: other, base: on }) => {
                branch == other && base.name == on.name
            }
            (Of::Commit { id, .. }, Of::Commit { id: other, .. }) => id == other,
            (Of::Aside(stash), Of::Aside(other)) => stash.id == other.id,
            _ => false,
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            Of::Branch { .. } => "All of this branch".into(),
            Of::Commit { subject, .. } => visible_name(subject),
            Of::Aside(stash) => stash::label(stash),
        }
    }

    /// What stands faint after it.
    pub(super) fn about(&self) -> String {
        match self {
            Of::Branch { branch, base } => {
                format!("{} against {}", visible_name(branch), visible_name(&base.name))
            }
            Of::Commit { id, .. } => id.short(),
            Of::Aside(_) => "Put aside".into(),
        }
    }

    /// What the document's tab says, and on hover.
    pub(super) fn named(&self) -> (String, String) {
        let title = self.title();
        let tip = format!("{title}\n{}", self.about());
        (title, tip)
    }

    /// The commit a note on one of its lines is about.
    fn commit(&self) -> Option<InCommit> {
        let Of::Commit { id, parent, .. } = self else { return None };
        Some(InCommit { id: id.to_string(), parent: parent.map(|parent| parent.to_string()) })
    }
}

/// The files, as they are on screen.
pub(super) struct Whole {
    pub(super) at: RepoAt,
    pub(super) of: Of,
    /// The files as the panel listed them. `None`: the document lists them itself.
    listed: Option<Arc<WholeFiles>>,
    pub(super) files: Vec<File>,
    /// There are more than are listed.
    more: bool,
    /// They were read.
    known: bool,
    /// The file stepped to last, and where the view stood then: at the end of the list it does not
    /// come to the top.
    here: Option<(usize, f32)>,
    /// A file, and one of its lines, to bring into view once that is read.
    wants: Option<(String, Option<At>)>,
    /// How long the last read of all of them took, in milliseconds.
    took: u64,
    /// The names beside them, and the one that was brought into view there last.
    names: UniformListScrollHandle,
    named: Option<usize>,
}

/// Lines of a file, from 1: of its old side, or of its new one.
#[derive(Clone, Copy, Debug)]
pub(super) struct At {
    pub(super) old: bool,
    pub(super) from: u32,
    pub(super) to: u32,
}

/// One of them.
pub(super) struct File {
    pub(super) own: WholeFile,
    what: What,
    more: More,
    /// It is read however large it is.
    large: bool,
    folded: bool,
    /// Open while something is looked for that it has.
    found: bool,
    /// What it had changed when it was looked at last.
    looked: Option<u64>,
}

enum What {
    /// It is large, or there is much before it: it is read once somebody asks for it.
    Waits,
    /// Somebody did.
    Reading,
    /// Its pictures are read next: nobody waits for those to see the rest. What it is known by.
    Soon(u64),
    Failed(String),
    /// And what it is known by ([`trunkr_git::whole::Read::seal`]).
    Here(Arc<Sheet>, u64),
}

/// Whether the user is through with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    No,
    Yes,
    /// It changed since.
    Changed,
}

impl File {
    fn new(own: WholeFile, what: What, more: More, large: bool, looked: Option<u64>) -> File {
        let folded = is_made(&own.entry.path) || own.entry.index == 'D';
        let mut file = File { own, what, more, large, folded, found: false, looked };
        file.folded |= file.seen() == Seen::Yes;
        file
    }

    fn sheet(&self) -> Option<&Arc<Sheet>> {
        match &self.what {
            What::Here(sheet, _) => Some(sheet),
            _ => None,
        }
    }

    /// What it is known by, where it was read.
    fn seal(&self) -> Option<u64> {
        match self.what {
            What::Here(_, seal) | What::Soon(seal) => Some(seal),
            _ => None,
        }
    }

    pub(super) fn seen(&self) -> Seen {
        match (self.looked, self.seal()) {
            (None, _) => Seen::No,
            (Some(was), Some(now)) if was != now => Seen::Changed,
            // It does not say what it changed: what is known stays.
            (Some(_), _) => Seen::Yes,
        }
    }

    fn is_folded(&self) -> bool {
        self.folded && !self.found
    }
}

fn of_file<'a>(at: &'a RepoAt, own: &'a WholeFile) -> Both<'a> {
    Both { at, side: &own.side, path: &own.entry.path, from: own.from(), among: true }
}

/// Whether a tool writes the file, and nobody reads it line by line.
fn is_made(path: &str) -> bool {
    let name = split(path).0;
    let ends = |end: &str| name.ends_with(end);
    matches!(name, "package-lock.json" | "npm-shrinkwrap.json" | "pnpm-lock.yaml" | "go.sum")
        || ends(".lock")
        || ends(".min.js")
        || ends(".min.css")
        || ends(".snap")
}

/// So many files show their pictures by themselves: each stays decoded while the document is open.
const PICTURES: usize = 40;

/// What a read goes by.
struct Ask {
    at: RepoAt,
    of: Of,
    listed: Option<Arc<WholeFiles>>,
    last: HashMap<String, Last>,
    /// Nothing shows yet.
    first: bool,
}

/// What is on screen of a file.
struct Last {
    side: Side,
    sheet: Option<Arc<Sheet>>,
    seal: Option<u64>,
    more: More,
    large: bool,
}

impl Last {
    /// The pictures of `own` where they are those of `read` still: nobody has to read them again.
    fn pictures(&self, own: &WholeFile, read: &Read) -> Option<Arc<Sheet>> {
        let same = self.seal == Some(read.seal) && self.side == own.side;
        self.sheet.clone().filter(|sheet| same && sheet.pictures.is_some())
    }
}

struct Got {
    files: Arc<WholeFiles>,
    /// One for each of them.
    read: Vec<(What, More, bool)>,
}

impl Ask {
    fn read(mut self, git: &Git, watch: &Watch) -> Result<Got, String> {
        let at = &self.at;
        let files = match (self.listed, &self.of) {
            (Some(files), _) => files,
            (None, Of::Commit { id, parent, .. }) => {
                let parent = parent.map(|parent| parent.to_string());
                Arc::new(git.files_in(at, &id.to_string(), parent.as_deref(), watch)?)
            }
            (None, Of::Aside(stash)) => Arc::new(git.files_aside(at, stash, watch)?),
            (None, Of::Branch { .. }) => return Err("Nothing was read yet".into()),
        };
        let all = git.read_all(at, &files.files, watch);
        let mut pictures = 0;
        let read = files.files.iter().zip(all).map(|(file, read)| {
            let last = self.last.remove(&file.entry.path);
            let mut more = last.as_ref().map(|last| last.more.clone()).unwrap_or_default();
            let large = last.as_ref().is_some_and(|last| last.large);
            let read = match read.or_else(|| large.then(|| git.read_one(at, file, watch))) {
                None => return (What::Waits, more, large),
                Some(Err(why)) => return (What::Failed(why), more, large),
                Some(Ok(read)) => read,
            };
            let both = of_file(at, file);
            if !large && pictures::has(&both, read.diff.note) {
                pictures += 1;
                if pictures > PICTURES {
                    return (What::Waits, more, large);
                }
                if self.first {
                    return (What::Soon(read.seal), more, large);
                }
            }
            let (seal, same) =
                (read.seal, last.as_ref().and_then(|last| last.pictures(file, &read)));
            let sheet = match same {
                Some(sheet) => Ok(sheet),
                None => {
                    let sheet = last.and_then(|last| last.sheet);
                    both.sheet(read.diff, git, sheet, &mut more, watch)
                }
            };
            (sheet.map_or_else(What::Failed, |sheet| What::Here(sheet, seal)), more, large)
        });
        let read = read.collect();
        Ok(Got { files, read })
    }
}

impl Whole {
    fn new(at: RepoAt, of: Of) -> Whole {
        Whole {
            at,
            of,
            listed: None,
            files: Vec::new(),
            more: false,
            known: false,
            here: None,
            wants: None,
            took: 0,
            names: UniformListScrollHandle::new(),
            named: None,
        }
    }

    fn ask(&self) -> Ask {
        let last = |file: &File| {
            let last = Last {
                side: file.own.side.clone(),
                sheet: file.sheet().cloned(),
                seal: file.seal(),
                more: file.more.clone(),
                large: file.large,
            };
            (file.own.entry.path.clone(), last)
        };
        let last = self.files.iter().map(last).collect();
        let (at, of, listed) = (self.at.clone(), self.of.clone(), self.listed.clone());
        Ask { at, of, listed, last, first: !self.known }
    }

    /// The sheets it had: their pictures are to be freed.
    pub(super) fn let_go(&mut self) -> Vec<Arc<Sheet>> {
        self.files.iter().filter_map(File::sheet).cloned().collect()
    }

    /// Takes in what was read. What was folded, looked at or opened stays so, by the files' names.
    /// The sheets that are not shown any more.
    fn take(&mut self, got: Got, looks: &HashMap<String, u64>) -> Vec<Arc<Sheet>> {
        let old = self.files.drain(..).map(|file| (file.own.entry.path.clone(), file));
        let mut old: HashMap<String, File> = old.collect();
        let alone = got.files.files.len() == 1;
        let mut gone = Vec::new();
        for (own, (what, more, large)) in got.files.files.iter().zip(got.read) {
            let looked = looks.get(&own.entry.path).copied();
            let mut file = File::new(own.clone(), what, more, large, looked);
            match old.remove(&own.entry.path) {
                Some(last) => {
                    (file.folded, file.found) = (last.folded, last.found);
                    let same = |sheet: &&Arc<Sheet>| {
                        file.sheet().is_some_and(|new| Arc::ptr_eq(new, sheet))
                    };
                    gone.extend(last.sheet().filter(|sheet| !same(sheet)).cloned());
                }
                None => file.folded &= !alone,
            }
            self.files.push(file);
        }
        gone.extend(old.into_values().filter_map(|file| file.sheet().cloned()));
        self.more = got.files.more;
        self.known = true;
        gone
    }

    /// How many files were looked at and are as they were then.
    pub(super) fn seen(&self) -> usize {
        self.files.iter().filter(|file| file.seen() == Seen::Yes).count()
    }

    /// How many files have a text that was not read.
    pub(super) fn unread(&self) -> usize {
        let text = |file: &&File| file.seal().is_none() && !is_picture(&file.own.entry.path);
        self.files.iter().filter(text).count()
    }

    /// The lines added and removed in all of them.
    fn lines(&self) -> (usize, usize) {
        let each = self.files.iter().map(|file| match (&file.what, file.own.lines) {
            (What::Here(sheet, _), _) if sheet.diff.note.is_none() => (sheet.added, sheet.removed),
            (_, Some(Some((added, removed)))) => (added as usize, removed as usize),
            _ => (0, 0),
        });
        each.fold((0, 0), |(a, r), (added, removed)| (a + added, r + removed))
    }

    pub(super) fn is_known(&self) -> bool {
        self.known
    }

    fn is_branch(&self) -> bool {
        matches!(self.of, Of::Branch { .. })
    }
}

impl GitPanel {
    /// Opens the document on all files of `of`, in front of the panes.
    pub(super) fn show_whole(
        &mut self,
        at: RepoAt,
        of: Of,
        listed: Option<Arc<WholeFiles>>,
        cx: &mut Context<Self>,
    ) {
        let (title, tip) = of.named();
        self.log.update(cx, |log, cx| log.close(cx));
        self.shows_log = false;
        self.doc.update(cx, |doc, cx| doc.open_whole(at, of, listed, cx));
        self.mark_file(cx);
        cx.emit(DocEvent::Open { title, tip, unsaved: false, front: true });
        cx.notify();
    }
}

impl DiffDoc {
    /// Shows all files of `of`. What is open already stays where it is scrolled to.
    pub(super) fn open_whole(
        &mut self,
        at: RepoAt,
        of: Of,
        listed: Option<Arc<WholeFiles>>,
        cx: &mut Context<Self>,
    ) {
        let same = |open: &Whole| open.at.key() == at.key() && open.of.is(&of);
        if !self.whole.as_ref().is_some_and(same) {
            self.start_anew(cx);
            self.whole = Some(Whole::new(at, of.clone()));
        }
        if let Some(whole) = &mut self.whole {
            (whole.of, whole.listed) = (of, listed);
        }
        self.read_whole(cx);
        cx.notify();
    }

    /// How long it takes to read all that is on screen.
    pub(super) fn takes(&self) -> u64 {
        self.whole.as_ref().map_or(0, |whole| whole.took)
    }

    /// The branch on screen, where that shows.
    pub(super) fn shows_branch(&self) -> Option<&Whole> {
        self.whole.as_ref().filter(|whole| whole.is_branch())
    }

    /// What is put aside, where that shows.
    pub(super) fn shows_aside(&self) -> Option<(RepoAt, Stash)> {
        let whole = self.whole.as_ref()?;
        let Of::Aside(stash) = &whole.of else { return None };
        Some((whole.at.clone(), stash.clone()))
    }

    /// The commit that shows whole.
    pub(super) fn shows_commit(&self) -> Option<Oid> {
        match self.whole.as_ref()?.of {
            Of::Commit { id, .. } => Some(id),
            _ => None,
        }
    }

    pub(super) fn read_whole(&mut self, cx: &mut Context<Self>) {
        let Some(whole) = &self.whole else { return };
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        self.watch = Watch::default();
        let (ask, known) = (whole.ask(), whole.known);
        let (git, watch) = (git_on(&ask.at.disk, cx), self.watch.clone());
        let (epoch, turn, began) = (self.epoch, self.turn, mono_ms());
        let read = cx.background_executor().spawn(async move { ask.read(&git, &watch) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                if (this.epoch, this.turn) != (epoch, turn) {
                    return;
                }
                this.reading = false;
                if let Some(whole) = &mut this.whole {
                    whole.took = mono_ms().saturating_sub(began);
                }
                this.take_whole(read, cx);
                let soon = |file: &File| matches!(file.what, What::Soon(_));
                let rest = this.whole.as_ref().is_some_and(|whole| whole.files.iter().any(soon));
                if std::mem::take(&mut this.again) || !known && rest {
                    this.read(cx);
                }
            });
        })
        .detach();
        if !known {
            self.say_it_reads(cx);
        }
    }

    fn take_whole(&mut self, read: Result<Got, String>, cx: &mut Context<Self>) {
        let looks = self.looks_of(cx);
        let Some(whole) = &mut self.whole else { return };
        match read {
            Ok(got) => {
                let gone = whole.take(got, &looks);
                self.gone.extend(gone);
                self.failed = None;
                self.look_at_notes(cx);
                self.go_to_wanted(cx);
            }
            Err(why) => self.failed = Some(why),
        }
        cx.notify();
    }

    /// The files of the branch on screen that were looked at.
    fn looks_of(&self, cx: &mut Context<Self>) -> HashMap<String, u64> {
        let Some(whole) = &self.whole else { return HashMap::new() };
        let Of::Branch { branch, .. } = &whole.of else { return HashMap::new() };
        notes::all(cx).looked.of(&whole.at.key(), branch)
    }

    /// The list of what was looked at may be another one now.
    pub(super) fn look_at_looks(&mut self, cx: &mut Context<Self>) {
        let looks = self.looks_of(cx);
        for file in self.whole.iter_mut().flat_map(|whole| &mut whole.files) {
            file.looked = looks.get(&file.own.entry.path).copied();
        }
    }

    // ---- the rows ------------------------------------------------------------------------------

    /// The rows of all files, as they are folded now. `true`: they are other ones.
    fn lay_whole(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(whole) = &self.whole else { return false };
        let marks = &self.noted.marks;
        let shows = |(f, file): (usize, &File)| {
            let own = marks.iter().enumerate().filter(|(_, mark)| mark.file == f);
            Shows {
                path: file.own.entry.path.clone(),
                sheet: file.sheet().cloned(),
                folded: file.is_folded(),
                notes: own.map(|(n, mark)| (mark.line, n as u32)).collect(),
            }
        };
        let files = whole.files.iter().enumerate().map(shows).collect();
        let rows = Rows::of_many(files, whole.more);
        let other = !rows.are_as(&self.rows);
        if other {
            // The rows a drag went over are other ones now.
            (self.marked, self.noted.pick) = (None, None);
            self.lay_out(rows, cx);
        }
        self.place_notes();
        cx.notify();
        other
    }

    /// The notes that show are other ones.
    pub(super) fn lay_notes(&mut self, cx: &mut Context<Self>) {
        if self.whole.is_none() {
            return self.place_notes();
        }
        if self.lay_whole(cx) {
            finder::again(self, cx);
        }
    }

    /// The files whose lines show, by their number: the path, the commit a note is on, the lines.
    pub(super) fn files_shown(&self) -> Vec<(usize, &str, Option<InCommit>, Arc<Sheet>)> {
        if let Some(whole) = &self.whole {
            // What is put aside is nowhere a note could lead to.
            let files = whole.files.iter().enumerate().filter(|_| self.takes_notes());
            let shown = files.filter_map(|(n, file)| {
                let path = file.own.entry.path.as_str();
                Some((n, path, whole.of.commit(), file.sheet()?.clone()))
            });
            return shown.collect();
        }
        let own = self.file_of(0).zip(self.sheet.clone());
        own.map(|((path, commit), sheet)| (0, path, commit, sheet)).into_iter().collect()
    }

    /// The path of file `n`, and the commit a note on it is on.
    pub(super) fn file_of(&self, n: usize) -> Option<(&str, Option<InCommit>)> {
        if let Some(whole) = &self.whole {
            return Some((whole.files.get(n)?.own.entry.path.as_str(), whole.of.commit()));
        }
        let subject = self.subject.as_ref().filter(|_| n == 0)?;
        let commit = subject.commit.as_ref().map(|commit| InCommit {
            id: commit.id.to_string(),
            parent: commit.parent.map(|parent| parent.to_string()),
        });
        Some((&subject.entry.path, commit))
    }

    pub(super) fn file_named(&self, path: &str) -> Option<usize> {
        match &self.whole {
            Some(whole) => whole.files.iter().position(|file| file.own.entry.path == path),
            None => self.subject.as_ref().filter(|subject| subject.entry.path == path).map(|_| 0),
        }
    }

    /// The checkout of what shows.
    pub(super) fn on_disk(&self) -> Option<&RepoAt> {
        let whole = self.whole.as_ref().map(|whole| &whole.at);
        self.subject.as_ref().map(|subject| &subject.at).or(whole)
    }

    /// Whether a note can be written on a line that shows.
    pub(super) fn takes_notes(&self) -> bool {
        self.whole.as_ref().is_none_or(|whole| !matches!(whole.of, Of::Aside(_)))
    }

    // ---- fold and look -------------------------------------------------------------------------

    /// Opens file `n` where it is folded.
    pub(super) fn unfold(&mut self, n: usize, cx: &mut Context<Self>) {
        let folded = self.whole.as_ref().and_then(|whole| whole.files.get(n));
        if folded.is_some_and(File::is_folded) {
            self.fold(n, false, cx);
        }
    }

    fn fold(&mut self, n: usize, folded: bool, cx: &mut Context<Self>) {
        let Some(file) = self.whole.as_mut().and_then(|whole| whole.files.get_mut(n)) else {
            return;
        };
        (file.folded, file.found) = (folded, false);
        self.lay_notes(cx);
    }

    fn fold_all(&mut self, folded: bool, cx: &mut Context<Self>) {
        for file in self.whole.iter_mut().flat_map(|whole| &mut whole.files) {
            (file.folded, file.found) = (folded, false);
        }
        self.lay_notes(cx);
    }

    /// Whether there is one to fold.
    fn any_open(&self) -> bool {
        self.whole.iter().flat_map(|whole| &whole.files).any(|file| !file.is_folded())
    }

    /// Enter: the file in view.
    pub(super) fn fold_here(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.here() else { return };
        let folded = self.whole.as_ref().is_some_and(|whole| whole.files[n].is_folded());
        self.fold(n, !folded, cx);
        self.go_to_file(n, cx);
    }

    /// Whether file `n` was looked at, from now on. What was is folded.
    fn set_seen(&mut self, n: usize, seen: bool, cx: &mut Context<Self>) {
        let Some(whole) = &mut self.whole else { return };
        let Of::Branch { branch, .. } = &whole.of else { return };
        let (root, branch) = (whole.at.key(), branch.clone());
        let Some(file) = whole.files.get_mut(n) else { return };
        let seal = match (file.seal(), &file.what) {
            (Some(seal), _) => seal,
            // What it changed is not known before it is read.
            (None, What::Waits | What::Failed(_)) if seen => {
                return self.read_file(n, None, Then::Looked, cx);
            }
            _ if seen => return,
            _ => 0,
        };
        file.folded = seen;
        file.found = false;
        let (path, seal) = (file.own.entry.path.clone(), seen.then_some(seal));
        file.looked = seal;
        self.lay_notes(cx);
        let now = epoch_now_ms();
        // Every document that shows notes hears of it.
        notes::change(cx, |notes| notes.looked.set(&root, &branch, &path, seal, now));
    }

    /// Space: the file in view was looked at, and on to the next one that was not. On one that was it
    /// takes that back.
    pub(super) fn look_and_go(&mut self, cx: &mut Context<Self>) {
        let Some(whole) = self.shows_branch() else { return };
        let Some(n) = self.here() else { return };
        if whole.files[n].seen() == Seen::Yes {
            self.set_seen(n, false, cx);
            return self.go_to_file(n, cx);
        }
        let left = |n: &usize| whole.files[*n].seen() != Seen::Yes;
        let next = (n + 1..whole.files.len()).chain(0..n).find(left);
        self.set_seen(n, true, cx);
        self.go_to_file(next.unwrap_or(n), cx);
    }

    /// While something is looked for, a folded file that has it is open.
    pub(super) fn open_found(&mut self, query: &str, cx: &mut Context<Self>) {
        let mut other = false;
        for file in self.whole.iter_mut().flat_map(|whole| &mut whole.files) {
            let has = |sheet: &Arc<Sheet>| super::find::has(sheet, query);
            let found = file.folded && !query.is_empty() && file.sheet().is_some_and(has);
            other |= found != file.found;
            file.found = found;
        }
        if other {
            self.lay_whole(cx);
        }
    }

    // ---- the way from one to the next ----------------------------------------------------------

    /// The file that is looked at: the one at the top, or the one stepped to while nothing moved.
    fn here(&self) -> Option<usize> {
        let whole = self.whole.as_ref()?;
        let y = f32::from(-self.list.0.borrow().base_handle.offset().y).max(0.0);
        let stepped = whole.here.filter(|(n, at)| (at - y).abs() < 1.0 && *n < whole.files.len());
        let top = || self.rows.file_at(((y + 0.5) / LINE) as usize);
        stepped.map(|(n, _)| n).or_else(top)
    }

    pub(super) fn go_to_file(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.start(n) else { return };
        let y = self.scroll_to(row, cx);
        if let Some(whole) = &mut self.whole {
            whole.here = Some((n, y));
        }
        // A step to the next change goes on from here.
        self.cursor = None;
    }

    /// Brings the file at `path` into view, and the lines `at` of it marked, as soon as it is read.
    pub(super) fn show_line(&mut self, path: &str, at: Option<At>, cx: &mut Context<Self>) {
        if let Some(whole) = &mut self.whole {
            whole.wants = Some((path.to_owned(), at));
        }
        self.go_to_wanted(cx);
    }

    fn go_to_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(whole) = &mut self.whole else { return };
        let Some((path, at)) = whole.wants.take() else { return };
        let is = |file: &File| {
            file.own.entry.path == path
                || at.is_some_and(|at| at.old) && file.own.from() == Some(&path)
        };
        let Some(n) = whole.files.iter().position(is) else {
            // The first read is still on its way.
            whole.wants = (!whole.known).then_some((path, at));
            return;
        };
        if matches!(whole.files[n].what, What::Reading) {
            whole.wants = Some((path, at));
            return;
        }
        let path = whole.files[n].own.entry.path.clone();
        self.unfold(n, cx);
        self.go_to_file(n, cx);
        let Some(at) = at else { return };
        if let Some((row, false)) = self.rows.find(&Place::of_line(&path, (at.old, at.to))) {
            self.list.scroll_to_item(row, ScrollStrategy::Center);
            self.cursor = None;
        }
        // What is meant stands out, as marked text does: the next press takes that away.
        if let Some((first, last)) = self.rows.rows_with(n, at.old, at.from..=at.to) {
            let len = self.rows.line(last).map_or(0, |(_, line)| line.text.len());
            self.marked = Some(Marked::rows(first, last, len));
        }
    }

    /// The file before or after: here, or in the list the one on screen is from.
    pub(super) fn step_file(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(whole) = &self.whole else { return cx.emit(DiffOut::Step { forward }) };
        let Some(here) = self.here() else { return };
        let to = match forward {
            true => (here + 1).min(whole.files.len() - 1),
            false => here.saturating_sub(1),
        };
        self.go_to_file(to, cx);
    }

    // ---- one of them ---------------------------------------------------------------------------

    /// Shows more of file `n` over its change number `change`, or behind the last one.
    pub(super) fn show_more_in(&mut self, n: usize, change: Option<usize>, cx: &mut Context<Self>) {
        if let Some(gap) = self.rows.gap(n, change) {
            self.read_file(n, Some(gap), Then::Shown, cx);
        }
    }

    /// Reads file `n` however large it is, with what `gap` leaves out.
    fn read_file(&mut self, n: usize, gap: Option<Gap>, then: Then, cx: &mut Context<Self>) {
        let epoch = self.epoch;
        let Some(whole) = &mut self.whole else { return };
        let at = whole.at.clone();
        let Some(file) = whole.files.get_mut(n) else { return };
        let (own, mut more, last) = (file.own.clone(), file.more.clone(), file.sheet().cloned());
        file.large = true;
        if last.is_none() {
            file.what = What::Reading;
        }
        cx.notify();
        let (git, path) = (git_on(&at.disk, cx), own.entry.path.clone());
        let read = cx.background_executor().spawn(async move {
            let (watch, both) = (Watch::default(), of_file(&at, &own));
            if let Some(gap) = gap {
                more.ask(gap, &both.in_full(&git, &watch)?);
            }
            let read = git.read_one(&at, &own, &watch)?;
            let sheet = both.sheet(read.diff, &git, last, &mut more, &watch)?;
            Ok::<_, String>((sheet, read.seal, more))
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                let Some(n) = this.file_named(&path) else { return };
                let Some(whole) = &mut this.whole else { return };
                let file = &mut whole.files[n];
                match read {
                    Ok((sheet, seal, more)) => {
                        let last = file.sheet().filter(|last| !Arc::ptr_eq(last, &sheet)).cloned();
                        this.gone.extend(last);
                        (file.what, file.more) = (What::Here(sheet, seal), more);
                    }
                    Err(why) if file.sheet().is_some() => return cx.emit(DiffOut::NoMore(why)),
                    Err(why) => file.what = What::Failed(why),
                }
                // A read of all of them that runs knows nothing of this.
                if std::mem::take(&mut this.reading) {
                    this.turn += 1;
                    this.watch.cancel();
                    this.again = false;
                    this.read(cx);
                }
                this.look_at_notes(cx);
                if then == Then::Looked && matches!(this.whole_file(n).what, What::Here(..)) {
                    this.set_seen(n, true, cx);
                }
            });
        })
        .detach();
    }

    fn whole_file(&self, n: usize) -> &File {
        &self.whole.as_ref().expect("asked for one of its files").files[n]
    }
}

/// What becomes of a file once it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    Shown,
    /// It counts as looked at.
    Looked,
}

#[cfg(test)]
impl DiffDoc {
    /// What it shows, row by row: a file's name with what it says beside it, its lines, its notes.
    pub(super) fn whole_says(&self) -> Vec<String> {
        use super::rows::Spot;
        let Some(whole) = &self.whole else { return Vec::new() };
        if whole.files.is_empty() {
            return self
                .failed
                .clone()
                .or(whole.known.then(|| NOTHING.into()))
                .into_iter()
                .collect();
        }
        let says = |at: usize| {
            Some(match self.rows.spot(at)? {
                Spot::Head(n) => {
                    let file = &whole.files[n as usize];
                    let seen = match file.seen() {
                        Seen::No => "",
                        Seen::Yes => " looked at",
                        Seen::Changed => " changed since",
                    };
                    let folded = if file.is_folded() { " folded" } else { "" };
                    format!("# {}{seen}{folded}", file.own.entry.path)
                }
                Spot::Line(..) => {
                    let (row, line) = self.rows.line(at)?;
                    super::diff::said(row, line)
                }
                Spot::Note(_, n) => format!("note {}", self.noted.marks.get(n as usize)?.text),
                Spot::Picture(n, 0) => {
                    whole.files[n as usize].sheet()?.pictures.as_ref()?.says().join(", ")
                }
                Spot::Says(n) => self.said_of(n as usize)?.to_string(),
                Spot::Rest(_) => "rest".into(),
                Spot::More => "more".into(),
                Spot::Under(_) | Spot::Picture(..) | Spot::Air(_) => return None,
            })
        };
        (0..self.rows.count()).filter_map(says).collect()
    }
}

/// What stands where nothing is changed.
const NOTHING: &str = "Nothing is changed";

#[cfg(test)]
mod tests {
    use trunkr_core::diff_lines::diff_lines;
    use trunkr_core::syntax::Lang;
    use trunkr_git::changes::{Entry, EntryKind};
    use trunkr_git::diff::FileDiff;
    use trunkr_git::service::Disk;

    use super::*;

    fn own(path: &str, letter: char) -> WholeFile {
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

    fn got(files: &[(&str, char, u64)]) -> Got {
        let sheet = |line: u64| {
            let rows = diff_lines(&format!("@@ -1 +1 @@\n-0\n+{line}\n"));
            Arc::new(Sheet::new(FileDiff { rows, ..FileDiff::default() }, Lang::Plain))
        };
        let read = |(_, _, seal): &(&str, char, u64)| {
            (What::Here(sheet(*seal), *seal), More::default(), false)
        };
        let all = files.iter().map(|(path, letter, _)| own(path, *letter)).collect();
        let files_ = Arc::new(WholeFiles { files: all, more: false });
        Got { files: files_, read: files.iter().map(read).collect() }
    }

    fn whole() -> Whole {
        let at = RepoAt {
            root: "/shop".into(),
            git_dir: "/shop/.git".into(),
            common_dir: "/shop/.git".into(),
            disk: Disk::Here,
        };
        let base = Base { name: "main".into(), from: "a".repeat(40) };
        Whole::new(at, Of::Branch { branch: "feat/x".into(), base })
    }

    fn folded(whole: &Whole) -> Vec<(&str, bool, Seen)> {
        let each = whole.files.iter();
        each.map(|file| (&*file.own.entry.path, file.is_folded(), file.seen())).collect()
    }

    /// WHEN the files show first, THEN those nobody reads, those that are gone and those that were
    /// looked at are folded.
    #[test]
    fn what_needs_no_look_is_folded_at_first() {
        let mut whole = whole();
        let looks = HashMap::from([("b.rs".to_owned(), 2), ("c.rs".to_owned(), 9)]);
        let files = [
            ("a.rs", 'M', 1),
            ("b.rs", 'M', 2),
            ("c.rs", 'M', 3),
            ("old.rs", 'D', 4),
            ("web/package-lock.json", 'M', 5),
        ];
        assert!(whole.take(got(&files), &looks).is_empty());
        use Seen::{Changed, No, Yes};
        let want = [
            ("a.rs", false, No),
            ("b.rs", true, Yes),
            ("c.rs", false, Changed),
            ("old.rs", true, No),
            ("web/package-lock.json", true, No),
        ];
        assert_eq!(folded(&whole), want);
        assert_eq!((whole.seen(), whole.lines()), (1, (5, 5)));
        // The only one there is shows.
        let mut whole = self::whole();
        whole.take(got(&[("Cargo.lock", 'M', 1)]), &HashMap::new());
        assert_eq!(folded(&whole), [("Cargo.lock", false, No)]);
    }

    /// WHEN the files are read again, THEN each stays folded or open as it was, and one that changed
    /// since it was looked at says so.
    #[test]
    fn a_file_stays_as_the_user_left_it() {
        let mut whole = whole();
        whole.take(got(&[("a.rs", 'M', 1), ("b.rs", 'M', 2)]), &HashMap::new());
        whole.files[0].folded = true;
        let looks = HashMap::from([("a.rs".to_owned(), 1), ("b.rs".to_owned(), 2)]);
        let gone = whole.take(got(&[("0.rs", 'M', 7), ("a.rs", 'M', 6), ("b.rs", 'M', 2)]), &looks);
        assert_eq!(gone.len(), 2, "both sheets are new ones");
        let want =
            [("0.rs", false, Seen::No), ("a.rs", true, Seen::Changed), ("b.rs", false, Seen::Yes)];
        assert_eq!(folded(&whole), want);
    }

    #[test]
    fn a_branch_is_the_same_while_its_base_moves_on() {
        let of = |name: &str, from: &str| Of::Branch {
            branch: "feat/x".into(),
            base: Base { name: name.into(), from: from.into() },
        };
        assert!(of("main", "1").is(&of("main", "2")));
        assert!(!of("main", "1").is(&of("next", "1")));
        assert_eq!(of("main", "1").about(), "feat/x against main");
    }
}
