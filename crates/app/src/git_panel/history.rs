//! The history of a repository: its commits beside their lanes ([`super::graph`]), and in the lower
//! part what the picked one says and changed.
//!
//! A view of its own, so scrolling draws nothing else again. git's answers are made into rows off
//! the UI thread ([`Read`]), and only the rows in view are drawn. The panel tells it which checkout
//! to show and what is checked out there ([`History::follow`]); it looks at the refs itself, every
//! other second and on the disk alone, so what an agent commits in another worktree shows too. What
//! touches the repository, and which diff is open, is the panel's ([`HistoryOut`]).

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Bounds, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle,
    FontWeight, KeyBinding, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollStrategy, SharedString, UniformListScrollHandle, Window, actions,
    canvas, div, point, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::age;
use trunkr_core::placement::Align;
use trunkr_git::github::Remote;
use trunkr_git::graph::{Graph, Oid, Row};
use trunkr_git::history::{
    Commit, CommitFile, Label, LabelKind, NoPage, Page, Part, Refs, Scope, refs_stamp, rest_of,
};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_ui::{
    Button, MenuFamily, MenuItem, Pressed, ReadText, Size, Tip, UniformScroll, chrome, cut_text,
    flash, flash_refused, focus_visible, hsla, menu_anchor, open_dropdown, open_menu, pressable,
    row_ring, rpx,
};

use super::changes::{grouped, letter_mark, lines, name};
use super::graph::{Dot, Look, paint_row};
use super::{PATIENCE, middle, running};
use crate::account::{clock_label, date_label};
use crate::icons::{self, icon};
use crate::list_keys::{asks_for_menu, off_row};
use crate::pane::open_link;
use crate::workspace::onboarding::probe;
use crate::workspace::{git_on, nav_button};

mod commit;
mod filter;

actions!(git_history, [RowUp, RowDown, PageUp, PageDown, ToStart, ToEnd, OpenFirst, Leave]);

const CONTEXT: &str = "GitHistory";

/// The arrows move the pick, Enter opens the first file of the picked commit, Esc closes it and then
/// goes back to the panes. Bound with the app's own keys (`bind_all_keys`).
pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("up", RowUp, c),
        KeyBinding::new("down", RowDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("home", ToStart, c),
        KeyBinding::new("end", ToEnd, c),
        KeyBinding::new("enter", OpenFirst, c),
        KeyBinding::new("escape", Leave, c),
    ]
}

/// The first page. Git walks the whole history to order it, so a short one takes as long.
const FIRST: usize = 1_000;
/// The next page is read once so few commits are left below the ones in view.
const NEAR: usize = 500;
/// The most commits that are listed.
const MOST: usize = 20_000;

/// How long a commit picked by key waits for its files: a held arrow passes many.
const PASSING: Duration = Duration::from_millis(120);

/// How many checkouts keep their list, so that going back to one shows it at once.
const KEPT: usize = 4;

/// The least the list and the details keep when the line between them is dragged.
const LEAST: f32 = 100.0;

const OLDER: &str = "Older commits: git log";

/// A list at least this wide names the branches in its rows. A narrower one names the one checked
/// out alone and counts the others beside it, as the subject comes first; the tooltip and the
/// opened commit have them all.
const NAMES_FROM: f32 = 380.0;
/// What the names take of a row's texts at most.
const NAMES_SHARE: f32 = 1.0 / 3.0;
/// The dot between two names with the room beside it, and "+12" after them.
const BETWEEN: f32 = 12.0;
const COUNTED: f32 = 24.0;

/// What the history asks of the panel.
pub(super) enum HistoryOut {
    /// To what is not committed yet.
    Changes,
    /// The diff of a file of a commit, by its place among them.
    File(Arc<Picked>, usize),
    /// Everything a commit changed.
    Whole(RepoAt, Commit),
    /// A new branch at a commit.
    Branch(RepoAt, Oid),
    /// A commit that takes this one back.
    Revert(RepoAt, Commit),
    /// The keyboard goes back to the panes.
    Leave,
}

/// A commit whose files are listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Picked {
    pub(super) id: Oid,
    /// What it is compared with. `None`: it is the first of all.
    pub(super) parent: Option<Oid>,
    pub(super) files: Vec<CommitFile>,
}

/// Where the panel looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Here {
    pub(super) at: RepoAt,
    /// The commit checked out. `None`: there is none yet.
    pub(super) head: Option<Oid>,
    /// How many files differ from it.
    pub(super) changes: usize,
    /// There are more.
    pub(super) cut: bool,
}

/// What was read, ready to be drawn.
struct Read {
    /// [`refs_stamp`] before it.
    stamp: u64,
    refs: Refs,
    scope: Scope,
    tips: Vec<Oid>,
    labels: HashMap<Oid, Vec<Label>>,
    remotes: Vec<Remote>,
    by_date: bool,
    commits: Vec<Commit>,
    /// There are commits below the last one.
    more: bool,
    lanes: Lanes,
}

/// The lanes of the commits read so far.
#[derive(Default)]
struct Lanes {
    /// The uncommitted changes stand above them.
    changes: bool,
    graph: Graph,
    rows: Vec<Row>,
    places: HashMap<Oid, usize>,
    /// How many columns the widest row takes.
    widest: u16,
}

impl Lanes {
    fn new(head: Option<Oid>, changes: bool, commits: &[Commit]) -> Lanes {
        let graph = Graph::new(head, changes);
        let mut lanes = Lanes { changes, graph, widest: 1, ..Lanes::default() };
        lanes.add(commits);
        lanes
    }

    fn add(&mut self, commits: &[Commit]) {
        for commit in commits {
            let row = self.graph.push(commit.id, &commit.parents);
            self.widest = self.widest.max(row.width);
            self.places.insert(commit.id, self.rows.len());
            self.rows.push(row);
        }
    }
}

/// What a read goes by.
struct Ask {
    at: RepoAt,
    head: Option<Oid>,
    changes: bool,
    scope: Scope,
    /// What is on screen: the refs, how many commits, and whether by date alone.
    known: Option<(Refs, Scope)>,
    deep: usize,
    by_date: bool,
}

impl Ask {
    /// The history from the top, as deep as it was. No commits when nothing moved: the stamp alone.
    fn read(self, git: &Git, watch: &Watch) -> Result<(u64, Option<Read>), String> {
        let stamp = refs_stamp(&self.at);
        let mut refs = git.refs(&self.at, self.head, watch)?;
        if self.known.as_ref().is_some_and(|(old, scope)| *old == refs && *scope == self.scope) {
            return Ok((stamp, None));
        }
        let part = Part { skip: 0, count: self.deep, by_date: self.by_date };
        let page = |refs: &Refs| {
            let tips = refs.tips(self.scope);
            git.commits(&self.at, &tips, part, watch).map(|page| (tips, page))
        };
        let mut found = page(&refs);
        if found == Err(NoPage::Gone) {
            // Rewritten and cleaned up just now: once more, with what there is.
            refs = git.refs(&self.at, self.head, watch)?;
            found = page(&refs);
        }
        let (tips, page) = found.map_err(said)?;
        let read = Read {
            stamp,
            labels: refs.labels(self.scope),
            scope: self.scope,
            tips,
            remotes: git.github_remotes(&self.at).unwrap_or_default(),
            by_date: page.part.by_date,
            lanes: Lanes::new(refs.head, self.changes, &page.commits),
            commits: page.commits,
            more: page.more,
            refs,
        };
        Ok((stamp, Some(read)))
    }
}

