//! The files that differ from the last commit, in their groups, and the commit made of them. What a
//! press stands for is worked out apart from the drawing: the rows, the letters, the button.

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FontWeight, MouseButton, MouseDownEvent,
    Pixels, Point, SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::{Changes, Conflict, Entry, EntryKind, Lines, MAX_ROWS, say_left};
use trunkr_git::operation::{Kind, Operation};
use trunkr_git::run::Watch;
use trunkr_git::service::RepoAt;
use trunkr_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Pressed, Size, Tip, UniformScroll, confirm, flash,
    flash_by, flash_refused, hsla, open_menu, rpx,
};

use super::read::native;
use super::{Commit, GitPanel, Job, MESSAGE, NOT_READ, Open, keeps_keys, middle};
use crate::icons;
use crate::workspace::onboarding::probe;
use crate::workspace::{ROW, git_service, nav_button, swap};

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
        files.sort_by_cached_key(|&at| {
            let path = &changes.entries[at].path;
            (path.to_lowercase(), path.clone())
        });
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
    let files =
        |n: usize| if n == 1 { "Commit 1 file".into() } else { format!("Commit {n} files") };
    let (how, label) = match () {
        _ if amend => (How::Amend, "Amend".to_owned()),
        _ if operation == Some(Kind::Merge) => (How::Merge, "Commit merge".to_owned()),
        _ if staged > 0 => (How::Staged, files(staged)),
        _ if unstaged == 1 => (How::All, files(1)),
        _ if unstaged > 1 => (How::All, format!("Commit all {unstaged}")),
        _ => (How::All, "Commit".to_owned()),
    };
    let why_not = match operation {
        Some(open) if open != Kind::Merge => Some(open.finish_first()),
        _ if count(Group::Conflicts) > 0 => Some("Resolve the conflicts first"),
        _ if how == How::All && unstaged == 0 => Some("Nothing to commit"),
        _ if how == How::All && changes.cut => Some("Too many changes for one step. Stage some"),
        _ if !written => Some("Write a message first"),
        _ => None,
    };
    Next { how, label, why_not }
}

/// The letter of `entry` in `group`, and the word for it.
fn letter(entry: &Entry, group: Group) -> (char, &'static str) {
    let letter = match group {
        Group::Conflicts => return ('!', "Conflict"),
        Group::Staged => entry.index,
        Group::Changes => entry.tree,
    };
    match letter {
        '?' => ('N', "New"),
        'A' | 'C' => ('A', "Added"),
        'D' => ('D', "Deleted"),
        'R' => ('R', "Renamed"),
        'T' => ('T', "Type changed"),
        _ => ('M', "Changed"),
    }
}

fn letter_colour(letter: char, t: &ChromeTheme) -> Rgba {
    match letter {
        'N' | 'A' => t.added,
        'D' | '!' => t.danger,
        _ => t.warning,
    }
}

fn conflict_text(conflict: Conflict) -> &'static str {
    match conflict {
        Conflict::BothChanged => "both changed",
        Conflict::BothAdded => "both added",
        Conflict::BothDeleted => "both deleted",
        Conflict::AddedHere => "added here",
        Conflict::AddedThere => "added there",
        Conflict::DeletedHere => "deleted here",
        Conflict::DeletedThere => "deleted there",
    }
}

/// A path as its name and the folder it is in. A folder keeps the `/` at its end.
fn split(path: &str) -> (&str, &str) {
    let end = path.trim_end_matches('/').len();
    let at = path[..end].rfind('/').map_or(0, |at| at + 1);
    (&path[at..], path[..at].trim_end_matches('/'))
}

