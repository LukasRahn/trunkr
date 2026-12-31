//! The right panel's tab Git: what changed in the checkout the user is in, looked at, ticked and
//! committed right beside the terminals, its history, and what goes to its remote and comes from it.
//!
//! It reads the checkout when it comes up, after each step of its own, and while the window is in
//! front whenever git's files say that somebody else ran git ([`Refresher`]). What was read stays on
//! screen until the next answer: a failing read says so above the rows and never empties them. Every
//! git call runs off the UI thread, in a repository the user trusted, and what an agent changed
//! meanwhile is noticed by the step itself, which gets the rows that were on screen.

mod branch;
mod branch_list;
mod branch_look;
mod changes;
mod diff;
mod discard;
mod drafts;
mod find;
mod graph;
mod history;
mod identity;
mod marked;
mod message;
mod moved;
mod next;
mod notes;
mod operation;
mod pictures;
mod pull_request;
mod read;
mod remote;
mod revert;
mod rows;
mod stash;
mod to_push;
mod whole;
mod write;

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, KeyBinding, Pixels, SharedString, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, actions, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::diff_more::More;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Changes, Counts};
use trunkr_git::diff::Hunks;
use trunkr_git::graph::Oid;
use trunkr_git::operation::{Kind, Operation};
use trunkr_git::pulls::RowPull;
use trunkr_git::refresh::{Refresher, Stamp, TICK, Why};
use trunkr_git::remote::{Apart, SSH_SIGN_IN, Standing};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_git::steps::{After, Next, next};
use trunkr_git::ticks::{Tick, Ticked, Ticks};
use trunkr_git::unpushed::Unpushed;
use trunkr_ui::{
    AreaLook, Button, ChoiceKind, DialogOptions, IconButton, IconKind, Size, TextArea,
    TextFieldEvent, Tip, chrome, cut_text, flash_by, flash_refused, hsla, mono_ms, motion,
    open_dialog, tabbing_in,
};

use crate::list_keys::ListKeys;
use crate::servers::Servers;
use crate::workspace::side_panel::{DocEvent, DrawnAt, GitWhere, SideContext, SideTabView};
use crate::workspace::{Message, Workspace, git_on, say};
use branch_list::BranchList;
use branch_look::AllOf;
use changes::{Group, Later, Row};
use diff::{DiffDoc, DiffOut, Place, Subject};
pub(crate) use diff::{Line as DrawnLine, drawn as drawn_lines, with_words};
use drafts::DraftFile;
pub(crate) use drafts::{Written, give_written, take_written};
use history::{Here, History, HistoryOut, Picked};
pub(crate) use moved::move_notes;
use next::{Until, Word};
use notes::Strip;
pub(crate) use notes::{
    Unsaved, all as all_notes, change as change_notes, follow as follow_notes, save_notes,
};
pub(crate) use pull_request::gh_on;
use pull_request::log::{LogDoc, LogOut};
#[cfg(test)]
pub(crate) use pull_request::use_gh;
use pull_request::{PullOut, PullRequests};
use read::{Found, look};
pub(crate) use read::{Help, Off, off_line};
use remote::News;
use write::Writing;
#[cfg(test)]
pub(crate) use write::use_writer;

actions!(git_panel, [DoNext]);

/// Ctrl+Enter among the changes presses the one button; the diff, its notes, the history and the
/// branch list have keys of their own. Bound with the app's own keys (`bind_all_keys`).
pub fn bindings() -> Vec<KeyBinding> {
    let mut all = vec![KeyBinding::new("secondary-enter", DoNext, Some(CHANGES))];
    all.extend(diff::bindings());
    all.extend(notes::bindings());
    all.extend(branch_list::bindings());
    all.extend(history::bindings());
    all.extend(pull_request::bindings());
    all
}

/// The key context of the tab while it shows the changes.
const CHANGES: &str = "GitChanges";

/// How long nothing is said while the first read of a folder runs.
pub(crate) const PATIENCE: Duration = Duration::from_millis(300);

/// How many checkouts keep what was read of them, so that going back to one shows it at once.
const KEPT: usize = 12;

/// How long the tab says what was done.
const SAID_FOR: Duration = Duration::from_secs(5);

/// What git's side says of a job the user ended.
const CANCELLED: &str = "Cancelled";

const NOT_READ: &str = "Reading the changes. Try again";
const AMEND_STOPPED: &str = "There is a new commit, so the one before stays as it is";

/// What stands under the branch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Part {
    #[default]
    Changes,
    History,
    PullRequest,
}

/// What the tab shows.
enum State {
    /// The first read of the folder runs.
    Reading,
    Off(Off),
    Open(Box<Open>),
}

/// A checkout and what was read of it.
struct Open {
    at: RepoAt,
    changes: Arc<Changes>,
    /// `changes` with what goes into the next commit.
    ticked: Arc<Ticked>,
    counts: Counts,
    operation: Option<Operation>,
    /// Where the branch stands to its remotes.
    standing: Standing,
    /// What a push would take along.
    unpushed: Unpushed,
    /// All that the branch changed. `None`: it is not read yet, or there is nothing to compare with.
    all: Option<AllOf>,
    fetched: Option<SystemTime>,
    /// Why the last read failed: the rows are from the one before.
    stale: Option<String>,
    /// `changes` as the list has them.
    rows: Vec<Row>,
}

impl Open {
    fn is_clean(&self) -> bool {
        self.changes.entries.is_empty()
    }

    /// Whether a file git knows differs from the last commit.
    fn has_changes(&self) -> bool {
        self.changes.entries.iter().any(|entry| entry.tree != '?')
    }

    fn is_merging(&self) -> bool {
        self.operation.as_ref().is_some_and(|open| open.kind == Kind::Merge)
    }

    /// How far the branch is from where a push would bring it, where that is known.
    fn apart(&self) -> Option<Apart> {
        self.standing.target.as_ref()?.apart
    }

    /// How many commits a push would bring there.
    fn to_push(&self) -> Option<u32> {
        self.apart().map(|apart| apart.ahead)
    }

    /// Why the branch and its files stay as they are for now.
    fn in_the_way(&self) -> Option<&'static str> {
        self.operation.as_ref().map(|open| open.kind.finish_first())
    }
}

/// The message of a commit to come, one for each checkout. What the user wrote of it outlasts the app
/// ([`DraftFile`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    text: String,
    /// The commit an amend would replace.
    amend: Option<String>,
    /// The text the app put in (the last commit's, a merge's): one the user left as it was goes with
    /// its reason.
    filled: Option<String>,
}

impl Draft {
    /// The amend or the merge it was filled for is over.
    fn unfill(&mut self) {
        if self.filled.take().is_some_and(|filled| filled == self.text) {
            self.text.clear();
        }
    }

    /// Follows what was read. `Some`: why an amend stopped.
    fn follow(
        &mut self,
        head: &str,
        merging: bool,
        message: Option<String>,
    ) -> Option<&'static str> {
        if merging {
            if self.text.is_empty() && self.filled.is_none() && self.amend.is_none() {
                self.text = message.clone().unwrap_or_default();
                self.filled = message;
            }
        } else if self.amend.is_none() {
            self.unfill();
        }
        // An agent committed: an amend would now replace that one.
        if self.amend.as_deref().is_some_and(|amend| amend != head) {
            self.amend = None;
            self.unfill();
            return Some(AMEND_STOPPED);
        }
        None
    }
}

/// Where a job shows while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shows {
    /// Too short to be shown.
    Nowhere,
    /// Mostly too short: on the branch's line once it takes longer than [`PATIENCE`].
    Late,
    /// On the one button, and on the branch's line while that does not show.
    Button,
    /// On the branch's line.
    Line,
    /// In the bar of the operation that is open.
    Bar,
}

/// What runs in a checkout.
struct Job {
    shows: Shows,
    says: &'static str,
    /// Ends it, where the user may.
    watch: Option<Watch>,
    /// Until one that shows late does.
    wait: Option<Task<()>>,
}