fn said(no: NoPage) -> String {
    match no {
        NoPage::Gone => "The history was rewritten. Try again".into(),
        NoPage::Failed(why) => why,
    }
}

impl Read {
    /// Takes the commits below the last one. A page may bring the whole list anew, in another order.
    fn take(&mut self, page: Page) {
        self.more = page.more;
        if page.part.skip == 0 {
            self.by_date = page.part.by_date;
            self.lanes = Lanes::new(self.refs.head, self.lanes.changes, &page.commits);
            self.commits = page.commits;
        } else if page.part.skip == self.commits.len() {
            self.lanes.add(&page.commits);
            self.commits.extend(page.commits);
        }
    }

    /// How many rows stand above the first commit.
    fn above(&self) -> usize {
        usize::from(self.lanes.changes)
    }

    /// The branches and tags at a commit.
    fn names(&self, id: Oid) -> Option<String> {
        let labels = self.labels.get(&id)?.iter().map(|label| label.whole.as_str());
        Some(labels.collect::<Vec<_>>().join(", "))
    }

    fn row_of(&self, id: Oid) -> Option<usize> {
        Some(self.lanes.places.get(&id)? + self.above())
    }

    fn at_end(&self) -> bool {
        !self.more || self.commits.len() >= MOST
    }

    /// The list's rows: the changes, the commits, and a last one where there is more.
    fn line(&self, row: usize) -> Line {
        let Some(at) = row.checked_sub(self.above()) else { return Line::Changes };
        if at < self.commits.len() { Line::Commit(at) } else { Line::End }
    }

    fn count(&self) -> usize {
        self.above() + self.commits.len() + usize::from(self.more)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Changes,
    Commit(usize),
    End,
}

/// The list of one checkout, as it was left.
#[derive(Default)]
struct Listed {
    scope: Scope,
    read: Option<Read>,
    /// Why the last read failed. What was read before that stays on screen.
    failed: Option<String>,
    scroll: UniformListScrollHandle,
    pick: Option<Pick>,
}

impl Listed {
    /// The first row in view, unless that is the top of the list.
    fn top(&self) -> Option<usize> {
        let offset = self.scroll.0.borrow().base_handle.offset();
        let top = (-f32::from(offset.y) / tokens::ROW_H).max(0.0) as usize;
        (top > 0).then_some(top)
    }

    /// Keeps the rows in view where they are, though `by` more stand above them now.
    fn moved(&self, by: isize) {
        let list = self.scroll.0.borrow().base_handle.clone();
        let offset = list.offset();
        list.set_offset(point(offset.x, offset.y - px(by as f32 * tokens::ROW_H)));
    }

    fn show_changes(&mut self, changes: bool) {
        let scrolled = self.top().is_some();
        let Some(read) = self.read.as_mut().filter(|read| read.lanes.changes != changes) else {
            return;
        };
        read.lanes = Lanes::new(read.refs.head, changes, &read.commits);
        if scrolled {
            self.moved(if changes { 1 } else { -1 });
        }
    }

    /// Shows `read` in place of what was there. Who looks at the top sees what is new; whoever is
    /// further down keeps the rows in view where they are.
    fn replace(&mut self, read: Read) {
        if let Some(top) = self.top()
            && let Some(old) = &self.read
            && let Line::Commit(at) = old.line(top)
            && let Some(now) = read.row_of(old.commits[at].id)
        {
            self.moved(now as isize - top as isize);
        }
        // An amended or rebased one is gone.
        let gone = |pick: &Pick| read.at_end() && read.row_of(pick.commit.id).is_none();
        if self.pick.as_ref().is_some_and(gone) {
            self.pick = None;
        }
        self.read = Some(read);
    }
}

/// The picked commit.
struct Pick {
    commit: Commit,
    /// What git said of it. `None`: not yet.
    found: Option<Found>,
    failed: Option<String>,
    /// "Reading…" is said by now.
    slow: bool,
    /// Its first file opens as soon as it is there.
    opens: bool,
    files: UniformListScrollHandle,
}

struct Found {
    message: String,
    /// It has more than one parent.
    merge: bool,
    /// The message without its subject.
    rest: Option<Entity<ReadText>>,
    picked: Arc<Picked>,
    /// There are more files.
    more: bool,
}

pub(super) struct History {
    focus: FocusHandle,
    here: Option<Here>,
    /// It is in view.
    shown: bool,
    listed: Listed,
    /// By the root, the one left last at the end.
    kept: Vec<(String, Listed)>,
    /// Counts the checkouts shown: an answer about an earlier one is dropped.
    epoch: u64,
    /// Ends the read that runs.
    watch: Watch,
    reading: bool,
    /// What the list goes by changed while a read ran: one more follows.
    again: bool,
    /// "Reading…" is said by now.
    slow: bool,
    /// A commit the list is read down to.
    seek: Option<Oid>,
    filter: Option<filter::Filter>,
    /// Ends the read of the picked commit, and counts them.
    pick_watch: Watch,
    pick_epoch: u64,
    /// The file whose diff is open.
    open_file: Option<(Oid, String)>,
    /// How much of the height the details take.
    share: f32,
    dragging: bool,
    /// Where the list and the details were painted last.
    body_at: Rc<Cell<Bounds<Pixels>>>,
    /// Where the picked commit's row was drawn.
    pick_at: Rc<Cell<Bounds<Pixels>>>,
}

impl EventEmitter<HistoryOut> for History {}

impl History {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        History {
            focus: cx.focus_handle().tab_stop(true),
            here: None,
            shown: false,
            listed: Listed::default(),
            kept: Vec::new(),
            epoch: 0,
            watch: Watch::default(),
            reading: false,
            again: false,
            slow: false,
            seek: None,
            filter: None,
            pick_watch: Watch::default(),
            pick_epoch: 0,
            open_file: None,
            share: 0.5,
            dragging: false,
            body_at: Rc::default(),
            pick_at: Rc::default(),
        }
    }

