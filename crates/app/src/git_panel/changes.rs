//! The files that differ from the last commit, in their groups, and the commit made of them. What a
//! press stands for is worked out apart from the drawing: the rows, the letters, the button. A row's
//! file shows as a diff ([`super::diff`]) or, with Ctrl, in Files.

use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Focusable, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, Pixels, Point, ScrollStrategy, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{
    Changes, Conflict, Entry, EntryKind, Lines, MAX_ROWS, NO_IDENTITY, say_left,
};
use trunkr_git::operation::Kind;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, NOT_ON_A_SERVER, RepoAt};
use trunkr_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Pressed, RowKey, Size, Tip, UniformScroll, agree,
    flash, flash_by, flash_refused, hsla, open_menu, pressable, rpx,
};

use super::diff::{Place, Subject};
use super::discard::why_not_discard;
use super::operation::conflict_text;
use super::read::native;
use super::{Commit, GitPanel, Job, MESSAGE, NOT_READ, Open, Part, Shows, keeps_keys, middle};
use crate::icons;
use crate::workspace::onboarding::probe;
use crate::workspace::{BUTTON, ROW, git_on, nav_button, row_button, swap};

/// The changes in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Conflicts,
    Staged,
    Changes,
}

impl Group {
    fn label(self) -> &'static str {
        match self {
            Group::Conflicts => "Conflicts",
            Group::Staged => "Staged",
            Group::Changes => "Changes",
        }
    }

    fn holds(self, entry: &Entry) -> bool {
        match self {
            Group::Conflicts => entry.conflict.is_some(),
            Group::Staged => entry.is_staged(),
            Group::Changes => entry.is_unstaged(),
        }
    }
}

/// A row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    /// A group's name and how many files it has.
    Head(Group, usize),
    /// A file, by its place among the entries. One can be in two groups.
    File(Group, usize),
}

/// The list: each group by path. No heading for an empty one.
pub(super) fn rows(changes: &Changes) -> Vec<Row> {
    let mut rows = Vec::new();
    for group in [Group::Conflicts, Group::Staged, Group::Changes] {
        let all = changes.entries.iter().enumerate();
        let mut files: Vec<usize> =
            all.filter(|(_, entry)| group.holds(entry)).map(|(at, _)| at).collect();
        if files.is_empty() {
            continue;
        }
        files.sort_by_cached_key(|&at| key(&changes.entries[at].path));
        rows.push(Row::Head(group, files.len()));
        rows.extend(files.into_iter().map(|at| Row::File(group, at)));
    }
    rows
}

/// What a commit now takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    Staged,
    /// Nothing is staged: every file on screen.
    All,
    Merge,
    Amend,
}

/// The commit button.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Next {
    pub(super) how: How,
    pub(super) label: String,
    /// Why it cannot be pressed.
    pub(super) why_not: Option<&'static str>,
}

/// What the button does, and whether it can: the one answer for the button, the key and the tests.
pub(super) fn next_commit(
    changes: &Changes,
    operation: Option<Kind>,
    amend: bool,
    written: bool,
) -> Next {
    let count = |group: Group| changes.entries.iter().filter(|entry| group.holds(entry)).count();
    let (staged, unstaged) = (count(Group::Staged), count(Group::Changes));
    let files = |n: usize| {
        if n == 1 { "Commit 1 file".into() } else { format!("Commit {} files", grouped(n)) }
    };
    let (how, label) = match () {
        _ if amend => (How::Amend, "Amend".to_owned()),
        _ if operation == Some(Kind::Merge) => (How::Merge, "Commit merge".to_owned()),
        _ if staged > 0 => (How::Staged, files(staged)),
        _ if unstaged > 0 => (How::All, files(unstaged)),
        _ => (How::All, "Commit".to_owned()),
    };
    let why_not = match operation {
        Some(open) if open != Kind::Merge => Some(open.finish_first()),
        _ if count(Group::Conflicts) > 0 => Some("Resolve the conflicts first"),
        _ if how == How::All && unstaged == 0 => Some("Nothing to commit"),
        _ if how == How::All && changes.cut => Some("Too many changes for one step. Stage some"),
        _ if !written => Some(NO_MESSAGE),
        _ => None,
    };
    Next { how, label, why_not }
}

/// What a commit lacks while nothing is written: the one reason the field above the button ends.
const NO_MESSAGE: &str = "Write a message first";

/// The letter of `entry` in `group`, and the word for it. A new file has the same one before the
/// commit and in it.
fn letter(entry: &Entry, group: Group) -> (char, &'static str) {
    let letter = match group {
        Group::Conflicts => return ('!', "Conflict"),
        Group::Staged => entry.index,
        Group::Changes => entry.tree,
    };
    match letter {
        '?' if entry.kind == EntryKind::Folder => ('N', "New folder"),
        '?' | 'A' | 'C' => ('N', "New file"),
        'D' => ('D', "Deleted"),
        'R' => ('R', "Renamed"),
        'T' => ('T', "Type changed"),
        _ => ('M', "Changed"),
    }
}