impl Job {
    fn quiet() -> Job {
        Job::new(Shows::Nowhere, "")
    }

    fn new(shows: Shows, says: &'static str) -> Job {
        Job { shows, says, watch: None, wait: None }
    }

    /// One the user can cancel.
    fn watched(shows: Shows, says: &'static str, watch: &Watch) -> Job {
        Job { watch: Some(watch.clone()), ..Job::new(shows, says) }
    }
}

/// What Ctrl+K asked for: done once the checkout was looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    Fetch,
    Pull,
    Push,
    /// The branch list.
    Branches,
    /// The history, with the keyboard in it.
    History,
    PullRequest,
    /// What is not committed, and the conflicts.
    Changes,
    /// All that the branch changed.
    AllOfBranch,
}

/// A checkout with a job, and what was pressed meanwhile.
struct Busy {
    job: Job,
    waits: VecDeque<Later>,
}

pub struct GitPanel {
    /// Who owns the panes and the projects.
    workspace: WeakEntity<Workspace>,
    at: GitWhere,
    state: State,
    /// The panel shows this tab, or its diff is in front.
    shown: bool,
    /// The panel shows it: what is said above the rows is seen.
    in_panel: bool,
    part: Part,
    history: Entity<History>,
    pulls: Entity<PullRequests>,
    /// The merged pull request of what is checked out, as its row in the project list has it.
    merged: Option<RowPull>,
    /// What changed in one file, over the panes.
    doc: Entity<DiffDoc>,
    /// The log of a check, in the same place: one of the two is open.
    log: Entity<LogDoc>,
    shows_log: bool,
    /// The line under it with the checkout's notes.
    strip: Strip,
    /// The checkouts whose old discards are cleared away by now.
    cleaned: HashSet<String>,
    /// The window is in front.
    front: bool,
    /// Counts the folders looked at: an answer about an earlier one is dropped.
    epoch: u64,
    /// The user vouched for the folder, which is being written down. And how often that began or was
    /// done: git's "not trusted" from before says nothing any more.
    vouching: bool,
    vouched: u64,
    /// Ends the read that runs.
    watch: Watch,
    refresher: Refresher,
    /// The next read does not wait for the window to come to the front: the first of a folder, or
    /// the one after a step.
    owed: bool,
    /// How many times something was written here, and how many of these the rows show.
    writes: u64,
    read_to: u64,
    /// Looks at git's files every [`TICK`].
    clock: Option<Task<()>>,
    /// "Reading…" is said by now.
    slow: bool,
    /// What the checkouts chosen before showed, by their folder.
    kept: HashMap<String, Box<Open>>,
    /// By the checkout, as is all below that goes by one ([`RepoAt::key`]).
    busy: HashMap<String, Busy>,
    /// What was done or went wrong, said under the button.
    word: Option<Word>,
    ticks: HashMap<String, Ticks>,
    /// The file whose tick was pressed last: a press with Shift goes on from there.
    ticked_last: Option<String>,
    /// What comes behind a commit, by the repository ([`RepoAt::repository`]), as is `news`.
    ways: HashMap<String, After>,
    news: HashMap<String, News>,
    /// The folders that got another name in this run.
    moves: Vec<Moves>,
    /// The tab came into view: the remote may have something new.
    came: bool,
    message: Entity<TextArea>,
    /// The message Claude is writing.
    writing: Option<Writing>,
    /// `message` holds the text of the one on screen, `message_of`.
    drafts: HashMap<String, Draft>,
    draft_file: DraftFile,
    message_of: Option<String>,
    /// The keyboard goes into the message as soon as that shows.
    wants_keys: bool,
    /// `true`: the look it waited for is there.
    wanted: Option<(Wanted, bool)>,
    /// All of the branch opens as soon as it was read.
    wants_all: bool,
    /// The read that runs has the changes, and what comes after them is under way.
    after: bool,
    /// The branch list, while it is open.
    branches: Option<(Entity<BranchList>, Option<FocusHandle>, Subscription)>,
    /// The branch's name, which has the list: Tab goes on from there.
    name_focus: FocusHandle,
    /// A commit was made: with nothing left the message goes, and the keyboard back to the panes.
    committed: bool,
    /// Where the one button was last painted: what a press by key says is said there.
    button_at: Rc<Cell<Bounds<Pixels>>>,
    /// The same for the branch's name.
    name_at: Rc<Cell<Bounds<Pixels>>>,
    /// Where the panel was drawn last.
    drawn_at: DrawnAt,
    /// There is no room for the pictures of its parts.
    narrow: bool,
    list: UniformListScrollHandle,
    /// The keyboard in it: a file by its path.
    keys: ListKeys<String>,
    _typed: Subscription,
    _front: Subscription,
    _doc: Subscription,
    _history: Subscription,
    _pulls: [Subscription; 2],
}

impl EventEmitter<DocEvent> for GitPanel {}

/// What a step is asked with while an agent works in the checkout.
struct Asked {
    title: &'static str,
    /// What it does to the files.
    what: &'static str,
    yes: &'static str,
}

impl SideTabView for GitPanel {
    fn focus(&self) -> FocusHandle {
        self.keys.focus.clone()
    }

    fn doc_view(&self) -> AnyView {
        match self.shows_log {
            true => self.log.clone().into(),
            false => self.doc.clone().into(),
        }
    }

    fn doc_focus(&self, cx: &App) -> FocusHandle {
        match self.shows_log {
            true => self.log.read(cx).focus(),
            false => self.doc.read(cx).focus(),
        }
    }

    fn close_doc(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.close_diff(cx);
    }

    /// What to look at now.
    fn set_context(&mut self, context: &SideContext, _: &mut Window, cx: &mut Context<Self>) {
        self.came |= context.shown && !self.in_panel;
        self.in_panel = context.shown;
        self.shown = context.shown || context.diff;
        if self.at != context.git {
            self.go_to(context.git.clone(), cx);
        }
        self.follow(cx);
        cx.notify();
    }
}