    /// The checkout on screen as the panel read it last; `None` while there is none. `shown`:
    /// somebody looks at the history.
    pub(super) fn follow(&mut self, here: Option<Here>, shown: bool, cx: &mut Context<Self>) {
        let came_up = shown && !self.shown;
        self.shown = shown;
        let root = |here: &Option<Here>| here.as_ref().map(|here| here.at.key());
        let (was, now) = (root(&self.here), root(&here));
        if self.here == here && !came_up {
            return;
        }
        self.here = here;
        if was != now {
            self.go_to_checkout(was, now);
            self.pick_again(cx);
        }
        self.show_changes();
        if came_up || self.moved() {
            self.look(cx);
        }
        cx.notify();
    }

    /// What reads here ends, and nothing it says counts.
    pub(super) fn let_go(&mut self) {
        self.epoch += 1;
        self.watch.cancel();
        (self.reading, self.again, self.slow) = (false, false, false);
    }

    /// The folders have the names `moves` gives them.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        if let Some(here) = &mut self.here {
            here.at = here.at.moved(moves);
        }
        self.kept.iter_mut().for_each(|(root, _)| *root = moves.now(root));
    }

    fn go_to_checkout(&mut self, was: Option<String>, now: Option<String>) {
        self.epoch += 1;
        self.watch.cancel();
        self.pick_watch.cancel();
        self.pick_epoch += 1;
        (self.reading, self.again, self.slow, self.seek) = (false, false, false, None);
        self.filter = None;
        let at = self.kept.iter().position(|(root, _)| Some(root) == now.as_ref());
        let next = at.map(|at| self.kept.remove(at).1).unwrap_or_default();
        let left = std::mem::replace(&mut self.listed, next);
        if let Some(was) = was {
            if self.kept.len() == KEPT {
                self.kept.remove(0);
            }
            self.kept.push((was, left));
        }
    }

    /// The checkout was left before the picked commit's files were read: they are read now.
    fn pick_again(&mut self, cx: &mut Context<Self>) {
        let unread = |pick: &mut Pick| pick.found.is_none() && pick.failed.is_none();
        let Some(pick) = self.listed.pick.take_if(unread) else { return };
        let read = self.listed.read.as_ref();
        if let Some(&at) = read.and_then(|read| read.lanes.places.get(&pick.commit.id)) {
            self.pick(at, Duration::ZERO, cx);
        }
    }

    /// The first row comes or goes with the changes.
    fn show_changes(&mut self) {
        let changes = self.here.as_ref().is_some_and(|here| here.changes > 0);
        self.listed.show_changes(changes);
    }

    /// Whether another commit is checked out than the list says.
    fn moved(&self) -> bool {
        let head = self.here.as_ref().and_then(|here| here.head);
        self.listed.read.as_ref().is_none_or(|read| read.refs.head != head)
    }

    /// The file whose diff is open now.
    pub(super) fn mark_file(&mut self, file: Option<(Oid, String)>, cx: &mut Context<Self>) {
        if self.open_file == file {
            return;
        }
        self.open_file = file;
        if let (Some((id, path)), Some(pick)) = (&self.open_file, &self.listed.pick)
            && let Some(picked) = pick.found.as_ref().map(|found| &found.picked)
            && picked.id == *id
            && let Some(at) = picked.files.iter().position(|file| file.entry.path == *path)
        {
            // Below the line that counts them.
            pick.files.scroll_to_item(at + 1, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Whether a ref moved, by a look at the disk.
    pub(super) fn check(&mut self, cx: &mut Context<Self>) {
        let (Some(here), true) = (&self.here, self.shown && !self.reading) else { return };
        let Some(read) = &self.listed.read else { return };
        let (at, last, epoch) = (here.at.clone(), read.stamp, self.epoch);
        let stamp = cx.background_executor().spawn(async move { refs_stamp(&at) });
        cx.spawn(async move |this, cx| {
            if stamp.await != last {
                let _ = this.update(cx, |this, cx| {
                    if this.epoch == epoch && this.shown {
                        this.look(cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The status was read: a ref may have moved that it says nothing of. A server has no disk to look
    /// at, so its git is asked.
    pub(super) fn follow_status(&mut self, cx: &mut Context<Self>) {
        match &self.here {
            Some(here) if here.at.disk != Disk::Here => {
                if !self.reading {
                    self.look(cx);
                }
            }
            _ => self.check(cx),
        }
    }

    /// Reads the refs, and the commits when these moved.
    pub(super) fn look(&mut self, cx: &mut Context<Self>) {
        let (Some(here), true) = (&self.here, self.shown) else { return };
        if self.reading {
            self.again = true;
            return;
        }
        let listed = &self.listed;
        let ask = Ask {
            at: here.at.clone(),
            head: here.head,
            changes: here.changes > 0,
            scope: listed.scope,
            known: listed.read.as_ref().map(|read| (read.refs.clone(), read.scope)),
            // Another list begins with its first page.
            deep: match &listed.read {
                Some(read) if read.scope == listed.scope => read.commits.len().max(FIRST),
                _ => FIRST,
            },
            by_date: listed.read.as_ref().is_some_and(|read| read.by_date),
        };
        let work = move |git: &Git, watch: &Watch| ask.read(git, watch);
        self.start(work, cx, |this, found, cx| {
            match found {
                Ok((stamp, None)) => {
                    if let Some(read) = &mut this.listed.read {
                        read.stamp = stamp;
                    }
                    this.listed.failed = None;
                }
                Ok((_, Some(read))) => {
                    this.listed.failed = None;
                    this.listed.replace(read);
                    // They may have come or gone meanwhile.
                    this.show_changes();
                }
                Err(why) => this.listed.failed = Some(why),
            }
            this.sift(cx);
            cx.notify();
        });
    }

    /// Reads the commits below the last one: as many again, or all there may be for a seek.
    fn more(&mut self, cx: &mut Context<Self>) {
        let (Some(here), Some(read)) = (&self.here, &self.listed.read) else { return };
        if self.reading || read.at_end() || self.listed.failed.is_some() {
            return;
        }
        let skip = read.commits.len();
        let all = self.seek.is_some() || self.is_sifting();
        let count = if all { MOST } else { skip.max(FIRST) };
        let part = Part { skip, count: count.min(MOST - skip), by_date: read.by_date };
        let (at, tips) = (here.at.clone(), read.tips.clone());
        let work = move |git: &Git, watch: &Watch| git.commits(&at, &tips, part, watch);
        self.start(work, cx, |this, page, cx| {
            match page {
                Ok(page) => {
                    if let Some(read) = &mut this.listed.read {
                        read.take(page);
                    }
                }
                // The refs say what there is now.
                Err(NoPage::Gone) => this.again = true,
                Err(no) => this.listed.failed = Some(said(no)),
            }
            if let Some(id) = this.seek.take() {
                this.go_to(id, cx);
            }
            this.sift(cx);
            cx.notify();
        });
    }

    /// Runs a read of the checkout on screen, one at a time.
    fn start<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Git, &Watch) -> T + Send + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(git) = self.here.as_ref().map(|here| git_on(&here.at.disk, cx)) else { return };
        self.reading = true;
        self.again = false;
        self.watch = Watch::default();
        let (watch, epoch) = (self.watch.clone(), self.epoch);
        let answer = cx.background_executor().spawn(async move { work(&git, &watch) });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.reading = false;
                done(this, answer, cx);
                if this.again {
                    this.look(cx);
                }
            });
        })
        .detach();
        if self.listed.read.is_some() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.epoch == epoch && this.listed.read.is_none() {
                    this.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.listed.scope != scope {
            self.listed.scope = scope;
            self.listed.scroll = UniformListScrollHandle::new();
            // A page of the other list is not waited for.
            self.watch.cancel();
            self.epoch += 1;
            (self.reading, self.seek) = (false, None);
            self.look(cx);
            cx.notify();
        }
    }

    /// Which commits are listed, over them.
    fn render_scope(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let scope = div()
            .id("git-history-scope")
            .debug_selector(|| "git-history-scope".into())
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .h(px(24.0))
            .px(px(tokens::SPACE_SM))
            .rounded(rpx(tokens::RADIUS_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .hover(|s| s.bg(hsla(t.hover)))
            .child(cut_text("git-history-scope-name", scope_name(self.listed.scope)))
            .child(icon(icons::CHEVRON, 12.0).flex_none().text_color(hsla(t.text_faint)))
            .child(menu_anchor(Align::Left));
        let show = cx.listener(|this, _: &Pressed, window, cx| this.scope_menu(window, cx));
        let scope = pressable("git-history-scope", scope, tokens::RADIUS_XS, show);
        let line = div().flex().flex_none().items_center().gap(px(tokens::SPACE_XS));
        let line = line.px(px(tokens::SPACE_XS)).pb(px(tokens::SPACE_XS));
        // As tall as the field, so the list stays where it is as that opens.
        let line = line.h(px(tokens::CTL_H_SM + tokens::SPACE_XS));
        line.child(scope).child(self.render_filter(cx))
    }

    /// The menu of which commits are listed.
    fn scope_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (at, this) = (window.mouse_position(), cx.weak_entity());
        let item = |scope: Scope| {
            let this = this.clone();
            let item = MenuItem::item(scope_name(scope), move |_, cx| {
                let _ = this.update(cx, |this, cx| this.choose_scope(scope, cx));
            });
            let glyph = match scope {
                Scope::Everything => icons::GIT_HISTORY,
                Scope::Local | Scope::Here => icons::BRANCH,
            };
            item.icon(glyph).current(scope == self.listed.scope)
        };
        let items = [Scope::Local, Scope::Here, Scope::Everything].map(item).to_vec();
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// Picks the commit, reading on down to it where it is not listed yet.
    fn go_to(&mut self, id: Oid, cx: &mut Context<Self>) {
        let Some(read) = &self.listed.read else { return };
        if let Some(&at) = read.lanes.places.get(&id) {
            if !self.is_listed(at) {
                self.filter = None;
            }
            return self.pick(at, Duration::ZERO, cx);
        }
        if !read.at_end() && self.seek != Some(id) {
            self.seek = Some(id);
            self.more(cx);
            cx.notify();
        }
    }

    /// Shows what the commit number `at` says and changed. It is read after `pause`.
    fn pick(&mut self, at: usize, pause: Duration, cx: &mut Context<Self>) {
        let (Some(here), Some(read)) = (&self.here, &self.listed.read) else { return };
        let Some(commit) = read.commits.get(at).cloned() else { return };
        // The changes show with the first one, and the line under the list with the last.
        let row = match at {
            0 => 0,
            _ if at + 1 == read.commits.len() => read.count() - 1,
            _ => at + read.above(),
        };
        if !self.scroll_to_found(at) {
            self.listed.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        cx.notify();
        if self
            .listed
            .pick
            .as_ref()
            .is_some_and(|pick| pick.commit.id == commit.id && pick.failed.is_none())
        {
            return;
        }
        let (id, parent) = (commit.id, commit.parents.first().copied());
        let files = UniformListScrollHandle::new();
        self.listed.pick =
            Some(Pick { commit, found: None, failed: None, slow: false, opens: false, files });
        self.pick_watch.cancel();
        self.pick_watch = Watch::default();
        self.pick_epoch += 1;
        let (watch, epoch) = (self.pick_watch.clone(), self.pick_epoch);
        let (git, at) = (git_on(&here.at.disk, cx), here.at.clone());
        cx.spawn(async move |this, cx| {
            if !pause.is_zero() {
                cx.background_executor().timer(pause).await;
            }
            // Another one was picked meanwhile.
            if watch.cancelled() {
                return;
            }
            let read = async move { git.details(&at, id, parent, &watch) };
            let details = cx.background_executor().spawn(read).await;
            let _ = this.update(cx, |this, cx| {
                let pick = this.listed.pick.as_mut().filter(|_| this.pick_epoch == epoch);
                let Some(pick) = pick else { return };
                match details {
                    Ok(details) => {
                        let rest = rest_of(&details.message);
                        let rest =
                            (!rest.is_empty()).then(|| cx.new(|cx| ReadText::new(&rest, cx)));
                        let picked = Arc::new(Picked { id, parent, files: details.files });
                        if std::mem::take(&mut pick.opens) && !picked.files.is_empty() {
                            cx.emit(HistoryOut::File(picked.clone(), 0));
                        }
                        let (message, more) = (details.message, details.more);
                        let merge = pick.commit.parents.len() > 1;
                        pick.found = Some(Found { message, merge, rest, picked, more });
                    }
                    Err(why) => pick.failed = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                let pick = this.listed.pick.as_mut().filter(|_| this.pick_epoch == epoch);
                if let Some(pick) = pick.filter(|pick| pick.found.is_none()) {
                    pick.slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn unpick(&mut self, cx: &mut Context<Self>) {
        self.pick_watch.cancel();
        self.pick_epoch += 1;
        self.listed.pick = None;
        cx.notify();
    }

    /// Moves the pick by `by` commits.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(to) = self.step_found(by) {
            return to.into_iter().for_each(|at| self.pick(at, PASSING, cx));
        }
        let Some(read) = &self.listed.read else { return };
        let Some(last) = read.commits.len().checked_sub(1) else { return };
        let at = match self.picked_at(read) {
            Some(at) => at.saturating_add_signed(by).min(last),
            None => self.first_in_view(read),
        };
        self.pick(at, PASSING, cx);
    }

    fn picked_at(&self, read: &Read) -> Option<usize> {
        read.lanes.places.get(&self.listed.pick.as_ref()?.commit.id).copied()
    }

    /// The commit the keys begin at while none is picked.
    fn first_in_view(&self, read: &Read) -> usize {
        let first = self.listed.top().map_or(0, |top| top + 1).saturating_sub(read.above());
        first.min(read.commits.len().saturating_sub(1))
    }

    fn page(&self) -> isize {
        let height = self.scroll_of().0.borrow().base_handle.bounds().size.height;
        ((f32::from(height) / tokens::ROW_H) as isize - 1).max(1)
    }

    fn row_up(&mut self, _: &RowUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, cx);
    }

    fn row_down(&mut self, _: &RowDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step(-self.page(), cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step(self.page(), cx);
    }

    fn first_row(&mut self, _: &ToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.step(isize::MIN, cx);
    }

    fn last_row(&mut self, _: &ToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.step(isize::MAX, cx);
    }

    fn open_first(&mut self, _: &OpenFirst, _: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = &mut self.listed.pick else { return self.step(0, cx) };
        match &pick.found {
            Some(found) if !found.picked.files.is_empty() => {
                cx.emit(HistoryOut::File(found.picked.clone(), 0))
            }
            Some(_) => {}
            None => pick.opens = true,
        }
    }

    fn leave(&mut self, _: &Leave, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_typing(window, cx) {
            self.close_filter(window, cx);
        } else if self.listed.pick.is_some() {
            self.unpick(cx);
        } else if self.filter.is_some() {
            self.close_filter(window, cx);
        } else {
            cx.emit(HistoryOut::Leave);
        }
    }

    /// A right-click on a commit.
    fn commit_menu(
        &mut self,
        commit: &Commit,
        at: impl Into<trunkr_ui::Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(here), Some(read)) = (&self.here, &self.listed.read) else { return };
        let (id, repo, this) = (commit.id, here.at.clone(), cx.weak_entity());
        let hash = move |window: &mut Window, cx: &mut gpui::App| copy(id.to_string(), window, cx);
        let known = self.listed.pick.as_ref().filter(|pick| pick.commit.id == id);
        let known = known.and_then(|pick| Some(pick.found.as_ref()?.message.clone()));
        let message = {
            let repo = repo.clone();
            move |window: &mut Window, cx: &mut gpui::App| match &known {
                Some(message) => copy(message.clone(), window, cx),
                None => {
                    let repo = repo.clone();
                    let git = git_on(&repo.disk, cx);
                    let read = move || git.message(&repo, id, &Watch::default());
                    then(window, cx, read, copy);
                }
            }
        };
        // What the panel does with it.
        let step = |words: &'static str, out: fn(RepoAt, Commit) -> HistoryOut| {
            let (this, repo, commit) = (this.clone(), repo.clone(), commit.clone());
            MenuItem::item(words, move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(out(repo.clone(), commit.clone())));
            })
        };
        let branch =
            step("New branch here\u{2026}", |repo, commit| HistoryOut::Branch(repo, commit.id));
        let mut items = vec![
            step("Show all changes", HistoryOut::Whole).icon(icons::GIT_DIFF),
            MenuItem::Separator,
            MenuItem::item("Copy hash", hash).right(id.short()).icon(icons::COPY),
            MenuItem::item("Copy message", message).icon(icons::COPY),
            MenuItem::Separator,
            branch.icon(icons::BRANCH),
            step("Revert", HistoryOut::Revert).icon(icons::DISCARD).tip(super::revert::REVERT_SAYS),
        ];
        if !read.remotes.is_empty() {
            let remotes = read.remotes.clone();
            let page = MenuItem::item("Open on GitHub", move |window, cx| {
                let (repo, remotes) = (repo.clone(), remotes.clone());
                let git = git_on(&repo.disk, cx);
                let page = move || git.commit_page(&repo, &remotes, id);
                then(window, cx, page, |page, _, cx| open_link(&page, cx));
            });
            items.push(page.icon(icons::OUTSIDE));
        }
        items.extend(self.ways_down(commit, read, cx));
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    /// The menu key: the picked commit's menu, while the list has the keyboard.
    fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !asks_for_menu(e) || !self.focus.is_focused(window) {
            return;
        }
        let Some(commit) = self.listed.pick.as_ref().map(|pick| pick.commit.clone()) else {
            return;
        };
        self.commit_menu(&commit, off_row(&self.pick_at), window, cx);
        cx.stop_propagation();
    }

    /// From a commit to the one before it, and to what a merge brought in.
    fn ways_down(&self, commit: &Commit, read: &Read, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let this = cx.weak_entity();
        let item = |(at, &id): (usize, &Oid)| {
            let word = if at == 0 { "Go to the commit before" } else { "Go to the merged commit" };
            let this = this.clone();
            let item = MenuItem::item(word, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    window.focus(&this.focus, cx);
                    this.go_to(id, cx);
                });
            });
            let item = item.right(id.short()).icon(icons::DOWN);
            match read.row_of(id).is_none() && read.at_end() {
                true => item.disabled().tip(OLDER),
                false => item,
            }
        };
        let items: Vec<MenuItem> = commit.parents.iter().enumerate().map(item).collect();
        let line = (!items.is_empty()).then_some(MenuItem::Separator);
        line.into_iter().chain(items).collect()
    }

    /// The commits, or the one line that stands for them.
    fn render_list(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(read) = &self.listed.read else {
            return match &self.listed.failed {
                Some(why) => {
                    let line = cut_text("git-history-failed", why.clone()).max_w_full();
                    let again = cx.listener(|this, _: &Pressed, _, cx| {
                        this.listed.failed = None;
                        this.look(cx);
                    });
                    let again = Button::new("git-history-again", "Try again").on_press(again);
                    let line = line.text_color(hsla(t.text_faint));
                    middle().child(line).child(again.size(Size::Compact)).into_any_element()
                }
                None if self.slow => {
                    let wait = running("git-history-reading", "Reading\u{2026}", t, cx);
                    middle().child(wait).into_any_element()
                }
                None => middle().into_any_element(),
            };
        };
        if read.commits.is_empty() {
            let line = div().text_color(hsla(t.text_faint)).child("No commits yet");
            return middle().child(line).into_any_element();
        }
        let rows = cx.processor(|this, range: Range<usize>, window, cx| {
            let Some(read) = &this.listed.read else { return Vec::new() };
            let keys = focus_visible(&this.focus, window)
                .then(|| this.picked_at(read).unwrap_or_else(|| this.first_in_view(read)));
            let wanted = !read.at_end() && range.end + NEAR > read.commits.len();
            let t = *chrome(cx);
            let width = f32::from(this.body_at.get().size.width);
            let look = Look::new(&crate::theme::palette(cx), &t, read.lanes.widest, width);
            let look = Rc::new(look);
            let made = range
                .map(|row| {
                    let line = this.render_line(read, read.line(row), &look, &t, window, cx);
                    this.ringed(line, keys.is_some_and(|at| at + read.above() == row), &t)
                })
                .collect();
            if wanted {
                this.more(cx);
            }
            made
        });
        let list = match self.render_found(read, t, cx) {
            Some(found) => found,
            None => {
                let list = &self.listed.scroll;
                let list = UniformScroll::new("git-history", list, read.count(), rows);
                div().flex_1().min_h(px(0.0)).child(list).into_any_element()
            }
        };
        let stale = self.listed.failed.as_ref().map(|why| {
            cut_text("git-history-stale", format!("Not up to date: {why}"))
                .flex_none()
                .px(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
        });
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .children(stale)
            .child(list)
            .into_any_element()
    }

    /// `line` with the ring of the keyboard, where that is on it.
    fn ringed(&self, line: AnyElement, here: bool, t: &ChromeTheme) -> AnyElement {
        if !here {
            return line;
        }
        let ring = row_ring(tokens::RADIUS_XS, t);
        let ring = ring.left(px(tokens::SPACE_XS)).right(px(tokens::SPACE_XS));
        div().relative().w_full().child(line).child(ring).into_any_element()
    }

    fn render_line(
        &self,
        read: &Read,
        line: Line,
        look: &Rc<Look>,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = |text: &'static str| {
            let left = px(tokens::SPACE_XS + look.width());
            let row = div().w_full().h(px(tokens::ROW_H)).flex().items_center().pl(left);
            row.text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint)).child(text)
        };
        match line {
            Line::Commit(at) => self.render_commit_row(read, at, None, look, t, window, cx),
            Line::Changes => self.render_changes_row(read, look, t, cx),
            Line::End if read.at_end() => {
                let most = format!("The list ends at {}", grouped(MOST));
                Tip::new("git-history-end", most, note(OLDER)).into_any_element()
            }
            Line::End => note("Loading\u{2026}").into_any_element(),
        }
    }

    /// The lanes of a row, on `ground`.
    fn lanes(row: Row, dot: Dot, look: &Rc<Look>, ground: gpui::Hsla) -> Div {
        let (look, width) = (look.clone(), look.width());
        let paint = move |bounds: Bounds<Pixels>, _: (), window: &mut Window, _: &mut gpui::App| {
            paint_row(&row, dot, &look, ground, bounds, window)
        };
        let drawn = canvas(|_, _, _| (), paint).size_full();
        div().flex_none().w(px(width)).h_full().child(drawn)
    }

    fn render_changes_row(
        &self,
        read: &Read,
        look: &Rc<Look>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self.here.as_ref().map_or_else(String::new, |here| {
            format!("{}{}", grouped(here.changes), if here.cut { "+" } else { "" })
        });
        let row = Graph::changes(read.refs.head);
        side(
            row_box("git-history-changes".into(), false, t)
                .child(Self::lanes(row, Dot::Changes, look, hsla(t.bg)))
                .child(cut_text("git-history-changes-name", "Uncommitted changes").flex_1())
                .child(end(count, t))
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(HistoryOut::Changes))),
        )
    }

    /// `words`: what the list is filtered by. Its rows have no lanes.
    #[allow(clippy::too_many_arguments)]
    fn render_commit_row(
        &self,
        read: &Read,
        at: usize,
        words: Option<&[String]>,
        look: &Rc<Look>,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (commit, row) = (&read.commits[at], &read.lanes.rows[at]);
        let id = commit.id;
        let picked = self.listed.pick.as_ref().is_some_and(|pick| pick.commit.id == id);
        let ground = hsla(if picked { t.bg_active } else { t.bg });
        let dot = if read.refs.head == Some(id) { Dot::Head } else { Dot::Commit };
        // The names stand out from the subject beside them, which is dim for a merge.
        let plain = hsla(if row.merge { t.text } else { t.text_dim });
        let colour = if row.colour == 0 { plain } else { look.colour(row.colour) };
        let width = f32::from(self.body_at.get().size.width);
        let lanes = match words {
            None => Self::lanes(row.clone(), dot, look, ground),
            Some(_) => div().flex_none().w(px(tokens::SPACE_SM)),
        };
        let room = (width - words.map_or(look.width(), |_| tokens::SPACE_SM)) * NAMES_SHARE;
        let elsewhere =
            words.and_then(|words| filter::elsewhere(words, commit, read.labels.get(&id)));
        let labels = read.labels.get(&id).filter(|_| elsewhere.is_none());
        let labels = labels.and_then(|labels| match labels.first() {
            _ if width >= NAMES_FROM => Some(render_labels(labels, room, colour, plain, t, window)),
            Some(here) if here.kind == LabelKind::Here => {
                Some(render_here(here, labels.len() - 1, room, t))
            }
            _ => None,
        });
        // What a merge says is mostly git's own.
        let ink = if row.merge { t.text_dim } else { t.text };
        let subject = div()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(hsla(ink))
            .map(|d| match words {
                None => d.child(SharedString::from(subject(commit))),
                Some(words) => d.child(filter::marked(subject(commit), words, ink, cx)),
            });
        let texts = div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .children(labels)
            .child(subject);
        // Why it is listed, where its subject does not say so.
        let texts = texts.children(elsewhere.zip(words).map(|(text, words)| {
            div()
                .flex_none()
                .max_w(px(width * 0.45))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(filter::marked(text, words, t.text_faint, cx))
        }));
        let this = cx.weak_entity();
        let tip = Tip::made(("git-commit-tip", at), texts, move |_, _, cx| {
            this.read_with(cx, |this, _| this.tip(at)).unwrap_or_default().into()
        });
        let menu = commit.clone();
        side(
            row_box(SharedString::from(format!("git-commit-{id}")), picked, t)
                .child(lanes)
                .child(tip.flex().flex_1().min_w(px(0.0)))
                .child(end(short_age(commit.when, epoch_now_ms()), t))
                .children(picked.then(|| probe(&self.pick_at)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.pick(at, Duration::ZERO, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        this.commit_menu(&menu, e.position, window, cx)
                    }),
                ),
        )
    }

    /// All there is to say of a commit in the list.
    fn tip(&self, at: usize) -> String {
        let Some((read, commit)) =
            self.listed.read.as_ref().and_then(|read| Some((read, read.commits.get(at)?)))
        else {
            return String::new();
        };
        let said = [Some(subject(commit)), read.names(commit.id), Some(who_and_when(commit))];
        let said = said.into_iter().flatten().chain([commit.id.to_string()]);
        said.collect::<Vec<_>>().join("\n")
    }

    /// The line between the list and the details, which moves both.
    fn render_divider(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        div()
            .relative()
            .flex_none()
            .h(px(9.0))
            .w_full()
            .flex()
            .items_center()
            .cursor_row_resize()
            .child(div().w_full().h(px(1.0)).bg(hsla(match self.dragging {
                true => t.text_faint,
                false => t.border,
            })))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.dragging = true;
                    cx.notify();
                }),
            )
            .debug_selector(|| "git-history-divider".into())
    }

    /// Follows the pointer anywhere in the window while the line is dragged.
    fn drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (this, body) = (cx.entity(), self.body_at.clone());
        let listen = move |_: Bounds<Pixels>, _: (), window: &mut Window, _: &mut gpui::App| {
            let ends = this.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                let (at, height) = (body.get(), f32::from(body.get().size.height));
                let least = (LEAST / height.max(1.0)).min(0.5);
                let share = f32::from(at.bottom() - e.position.y) / height.max(1.0);
                this.update(cx, |this, cx| {
                    this.share = share.clamp(least, 1.0 - least);
                    cx.notify();
                });
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                ends.update(cx, |this, cx| {
                    this.dragging = false;
                    cx.notify();
                });
            });
        };
        canvas(|_, _, _| (), listen).absolute().size_0()
    }
}