fn letter_colour(letter: char, t: &ChromeTheme) -> Rgba {
    match letter {
        'N' => t.added,
        'D' | '!' => t.danger,
        _ => t.warning,
    }
}

/// A path as its name and the folder it is in. A folder keeps the `/` at its end.
pub(super) fn split(path: &str) -> (&str, &str) {
    let end = path.trim_end_matches('/').len();
    let at = path[..end].rfind('/').map_or(0, |at| at + 1);
    (&path[at..], path[..at].trim_end_matches('/'))
}

/// "1,234".
pub(super) fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut said = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            said.push(',');
        }
        said.push(digit);
    }
    said
}

/// Rows to stage, or to take back, as they were on screen.
pub(super) struct Step {
    stage: bool,
    rows: Vec<Entry>,
}

/// What was pressed while something else ran there.
pub(super) enum Later {
    Step(Step),
    Discard(Vec<Entry>),
    /// Brings back what the discard `id` took, whose first file was `first`.
    Undo {
        id: String,
        first: String,
    },
    Do(Do),
}

/// What Commit was pressed on. That is what goes into the commit, whatever an agent does before it is
/// made: git gets it to compare.
#[derive(Clone)]
pub(super) struct ToCommit {
    how: How,
    shown: Arc<Changes>,
    text: String,
}

/// Any other step, for the checkout it was pressed in.
type Do = Box<dyn FnOnce(&mut GitPanel, RepoAt, &mut Window, &mut Context<GitPanel>)>;

/// The files as the list has them, each with its row.
fn files(open: &Open) -> Vec<(usize, Group, &Entry)> {
    let file = |(row, is): (usize, &Row)| match *is {
        Row::File(group, at) => Some((row, group, open.changes.entries.get(at)?)),
        Row::Head(..) => None,
    };
    open.rows.iter().enumerate().filter_map(file).collect()
}

/// The files of `group` a diff can be shown of, in the order of the list.
fn with_diff(open: &Open, group: Group) -> impl Iterator<Item = &Entry> {
    let file = move |row: &Row| match *row {
        Row::File(of, at) if of == group => open.changes.entries.get(at),
        _ => None,
    };
    open.rows.iter().filter_map(file).filter(|entry| why_no_diff(entry).is_none())
}

/// Where the file at `path` stands among them, and its row while it is listed.
pub(super) fn find<'a>(open: &'a Open, group: Group, path: &str) -> (Place, Option<&'a Entry>) {
    let mut place = Place::default();
    let (own, mut found) = (key(path), None);
    for entry in with_diff(open, group) {
        if entry.path == path {
            found = Some(entry);
        } else if key(&entry.path) < own {
            place.index += 1;
        }
        place.count += 1;
    }
    place.listed = found.is_some();
    (place, found)
}

/// What a group is sorted by.
fn key(path: &str) -> (String, String) {
    (path.to_lowercase(), path.to_owned())
}

pub(super) const NO_NAME: &str = "This name is not valid text";

impl GitPanel {
    /// A press on + or −.
    pub(super) fn step(
        &mut self,
        stage: bool,
        rows: Vec<Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open() else { return };
        self.start(open.at.clone(), Later::Step(Step { stage, rows }), window, cx);
    }

    /// Does what was pressed in the checkout `at`. While something runs there it waits for that.
    pub(super) fn start(
        &mut self,
        at: RepoAt,
        press: Later,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_at(&at) {
            self.problem.clear();
        }
        match self.busy.get_mut(&at.key()) {
            Some(busy) => busy.waits.push_back(press),
            None => self.run_press(at, press, window, cx),
        }
        cx.notify();
    }

    pub(super) fn run_press(
        &mut self,
        at: RepoAt,
        press: Later,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match press {
            Later::Step(step) => self.run_step(at, step, window, cx),
            Later::Discard(rows) => self.run_discard(at, rows, window, cx),
            Later::Undo { id, first } => self.run_undo(at, id, first, window, cx),
            Later::Do(go) => go(self, at, window, cx),
        }
    }