impl GitPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            let mut area = TextArea::new(2, "", cx).look(AreaLook::Panel).wraps(cx).grows(8);
            area.set_placeholder("What did you change?".into(), cx);
            area
        });
        let typed = cx.subscribe(&message, |this, _, event: &TextFieldEvent, cx| {
            if *event == TextFieldEvent::Changed {
                this.typed(cx);
            }
        });
        let front = cx.observe_window_activation(window, |this, window, cx| {
            this.came |= window.is_window_active() && !this.front;
            this.front = window.is_window_active();
            this.follow(cx);
        });
        let this = cx.weak_entity();
        let doc = cx.new(|cx| DiffDoc::new(this.clone(), cx));
        let heard = cx.subscribe_in(&doc, window, |this, _, out: &DiffOut, window, cx| {
            this.hear_diff(out, window, cx)
        });
        // The list marks the file the diff shows.
        cx.observe(&doc, |_, _, cx| cx.notify()).detach();
        let history = cx.new(History::new);
        let picks = cx.subscribe_in(&history, window, |this, _, out: &HistoryOut, window, cx| {
            this.hear_history(out, window, cx)
        });
        let (draft_file, begun) = DraftFile::open(cx);
        let pulls = cx.new(|cx| PullRequests::new(this.clone(), begun.pulls, cx));
        // The one button goes by what is known of the pull request.
        cx.observe(&pulls, |_, _, cx| cx.notify()).detach();
        let log = cx.new(|cx| LogDoc::new(this, cx));
        let asks = [
            cx.subscribe_in(&pulls, window, |this, _, out: &PullOut, window, cx| {
                this.hear_pull(out, window, cx)
            }),
            cx.subscribe_in(&log, window, |this, _, out: &LogOut, window, cx| {
                this.hear_log(out, window, cx)
            }),
        ];
        GitPanel {
            workspace,
            at: GitWhere::None,
            state: State::Off(Off::Nowhere),
            shown: false,
            in_panel: false,
            part: Part::default(),
            history,
            pulls,
            merged: None,
            doc,
            log,
            shows_log: false,
            strip: Strip::default(),
            cleaned: HashSet::new(),
            front: window.is_window_active(),
            epoch: 0,
            vouching: false,
            vouched: 0,
            watch: Watch::default(),
            refresher: Refresher::default(),
            owed: false,
            writes: 0,
            read_to: 0,
            clock: None,
            slow: false,
            kept: HashMap::new(),
            busy: HashMap::new(),
            word: None,
            ticks: HashMap::new(),
            ticked_last: None,
            ways: begun.ways.into_iter().collect(),
            news: HashMap::new(),
            moves: Vec::new(),
            came: false,
            message,
            writing: None,
            drafts: drafts::begun(begun.commits).collect(),
            draft_file,
            message_of: None,
            wants_keys: false,
            wanted: None,
            wants_all: false,
            after: false,
            branches: None,
            name_focus: cx.focus_handle().tab_stop(true),
            committed: false,
            button_at: Rc::default(),
            name_at: Rc::default(),
            drawn_at: DrawnAt::default(),
            narrow: false,
            list: UniformListScrollHandle::new(),
            keys: ListKeys::new(cx),
            _typed: typed,
            _front: front,
            _doc: heard,
            _history: picks,
            _pulls: asks,
        }
    }

    fn go_to(&mut self, at: GitWhere, cx: &mut Context<Self>) {
        let (was, now) = (self.at.key(), at.key());
        self.at = at;
        // The same folder, by another word for it.
        if now.is_some() && was == now {
            return;
        }
        self.epoch += 1;
        self.watch.cancel();
        // It is of the checkout left behind.
        self.close_diff(cx);
        self.refresher = match &self.at {
            GitWhere::Server(_) => Refresher::on_a_server(),
            _ => Refresher::default(),
        };
        (self.writes, self.read_to) = (0, 0);
        (self.word, self.ticked_last) = (None, None);
        self.came = true;
        self.wants_keys = false;
        self.wanted = None;
        self.wants_all = false;
        self.branches = None;
        self.committed = false;
        self.list = UniformListScrollHandle::new();
        let next = match (&self.at, &now) {
            (GitWhere::Elsewhere, _) => State::Off(Off::Elsewhere),
            (_, None) => State::Off(Off::Nowhere),
            (_, Some(now)) => match self.kept.remove(now) {
                Some(open) => State::Open(open),
                None => State::Reading,
            },
        };
        let before = std::mem::replace(&mut self.state, next);
        if let (State::Open(open), Some(was)) = (before, was) {
            // Any of the others goes: whoever comes back to it waits for one read.
            if self.kept.len() >= KEPT
                && let Some(one) = self.kept.keys().next().cloned()
            {
                self.kept.remove(&one);
            }
            self.kept.insert(was, open);
        }
        self.owed = now.is_some();
        self.show_draft(cx);
        self.wait_to_say(cx);
        self.follow_parts(cx);
    }

    /// "Reading…" shows only when the first read takes longer than a moment.
    fn wait_to_say(&mut self, cx: &mut Context<Self>) {
        self.slow = false;
        if !matches!(self.state, State::Reading) {
            return;
        }
        let epoch = self.epoch;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch && matches!(this.state, State::Reading) {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open(&self) -> Option<&Open> {
        match &self.state {
            State::Open(open) => Some(open),
            State::Reading | State::Off(_) => None,
        }
    }

    /// The checkout on screen.
    pub fn checkout(&self) -> Option<&RepoAt> {
        Some(&self.open()?.at)
    }

    /// What goes by checkout is kept under this ([`RepoAt::key`]).
    fn key(&self) -> Option<String> {
        self.checkout().map(RepoAt::key)
    }

    /// Whether the checkout on screen is `at` still.
    fn is_at(&self, at: &RepoAt) -> bool {
        self.checkout().is_some_and(|now| now.key() == at.key())
    }

    /// The job that runs in the checkout on screen.
    fn job(&self) -> Option<&Job> {
        Some(&self.busy.get(&self.key()?)?.job)
    }

    /// Something outside changed what may be read: the trust of the folder, the project's list.
    pub fn look_again(&mut self, cx: &mut Context<Self>) {
        self.refresher.hint(Why::OwnWrite);
        self.owed = true;
        // The changes it read are old ones by now: the rest of it is not waited for.
        if self.after {
            self.watch.cancel();
        }
        self.poke(cx);
    }

    /// An agent in the checkout on screen stopped working.
    pub fn agent_rested(&mut self, cx: &mut Context<Self>) {
        self.pulls.update(cx, |pulls, cx| pulls.hint(cx));
        self.refresher.hint(Why::AgentRested);
        self.poke(cx);
    }

    /// Refresh in the menu, "Try again": where the repository is gets asked anew too.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.word = None;
        self.history.update(cx, |history, cx| history.look(cx));
        self.pulls.update(cx, |pulls, cx| pulls.refresh(cx));
        if matches!(self.state, State::Off(_)) {
            self.state = State::Reading;
            self.wait_to_say(cx);
        }
        self.look_again(cx);
        cx.notify();
    }

    /// Does what Ctrl+K asked for in `at`, by what a look right now says.
    pub fn want(&mut self, wanted: Wanted, at: GitWhere, cx: &mut Context<Self>) {
        // The user may have come there a moment ago.
        if self.at != at {
            self.go_to(at, cx);
        }
        self.wanted = Some((wanted, false));
        self.look_again(cx);
        cx.notify();
    }

    fn do_wanted(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        match wanted {
            Wanted::Fetch => self.fetch(window, cx),
            Wanted::Pull => self.pull(window, cx),
            Wanted::Push => self.push(window, cx),
            Wanted::Branches => self.open_branches(window, cx),
            Wanted::History => {
                self.show_part(Part::History, cx);
                window.focus(&self.history.read(cx).focus(), cx);
            }
            Wanted::PullRequest => self.show_pull(window, cx),
            Wanted::Changes => self.show_part(Part::Changes, cx),
            Wanted::AllOfBranch => self.want_all_of(cx),
        }
    }

    fn show_part(&mut self, part: Part, cx: &mut Context<Self>) {
        if self.part != part {
            self.part = part;
            self.follow_parts(cx);
            cx.notify();
        }
    }

    /// Tells the parts with a view of their own what is checked out, and whether somebody looks.
    fn follow_parts(&mut self, cx: &mut Context<Self>) {
        self.follow_history(cx);
        self.follow_pulls(cx);
    }

    /// Tells the history what is checked out here, and whether somebody looks at it.
    fn follow_history(&mut self, cx: &mut Context<Self>) {
        let here = self.open().map(|open| Here {
            at: open.at.clone(),
            head: Oid::parse(&open.changes.status.oid),
            changes: open.changes.entries.len(),
            cut: open.changes.cut,
        });
        let shown = self.part == Part::History && self.in_panel;
        self.history.update(cx, |history, cx| history.follow(here, shown, cx));
    }

    fn hear_history(&mut self, out: &HistoryOut, window: &mut Window, cx: &mut Context<Self>) {
        match out {
            HistoryOut::Changes => self.show_part(Part::Changes, cx),
            HistoryOut::File(commit, at) => self.open_commit_file(commit.clone(), *at, cx),
            HistoryOut::Whole(at, commit) => self.show_commit(at.clone(), commit, cx),
            HistoryOut::Branch(at, id) => self.ask_branch_at(at.clone(), *id, window, cx),
            HistoryOut::Revert(at, commit) => self.revert(at, commit.clone(), window, cx),
            HistoryOut::Leave => {
                let workspace = self.workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.keys_to_panes(window, cx));
                });
            }
        }
    }

    /// The diff of the file number `index` of a commit.
    fn open_commit_file(&mut self, commit: Arc<Picked>, index: usize, cx: &mut Context<Self>) {
        let (Some(open), Some(file)) = (self.open(), commit.files.get(index)) else { return };
        let place = Place { index, count: commit.files.len(), listed: true };
        let (at, entry) = (open.at.clone(), file.entry.clone());
        let commit = Some(commit);
        self.show_diff(Subject { at, group: Group::Staged, entry, commit }, place, cx);
    }

    /// The history marks the file whose diff is open.
    fn mark_file(&self, cx: &mut Context<Self>) {
        let subject = self.doc.read(cx).subject();
        let file = subject
            .and_then(|subject| Some((subject.commit.as_ref()?.id, subject.entry.path.clone())));
        self.history.update(cx, |history, cx| history.mark_file(file, cx));
    }

    /// Keeps the clock going while somebody looks, and reads when that is due.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self.refresher.show(self.shown);
        if !(self.at.key().is_some() && self.shown && self.front) {
            self.clock = None;
        } else if self.clock.is_none() {
            // What happened while nobody looked.
            self.history.update(cx, |history, cx| history.check(cx));
            self.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let look = this.update(cx, |this, cx| {
                        this.history.update(cx, |history, cx| history.check(cx));
                        this.pulls.update(cx, |pulls, cx| pulls.poke(cx));
                        this.look_at_files(cx)
                    });
                    let Ok(look) = look else {
                        break;
                    };
                    look.await;
                    let poke = |this: &mut Self, cx: &mut Context<Self>| {
                        this.poke(cx);
                        this.look_for_news(cx);
                    };
                    if this.update(cx, poke).is_err() {
                        break;
                    }
                }
            }));
        }
        self.follow_parts(cx);
        self.poke(cx);
    }

    /// Whether git's files say that somebody ran git.
    fn look_at_files(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(open) = self.open() else { return Task::ready(()) };
        let (at, status, epoch) = (open.at.clone(), open.changes.status.clone(), self.epoch);
        let look = cx.background_executor().spawn(async move { Stamp::read(&at, &status) });
        cx.spawn(async move |this, cx| {
            let stamp = look.await;
            let _ = this.update(cx, |this, _| {
                if this.epoch == epoch {
                    this.refresher.stamp(&stamp);
                }
            });
        })
    }

    /// Reads when the refresher wants to.
    fn poke(&mut self, cx: &mut Context<Self>) {
        if self.waits_for_its_name(cx) {
            return;
        }
        self.refresher.front(self.front || self.owed);
        if self.at.key().is_some() && self.refresher.due(mono_ms()) {
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let (path, whole, disk) = match self.at.clone() {
            GitWhere::Local { path, project, .. } => {
                let path = path.to_string_lossy().into_owned();
                // A worktree is a checkout of its own; a project may stand on a folder in a repository.
                let whole =
                    project.as_ref().is_some_and(|own| !same_path(own, &path, cfg!(windows)));
                (path, whole, Disk::Here)
            }
            GitWhere::Server(place) => {
                if let Some(off) = off_line(&place.profile, cx) {
                    self.owed = false;
                    // Its return tells the panel to read again.
                    self.refresher.done(0, None, mono_ms());
                    return self.take_off(off, cx);
                }
                self.back_on_line(cx);
                (place.folder, false, Disk::Server(place.profile.as_str().into()))
            }
            GitWhere::None | GitWhere::Elsewhere => return,
        };
        let known = self.open().map(|open| (open.at.clone(), open.changes.status.clone()));
        self.owed = false;
        self.after = false;
        self.watch = Watch::default();
        let (watch, epoch, writes) = (self.watch.clone(), self.epoch, self.writes);
        let vouched = self.vouched;
        let (git, began) = (git_on(&disk, cx), mono_ms());
        let found = cx.background_executor().spawn({
            let (git, watch) = (git.clone(), watch.clone());
            async move { look(&git, &path, whole, known, &watch) }
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let stamp = found.as_ref().ok().map(|found| found.stamp.clone());
            let took = this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return None;
                }
                this.read_to = writes;
                let old = this.vouching || this.vouched != vouched;
                if old && matches!(found, Err(Off::Untrusted { .. } | Off::NotRepo)) {
                    return None;
                }
                this.take(found, cx)
            });
            let Ok(took) = took else { return };
            let rest = took.is_some();
            let _ = this.update(cx, |this, _| this.after |= rest && this.epoch == epoch);
            // The lines come after the rows: for a long list they take as long again.
            if let Some((at, changes)) = took {
                let count = cx.background_executor().spawn({
                    let (git, watch) = (git.clone(), watch.clone());
                    async move { git.counts(&at, &changes, &watch).ok() }
                });
                let counts = count.await;
                let _ = this.update(cx, |this, cx| {
                    if this.epoch == epoch
                        && let State::Open(open) = &mut this.state
                        && let Some(counts) = counts
                        && open.counts != counts
                    {
                        open.counts = counts;
                        cx.notify();
                    }
                });
                // And after them what the branch has as a whole, which takes longer again.
                let ask = this.update(cx, |this, cx| {
                    (this.epoch == epoch).then(|| this.ask_all_of(cx)).flatten()
                });
                let all = match ask.ok().flatten() {
                    Some(ask) => {
                        let watch = watch.clone();
                        let read = async move { ask.read(&git, &watch) };
                        cx.background_executor().spawn(read).await
                    }
                    None => Ok(None),
                };
                let _ = this.update(cx, |this, cx| {
                    if this.epoch == epoch && !watch.cancelled() {
                        this.take_all_of(all, cx);
                    }
                });
            }
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    let now = mono_ms();
                    // The document that follows it reads as often, and its own time counts too.
                    let took = now.saturating_sub(began) + this.doc.read(cx).takes();
                    this.after = false;
                    this.refresher.done(took, stamp, now);
                    this.poke(cx);
                }
            });
        })
        .detach();
    }

    /// Shows what a read found. `Some`: the changes whose lines are still to be counted.
    fn take(
        &mut self,
        found: Result<Found, Off>,
        cx: &mut Context<Self>,
    ) -> Option<(RepoAt, Arc<Changes>)> {
        let found = match found {
            Ok(found) => found,
            Err(off) => {
                let off = match (off, &self.at) {
                    (Off::NoGit, GitWhere::Server(place)) => {
                        Off::NoGitOn(crate::servers::name(&place.profile, cx).unwrap_or_default())
                    }
                    (off, _) => off,
                };
                self.take_off(off, cx);
                return None;
            }
        };
        let was = match &mut self.state {
            State::Open(open) if open.at == found.at => {
                Some((open.operation.take(), open.stale.is_some()))
            }
            _ => None,
        };
        let (operation, back) = was.unwrap_or_default();
        // git did not say: what it said last.
        let operation = found.operation.unwrap_or(operation);
        let merging = operation.as_ref().is_some_and(|open| open.kind == Kind::Merge);
        let draft = self.drafts.entry(found.at.key()).or_default();
        if let Some(why) = draft.follow(&found.changes.status.oid, merging, found.merge_message) {
            self.say_trouble(why, cx);
        }
        // A step of the panel's own stages files and takes them out again: what is read then is
        // nobody's doing.
        let between = self.read_to != self.writes || self.busy.contains_key(&found.at.key());
        let ticks = self.ticks.entry(found.at.key()).or_default();
        if !between {
            ticks.follow(&found.changes);
        }
        let ticked = Arc::new(ticks.of(&found.changes, merging));
        let ask = (found.at.clone(), found.changes.clone());
        let (counts, before, all) = match &mut self.state {
            State::Open(open) => {
                let last = (std::mem::take(&mut open.standing), std::mem::take(&mut open.unpushed));
                (std::mem::take(&mut open.counts), last, open.all.take())
            }
            State::Reading | State::Off(_) => Default::default(),
        };
        // Of the same branch, until it is read again.
        let all = all.filter(|all| Some(&all.branch) == found.changes.status.branch.as_ref());
        // git did not say this time: what it said last of the same branch.
        let same = before.0.branch == found.changes.status.branch;
        let before = if same { before } else { Default::default() };
        let standing = found.standing.unwrap_or(before.0);
        let unpushed = found.unpushed.unwrap_or(before.1);
        self.state = State::Open(Box::new(Open {
            rows: changes::rows(&found.changes),
            at: found.at,
            changes: found.changes,
            ticked,
            counts,
            operation,
            standing,
            unpushed,
            all,
            fetched: found.fetched,
            stale: None,
        }));
        if !between {
            self.end_word();
        }
        self.show_draft(cx);
        self.wants_keys &= self.has_field();
        if let Some((_, looked)) = &mut self.wanted {
            *looked = true;
        }
        self.follow_diff(cx);
        self.follow_parts(cx);
        // A step of the panel's own may have moved a ref the status says nothing of.
        self.history.update(cx, |history, cx| history.follow_status(cx));
        if back {
            // What it asked meanwhile got no answer either.
            self.pulls.update(cx, |pulls, cx| pulls.hint(cx));
        }
        self.clean_discarded(&ask.0, cx);
        cx.notify();
        Some(ask)
    }

    /// Clears away what was discarded here long ago, the first time the checkout shows.
    fn clean_discarded(&mut self, at: &RepoAt, cx: &mut Context<Self>) {
        if self.cleaned.insert(at.key()) {
            let (git, at) = (git_on(&at.disk, cx), at.clone());
            cx.background_executor().spawn(async move { git.clean_discarded(&at) }).detach();
        }
    }

    fn take_off(&mut self, off: Off, cx: &mut Context<Self>) {
        self.wants_keys = false;
        self.wanted = None;
        cx.notify();
        if let State::Open(open) = &mut self.state
            && off.passes()
        {
            let line = off.line();
            open.stale = Some(match off {
                Off::Connecting(_) | Off::Reconnecting(_) => line,
                _ => format!("Not up to date: {line}"),
            });
            return;
        }
        // The worktree of a trusted repository gets its trust a moment after git listed it.
        let ws = self.workspace.upgrade().filter(|_| matches!(off, Off::Untrusted { .. }));
        if ws.is_some_and(|ws| ws.read(cx).trust_on_its_way(&self.at)) {
            if !matches!(self.state, State::Reading) {
                self.state = State::Reading;
                self.wait_to_say(cx);
            }
            return;
        }
        self.word = None;
        self.branches = None;
        self.state = State::Off(off);
        self.close_diff(cx);
        self.show_draft(cx);
        self.follow_parts(cx);
    }

    /// Opens the document on `subject`, in front of the panes.
    fn show_diff(&mut self, subject: Subject, place: Place, cx: &mut Context<Self>) {
        let (title, tip) = named(&subject);
        let own = self.open().filter(|_| subject.commit.is_none());
        let tick = own.map(|open| open.tick(&subject.entry.path));
        self.log.update(cx, |log, cx| log.close(cx));
        self.shows_log = false;
        self.doc.update(cx, |doc, cx| doc.open(subject, place, tick, cx));
        self.mark_file(cx);
        cx.emit(DocEvent::Open { title, tip, unsaved: false, front: true });
        cx.notify();
    }

    /// The rows were read again, or a tick was set: so is the diff.
    fn follow_diff(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let doc = self.doc.read(cx);
        // What a commit changed stays as it is.
        let here =
            |subject: &&Subject| subject.at.key() == open.at.key() && subject.commit.is_none();
        let Some(subject) = doc.subject().filter(here) else { return };
        let (place, entry) = changes::find(open, &subject.entry.path);
        let (entry, tick) = (entry.cloned(), open.tick(&subject.entry.path));
        self.doc.update(cx, |doc, cx| doc.follow(entry, place, tick, cx));
        // A new file became a changed one, for example.
        if let Some((title, tip)) = self.doc.read(cx).subject().map(named) {
            cx.emit(DocEvent::Open { title, tip, unsaved: false, front: false });
        }
    }

    /// Closes the document, a diff or a log.
    fn close_diff(&mut self, cx: &mut Context<Self>) {
        let diff = self.doc.read(cx).is_open();
        if diff {
            self.doc.update(cx, |doc, cx| doc.close(cx));
            self.mark_file(cx);
        }
        if diff || self.shows_log {
            self.log.update(cx, |log, cx| log.close(cx));
            self.shows_log = false;
            cx.emit(DocEvent::Closed);
            cx.notify();
        }
    }

    fn hear_diff(&mut self, out: &DiffOut, window: &mut Window, cx: &mut Context<Self>) {
        match *out {
            DiffOut::Close => return self.close_diff(cx),
            DiffOut::Step { forward } => return self.step_diff(forward, window, cx),
            DiffOut::Hunk(hunk) => return self.press_hunk(hunk, window, cx),
            DiffOut::NotKept(why) => return flash_refused(window, cx, why),
            DiffOut::NoMore(ref why) => return flash_refused(window, cx, why.clone()),
            DiffOut::OpenEntry(ref entry) => return self.open_file(entry, window, cx),
            DiffOut::BringBack => return self.bring_back_shown(window, cx),
            DiffOut::OpenFile | DiffOut::Tick | DiffOut::Side(_) => {}
        }
        let doc = self.doc.read(cx);
        let (Some(subject), place) = (doc.subject().cloned(), doc.place()) else { return };
        match *out {
            DiffOut::Side(group) => self.show_diff(Subject { group, ..subject }, place, cx),
            DiffOut::Tick => {
                let merging = self.open().is_some_and(Open::is_merging);
                match changes::why_no_tick(&subject.entry, merging) {
                    Some(why) => flash_refused(window, cx, why),
                    None => self.press_tick(&subject.entry.path, false, cx),
                }
            }
            _ => self.open_file(&subject.entry, window, cx),
        }
    }

    /// Leaves one change of the diff on screen out of the commit, or takes it in. The answer is the
    /// diff without it.
    fn press_hunk(&mut self, hunk: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((subject, sheet, epoch)) = self.doc.read(cx).on_screen() else { return };
        // It does not wait for what runs: its number is that of a line on screen.
        if !self.may_start(&subject.at, window, cx) {
            return;
        }
        let Some(open) = self.open() else { return };
        let (at, path) = (subject.at.clone(), subject.entry.path.clone());
        // All of the file goes in: what is left of it without this one is staged, and the file goes
        // in as far as that.
        let all = subject.group == Group::Changes && open.tick(&path) == Tick::On;
        if all && sheet.changes() == 1 {
            let staged = subject.entry.is_staged();
            return self.tick_with(
                |ticks, changes, merging| match staged {
                    true => ticks.staged_part(changes, &path, merging),
                    false => ticks.set(changes, &[&path], false, merging),
                },
                cx,
            );
        }
        // The other files keep their ticks, whatever is staged from here on.
        self.tick_with(|ticks, changes, merging| ticks.hold(changes, merging), cx);
        let hunks = if all { Hunks::AllBut(hunk) } else { Hunks::One(hunk) };
        // What goes in still, after one that does not any more.
        let group = if all { Group::Staged } else { subject.group };
        let work = move |git: &Git, at: &RepoAt| {
            git.stage_hunks(at, &subject.side(), &subject.entry.path, &sheet.diff, hunks)?;
            // Should this fail, the read after it says so.
            let left = Subject { group, ..subject };
            Ok::<_, String>(left.read(git, None, &mut More::default(), &Watch::default()).ok())
        };
        self.run(at, Job::quiet(), window, cx, work, move |this, done, _, window, cx| match done {
            Ok(Some(sheet)) => this.doc.update(cx, |doc, cx| doc.replace(epoch, group, sheet, cx)),
            Ok(None) => {}
            Err(why) => flash_refused(window, cx, why),
        });
    }

    /// The message of the checkout on screen in the field.
    fn show_draft(&mut self, cx: &mut Context<Self>) {
        let root = self.key();
        let text = root.as_ref().and_then(|root| self.drafts.get(root)).map(|d| d.text.clone());
        self.message_of = root;
        let text = text.unwrap_or_default();
        if self.message.read(cx).text(cx) != text {
            self.message.update(cx, |area, cx| area.set_text(&text, cx));
        }
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.message_of.clone() else { return };
        let text = self.message.read(cx).text(cx).to_string();
        self.drafts.entry(root).or_default().text = text;
        cx.notify();
    }

    /// Whether there is something to commit, or a message begun. In the middle of a rebase the
    /// commits are git's.
    fn has_field(&self) -> bool {
        let Some(open) = self.open() else { return false };
        if open.operation.is_some() && !open.is_merging() {
            return false;
        }
        let begun = |draft: &Draft| !draft.text.is_empty() || draft.amend.is_some();
        !open.is_clean() || open.is_merging() || self.draft().is_some_and(begun)
    }

    fn draft(&self) -> Option<&Draft> {
        self.drafts.get(&self.key()?)
    }

    /// Runs `work` on the checkout `at` as `job`. `done` gets its answer, and whether that checkout
    /// is still the one on screen. The caller has seen that nothing runs there.
    fn run<T: Send + 'static>(
        &mut self,
        at: RepoAt,
        mut job: Job,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Git, &RepoAt) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, bool, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let at = self.as_it_is(at);
        if job.watch.is_some() {
            self.stop_news(&at);
        }
        if job.shows == Shows::Late {
            let key = at.key();
            job.wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(busy) = this.busy.get_mut(&key) {
                        busy.job.shows = Shows::Line;
                        cx.notify();
                    }
                });
            }));
        }
        match self.busy.get_mut(&at.key()) {
            Some(busy) => busy.job = job,
            None => {
                self.busy.insert(at.key(), Busy { job, waits: VecDeque::new() });
            }
        }
        cx.notify();
        let (git, on) = (git_on(&at.disk, cx), at.clone());
        let answer = cx.background_executor().spawn(async move { work(&git, &on) });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let here = this.is_at(&at);
                done(this, answer, here, window, cx);
                this.ran(at, here, window, cx);
            });
        })
        .detach();
    }

    /// A job is over: the next one that waits, else the rows are read again.
    fn ran(&mut self, at: RepoAt, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.writes += u64::from(here);
        if here && self.job().is_some_and(|job| job.shows == Shows::Button) {
            self.button_is_back(window, cx);
        }
        let next = self.busy.get_mut(&at.key()).and_then(|busy| busy.waits.pop_front());
        if let Some(press) = next {
            return self.run_press(at, press, window, cx);
        }
        self.busy.remove(&at.key());
        if here {
            self.look_again(cx);
        }
        // The sidebar shows the branch and what is to push.
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.work_moved(Some(&at.root));
            ws.refresh_git(cx);
        });
        cx.notify();
    }

    /// Whether a job may start in `at`: it is still the checkout on screen, and nothing runs there.
    fn may_start(&mut self, at: &RepoAt, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_at(at) {
            return false;
        }
        if self.job().is_some() {
            self.tell(Err("Something still runs here"), window, cx);
            return false;
        }
        self.word = None;
        true
    }

    /// Whether a row of a menu or the yes to a question still counts: it is about the checkout that
    /// was on screen when that came up, and the tab goes along with an agent that moves to another
    /// one.
    fn still_at(&self, at: &RepoAt, window: &Window, cx: &mut App) -> bool {
        if !self.is_at(at) {
            self.tell_moved(window, cx);
        }
        self.is_at(at)
    }

    fn tell_moved(&self, window: &Window, cx: &mut App) {
        self.tell(Err("Another folder shows by now"), window, cx);
    }

    /// Asks in the panel while that is on screen, as the question is about what stands there.
    fn ask<T: Clone + 'static>(
        &self,
        mut question: DialogOptions<T>,
        window: &mut Window,
        cx: &mut App,
        then: impl FnOnce(T, &mut Window, &mut App) + 'static,
    ) {
        question.within = self.in_panel.then(|| self.drawn_at.within());
        open_dialog(window, cx, question, then);
    }

    /// Runs `go` in the checkout `at`, after the question `step` while an agent works in it.
    fn past_agent(
        &mut self,
        at: &RepoAt,
        step: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.agent_works(at, cx) {
            return go(self, window, cx);
        }
        let (this, at) = (cx.weak_entity(), at.clone());
        let body = format!("{} An agent is working here.", step.what);
        let yes = (step.yes, ChoiceKind::Primary);
        let question = DialogOptions::yes_no(step.title, body, yes, "Cancel");
        self.ask(question, window, cx, move |sure, window, cx| {
            if sure {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        go(this, window, cx);
                    }
                });
            }
        });
    }

    fn agent_works(&self, at: &RepoAt, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|ws| ws.read(cx).agent_works_in(at, cx))
    }

    /// A word at what was pressed, or at the branch's name for a key.
    fn tell(&self, said: Result<&str, &str>, window: &Window, cx: &mut App) {
        let own = |said: &str| said.to_owned();
        flash_by(window, cx, self.name_at.get(), said.map(own).map_err(own));
    }

    /// The app is about to end: what stands in a note's card stays as a note.
    pub fn keep_note(&mut self, cx: &mut Context<Self>) {
        self.doc.update(cx, |doc, cx| doc.keep_card(cx));
    }

    /// Why a job failed: under the button, or as a message while that does not show. Not for one the
    /// user ended.
    fn failed(
        &mut self,
        what: &str,
        why: String,
        here: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.failed_until(Until::Closed, what, why, here, window, cx);
    }

    /// The same, and when it is over.
    fn failed_until(
        &mut self,
        until: Until,
        what: &str,
        why: String,
        here: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if why == CANCELLED {
            return;
        }
        let why = explained(why);
        if here && self.in_panel {
            self.word = Some(Word::new(why, true, until));
            cx.notify();
        } else {
            say(window, cx, Message::failed(what, why));
        }
    }

    fn render_off(&self, off: &Off, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let path = match &self.at {
            GitWhere::Local { path, .. } => path.to_string_lossy().into_owned(),
            GitWhere::Server(place) => place.folder.clone(),
            GitWhere::None | GitWhere::Elsewhere => String::new(),
        };
        let line: SharedString = off.line().into();
        let line = match off.tip(&path) {
            Some(tip) => Tip::new("git-off", tip, line).truncate(),
            None => cut_text("git-off", line),
        };
        let line = line.max_w_full().text_color(hsla(t.text_faint));
        let way_on = off.way_on().map(|line| {
            let line = cut_text("git-off-way", line).max_w_full().text_size(px(tokens::UI_FONT_SM));
            line.text_color(hsla(t.text_faint))
        });
        // A repository is made in a project's own folder, and nowhere else.
        let own = self.makes_repository_in(cx).is_some();
        let help = off.help().filter(|help| *help != Help::Create || own);
        let button = help.map(|help| match help {
            Help::TryAgain => Button::new("git-try-again", "Try again")
                .on_press(cx.listener(|this, _: &trunkr_ui::Pressed, _, cx| this.refresh(cx))),
            Help::Trust => Button::new("git-trust", "Trust this folder\u{2026}").on_press(
                cx.listener(|this, _: &trunkr_ui::Pressed, window, cx| this.ask_trust(window, cx)),
            ),
            Help::Create => Button::new("git-create", "Create repository").on_press(cx.listener(
                |this, _: &trunkr_ui::Pressed, window, cx| {
                    let Some(folder) = this.makes_repository_in(cx) else { return };
                    let _ = this
                        .workspace
                        .update(cx, |ws, cx| ws.ask_new_repository(&folder, window, cx));
                },
            )),
            Help::Connect => {
                Button::new("git-connect", "Connect").on_press(cx.listener(
                    |this, _: &trunkr_ui::Pressed, _, cx| this.server(Servers::connect, cx),
                ))
            }
            Help::Cancel => Button::new("git-cancel", "Cancel").on_press(cx.listener(
                |this, _: &trunkr_ui::Pressed, _, cx| this.server(Servers::disconnect, cx),
            )),
        });
        let button = button.map(|button| button.size(Size::Compact));
        middle().child(line).children(way_on).children(button)
    }

    /// The folder "Create repository" would make one in ([`Workspace::makes_repository_in`]).
    fn makes_repository_in(&self, cx: &App) -> Option<String> {
        self.workspace.upgrade()?.read(cx).makes_repository_in(&self.at)
    }

    /// The server is connected: that it was not is no longer why nothing shows.
    fn back_on_line(&mut self, cx: &mut Context<Self>) {
        use Off::{Connecting, NoConnection, NotYet, Offline};
        if !matches!(
            &self.state,
            State::Off(Offline(_) | NotYet(_) | Connecting(_) | NoConnection(_))
        ) {
            return;
        }
        self.state = State::Reading;
        self.slow = true;
        cx.notify();
    }

    /// The user vouched for the folder on screen; `done`: that is written down, or was refused.
    pub(crate) fn vouched(&mut self, done: bool, cx: &mut Context<Self>) {
        self.vouching = !done;
        self.vouched += 1;
        // `NotRepo`: one is made there now.
        if matches!(self.state, State::Off(Off::Untrusted { .. } | Off::NotRepo)) {
            self.state = State::Reading;
            self.slow = true;
            cx.notify();
        }
        if done {
            self.look_again(cx);
        }
    }

    fn ask_trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Off(Off::Untrusted { root }) = &self.state else { return };
        let (root, at) = (root.clone(), self.at.clone());
        let _ = self.workspace.update(cx, |ws, cx| match at {
            GitWhere::Local { project, reported, .. } => {
                ws.ask_git_trust(root, project.as_deref(), reported, window, cx)
            }
            GitWhere::Server(place) => ws.ask_server_trust(root, &place.profile, window, cx),
            GitWhere::None | GitWhere::Elsewhere => {}
        });
    }

    /// Does `what` with the connection to the server the folder is on.
    fn server(&mut self, what: fn(&str, &mut App), cx: &mut Context<Self>) {
        if let GitWhere::Server(place) = &self.at {
            what(&place.profile, cx);
        }
    }

    /// What the job of the checkout `at` waits for: another one that takes long on the same server.
    fn render_waits(&self, at: &RepoAt, t: &ChromeTheme, cx: &App) -> Option<Div> {
        let Disk::Server(profile) = &at.disk else { return None };
        self.job()?;
        let folder = ServerPlace::new(profile, &at.root)?.text();
        let line = self.workspace.upgrade()?.read(cx).waits_in(&folder, cx)?;
        let line = cut_text("git-waits-for", line).max_w_full().text_color(hsla(t.text_dim));
        Some(div().flex_none().px(px(tokens::SPACE_MD)).pb(px(tokens::SPACE_SM)).child(line))
    }

    /// The repository goes by another name at GitHub: what to do about it, until the user did.
    fn render_renamed(&self, open: &Open, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let (line, tip, here_too) = self.workspace.upgrade()?.read(cx).names_line(&open.at)?;
        let repository = open.at.repository();
        let follow = {
            let (workspace, repository) = (self.workspace.clone(), repository.clone());
            let word = if here_too { "Rename\u{2026}" } else { "Change" };
            next::word_button("git-renamed-follow", word, t, move |_, window, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.change_names(&repository, window, cx));
            })
        };
        let does = match here_too {
            true => "Rename the folder here too, or change the address",
            false => "Change the address to the new name",
        };
        let workspace = self.workspace.clone();
        let never = IconButton::close("git-renamed-never", IconKind::Nav).chrome(*t);
        let never = never.on_press(move |_, _, cx| {
            let _ = workspace.update(cx, |ws, cx| ws.never_these_names(&repository, cx));
        });
        let line = Tip::new("git-renamed", tip, line).truncate();
        let line = line.flex_1().min_w(px(0.0)).text_color(hsla(t.text_dim));
        let row = keeps_keys(div()).debug_selector(|| "git-renamed".into());
        let row = row.flex().flex_none().items_center().gap(px(tokens::SPACE_XS));
        // The × stands where the list's buttons do.
        let row = row.pl(px(tokens::SPACE_MD)).pr(px(tokens::SPACE_MD - tokens::SPACE_XS));
        let row = row.pb(px(tokens::SPACE_XS)).child(line);
        let follow = Tip::new("git-renamed-follow-tip", does, follow);
        let never = Tip::new("git-renamed-never-tip", "Never for this name", never);
        Some(row.child(follow.flex_none()).child(never.flex_none()))
    }

    /// Why the rows are from an earlier read.
    fn render_stale(&self, open: &Open, t: &ChromeTheme) -> Option<AnyElement> {
        let why = open.stale.as_ref()?;
        let line = cut_text("git-stale", why.clone());
        let line = line.px(px(tokens::SPACE_MD)).text_color(hsla(t.warning));
        Some(line.flex_none().text_size(px(tokens::UI_FONT_XS)).into_any_element())
    }
}