pub(super) fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Local => "Local branches",
        Scope::Here => "This branch",
        Scope::Everything => "Everything",
    }
}

/// `text` in the clipboard, said at the press.
pub(super) fn copy(text: String, window: &mut Window, cx: &mut gpui::App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    flash(window, cx, "Copied");
}

/// Asks git off the UI thread and goes on with the answer; why there is none is said at the press.
fn then(
    window: &mut Window,
    cx: &mut gpui::App,
    ask: impl FnOnce() -> Result<String, String> + Send + 'static,
    go_on: impl FnOnce(String, &mut Window, &mut gpui::App) + 'static,
) {
    let answer = cx.background_executor().spawn(async move { ask() });
    window
        .spawn(cx, async move |cx| {
            let answer = answer.await;
            let _ = cx.update(|window, cx| match answer {
                Ok(answer) => go_on(answer, window, cx),
                Err(why) => flash_refused(window, cx, why),
            });
        })
        .detach();
}

fn subject(commit: &Commit) -> String {
    match commit.subject.as_str() {
        "" => "(no message)".into(),
        subject => subject.into(),
    }
}

/// `Jane Doe · 24 Dec 2026, 14:05`.
fn who_and_when(commit: &Commit) -> String {
    let when = commit.when.saturating_mul(1000);
    format!("{} \u{b7} {}, {}", commit.author, date_label(when), clock_label(when))
}