    fn run_step(&mut self, at: RepoAt, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let Step { stage, rows } = step;
        let watch = Watch::default();
        let says = if stage { "Staging\u{2026}" } else { "Unstaging\u{2026}" };
        // Quick, but for a folder with a hundred thousand files in it.
        let job = Job::watched(Shows::Late, says, &watch);
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| match stage {
            true => git.stage(at, &rows, &watch),
            false => git.unstage(at, &rows, &watch),
        };
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            let why = match done {
                Ok(left) => say_left(&left),
                Err(why) => Some(why),
            };
            if let Some(why) = why {
                this.failed(if stage { "Stage" } else { "Unstage" }, why, here, window, cx);
            }
        });
    }

    /// The rows of `group`, for its "all" buttons.
    fn all(&self, group: Group) -> Vec<Entry> {
        let entries = self.open().map(|open| open.changes.entries.iter());
        entries.into_iter().flatten().filter(|entry| group.holds(entry)).cloned().collect()
    }

    fn next(&self, open: &Open) -> Next {
        let draft = self.drafts.get(&open.at.key());
        let written = draft.is_some_and(|draft| !draft.text.trim().is_empty());
        let amend = draft.is_some_and(|draft| draft.amend.is_some());
        next_commit(&open.changes, open.operation.as_ref().map(|open| open.kind), amend, written)
    }

    /// The button and Ctrl+Enter.
    pub(super) fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let next = self.next(open);
        let why_not = match next.why_not {
            None if self.job().is_some() || self.read_to != self.writes => Some(NOT_READ),
            why_not => why_not,
        };
        if let Some(why) = why_not {
            return flash_by(window, cx, self.commit_at.get(), Err::<&str, _>(why));
        }
        let (at, shown) = (open.at.clone(), open.changes.clone());
        let Some(text) = self.draft().map(|draft| draft.text.clone()) else { return };
        self.problem.clear();
        self.run_commit(at, ToCommit { how: next.how, shown, text }, window, cx);
    }

    /// Commits `what` in the checkout `at`. Where git knows nobody it asks who that is, and comes
    /// back with the same.
    pub(super) fn run_commit(
        &mut self,
        at: RepoAt,
        what: ToCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let watch = Watch::default();
        let (key, asked, how) = (at.key(), at.clone(), what.how);
        let says = if how == How::Amend { "Amending\u{2026}" } else { "Committing\u{2026}" };
        let job = Job::watched(Shows::Commit, says, &watch);
        let pressed = what.clone();
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| {
            let ToCommit { how, shown, text } = &pressed;
            match how {
                How::All => git.commit_all(at, text, shown, &watch).map(|done| done.left),
                How::Staged | How::Merge | How::Amend => {
                    let amend = *how == How::Amend;
                    git.commit(at, text, shown, amend, &watch).map(|_| Vec::new())
                }
            }
        };
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            let left = match done {
                Ok(left) => left,
                Err(why) if here && why == NO_IDENTITY => {
                    return this.ask_identity(asked, what, window, cx);
                }
                Err(why) => return this.failed("Commit", why, here, window, cx),
            };
            // What was typed meanwhile is the next one's.
            let draft = this.drafts.entry(key).or_default();
            draft.amend = None;
            draft.filled = None;
            if draft.text == what.text {
                draft.text.clear();
            }
            if here {
                this.committed = true;
                this.show_draft(cx);
                let said = if how == How::Amend { "Amended" } else { "Committed" };
                this.say_in_place(said, cx);
            }
            if let Some(why) = say_left(&left) {
                this.failed("Commit", why, here, window, cx);
            }
        });
    }

    /// "Amend last commit": the next commit takes the place of the last one, which has its message
    /// in the field until then.
    pub(super) fn start_amend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let (at, head) = (open.at.clone(), open.changes.status.oid.clone());
        let pushed = open.standing.is_pushed();
        if !pushed {
            return self.fill_amend(at, head, window, cx);
        }
        let this = cx.weak_entity();
        let (title, body) = ("Amend a pushed commit?", "The next push has to overwrite it.");
        agree(window, cx, title, body, "Amend", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |this, cx| this.fill_amend(at, head, window, cx));
            }
        });
    }

    fn fill_amend(
        &mut self,
        at: RepoAt,
        head: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (git, on) = (git_on(&at.disk, cx), at.clone());
        let message = cx.background_executor().spawn(async move { git.last_message(&on) });
        cx.spawn_in(window, async move |this, cx| {
            let message = message.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let still =
                    |open: &Open| open.at.key() == at.key() && open.changes.status.oid == head;
                // Another checkout was chosen, or an agent committed.
                if !this.open().is_some_and(still) {
                    return;
                }
                let message = match message {
                    Ok(message) => message,
                    Err(why) => return this.failed("Amend", why, true, window, cx),
                };
                let draft = this.drafts.entry(at.key()).or_default();
                draft.amend = Some(head);
                if draft.text.trim().is_empty() {
                    draft.text = message.clone();
                    draft.filled = Some(message);
                }
                this.wants_keys = true;
                this.show_draft(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_amend(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.key() else { return };
        if let Some(draft) = self.drafts.get_mut(&key) {
            draft.amend = None;
            draft.unfill();
        }
        self.show_draft(cx);
        cx.notify();
    }

    /// The keyboard in the message, for Ctrl+K's Commit: once there is something to commit, as far as
    /// a look right now says.
    pub fn write_message(&mut self, cx: &mut Context<Self>) {
        self.show_part(Part::Changes, cx);
        self.wants_keys = true;
        self.look_again(cx);
        cx.notify();
    }

    /// The message and the button under it.
    pub(super) fn render_commit(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let (next, amend) = (self.next(open), self.draft().is_some_and(|d| d.amend.is_some()));
        let running = self.job().filter(|job| job.shows == Shows::Commit);
        let label = running.map_or(next.label, |job| job.says.to_owned());
        let watch = running.and_then(|job| job.watch.clone());
        let ready = running.is_none() && next.why_not.is_none();
        let button = Button::new("git-commit", label)
            // The accent only once it can be pressed: a faded one can not be read in the dark.
            .variant(if ready { ButtonVariant::Primary } else { ButtonVariant::Standard })
            .size(Size::Compact)
            .busy(running.is_some())
            .disabled(!ready)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.commit(window, cx)));
        // An amend may change the message alone, which is not to come as a surprise.
        let staged = open.changes.status.staged > 0;
        let alone = next.how == How::Amend && !staged && !open.is_clean();
        let why = next.why_not.or(alone.then_some("Nothing is staged. Only the message changes"));
        let why = why.filter(|_| running.is_none());
        let button = match why {
            Some(why) => Tip::new("git-commit-tip", why, button).into_any_element(),
            None if ready => {
                let key = if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" };
                Tip::new("git-commit-tip", key, button).into_any_element()
            }
            None => button.into_any_element(),
        };
        // A press on the grey button leads to what it waits for.
        let write = cx.listener(|this, _: &ClickEvent, window, cx| {
            window.focus(&this.message.focus_handle(cx), cx);
        });
        let button = div()
            .id("git-commit-why")
            .when(why == Some(NO_MESSAGE), |d| d.on_click(write))
            .child(button);
        let beside = |id: &'static str| {
            Button::new(id, "Cancel").variant(ButtonVariant::Ghost).size(Size::Compact)
        };
        let cancel = match watch {
            Some(watch) => {
                Some(beside("git-commit-cancel").on_press(move |_, _, _| watch.cancel()))
            }
            None if amend => Some(
                beside("git-amend-cancel")
                    .on_press(cx.listener(|this, _: &Pressed, _, cx| this.stop_amend(cx))),
            ),
            None => None,
        };
        let message = div()
            .key_context(MESSAGE)
            .on_action(cx.listener(|this, _: &Commit, window, cx| this.commit(window, cx)))
            .debug_selector(|| "git-message".into())
            .child(self.message.clone());
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(tokens::SPACE_SM))
            .px(px(tokens::SPACE_MD))
            .pb(px(tokens::SPACE_XS))
            .when(open.is_clean(), |d| d.pb(px(tokens::SPACE_SM)))
            .text_color(hsla(t.text))
            .child(message)
            .child(
                keeps_keys(div())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .child(button)
                    .children(cancel)
                    // What comes after the commit, and first once there is none to make.
                    .children(self.render_next(open, !ready && open.is_clean(), cx))
                    .children(self.render_said(t).map(|said| said.pl(px(tokens::SPACE_XS))))
                    .relative()
                    .child(probe(&self.commit_at)),
            )
    }

    /// The list, or that there is nothing in it.
    pub(super) fn render_changes(
        &self,
        open: &Open,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if open.is_clean() {
            let line = div().text_color(hsla(t.text_faint)).child("No changes");
            return middle().child(line).into_any_element();
        }
        let cut = open.changes.cut.then(|| {
            let line = format!("Showing {} changes", grouped(open.changes.entries.len()));
            div()
                .flex_none()
                .px(px(tokens::SPACE_MD))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(Tip::new("git-cut", format!("The list ends at {MAX_ROWS}"), line))
        });
        let rows = cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
            let t = *trunkr_ui::chrome(cx);
            let Some(open) = this.open() else { return Vec::new() };
            let keys = this.keys.show(window).then(|| this.keys_at(&files(open))).flatten();
            let rows = open.rows.get(range.clone()).unwrap_or_default();
            range
                .zip(rows)
                .map(|(at, row)| {
                    let ring = (keys == Some(at)).then(|| this.keys.ring(at, &t));
                    this.render_row(open, *row, ring, &t, cx)
                })
                .collect()
        });
        let list = UniformScroll::new("git-changes", &self.list, open.rows.len(), rows);
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .pb(px(tokens::SPACE_XS))
            .children(cut)
            .child(div().flex_1().min_h(px(0.0)).child(list))
            .into_any_element()
    }

    fn render_row(
        &self,
        open: &Open,
        row: Row,
        ring: Option<Div>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The room at the sides is a part of the row, so the list scrolls from edge to edge.
        let side = |row: AnyElement| div().w_full().px(px(tokens::SPACE_XS)).child(row);
        match row {
            Row::Head(group, count) => side(self.render_head(open, group, count, t, cx)),
            Row::File(group, at) => match open.changes.entries.get(at) {
                Some(entry) => side(self.render_file(open, group, entry, ring, t, cx)),
                None => div(),
            },
        }
        .into_any_element()
    }

    fn render_head(
        &self,
        open: &Open,
        group: Group,
        count: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // `why_not` is the hover of a button that cannot do it, whose press says the same.
        let button = |id: &str, glyph, tip: &'static str, why_not: Option<&'static str>| {
            let id = format!("{id}-{}", group.label());
            let (selector, tip_id) = (id.clone(), SharedString::from(format!("{id}-tip")));
            let key = SharedString::from(id);
            let button = nav_button(key.clone(), glyph, t)
                .when(why_not.is_some(), |d| d.opacity(0.45))
                .debug_selector(move || selector.clone());
            move |press: PressAll, cx: &mut Context<Self>| {
                let press = cx.listener(move |this, _: &Pressed, window, cx| {
                    let rows = this.all(group);
                    press(this, rows, window, cx)
                });
                let button = pressable(key, button, tokens::RADIUS_SM, press);
                Tip::new(tip_id, why_not.unwrap_or(tip), button)
            }
        };
        let (glyph, tip) = match group {
            Group::Staged => (icons::MINUS, "Unstage all"),
            Group::Conflicts | Group::Changes => (icons::PLUS, "Stage all"),
        };
        let whole = group != Group::Conflicts && !open.changes.cut;
        let discard = (whole && group == Group::Changes).then(|| {
            let why_not = (open.at.disk != Disk::Here).then_some(NOT_ON_A_SERVER);
            let button = button("git-discard-all", icons::DISCARD, "Discard all\u{2026}", why_not);
            button(Self::ask_discard, cx)
        });
        let all = whole.then(|| {
            let press: PressAll = match group {
                Group::Changes => |this, rows, window, cx| this.step(true, rows, window, cx),
                _ => |this, rows, window, cx| this.step(false, rows, window, cx),
            };
            button("git-all", glyph, tip, None)(press, cx)
        });
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(tokens::SIDE_ROW_H))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(group.label())
            .child(div().text_color(hsla(t.text_faint)).child(grouped(count)))
            .child(div().flex_1())
            .child(div().flex().children(discard).children(all))
            .into_any_element()
    }

    fn render_file(
        &self,
        open: &Open,
        group: Group,
        entry: &Entry,
        ring: Option<Div>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id =
            |what: &str| SharedString::from(format!("git-{what}-{}-{}", group.label(), entry.path));
        let end = match entry.conflict {
            Some(conflict) => {
                let during = open.operation.as_ref().map(|open| open.kind);
                div().text_color(hsla(t.text_dim)).child(conflict_text(conflict, during))
            }
            None => {
                let counts = if group == Group::Staged {
                    &open.counts.staged
                } else {
                    &open.counts.unstaged
                };
                lines(counts.get(&entry.path).copied(), t)
            }
        };
        let end = end.whitespace_nowrap().text_size(px(tokens::UI_FONT_SM));
        let end = match group {
            Group::Conflicts => {
                let resolve = self.resolve_button(id("resolve"), entry, cx);
                swap(RESOLVE, div().px(px(tokens::SPACE_XS)).child(end), resolve)
            }
            Group::Staged => swap(BUTTON, end, self.step_button(id("step"), group, entry, t, cx)),
            Group::Changes => {
                let discard = self.discard_button(id("discard"), entry, t, cx);
                let stage = self.step_button(id("step"), group, entry, t, cx);
                swap(BUTTON * 2.0, end, div().flex().child(discard).child(stage))
            }
        };
        let (menu, click) = (entry.clone(), entry.clone());
        let shown = self.doc.read(cx).shows(&open.at, group, &entry.path);
        div()
            .id(id("row"))
            .debug_selector({
                let id = id("row");
                move || id.to_string()
            })
            .group(ROW)
            .relative()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::SIDE_ROW_H))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_XS))
            .rounded(rpx(tokens::RADIUS_SM))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_MD))
            .when(shown, |d| d.bg(hsla(t.bg_active)))
            .hover(|s| s.bg(hsla(if shown { t.hover_on(t.bg_active) } else { t.hover })))
            .child(letter_mark(id("letter"), entry, group, t))
            .child(name(id("name"), entry, t))
            .child(end)
            .children(ring)
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                // The first press of two has opened the diff.
                if e.modifiers().secondary() || e.click_count() > 1 {
                    this.open_file(&click, window, cx)
                } else {
                    this.open_diff(group, &click, window, cx)
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.file_menu(group, menu.clone(), e.position, window, cx)
                }),
            )
            .into_any_element()
    }

    /// + or − at the end of a row.
    fn step_button(
        &self,
        id: SharedString,
        group: Group,
        entry: &Entry,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let stage = group == Group::Changes;
        let glyph = if stage { icons::PLUS } else { icons::MINUS };
        let selector = id.clone();
        let (row, named) = (entry.clone(), entry.has_valid_name());
        let button = row_button(id.clone(), glyph, t)
            .debug_selector(move || selector.to_string())
            .when(!named, |d| d.opacity(0.45))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                if named {
                    this.step(stage, vec![row.clone()], window, cx);
                } else {
                    flash_refused(window, cx, NO_NAME);
                }
            }));
        let tip = if stage { "Stage" } else { "Unstage" };
        Tip::new(SharedString::from(format!("{id}-tip")), if named { tip } else { NO_NAME }, button)
    }

    /// ↶ before the + of a row.
    fn discard_button(
        &self,
        id: SharedString,
        entry: &Entry,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Tip {
        let (selector, row, why) =
            (id.clone(), entry.clone(), self.checkout().and_then(|at| why_not_discard(entry, at)));
        let button = row_button(id.clone(), icons::DISCARD, t)
            .debug_selector(move || selector.to_string())
            .when(why.is_some(), |d| d.opacity(0.45))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.ask_discard(vec![row.clone()], window, cx);
            }));
        let tip = why.unwrap_or("Discard\u{2026}");
        Tip::new(SharedString::from(format!("{id}-tip")), tip, button)
    }

    fn file_menu(
        &mut self,
        group: Group,
        entry: Entry,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(checkout) = self.checkout().cloned() else { return };
        let this = cx.weak_entity();
        let bad_name = (!entry.has_valid_name()).then_some(NO_NAME);
        let item = |label: &'static str, why_not: Option<&'static str>, press: PressRow| {
            let (this, at, entry) = (this.clone(), checkout.clone(), entry.clone());
            let item = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.still_at(&at, window, cx) {
                        press(this, group, &entry, window, cx)
                    }
                });
            });
            match why_not {
                Some(why) => item.disabled().tip(why),
                None => item,
            }
        };
        let mut items = Vec::new();
        if group == Group::Conflicts {
            items = self.conflict_items(&entry, cx);
            items.push(MenuItem::Separator);
        } else {
            items.push(item("Open diff", why_no_diff(&entry), Self::open_diff));
        }
        items.push(item("Open file", why_not_open(&entry, group), |this, _, entry, window, cx| {
            this.open_file(entry, window, cx)
        }));
        match group {
            Group::Conflicts => {}
            Group::Staged => items.push(item("Unstage", bad_name, |this, _, entry, window, cx| {
                this.step(false, vec![entry.clone()], window, cx)
            })),
            Group::Changes => {
                items.push(item("Stage", bad_name, |this, _, entry, window, cx| {
                    this.step(true, vec![entry.clone()], window, cx)
                }));
                let why_not = why_not_discard(&entry, &checkout);
                items.push(item("Discard\u{2026}", why_not, |this, _, entry, window, cx| {
                    this.ask_discard(vec![entry.clone()], window, cx)
                }));
            }
        }
        let path = format!("{}/{}", checkout.root.trim_end_matches('/'), entry.path);
        let path = native(&path);
        let copy = MenuItem::item("Copy path", move |window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
            flash(window, cx, "Copied");
        });
        items.push(MenuItem::Separator);
        items.push(match bad_name {
            Some(why) => copy.disabled().tip(why),
            None => copy,
        });
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    /// The row the keys are at, of the files `files`.
    fn keys_at(&self, files: &[(usize, Group, &Entry)]) -> Option<usize> {
        let is = |row: &(usize, Group, &Entry), mark: &(Group, String)| {
            row.1 == mark.0 && row.2.path == mark.1
        };
        Some(files[self.keys.place(files, is)?].0)
    }

    /// The keys of the list, while the tab itself has the keyboard: Enter opens the diff, and the
    /// menu key has the rest.
    pub(super) fn list_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.part != Part::Changes || !self.keys.focus.is_focused(window) {
            return;
        }
        let (Some(key), Some(open)) = (RowKey::of(&e.keystroke), self.open()) else { return };
        let files = files(open);
        let row = self.keys_at(&files);
        let Some(at) = row.and_then(|row| files.iter().position(|file| file.0 == row)) else {
            return;
        };
        let height = f32::from(self.list.0.borrow().base_handle.bounds().size.height);
        if let Some(to) = key.to(Some(at), files.len(), (height / tokens::SIDE_ROW_H) as usize) {
            let (row, group, entry) = files[to];
            let mark = (group, entry.path.clone());
            // With the heading over the first.
            let row = if to == 0 { 0 } else { row };
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
            self.keys.mark(mark);
            cx.notify();
            return cx.stop_propagation();
        }
        let (group, entry) = (files[at].1, files[at].2.clone());
        match key {
            RowKey::Open => self.open_diff(group, &entry, window, cx),
            RowKey::Menu => self.file_menu(group, entry, self.keys.menu_at(), window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// What changed in the file, over the panes; the list stays beside it.
    pub(super) fn open_diff(
        &mut self,
        group: Group,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keys.mark((group, entry.path.clone()));
        // A conflict has no two versions to compare: its marks are in the file.
        if group == Group::Conflicts {
            return self.open_file(entry, window, cx);
        }
        if let Some(why) = why_no_diff(entry) {
            return flash_refused(window, cx, why);
        }
        let Some(open) = self.open() else { return };
        let (place, _) = find(open, group, &entry.path);
        let subject = Subject { at: open.at.clone(), group, entry: entry.clone(), commit: None };
        self.show_diff(subject, place, cx);
    }

    /// The diff of the file before or after the one that is open, in the same list.
    pub(super) fn step_diff(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let doc = self.doc.read(cx);
        let (Some(subject), Some(to)) = (doc.subject(), doc.place().step(forward)) else { return };
        if let Some(commit) = subject.commit.clone() {
            return self.open_commit_file(commit, to, cx);
        }
        let group = subject.group;
        let Some(entry) = with_diff(open, group).nth(to).cloned() else { return };
        let row = open.rows.iter().position(|row| match *row {
            Row::File(of, at) => of == group && open.changes.entries.get(at) == Some(&entry),
            Row::Head(..) => false,
        });
        if let Some(row) = row {
            self.list.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        self.open_diff(group, &entry, window, cx);
    }

    /// The file in Files' document over the panes; the list stays beside it. One in conflict opens at
    /// its first mark.
    pub(super) fn open_file(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let group = if entry.is_unstaged() { Group::Changes } else { Group::Staged };
        let Some(at) = self.checkout().cloned() else { return };
        if let Some(why) = why_not_open(entry, group) {
            return flash_refused(window, cx, why);
        }
        let (path, marks) = (entry.path.clone(), entry.conflict.is_some());
        let _ = self.workspace.update(cx, |ws, cx| ws.open_from_git(at, path, marks, window, cx));
    }
}

/// The room "Resolve" takes.
const RESOLVE: f32 = 56.0;

/// What an "all" button does with the rows of its group.
type PressAll = fn(&mut GitPanel, Vec<Entry>, &mut Window, &mut Context<GitPanel>);
/// What a row's menu does with it.
type PressRow = fn(&mut GitPanel, Group, &Entry, &mut Window, &mut Context<GitPanel>);

/// Why there is no diff of a row.
fn why_no_diff(entry: &Entry) -> Option<&'static str> {
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Folder => Some("This is a folder"),
        EntryKind::Submodule | EntryKind::File => None,
    }
}