#[cfg(test)]
impl GitPanel {
    /// What the history lists, row by row, and what it says of the picked commit.
    pub(crate) fn history_says(&self, cx: &App) -> (Vec<String>, Option<(String, Vec<String>)>) {
        let history = self.history.read(cx);
        (history.says(), history.picked_says())
    }

    /// What the tab shows, line by line: why it is off, else its rows and the problem over them.
    pub(crate) fn says(&self) -> Vec<String> {
        let open = match &self.state {
            State::Reading => return vec!["Reading".into()],
            State::Off(off) => {
                return std::iter::once(off.line()).chain(off.way_on().map(Into::into)).collect();
            }
            State::Open(open) => open,
        };
        let row = |row: &Row| match *row {
            Row::Conflicts(count) => format!("Conflicts {count}"),
            Row::Files => "Files".into(),
            Row::File(at) => {
                let entry = &open.changes.entries[at];
                let path = &entry.path;
                match open.ticked.ticks[at] {
                    _ if entry.conflict.is_some() => path.clone(),
                    Tick::On => path.clone(),
                    Tick::Half => format!("{path} in part"),
                    Tick::Off => format!("{path} out"),
                }
            }
        };
        let problem = self.word.as_ref().filter(|word| word.bad).map(|_| "Problem".to_owned());
        let above = open.stale.clone().into_iter().chain(problem);
        above.chain(open.rows.iter().map(row)).collect()
    }