/// How long ago it was, for the end of a row: "5 min", "2 h", "3 d", "4 mo".
fn short_age(when: i64, now_ms: u64) -> String {
    let when = u64::try_from(when).unwrap_or(0).saturating_mul(1000);
    // Written by a clock that runs ahead.
    let said = age(when, now_ms.max(when)).unwrap_or_default();
    if said == "just now" {
        return "now".into();
    }
    said.trim_end_matches(" ago").replace(" days", " d").replace(" day", " d")
}

/// How many of the names `widths` wide stand in `room`: the first, cut where it has to be, and each
/// other only whole. The rest is counted.
fn names_in(widths: &[f32], room: f32) -> usize {
    let mut taken = widths.first().copied().unwrap_or_default();
    let others = widths.iter().enumerate().skip(1);
    let fit = others.take_while(|&(at, width)| {
        taken += BETWEEN + width;
        let counted = if at + 1 < widths.len() { COUNTED } else { 0.0 };
        taken + counted <= room
    });
    widths.len().min(1) + fit.count()
}

/// How wide a name is drawn.
fn name_width(label: &Label, window: &Window) -> f32 {
    let mut font = gpui::font(trunkr_ui::ui_font());
    if label.kind == LabelKind::Here {
        font.weight = FontWeight::SEMIBOLD;
    }
    let text = SharedString::from(label.text.clone());
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(text, px(tokens::UI_FONT_XS), &[run], None);
    f32::from(line.width)
}