/// Why the file of a row cannot be opened, as far as the row says.
pub(super) fn why_not_open(entry: &Entry, group: Group) -> Option<&'static str> {
    let gone = match group {
        Group::Staged => entry.index == 'D' && !entry.is_unstaged(),
        Group::Changes => entry.tree == 'D',
        Group::Conflicts => entry.conflict == Some(Conflict::BothDeleted),
    };
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Folder => Some("This is a folder"),
        EntryKind::Submodule => Some("This is a repository of its own"),
        EntryKind::File if gone => Some("This file is deleted"),
        EntryKind::File => None,
    }
}

/// The letter of a row, in the colour of what it stands for, with its word on hover.
pub(super) fn letter_mark(id: SharedString, entry: &Entry, group: Group, t: &ChromeTheme) -> Tip {
    let (letter, word) = letter(entry, group);
    let mark = div()
        .w(px(12.0))
        .text_center()
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(letter_colour(letter, t)))
        .child(letter.to_string());
    Tip::new(id, word, mark).flex_none()
}

/// `+12 −3`; "binary"; nothing while they are not counted.
pub(super) fn lines(lines: Option<Lines>, t: &ChromeTheme) -> Div {
    let end = div().flex().gap(px(tokens::SPACE_XS));
    match lines {
        None => end,
        Some(None) => end.text_color(hsla(t.text_faint)).child("binary"),
        Some(Some((added, removed))) => end
            .when(added > 0, |d| {
                d.child(div().text_color(hsla(t.added)).child(format!("+{added}")))
            })
            .when(removed > 0, |d| {
                d.child(div().text_color(hsla(t.danger)).child(format!("\u{2212}{removed}")))
            }),
    }
}