    /// What was done or went wrong, while the tab says it.
    pub(crate) fn said(&self) -> Option<String> {
        self.word.as_ref().map(|word| word.text.to_string())
    }

    /// What the one button says, or the line in its place.
    pub(crate) fn button(&self, cx: &App) -> Option<String> {
        let open = self.open()?;
        if let Some(job) = self.job().filter(|job| job.shows == Shows::Button) {
            return Some(job.says.into());
        }
        Some(match next(&self.scene(open, cx)) {
            Next::Do { label, .. } => label,
            Next::Overwrite => "Push and overwrite".into(),
            Next::Pull(number, word) => format!("{word} #{number}"),
            Next::Say(line) => line.into(),
        })
    }

    /// The message as it stands in its field.
    pub(crate) fn message_says(&self, cx: &App) -> String {
        self.message.read(cx).text(cx).to_string()
    }

    /// The commits under "To push".
    pub(crate) fn to_push(&self) -> Vec<String> {
        let open = self.open().map(|open| open.unpushed.commits.iter());
        open.into_iter().flatten().map(|commit| commit.subject.clone()).collect()
    }

    /// What the part "Pull request" shows, line by line, and the log that is open.
    pub(crate) fn pull_says(&self, cx: &App) -> (Vec<String>, Option<Vec<String>>) {
        (self.pulls.read(cx).says(), self.log.read(cx).says())
    }