/// The names at a commit in `room`, and how many more there are. Its branches are in `colour`, its
/// line's.
fn render_labels(
    labels: &[Label],
    room: f32,
    colour: gpui::Hsla,
    plain: gpui::Hsla,
    t: &ChromeTheme,
    window: &Window,
) -> Div {
    let widths: Vec<f32> = labels.iter().map(|label| name_width(label, window)).collect();
    let (shown, more) = labels.split_at(names_in(&widths, room));
    let label = |at: usize| {
        let label = &shown[at];
        let short = label.kind == LabelKind::Remote && !label.text.contains('/');
        div()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            // Only a lone one is cut.
            .when(shown.len() > 1, |d| d.flex_none())
            .text_color(match label.kind {
                LabelKind::Here | LabelKind::Branch => colour,
                LabelKind::Remote if short => hsla(t.text_dim),
                LabelKind::Remote | LabelKind::Tag => plain,
            })
            .when(label.kind == LabelKind::Here, |d| {
                d.font_weight(FontWeight::SEMIBOLD).text_color(hsla(t.text))
            })
            .child(SharedString::from(label.text.clone()))
    };
    let faint = || div().flex_none().text_color(hsla(t.text_faint));
    let mut row = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .max_w(px(room))
        .overflow_hidden()
        .text_size(px(tokens::UI_FONT_XS));
    for at in 0..shown.len() {
        if at > 0 {
            row = row.child(faint().child("\u{b7}"));
        }
        row = row.child(label(at));
    }
    row.when(!more.is_empty(), |d| d.child(faint().child(format!("+{}", more.len()))))
}