/// "1,234".
fn grouped(n: usize) -> String {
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

/// What an operation other than a plain commit is at: "Merging", "Rebasing feat/x · 2 of 5".
fn operation_line(open: &Operation, conflicts: usize) -> String {
    let what = match open.kind {
        Kind::Merge => "Merging",
        Kind::Rebase => "Rebasing",
        Kind::Am => "Applying patches",
        Kind::CherryPick => "Cherry-picking",
        Kind::Revert => "Reverting",
    };
    let branch = open.branch.as_deref().map(|name| format!(" {}", visible_name(name)));
    let step = open.step.map(|(now, all)| format!("{now} of {all}"));
    let conflicts = match conflicts {
        0 => None,
        1 => Some("1 conflict".to_owned()),
        n => Some(format!("{n} conflicts")),
    };
    let first = format!("{what}{}", branch.unwrap_or_default());
    [Some(first), step, conflicts].into_iter().flatten().collect::<Vec<_>>().join(" \u{b7} ")
}

/// Rows to stage, or to take back, as they were on screen.
pub(super) struct Step {
    stage: bool,
    rows: Vec<Entry>,
}

const NO_NAME: &str = "This name is not valid text";
const WHO_ARE_YOU: &str = "Set your git name and email first";

impl GitPanel {
    /// A press on + or −. One that comes while something runs there waits for it.
    fn step(&mut self, stage: bool, rows: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let (at, step) = (open.at.clone(), Step { stage, rows });
        self.problem.clear();
        match self.busy.get_mut(&at.root) {
            Some(busy) => busy.waits.push_back(step),
            None => self.run_step(at, step, window, cx),
        }
        cx.notify();
    }

    pub(super) fn run_step(
        &mut self,
        at: RepoAt,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Step { stage, rows } = step;
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| match stage {
            true => git.stage(at, &rows),
            false => git.unstage(at, &rows),
        };
        self.run(at, Job::Stage, window, cx, work, move |this, done, here, window, cx| {
            let why = match done {
                Ok(left) => say_left(&left),
                Err(why) => Some(why),
            };
            if let Some(why) = why {
                this.failed(if stage { "Stage" } else { "Unstage" }, why, here, window, cx);
            }
        });
    }

    /// The rows of `group`, for its "all" button.
    fn step_all(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open() else { return };
        let rows: Vec<Entry> =
            open.changes.entries.iter().filter(|entry| group.holds(entry)).cloned().collect();
        self.step(group == Group::Changes, rows, window, cx);
    }

    fn next(&self, open: &Open) -> Next {
        let draft = self.drafts.get(&open.at.root);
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
        let watch = Watch::default();
        let (root, message, how) = (at.root.clone(), text.clone(), next.how);
        let job = Job::Commit(watch.clone());
        let work = move |git: &trunkr_git::service::Git, at: &RepoAt| match how {
            How::All => git.commit_all(at, &message, &shown, &watch).map(|done| done.left),
            How::Staged | How::Merge | How::Amend => {
                let amend = how == How::Amend;
                git.commit(at, &message, &shown, amend, &watch).map(|_| Vec::new())
            }
        };
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| {
            let left = match done {
                Ok(left) => left,
                // The user ended it.
                Err(why) if why == "Cancelled" => return,
                Err(why) if why == WHO_ARE_YOU => {
                    let how = "git config --global user.name \"Your Name\", then user.email";
                    return this.failed("Commit", format!("{why}: {how}"), here, window, cx);
                }
                Err(why) => return this.failed("Commit", why, here, window, cx),
            };
            // What was typed meanwhile is the next one's.
            let draft = this.drafts.entry(root).or_default();
            draft.amend = None;
            draft.filled = None;
            if draft.text == text {
                draft.text.clear();
            }
            if here {
                this.committed = true;
                this.show_draft(cx);
                let said = if how == How::Amend { "Amended" } else { "Committed" };
                flash_by(window, cx, this.commit_at.get(), Ok::<_, &str>(said));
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
        let (at, status) = (open.at.clone(), &open.changes.status);
        let head = status.oid.clone();
        let pushed = status.upstream.is_some() && status.ahead == Some(0);
        if !pushed {
            return self.fill_amend(at, head, window, cx);
        }
        let this = cx.weak_entity();
        let (title, body) = ("Amend a pushed commit?", "The next push has to overwrite it.");
        confirm(window, cx, title, body, "Amend", "Cancel", move |yes, window, cx| {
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
        let (git, on) = (git_service(cx), at.clone());
        let message = cx.background_executor().spawn(async move { git.last_message(&on) });
        cx.spawn_in(window, async move |this, cx| {
            let message = message.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let still =
                    |open: &Open| open.at.root == at.root && open.changes.status.oid == head;
                // Another checkout was chosen, or an agent committed.
                if !this.open().is_some_and(still) {
                    return;
                }
                let message = match message {
                    Ok(message) => message,
                    Err(why) => return this.failed("Amend", why, true, window, cx),
                };
                let draft = this.drafts.entry(at.root).or_default();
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
        let Some(root) = self.root().map(str::to_owned) else { return };
        if let Some(draft) = self.drafts.get_mut(&root) {
            draft.amend = None;
            draft.unfill();
        }
        self.show_draft(cx);
        cx.notify();
    }

    /// The keyboard in the message, for Ctrl+K's Commit: once there is something to commit, as far as
    /// a look right now says.
    pub fn write_message(&mut self, cx: &mut Context<Self>) {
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
        let watch = match self.job() {
            Some(Job::Commit(watch)) => Some(watch.clone()),
            _ => None,
        };
        let label = match (&watch, next.how) {
            (None, _) => next.label,
            (Some(_), How::Amend) => "Amending\u{2026}".into(),
            (Some(_), _) => "Committing\u{2026}".into(),
        };
        let ready = watch.is_none() && next.why_not.is_none();
        let button = Button::new("git-commit", label)
            // The accent only once it can be pressed: a faded one can not be read in the dark.
            .variant(if ready { ButtonVariant::Primary } else { ButtonVariant::Standard })
            .size(Size::Compact)
            .busy(watch.is_some())
            .disabled(!ready)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| this.commit(window, cx)));
        // An amend may change the message alone, which is not to come as a surprise.
        let staged = open.changes.status.staged > 0;
        let alone = next.how == How::Amend && !staged && !open.is_clean();
        let why = next.why_not.or(alone.then_some("Nothing is staged. Only the message changes"));
        let why = why.filter(|_| watch.is_none());
        let button = match why {
            Some(why) => Tip::new("git-commit-tip", why, button).into_any_element(),
            None => button.into_any_element(),
        };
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
            .px(px(tokens::SPACE_SM))
            .pb(px(tokens::SPACE_XS))
            .when(open.is_clean(), |d| d.pb(px(tokens::SPACE_SM)))
            .text_color(hsla(t.text))
            .child(message)
            .child(
                keeps_keys(div())
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_XS))
                    .child(button)
                    .children(cancel)
                    .relative()
                    .child(probe(&self.commit_at)),
            )
    }

    /// What git is in the middle of here, while it is.
    pub(super) fn render_operation(&self, open: &Open, t: &ChromeTheme) -> Option<Div> {
        let operation = open.operation.as_ref()?;
        let conflicts = open.changes.status.conflicts;
        let line = operation_line(operation, conflicts);
        let tip = match (conflicts, operation.kind) {
            (0, Kind::Merge) => "Commit the merge to finish it",
            (0, _) => "Finish it in the terminal",
            _ => "Resolve the files, then add them with git add",
        };
        let colour = if conflicts > 0 { t.warning } else { t.text_dim };
        let text = div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(line);
        let line = Tip::new("git-operation", tip, text).min_w(px(0.0));
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(tokens::ROW_H))
                .px(px(tokens::SPACE_MD))
                .text_color(hsla(colour))
                .child(line),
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
        let rows = cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
            let t = *trunkr_ui::chrome(cx);
            let Some(open) = this.open() else { return Vec::new() };
            let rows = open.rows.get(range).unwrap_or_default();
            rows.iter().map(|row| this.render_row(open, *row, &t, cx)).collect()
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
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The room at the sides is a part of the row, so the list scrolls from edge to edge.
        let side = |row: AnyElement| div().w_full().px(px(tokens::SPACE_XS)).child(row);
        match row {
            Row::Head(group, count) => side(self.render_head(open, group, count, t, cx)),
            Row::File(group, at) => match open.changes.entries.get(at) {
                Some(entry) => side(self.render_file(open, group, entry, t, cx)),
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
        let (glyph, tip) = match group {
            Group::Staged => (icons::MINUS, "Unstage all"),
            Group::Conflicts | Group::Changes => (icons::PLUS, "Stage all"),
        };
        let all = (group != Group::Conflicts && !open.changes.cut).then(|| {
            let id = format!("git-all-{}", group.label());
            let selector = id.clone();
            let button = nav_button(SharedString::from(id.clone()), glyph, t)
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.step_all(group, window, cx)
                }));
            Tip::new(SharedString::from(format!("{id}-tip")), tip, button)
        });
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(tokens::ROW_H))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.text_faint))
            .child(group.label())
            .child(div().font_weight(FontWeight::NORMAL).child(grouped(count)))
            .child(div().flex_1())
            .children(all)
            .into_any_element()
    }

    fn render_file(
        &self,
        open: &Open,
        group: Group,
        entry: &Entry,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id =
            |what: &str| SharedString::from(format!("git-{what}-{}-{}", group.label(), entry.path));
        let (letter, word) = letter(entry, group);
        let mark = div()
            .w(px(12.0))
            .text_center()
            .text_size(px(tokens::UI_FONT_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(letter_colour(letter, t)))
            .child(letter.to_string());
        let end = match entry.conflict {
            Some(conflict) => div().text_color(hsla(t.text_dim)).child(conflict_text(conflict)),
            None => {
                let counts = if group == Group::Staged {
                    &open.counts.staged
                } else {
                    &open.counts.unstaged
                };
                lines(counts.get(&entry.path).copied(), t)
            }
        };
        let end = end.whitespace_nowrap().text_size(px(tokens::UI_FONT_XS));
        let end = match group {
            Group::Conflicts => div().flex_none().child(end),
            Group::Staged | Group::Changes => {
                swap(BUTTON, end, self.step_button(id("step"), group, entry, t, cx))
            }
        };
        let (menu, click) = (entry.clone(), entry.clone());
        div()
            .id(id("row"))
            .debug_selector({
                let id = id("row");
                move || id.to_string()
            })
            .group(ROW)
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(tokens::ROW_H))
            .pl(px(tokens::SPACE_SM))
            .pr(px(tokens::SPACE_XS))
            .rounded(rpx(tokens::RADIUS_XS))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.hover)))
            .child(Tip::new(id("letter"), word, mark).flex_none())
            .child(name(id("name"), entry, t))
            .child(end)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_file(&click, window, cx)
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
        let button = nav_button(id.clone(), glyph, t)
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

    fn file_menu(
        &mut self,
        group: Group,
        entry: Entry,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root().map(str::to_owned) else { return };
        let this = cx.weak_entity();
        let named = entry.has_valid_name();
        let limit = |item: MenuItem| if named { item } else { item.disabled().tip(NO_NAME) };
        let open = {
            let (this, entry) = (this.clone(), entry.clone());
            let item = MenuItem::item("Open file", move |window, cx| {
                let _ = this.update(cx, |this, cx| this.open_file(&entry, window, cx));
            });
            limit(item)
        };
        let open = if why_not_open(&entry, group).is_some() { open.disabled() } else { open };
        let mut items = vec![open];
        if group != Group::Conflicts {
            let (stage, entry) = (group == Group::Changes, entry.clone());
            let label = if stage { "Stage" } else { "Unstage" };
            items.push(limit(MenuItem::item(label, move |window, cx| {
                let _ =
                    this.update(cx, |this, cx| this.step(stage, vec![entry.clone()], window, cx));
            })));
        }
        let path = native(&format!("{}/{}", root.trim_end_matches('/'), entry.path));
        items.push(MenuItem::Separator);
        items.push(limit(MenuItem::item("Copy path", move |window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
            flash(window, cx, "Copied");
        })));
        open_menu(window, cx, MenuFamily::Floating, at, items);
    }

    /// The file in Files' document over the panes; the list stays beside it.
    fn open_file(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let group = if entry.is_unstaged() { Group::Changes } else { Group::Staged };
        if let Some(why) = why_not_open(entry, group) {
            return flash_refused(window, cx, why);
        }
        let Some(root) = self.root().map(str::to_owned) else { return };
        let path = entry.path.clone();
        let _ = self.workspace.update(cx, |ws, cx| ws.open_from_git(root, path, window, cx));
    }
}