    /// What was written at the pull request: its description, then each review and comment.
    pub(crate) fn talk_says(&self, cx: &App) -> Vec<String> {
        self.pulls.read(cx).talk_says()
    }

    /// What the diff shows, row by row; `None` while none is open.
    pub(crate) fn diff_says(&self, cx: &App) -> Option<Vec<String>> {
        let doc = self.doc.read(cx);
        doc.is_open().then(|| doc.says())
    }

    /// The text marked in it.
    pub(crate) fn diff_marked(&self, cx: &App) -> Option<String> {
        self.doc.read(cx).marked_text()
    }

    /// While its find bar is open: the marked match, and how many there are.
    pub(crate) fn diff_finds(&self, cx: &App) -> Option<(Option<String>, usize)> {
        self.doc.read(cx).finds()
    }

    /// The same of the open log.
    pub(crate) fn log_finds(&self, cx: &App) -> Option<(Option<String>, usize)> {
        self.log.read(cx).finds(cx)
    }

    /// Whether the diff's pictures are looked at from near.
    pub(crate) fn diff_is_near(&self, cx: &App) -> bool {
        self.doc.read(cx).looks.is_near()
    }
}

/// Why something failed, with what helps where that is not said.
fn explained(why: String) -> String {
    // Behind what was done before it, too.
    match why.ends_with(SSH_SIGN_IN) {
        true => format!("{why}: load the key with ssh-add, or connect once in a terminal"),
        false => why,
    }
}