/// Where one is, in a narrow list: the name in a chip, and how many more there are at the commit.
fn render_here(here: &Label, more: usize, room: f32, t: &ChromeTheme) -> Div {
    let chip = div()
        .debug_selector(|| "git-history-here".into())
        .min_w(px(0.0))
        .px(px(6.0))
        .rounded(rpx(tokens::RADIUS_XS))
        .bg(hsla(t.text.with_alpha(0.1)))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(SharedString::from(here.text.clone()));
    let faint = || div().flex_none().text_color(hsla(t.text_faint));
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .max_w(px(room))
        .text_size(px(tokens::UI_FONT_XS))
        .child(chip)
        .when(more > 0, |d| d.child(faint().child(format!("+{more}"))))
}

/// The box of a row.
fn row_box(id: SharedString, on: bool, t: &ChromeTheme) -> gpui::Stateful<Div> {
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .relative()
        .flex()
        .items_center()
        .h(px(tokens::ROW_H))
        .pr(px(tokens::SPACE_SM))
        .rounded(rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .map(|d| match on {
            true => d.bg(hsla(t.bg_active)),
            false => d.hover(|s| s.bg(hsla(t.hover))),
        })
}

/// The room at the sides is a part of the row, so the list scrolls from edge to edge.
fn side(row: impl IntoElement) -> AnyElement {
    div().w_full().px(px(tokens::SPACE_XS)).child(row).into_any_element()
}

/// What stands at the end of a row.
fn end(text: String, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .pl(px(tokens::SPACE_SM))
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .child(text)
}

impl Render for History {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let details = self.listed.pick.as_ref().map(|pick| self.render_details(pick, &t, cx));
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::row_up))
            .on_action(cx.listener(Self::row_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::first_row))
            .on_action(cx.listener(Self::last_row))
            .on_action(cx.listener(Self::open_first))
            .on_action(cx.listener(Self::leave))
            .on_action(
                cx.listener(|this, _: &crate::finder::Find, window, cx| {
                    this.open_filter(window, cx)
                }),
            )
            .on_key_down(cx.listener(Self::menu_key))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_scope(&t, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(probe(&self.body_at))
                    .child(self.render_list(&t, cx))
                    .children(details),
            )
            .children(self.dragging.then(|| self.drag(cx)))
    }
}