/// The room a row's button takes.
const BUTTON: f32 = 22.0;

/// Why the file of a row cannot be opened, as far as the row says.
fn why_not_open(entry: &Entry, group: Group) -> Option<&'static str> {
    let gone = match group {
        Group::Staged => entry.index == 'D' && !entry.is_unstaged(),
        Group::Changes => entry.tree == 'D',
        Group::Conflicts => entry.conflict == Some(Conflict::BothDeleted),
    };
    match entry.kind {
        _ if !entry.has_valid_name() => Some(NO_NAME),
        EntryKind::Folder => Some("This is a folder"),
        EntryKind::Submodule => Some("This is a repository of its own"),
        EntryKind::File => gone.then_some("This file is deleted"),
    }
}

/// `+12 −3`; "binary"; nothing while they are not counted.
fn lines(lines: Option<Lines>, t: &ChromeTheme) -> Div {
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
fn name(id: SharedString, entry: &Entry, t: &ChromeTheme) -> Tip {
    let (name, folder) = split(&entry.path);
    let one_line = |d: Div| d.min_w(px(0.0)).overflow_hidden().whitespace_nowrap();
    let name = one_line(div()).text_ellipsis().flex_shrink(1.0).child(visible_name(name));
    let folder = one_line(div())
        .text_ellipsis_start()
        // Before the name loses a letter, the folder has none left.
        .flex_shrink(10_000.0)
        .text_size(px(tokens::UI_FONT_XS))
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
        assert_eq!(next(&both[1..], None, false, true), said(How::All, "Commit all 2", None));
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

    #[test]
    fn a_path_is_its_name_and_its_folder() {
        assert_eq!(split("src/net/api.rs"), ("api.rs", "src/net"));
        assert_eq!(split("api.rs"), ("api.rs", ""));
        assert_eq!(split("src/new/"), ("new/", "src"));
        assert_eq!(split("new/"), ("new/", ""));
        assert_eq!([grouped(7), grouped(5000), grouped(1234567)], ["7", "5,000", "1,234,567"]);
    }

    #[test]
    fn an_operation_says_how_far_it_is() {
        let open = |kind, branch: Option<&str>, step| Operation {
            kind,
            id: String::new(),
            branch: branch.map(str::to_owned),
            step,
        };
        assert_eq!(operation_line(&open(Kind::Merge, None, None), 1), "Merging \u{b7} 1 conflict");
        let rebase = open(Kind::Rebase, Some("feat/x"), Some((2, 5)));
        assert_eq!(operation_line(&rebase, 0), "Rebasing feat/x \u{b7} 2 of 5");
    }
}