/// Tab comes to it last: to a branch, a refresh or another part one goes now and then, from the
/// list to the message with every commit.
fn tabbed_last(d: Div) -> Div {
    div().flex_none().tab_group().tab_index(1).child(d)
}

/// What the diff's tab says: the file, and on hover all of its path and which diff it is.
fn named(subject: &Subject) -> (String, String) {
    let path = &subject.entry.path;
    let tip = format!("{} \u{b7} {}", visible_name(path), subject.word());
    (visible_name(changes::split(path).0), tip)
}

/// A press on a button in here leaves the keyboard where it is: in a terminal, or in the message.
fn keeps_keys(d: Div) -> Div {
    d.capture_any_mouse_down(|_, window, _| window.prevent_default())
}

/// The middle of the tab, for a line and what stands under it.
pub(crate) fn middle() -> Div {
    keeps_keys(div())
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(tokens::SPACE_MD))
        .px(px(tokens::SPACE_LG))
}

/// What runs, said with a spinner.
pub(crate) fn running(
    id: &'static str,
    text: impl Into<SharedString>,
    t: &ChromeTheme,
    cx: &gpui::App,
) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .text_color(hsla(t.text_dim))
        .child(motion::spinner(id, 14.0, hsla(t.text_dim), cx))
        .child(cut_text((id, 1u32), text))
}