/// The file's name and its folder, which gives way first, from its left end. The whole path shows on
/// hover while a part of it is cut, and always for one that was called something else.
pub(super) fn name(id: SharedString, entry: &Entry, t: &ChromeTheme) -> Tip {
    let (name, folder) = split(&entry.path);
    let one_line = |d: Div| d.min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
    let name = one_line(div()).text_ellipsis().flex_shrink(1.0).child(visible_name(name));
    let folder = one_line(div())
        .text_ellipsis_start()
        // Before the name loses a letter, the folder has none left.
        .flex_shrink(10_000.0)
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(visible_name(folder));
    let both = div().flex().items_center().gap(px(tokens::SPACE_SM)).child(name).child(folder);
    let path = visible_name(&entry.path);
    let tip = match &entry.from {
        Some(from) => Tip::new(id, format!("{path}\nwas {}", visible_name(from)), both),
        None => Tip::new(id, path, both).when_cut(),
    };
    tip.flex_1().min_w(px(0.0)).overflow_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;
    use trunkr_git::changes::parse;

    /// What git answered with these records.
    fn changes(records: &[&str]) -> Changes {
        parse(&records.iter().map(|record| format!("{record}\0")).collect::<String>())
    }

    fn changed(xy: &str, path: &str) -> String {
        format!("1 {xy} N... 100644 100644 100644 aaa bbb {path}")
    }

    const CONFLICT: &str = "u UU N... 100644 100644 100644 100644 a b c src/both.rs";

    #[test]
    fn the_rows_stand_in_their_groups_by_path() {
        let found = changes(&[
            &changed("M.", "src/net.rs"),
            &changed("MM", "Api.rs"),
            &changed(".M", "src/app.rs"),
            CONFLICT,
            "? notes.md",
            "? docs/",
        ]);
        let shown: Vec<String> = rows(&found)
            .into_iter()
            .map(|row| match row {
                Row::Head(group, count) => format!("{} {count}", group.label()),
                Row::File(group, at) => {
                    let entry = &found.entries[at];
                    format!("{} {}", letter(entry, group).0, entry.path)
                }
            })
            .collect();
        let expected = [
            "Conflicts 1",
            "! src/both.rs",
            "Staged 2",
            "M Api.rs",
            "M src/net.rs",
            "Changes 4",
            "M Api.rs",
            "N docs/",
            "N notes.md",
            "M src/app.rs",
        ];
        assert_eq!(shown, expected);
        assert!(rows(&changes(&["# branch.head main"])).is_empty());
    }

    #[test]
    fn the_button_says_what_the_commit_takes() {
        let next = |records: &[&str], operation, amend, written| {
            let next = next_commit(&changes(records), operation, amend, written);
            (next.how, next.label, next.why_not)
        };
        let (staged, open) = (changed("M.", "a"), changed(".M", "b"));
        let said = |how, label: &str, why| (how, label.to_owned(), why);
        let both = [&*staged, &*open, "? c"];
        assert_eq!(next(&both, None, false, true), said(How::Staged, "Commit 1 file", None));
        assert_eq!(next(&both[1..], None, false, true), said(How::All, "Commit 2 files", None));
        assert_eq!(next(&["? c"], None, false, true), said(How::All, "Commit 1 file", None));
        assert_eq!(next(&both, None, true, true), said(How::Amend, "Amend", None));
        let merge = Some(Kind::Merge);
        assert_eq!(next(&[], merge, false, true), said(How::Merge, "Commit merge", None));
        // What keeps it from being pressed.
        let why = |records: &[&str], operation, amend, written| {
            next(records, operation, amend, written).2
        };
        assert_eq!(why(&both, None, false, false), Some("Write a message first"));
        assert_eq!(why(&[], None, false, true), Some("Nothing to commit"));
        assert_eq!(why(&[], None, true, true), None, "an amend may change the message alone");
        assert_eq!(why(&[CONFLICT], merge, false, true), Some("Resolve the conflicts first"));
        let rebase = Some(Kind::Rebase);
        assert_eq!(why(&both, rebase, false, true), Some("Finish the rebase first"));
        let cut = Changes { cut: true, ..changes(&["? c", "? d"]) };
        assert!(next_commit(&cut, None, false, true).why_not.is_some());
        let some = Changes { cut: true, ..changes(&both) };
        assert_eq!(next_commit(&some, None, false, true).why_not, None);
    }

    /// Where a commit's files are listed they read as staged ones do.
    #[test]
    fn a_new_file_has_the_same_letter_before_and_in_the_commit() {
        let found = changes(&["? new.md", &changed("A.", "new.rs"), "? docs/"]);
        let said = |at: usize, group| letter(&found.entries[at], group);
        assert_eq!(said(0, Group::Changes), ('N', "New file"));
        assert_eq!(said(1, Group::Staged), ('N', "New file"));
        assert_eq!(said(2, Group::Changes), ('N', "New folder"));
    }

    #[test]
    fn a_path_is_its_name_and_its_folder() {
        assert_eq!(split("src/net/api.rs"), ("api.rs", "src/net"));
        assert_eq!(split("api.rs"), ("api.rs", ""));
        assert_eq!(split("src/new/"), ("new/", "src"));
        assert_eq!(split("new/"), ("new/", ""));
        assert_eq!([grouped(7), grouped(5000), grouped(1234567)], ["7", "5,000", "1,234,567"]);
    }
}