#[cfg(test)]
impl History {
    /// The list's rows: the uncommitted changes by their number, a commit by its names and subject.
    pub(crate) fn says(&self) -> Vec<String> {
        let Some(read) = &self.listed.read else {
            return vec![self.listed.failed.clone().unwrap_or_else(|| "Reading".into())];
        };
        let line = |row: usize| match read.line(row) {
            Line::Changes => {
                format!("Changes {}", self.here.as_ref().map_or(0, |here| here.changes))
            }
            Line::End => "End".into(),
            Line::Commit(at) => {
                let commit = &read.commits[at];
                let names = read.labels.get(&commit.id).map(|labels| {
                    let names: Vec<_> = labels.iter().map(|label| label.text.as_str()).collect();
                    format!("[{}] ", names.join(" "))
                });
                names.unwrap_or_default() + &commit.subject
            }
        };
        match self.found() {
            Some(found) => found.iter().map(|at| line(at + read.above())).collect(),
            None => (0..read.count()).map(line).collect(),
        }
    }

    /// The picked commit: its message and its files.
    pub(crate) fn picked_says(&self) -> Option<(String, Vec<String>)> {
        let found = self.listed.pick.as_ref()?.found.as_ref()?;
        let files = found.picked.files.iter();
        let files = files.map(|file| format!("{} {}", file.entry.index, file.entry.path));
        Some((found.message.clone(), files.collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: usize) -> Oid {
        Oid::parse(&format!("{n:040x}")).unwrap()
    }

    /// The commits `ids`, each the parent of the one above.
    fn commits(ids: Range<usize>) -> Vec<Commit> {
        let commit = |n: usize| Commit {
            id: oid(n),
            parents: vec![oid(n + 1)],
            author: "t".into(),
            when: 1,
            subject: n.to_string(),
        };
        ids.map(commit).collect()
    }

    fn read(ids: Range<usize>, changes: bool, more: bool) -> Read {
        let commits = commits(ids);
        let head = commits.first().map(|commit| commit.id);
        let mut refs = Refs::default();
        refs.head = head;
        Read {
            stamp: 0,
            refs,
            scope: Scope::Local,
            tips: head.into_iter().collect(),
            labels: HashMap::new(),
            remotes: Vec::new(),
            by_date: false,
            lanes: Lanes::new(head, changes, &commits),
            commits,
            more,
        }
    }

    #[test]
    fn the_rows_are_the_changes_the_commits_and_an_end() {
        let list = read(5..8, true, true);
        let lines: Vec<Line> = (0..list.count()).map(|row| list.line(row)).collect();
        let commits = [Line::Commit(0), Line::Commit(1), Line::Commit(2)];
        assert_eq!(lines, [&[Line::Changes], &commits[..], &[Line::End]].concat());
        assert_eq!((list.row_of(oid(6)), list.row_of(oid(9))), (Some(2), None));
        assert_eq!(read(5..8, false, false).count(), 3);
    }

    #[test]
    fn a_page_goes_below_and_one_from_the_top_replaces_all() {
        let mut list = read(0..3, false, true);
        let part = Part { skip: 3, count: 3, by_date: false };
        list.take(Page { part, commits: commits(3..6), more: true });
        assert_eq!((list.commits.len(), list.lanes.rows.len()), (6, 6));
        assert_eq!(list.lanes.places[&oid(5)], 5);
        // One that was asked for before that is dropped.
        list.take(Page { part, commits: commits(3..6), more: true });
        assert_eq!(list.commits.len(), 6);
        let part = Part { skip: 0, count: 9, by_date: true };
        list.take(Page { part, commits: commits(0..9), more: false });
        assert_eq!((list.commits.len(), list.by_date, list.more), (9, true, false));
        assert_eq!(list.lanes.rows.len(), 9);
    }

    /// New commits come in above while somebody reads further down: the rows in view stay. At the
    /// top they show.
    #[test]
    fn the_rows_in_view_stay_when_new_ones_come() {
        let mut listed = Listed::default();
        listed.replace(read(10..100, false, false));
        let list = listed.scroll.0.borrow().base_handle.clone();
        listed.replace(read(8..100, true, false));
        assert_eq!(f32::from(list.offset().y), 0.0);
        list.set_offset(point(px(0.0), px(-20.5 * tokens::ROW_H)));
        listed.replace(read(5..100, false, false));
        // Three more commits, and the row of the changes is gone.
        assert_eq!(f32::from(list.offset().y), -22.5 * tokens::ROW_H);
        // The commit at the top was rewritten: the place stays.
        listed.replace(read(200..300, false, false));
        assert_eq!(f32::from(list.offset().y), -22.5 * tokens::ROW_H);
    }

    #[test]
    fn a_picked_commit_that_was_rewritten_is_no_longer_picked() {
        let pick = |id: usize| Pick {
            commit: commits(id..id + 1).remove(0),
            found: None,
            failed: None,
            slow: false,
            opens: false,
            files: UniformListScrollHandle::new(),
        };
        let mut listed = Listed { pick: Some(pick(4)), ..Listed::default() };
        listed.replace(read(3..9, false, false));
        assert!(listed.pick.is_some());
        listed.replace(read(6..9, false, true));
        assert!(listed.pick.is_some(), "it may stand further down");
        listed.replace(read(6..9, false, false));
        assert!(listed.pick.is_none());
    }

    /// A second name is whole or one of those that are counted, never a lone "…".
    #[test]
    fn a_row_names_what_fits_and_counts_the_rest() {
        assert_eq!(names_in(&[], 100.0), 0);
        assert_eq!(names_in(&[200.0], 100.0), 1, "the first is cut");
        assert_eq!(names_in(&[60.0, 80.0, 10.0], 100.0), 1);
        assert_eq!(names_in(&[40.0, 40.0], 100.0), 2);
        assert_eq!(names_in(&[40.0, 40.0, 40.0], 100.0), 1, "no room for the number");
        assert_eq!(names_in(&[40.0, 40.0, 40.0], 120.0), 2);
    }

    #[test]
    fn an_age_is_short() {
        let now = 1_800_000_000_000;
        let ago = |seconds: i64| short_age(1_800_000_000 - seconds, now);
        let said = [30, 300, 7_200, 86_400, 3 * 86_400, 20 * 86_400, 100 * 86_400].map(ago);
        assert_eq!(said, ["now", "5 min", "2 h", "1 d", "3 d", "2 wk", "3 mo"]);
        assert_eq!((ago(-500), short_age(0, now)), ("now".into(), String::new()));
    }
}