impl Render for GitPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        // Where it is drawn it says so itself.
        self.button_at.set(Bounds::default());
        self.merged = self.merged_here(cx);
        // The history has its list's keys itself, and the pull request has no list.
        let focus = self.keys.focus.clone().tab_stop(self.part == Part::Changes);
        let context = if self.part == Part::Changes { CHANGES } else { "" };
        let body = tabbing_in(div(), context, &focus)
            .on_action(cx.listener(|this, _: &DoNext, window, cx| this.press_next(window, cx)))
            .track_focus(&focus)
            .tab_group()
            .on_key_down(cx.listener(Self::list_key))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.drawn_at.note())
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text))
            .font_weight(FontWeight::NORMAL)
            // As `keeps_keys`, where nothing took the press: not on the message.
            .on_any_mouse_down(|_, window, _| window.prevent_default());
        if let Some((wanted, true)) = self.wanted {
            self.wanted = None;
            cx.defer_in(window, move |this, window, cx| this.do_wanted(wanted, window, cx));
        }
        let open = match &self.state {
            State::Reading if self.slow => {
                return body.child(middle().child(running(
                    "git-reading",
                    "Reading changes\u{2026}",
                    &t,
                    cx,
                )));
            }
            State::Reading => return body,
            State::Off(off) => return body.child(self.render_off(off, &t, cx)),
            State::Open(open) => open,
        };
        // A merge goes on with its message, and this is the way out. Anything else goes on here.
        let operation = self.render_operation(open, &t, cx);
        let operation = if open.is_merging() { operation.map(tabbed_last) } else { operation };
        let mut body = body
            .child(tabbed_last(self.render_branch(open, &t, cx)))
            .children(self.render_waits(&open.at, &t, cx))
            .children(operation)
            .child(tabbed_last(self.render_parts(open, &t, cx)));
        let view: Option<AnyView> = match self.part {
            Part::Changes => None,
            Part::History => Some(self.history.clone().into()),
            Part::PullRequest => Some(self.pulls.clone().into()),
        };
        if let Some(view) = view {
            // They have keys of their own.
            if self.keys.focus.is_focused(window) {
                let own = match self.part {
                    Part::PullRequest => self.pulls.read(cx).keys_at(window),
                    _ => self.history.read(cx).focus(),
                };
                window.defer(cx, move |window, cx| window.focus(&own, cx));
            }
            let word = self.render_word(&t, cx).map(|word| word.mb(px(tokens::SPACE_SM)));
            return body
                .children(self.render_renamed(open, &t, cx))
                .children(self.render_stale(open, &t))
                .children(word)
                .child(div().flex_1().min_h(px(0.0)).child(view))
                .children(self.render_branches(cx));
        }
        let typing = self.message.focus_handle(cx).is_focused(window);
        // What the commit took goes with its field. The keyboard stays while the button goes on with
        // a next step, else it goes back to the panes.
        let left = !self.has_field();
        let leave = left && self.committed && self.read_to == self.writes;
        if leave && typing {
            let more = matches!(next(&self.scene(open, cx)), Next::Do { .. });
            let (workspace, own) = (self.workspace.clone(), self.keys.focus.clone());
            window.defer(cx, move |window, cx| match more {
                true => window.focus(&own, cx),
                false => {
                    let _ = workspace.update(cx, |ws, cx| ws.keys_to_panes(window, cx));
                }
            });
        }
        let field = !left || typing && !leave;
        if field {
            body = body.child(self.render_message(open, &t, cx));
        }
        body = body.children(self.render_steps(open, &t, cx).into_iter().flatten());
        if self.wants_keys && field {
            self.wants_keys = false;
            let message = self.message.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&message, cx));
        }
        if leave {
            self.committed = false;
        }
        let State::Open(open) = &self.state else { return body };
        body.children(self.render_renamed(open, &t, cx))
            .children(self.render_stale(open, &t))
            .children(self.render_changes(open, &t, cx))
            .children(self.render_to_push(open, &t, cx))
            .children(self.render_branches(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_the_app_put_in_goes_with_its_reason() {
        let mut draft = Draft::default();
        assert_eq!(draft.follow("a", true, Some("Merge main".into())), None);
        assert_eq!(draft.text, "Merge main");
        // Read again while it is open, and then over.
        draft.follow("a", true, Some("Merge main".into()));
        draft.follow("b", false, None);
        assert_eq!(draft, Draft::default());
        // What the user wrote stays.
        draft.text = "Fix the login".into();
        draft.follow("b", true, Some("Merge main".into()));
        draft.follow("c", false, None);
        assert_eq!(draft.text, "Fix the login");
        // A cleared one is not filled in again.
        draft.text.clear();
        draft.follow("c", true, Some("Merge main".into()));
        draft.text.clear();
        draft.follow("c", true, Some("Merge main".into()));
        assert_eq!(draft.text, "");
    }

    #[test]
    fn an_amend_ends_with_the_commit_it_was_for() {
        let amend = Draft {
            text: "Add a list".into(),
            amend: Some("a".into()),
            filled: Some("Add a list".into()),
        };
        let mut draft = amend.clone();
        assert_eq!(draft.follow("a", false, None), None);
        assert_eq!(draft, amend);
        // An agent committed.
        assert_eq!(draft.follow("b", false, None), Some(AMEND_STOPPED));
        assert_eq!(draft, Draft::default());
        let mut changed = Draft { text: "Add the list".into(), ..amend };
        assert_eq!(changed.follow("b", false, None), Some(AMEND_STOPPED));
        assert_eq!((&*changed.text, changed.amend), ("Add the list", None));
    }
}
