//! "Compare lanes…" in the git badge's menu (#253): the lanes of one launch
//! together, each with its agent's state and what it changed against the commit they started
//! from, a file's diff under them, Keep on the chosen one, Discard on the others.
//!
//! Nothing records a launch: git answers anew each time (`manifold_core::lanes::lane_groups` reads
//! the launches off the branch names). Keep only marks, merging stays by hand. Discard is
//! `Git::remove_worktree` without force, so a lane with uncommitted work or an open pane stays and
//! the note says why, and its branch goes only when merged, which loses nothing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, Div, ElementId, Entity, Point, ScrollHandle,
    SharedString, Stateful, StyleRefinement, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::diff_lines::{DiffKind, DiffLine};
use manifold_core::lanes::{Lane, LaneGroup, lane_groups};
use manifold_git::lanes::{LaneFile, change_summary, file_counts};
use manifold_git::service::Git;
use manifold_git::worktrees::{Row, same_path, within};
use manifold_pulse::display;
use manifold_ui::{
    Button, Choice, ChoiceKind, DialogOptions, Pressed, ScrollArea, Select, SelectEvent, Size,
    chrome, confirm, hsla, mono_font, open_dialog, toast_refused,
};

use super::Workspace;
use super::card::agent_status_look;
use super::git::service;

const BODY: &str = "Each lane against the commit they started from.";
const DISCARD_BODY: &str = "Its worktree goes, ignored files too. Its branch stays unless merged.";
/// How often the lanes' agent states are read while the dialog is open.
const STATE_TICK: Duration = Duration::from_secs(1);
// shortcut: rows are plain elements, so the lists are cut here. Use `uniform_list` if longer ones
// matter to read in here.
const MAX_ROWS: usize = 2_000;
const MAX_FILES: usize = 1_000;
/// A minified bundle is one line: gpui lays out all of a text it is given.
const MAX_LINE: usize = 1_000;

type Changes = Result<Vec<LaneFile>, String>;

/// The launches in `rows`: a folder that is gone is none, and the main checkout is no lane.
fn groups_of(rows: &[Row]) -> Vec<LaneGroup> {
    let live = rows.iter().filter(|row| !row.main && !row.entry.prunable);
    lane_groups(
        live.filter_map(|row| Some((row.entry.branch.as_deref()?, row.entry.path.as_str()))),
    )
}

/// A diff row as text: gpui draws neither a tab nor a line end's `\r`.
fn row_text(row: &DiffLine) -> String {
    let text: String = row.text.trim_end_matches('\r').chars().take(MAX_LINE).collect();
    text.replace('\t', "    ")
}

/// Discards `lane`, what the note then says if anything. The confirm named its branch and removal
/// goes by folder, so a worktree an agent switched to another branch since is left alone.
fn discard_lane(git: &Git, root: &str, panes: &[(&str, &str)], lane: &Lane) -> Option<String> {
    let rows = match git.list_worktrees(root, panes) {
        Ok(rows) => rows,
        Err(e) => return Some(e),
    };
    let Some(row) = rows.iter().find(|row| row.entry.path == lane.path) else {
        return Some(format!("{} is gone", lane.branch));
    };
    if row.entry.branch.as_deref() != Some(lane.branch.as_str()) {
        return Some(format!("{} moved to another branch", lane.branch));
    }
    match git.remove_worktree(root, panes, &lane.path, false) {
        Ok(removed) => removed.branch_error.map(|e| format!("Folder removed. Branch kept: {e}")),
        Err(failed) => Some(failed.error),
    }
}

/// One lane's files and a file's diff. A view of its own and drawn cached: the dialog is open while
/// agents print, and each frame would lay out thousands of rows again.
struct LaneDetail {
    git: Arc<Git>,
    root: String,
    /// The lane's worktree and the commit it reads against.
    lane: Option<(String, String)>,
    /// `None` until git answered.
    files: Option<Changes>,
    file: Option<LaneFile>,
    /// The file's rows, or why there are none; `None` until git answered.
    diff: Option<Result<Vec<DiffLine>, String>>,
    files_scroll: ScrollHandle,
    diff_scroll: ScrollHandle,
}

impl LaneDetail {
    fn show(
        &mut self,
        lane: Option<(String, String)>,
        files: Option<Changes>,
        cx: &mut Context<Self>,
    ) {
        self.lane = lane;
        self.files = files;
        self.file = None;
        self.diff = None;
        self.files_scroll.set_offset(Point::default());
        self.diff_scroll.set_offset(Point::default());
        cx.notify();
    }

    /// One file's diff, off the UI thread. An answer for a file no longer shown is dropped.
    fn pick_file(&mut self, file: LaneFile, cx: &mut Context<Self>) {
        let Some((path, base)) = self.lane.clone() else { return };
        self.file = Some(file.clone());
        self.diff = None;
        self.diff_scroll.set_offset(Point::default());
        cx.notify();
        let (git, root) = (self.git.clone(), self.root.clone());
        let (lane, asked) = (self.lane.clone(), file.clone());
        let task = cx
            .background_executor()
            .spawn(async move { git.lane_diff(&root, &path, &base, &file) });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.lane == lane && view.file.as_ref() == Some(&asked) {
                    view.diff = Some(rows);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn file_row(
        &self,
        at: usize,
        file: &LaneFile,
        t: ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let shown = self.file.as_ref() == Some(file);
        let pick = file.clone();
        div()
            .id(("lane-file", at))
            .flex()
            .flex_none()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(2.0))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .when(shown, |row| row.bg(hsla(t.bg_active)))
            .hover(|row| row.bg(hsla(t.hover)))
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                view.pick_file(pick.clone(), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(hsla(t.text))
                    .child(file.path.clone()),
            )
            .child(div().flex_none().text_color(hsla(t.text_dim)).child(file_counts(file)))
    }

    /// Dim text in a list's place.
    fn dim(text: String, t: ChromeTheme) -> AnyElement {
        div()
            .p(px(10.0))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(text)
            .into_any_element()
    }

    fn files(&self, t: ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let files = match &self.files {
            None => return div().into_any_element(),
            Some(Err(why)) => return Self::dim(why.clone(), t),
            Some(Ok(files)) => files,
        };
        let rows: Vec<_> = files
            .iter()
            .take(MAX_FILES)
            .enumerate()
            .map(|(at, file)| self.file_row(at, file, t, cx))
            .collect();
        let cut = (files.len() > MAX_FILES).then(|| Self::dim(format!("First {MAX_FILES}"), t));
        ScrollArea::new("lane-files", &self.files_scroll)
            .children(rows)
            .children(cut)
            .into_any_element()
    }

    fn diff(&self, t: ChromeTheme) -> AnyElement {
        let Some(diff) = &self.diff else {
            let hint = if self.file.is_some() { "Loading…" } else { "Pick a file" };
            return Self::dim(hint.into(), t);
        };
        let rows = match diff {
            Ok(rows) if rows.is_empty() => return Self::dim("No changes".into(), t),
            Ok(rows) => rows,
            Err(why) => return Self::dim(why.clone(), t),
        };
        let row = |row: &DiffLine| {
            let color = match row.kind {
                DiffKind::Add => t.accent,
                DiffKind::Del => t.danger,
                DiffKind::Hunk | DiffKind::Meta => t.text_dim,
                DiffKind::Ctx => t.text,
            };
            div()
                .flex()
                .flex_none()
                .child(
                    div()
                        .w(px(46.0))
                        .flex_none()
                        .pr(px(10.0))
                        .text_right()
                        .text_color(hsla(t.text_faint))
                        .child(row.new_line.map(|line| line.to_string()).unwrap_or_default()),
                )
                .child(div().whitespace_nowrap().text_color(hsla(color)).child(row_text(row)))
        };
        let cut = (rows.len() > MAX_ROWS).then(|| Self::dim(format!("First {MAX_ROWS} lines"), t));
        let rows = rows.iter().take(MAX_ROWS).map(row);
        ScrollArea::new("lane-diff", &self.diff_scroll)
            .children(rows)
            .children(cut)
            .into_any_element()
    }
}

impl Render for LaneDetail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let frame = || {
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(hsla(t.border))
                .rounded(manifold_ui::rpx(8.0))
                .overflow_hidden()
        };
        let files = frame().w(px(260.0)).flex_none().child(self.files(t, cx));
        let diff = frame()
            .flex_1()
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .child(self.diff(t));
        div()
            .debug_selector(|| "lane-detail".to_owned())
            .flex()
            .size_full()
            .gap(px(10.0))
            .child(files)
            .child(diff)
    }
}

pub(super) struct LaneCompare {
    workspace: WeakEntity<Workspace>,
    root: String,
    git: Arc<Git>,
    groups: Vec<LaneGroup>,
    /// The shown one in `groups`.
    group: usize,
    /// Chooses among `groups` when there are several.
    picker: Option<(Entity<Select>, Subscription)>,
    /// `None` until git answered.
    base: Option<String>,
    /// What each lane changed, by worktree, once git answered.
    changes: HashMap<String, Changes>,
    /// Bumped by each [`Self::load`]: an older answer is dropped.
    asked: u64,
    /// The worktree whose files show.
    lane: Option<String>,
    detail: Entity<LaneDetail>,
    /// What each lane's agent is doing, by worktree, and the kept lanes: the workspace's,
    /// copied so drawing need not reach into it.
    states: HashMap<String, String>,
    kept: HashSet<String>,
    /// A refusal, or why nothing loaded.
    note: SharedString,
    lanes_scroll: ScrollHandle,
}

impl LaneCompare {
    fn new(
        workspace: WeakEntity<Workspace>,
        root: String,
        git: Arc<Git>,
        groups: Vec<LaneGroup>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (detail_git, detail_root) = (git.clone(), root.clone());
        let detail = cx.new(|_| LaneDetail {
            git: detail_git,
            root: detail_root,
            lane: None,
            files: None,
            file: None,
            diff: None,
            files_scroll: ScrollHandle::new(),
            diff_scroll: ScrollHandle::new(),
        });
        let mut view = LaneCompare {
            workspace,
            root,
            git,
            groups: Vec::new(),
            group: 0,
            picker: None,
            base: None,
            changes: HashMap::new(),
            asked: 0,
            lane: None,
            detail,
            states: HashMap::new(),
            kept: HashSet::new(),
            note: SharedString::default(),
            lanes_scroll: ScrollHandle::new(),
        };
        view.set_groups(groups, cx);
        view
    }

    fn lanes(&self) -> &[Lane] {
        self.groups.get(self.group).map_or(&[], |group| &group.lanes)
    }

    /// Takes the launches as they are now, staying on the shown one if a lane of it is left. By
    /// lane, not by name: a launch's name changes as its lanes go.
    fn set_groups(&mut self, groups: Vec<LaneGroup>, cx: &mut Context<Self>) {
        let shown = self.lanes();
        let same = |group: &LaneGroup| group.lanes.iter().any(|lane| shown.contains(lane));
        self.group = groups.iter().position(same).unwrap_or(0);
        self.groups = groups;
        self.picker = (self.groups.len() > 1).then(|| {
            let names = self.groups.iter().map(|g| SharedString::from(g.name.clone())).collect();
            let at = self.group;
            let picker = cx.new(|cx| Select::new(Size::Regular, names, at, cx));
            let picked = cx.subscribe(&picker, |view: &mut Self, _, event: &SelectEvent, cx| {
                let SelectEvent::Changed(at) = event;
                view.group = *at;
                view.load(cx);
            });
            (picker, picked)
        });
        self.load(cx);
    }

    /// The shown launch's base and each lane's files, off the UI thread.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        let asked = self.asked;
        self.base = None;
        self.changes.clear();
        self.note = SharedString::default();
        let lanes = self.lanes().to_vec();
        self.lane = lanes.first().map(|lane| lane.path.clone());
        self.show_lane(cx);
        if lanes.is_empty() {
            self.note = "No lanes left".into();
            return;
        }
        let (git, root) = (self.git.clone(), self.root.clone());
        let task = cx.background_executor().spawn(async move {
            let branches: Vec<String> = lanes.iter().map(|lane| lane.branch.clone()).collect();
            let base = git.lane_base(&root, &branches)?;
            let read =
                |lane: &Lane| (lane.path.clone(), git.lane_changes(&root, &lane.path, &base));
            let changes: HashMap<_, _> = lanes.iter().map(read).collect();
            Ok::<_, String>((changes, base))
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.asked != asked {
                    return;
                }
                match answer {
                    Ok((changes, base)) => {
                        view.changes = changes;
                        view.base = Some(base);
                        view.show_lane(cx);
                    }
                    // A discard's refusal may stand there already.
                    Err(e) if view.note.is_empty() => view.note = e.into(),
                    Err(e) => view.note = format!("{} \u{b7} {e}", view.note).into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Hands the chosen lane to the detail view.
    fn show_lane(&mut self, cx: &mut Context<Self>) {
        let lane = self.lane.clone().zip(self.base.clone());
        let files = self.lane.as_ref().and_then(|lane| self.changes.get(lane)).cloned();
        self.detail.update(cx, |detail, cx| detail.show(lane, files, cx));
        cx.notify();
    }

    /// Keep and Discard pick their row too, as a click reaches both: a lane already shown keeps
    /// the file it shows.
    fn pick_lane(&mut self, path: String, cx: &mut Context<Self>) {
        if self.lane.as_ref() != Some(&path) {
            self.lane = Some(path);
            self.show_lane(cx);
        }
    }

    /// Copies what the workspace knows, drawing again only when it changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else { return };
        let ws = workspace.read(cx);
        let lanes = self.groups.iter().flat_map(|group| &group.lanes);
        let states: HashMap<String, String> =
            lanes.map(|lane| (lane.path.clone(), ws.lane_state(&lane.path, cx))).collect();
        let kept = ws.kept_lanes.clone();
        if states != self.states || kept != self.kept {
            self.states = states;
            self.kept = kept;
            cx.notify();
        }
    }

    /// Reads the states until the dialog is gone. Pulse says when a pane changes, but no pane
    /// tells this view: asking once a second costs less than a route for one dialog.
    fn watch(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while this.update(cx, |view, cx| view.refresh(cx)).is_ok() {
                cx.background_executor().timer(STATE_TICK).await;
            }
        })
        .detach();
    }

    /// One launch keeps one lane: Keep on another moves the mark, on the kept one takes it off.
    fn toggle_keep(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else { return };
        let lanes: Vec<String> = self.lanes().iter().map(|lane| lane.path.clone()).collect();
        workspace.update(cx, |ws, _| {
            let was_kept = ws.kept_lanes.contains(&path);
            for lane in &lanes {
                ws.kept_lanes.remove(lane);
            }
            if !was_kept {
                ws.kept_lanes.insert(path);
            }
        });
        self.refresh(cx);
    }

    fn ask_discard(&mut self, lane: Lane, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Discard \u{201c}{}\u{201d}?", lane.branch);
        let this = cx.entity().downgrade();
        confirm(window, cx, title, DISCARD_BODY, "Discard", "Cancel", {
            move |yes, _, cx| {
                if yes {
                    let _ = this.update(cx, |view, cx| view.discard(lane, cx));
                }
            }
        });
    }

    fn discard(&mut self, lane: Lane, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else { return };
        let (panes, _) = workspace.read(cx).panes_in_repos();
        let (git, root) = (self.git.clone(), self.root.clone());
        let task = cx.background_executor().spawn(async move {
            let panes: Vec<(&str, &str)> = panes.iter().map(|(p, r)| (&**p, &**r)).collect();
            let note = discard_lane(&git, &root, &panes, &lane);
            (note, git.list_worktrees(&root, &panes))
        });
        cx.spawn(async move |this, cx| {
            let (note, rows) = task.await;
            let _ = this.update(cx, |view, cx| {
                // A failed list is said, else the row would still show a folder that is gone.
                let listed = rows.map(|rows| view.set_groups(groups_of(&rows), cx));
                let notes: Vec<String> = note.into_iter().chain(listed.err()).collect();
                if !notes.is_empty() {
                    view.note = notes.join(" \u{b7} ").into();
                }
                cx.notify();
                if let Some(ws) = view.workspace.upgrade() {
                    ws.update(cx, |ws, cx| ws.refresh_git(cx));
                }
            });
        })
        .detach();
    }

    fn lane_row(&self, lane: &Lane, t: ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let kept = self.kept.contains(&lane.path);
        let shown = self.lane.as_ref() == Some(&lane.path);
        let state = self.states.get(&lane.path).cloned().unwrap_or_default();
        let summary = match self.changes.get(&lane.path) {
            Some(Ok(files)) => change_summary(files),
            Some(Err(_)) => "Unreadable".to_owned(),
            None => String::new(),
        };
        let (pick, keep) = (lane.path.clone(), lane.path.clone());
        // Keyed by the folder, not the place in the list: the focus of a discarded row's button
        // must not pass on to the row that moves up into its place.
        let keep_id = (ElementId::from("lane-keep"), lane.path.clone());
        let keep = Button::new(keep_id, if kept { "Kept" } else { "Keep" })
            .size(Size::Compact)
            .on_press(cx.listener(move |view, _: &Pressed, _, cx| {
                view.toggle_keep(keep.clone(), cx);
            }));
        // Not on the kept lane: the one to hold on to has no way out from here.
        let discard = (!kept).then(|| {
            let id = (ElementId::from("lane-discard"), lane.path.clone());
            let lane = lane.clone();
            Button::new(id, "Discard").size(Size::Compact).on_press(cx.listener(
                move |view, _: &Pressed, window, cx| view.ask_discard(lane.clone(), window, cx),
            ))
        });
        let cell = |width: f32, text: String| {
            div()
                .w(px(width))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(text)
        };
        div()
            .id((ElementId::from("lane-row"), lane.path.clone()))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.0))
            .px(px(10.0))
            .py(px(5.0))
            .cursor_pointer()
            .when(shown, |row| row.bg(hsla(t.bg_active)))
            .hover(|row| row.bg(hsla(t.hover)))
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                view.pick_lane(pick.clone(), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text))
                    .child(lane.branch.clone()),
            )
            .child(cell(170.0, state))
            .child(cell(150.0, summary))
            .child(keep)
            .children(discard)
    }
}

impl Render for LaneCompare {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let lanes = self.lanes().to_vec();
        let rows: Vec<_> = lanes.iter().map(|lane| self.lane_row(lane, t, cx)).collect();
        let lanes = div()
            .flex()
            .flex_col()
            .max_h(px(170.0))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(8.0))
            .overflow_hidden()
            .child(ScrollArea::new("lane-rows", &self.lanes_scroll).fit().children(rows));
        let detail = AnyView::from(self.detail.clone());
        // `.prompt-error`: one line high even when empty, so the buttons do not jump.
        let note = div()
            .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.danger))
            .child(self.note.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .mb(px(12.0))
            .children(self.picker.as_ref().map(|(picker, _)| picker.clone()))
            .child(lanes)
            .child(div().h(px(300.0)).child(detail.cached(StyleRefinement::default().size_full())))
            .child(note)
    }
}

impl Workspace {
    /// What runs in the worktree at `path`: the first pane there that an agent reports on, else
    /// an agent pane in it, else a shell, else nothing.
    fn lane_state(&self, path: &str, cx: &App) -> String {
        let mut state = "No pane".to_owned();
        for (&id, pane) in &self.panes {
            if !pane.git.root().is_some_and(|root| same_path(root, path)) {
                continue;
            }
            let Some(info) = self.pulse_of(id, cx) else {
                state = "Shell".to_owned();
                continue;
            };
            let label = display::status_parts(&info, false).swap_remove(0);
            return format!("{} \u{b7} {label}", info.agent.label());
        }
        // Its folder may lie below the worktree's root.
        if let Some((id, _)) = self.agent_folders().into_iter().find(|(_, at)| within(at, path)) {
            let title = self.agent_title(id, cx);
            return match self.acp_status(id, cx) {
                Some(s) => format!("{title} \u{b7} {}", agent_status_look(s, chrome(cx)).0),
                None => title.to_string(),
            };
        }
        state
    }

    /// A Keep mark of a lane that stood at `path` before is not the new one's. The marks hold
    /// git's spelling (`C:/x`), a new worktree its own (`C:\x`).
    pub(super) fn forget_kept(&mut self, path: &str) {
        self.kept_lanes.retain(|kept| !same_path(kept, path));
    }

    /// The dialog on the repository at `root`, once git listed its lanes.
    pub(super) fn open_lane_compare(
        &mut self,
        root: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked = root.clone();
        self.in_background(
            window,
            cx,
            move |git| git.list_worktrees(&asked, &[]).map(|rows| groups_of(&rows)),
            move |ws, groups, window, cx| match groups {
                Ok(groups) if groups.is_empty() => {
                    toast_refused(window, cx, "No lanes in this repository");
                }
                Ok(groups) => ws.show_lane_compare(root, groups, window, cx),
                Err(e) => toast_refused(window, cx, format!("Lanes: {e}")),
            },
        );
    }

    fn show_lane_compare(
        &mut self,
        root: String,
        groups: Vec<LaneGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (git, workspace) = (service(cx), cx.entity().downgrade());
        let view = cx.new(|cx| {
            let view = LaneCompare::new(workspace, root, git, groups, cx);
            LaneCompare::watch(cx);
            view
        });
        let close = Choice::new("Close", ChoiceKind::Normal, ());
        let mut opts = DialogOptions::new("Compare lanes", vec![close]);
        opts.body = Some(BODY.into());
        opts.content = Some(view.into());
        opts.width = 860.0;
        open_dialog(window, cx, opts, |_, _, _| {});
    }

    /// The dialog on the active pane's repository without the git menu, for screenshots of it
    /// (`--actions workspace::OpenLaneCompare`). Debug builds only.
    #[cfg(debug_assertions)]
    pub(super) fn open_lane_compare_here(
        &mut self,
        _: &super::OpenLaneCompare,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&self.active) else { return };
        let root = match pane.git.root() {
            Some(root) => root.to_owned(),
            None => pane.cwd.to_string_lossy().into_owned(),
        };
        self.open_lane_compare(root, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_config::repair::Platform;
    use manifold_core::layout::Tabs;
    use manifold_core::session::Tab;
    use manifold_core::shell::PaneLaunch;
    use manifold_git::service::{Opts, Output, Run};
    use manifold_git::trust::TrustStore;
    use manifold_git::worktrees::Entry;
    use serde_json::json;
    use std::sync::Mutex;

    fn row(branch: &str, main: bool, prunable: bool) -> Row {
        let entry = Entry {
            path: format!("/w/{branch}"),
            branch: Some(branch.to_owned()),
            prunable,
            ..Entry::default()
        };
        Row { entry, main, merged: false, in_use: Vec::new() }
    }

    #[test]
    fn a_lane_is_a_live_linked_worktree() {
        let rows = [
            row("mani/main-checkout", true, false),
            row("mani/gone", false, true),
            row("feature", false, false),
            row("mani/fix", false, false),
        ];
        let groups = groups_of(&rows);
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0].lanes[0].path, "/w/mani/fix");
    }

    #[test]
    fn a_diff_row_loses_what_cannot_be_drawn_and_a_long_line_is_cut() {
        let line = |text: String| DiffLine { kind: DiffKind::Add, text, new_line: Some(1) };
        assert_eq!(row_text(&line("+\tx\r".into())), "+    x");
        assert_eq!(row_text(&line("é".repeat(MAX_LINE + 5))).chars().count(), MAX_LINE);
    }

    /// git as answers on `/repo` and `lanes` (folder, branch): the list, the base, a removal, and
    /// one lane file, `a.txt`, with one added line.
    fn git(lanes: &'static [(&'static str, &'static str)]) -> (Arc<Git>, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let run: Run = Box::new(move |argv: &[&str], cwd: &str, _: &Opts| {
            let line = argv.join(" ");
            seen.lock().unwrap().push(line.clone());
            let mut stdout = String::new();
            if line.contains("merge-base") {
                stdout = "a".repeat(40);
            } else if line.contains("--show-toplevel") {
                stdout = format!("{cwd}\ntrue\n");
            } else if line.contains("--git-common-dir") {
                stdout = "/repo/.git/worktrees/fix\n/repo/.git\n".to_owned();
            } else if line.contains("--numstat") {
                stdout = "1\t0\ta.txt\0".to_owned();
            } else if line.contains(" diff ") {
                stdout = "@@ -0,0 +1 @@\n+hello\n".to_owned();
            }
            if line.contains("worktree list") {
                stdout = "worktree /repo\nHEAD a\nbranch refs/heads/main\n\n".to_owned();
                for (path, branch) in lanes {
                    stdout += &format!("worktree {path}\nHEAD a\nbranch refs/heads/{branch}\n\n");
                }
            }
            Ok(Output { code: 0, stdout, stderr: String::new() })
        });
        let mut store = TrustStore::open(None, Platform::Linux);
        store.trust("/repo");
        store.trust("/w/fix");
        (Arc::new(Git::new(run, store)), calls)
    }

    fn lane(branch: &str, path: &str) -> Lane {
        Lane { branch: branch.to_owned(), path: path.to_owned() }
    }

    fn group(name: &str, lanes: Vec<Lane>) -> LaneGroup {
        LaneGroup { name: name.to_owned(), lanes }
    }

    fn compare(
        cx: &mut TestAppContext,
        git: Arc<Git>,
        groups: Vec<LaneGroup>,
    ) -> (Entity<LaneCompare>, Entity<Workspace>, &mut VisualTestContext) {
        compare_in(cx, git, groups, Tabs::new(&[(1, PaneLaunch::default())], 1))
    }

    fn compare_in(
        cx: &mut TestAppContext,
        git: Arc<Git>,
        groups: Vec<LaneGroup>,
        tabs: Tabs,
    ) -> (Entity<LaneCompare>, Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let (ws, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        let weak = ws.downgrade();
        let view = cx.update(|_, cx| {
            cx.new(|cx| LaneCompare::new(weak, "/repo".to_owned(), git, groups, cx))
        });
        cx.run_until_parked();
        (view, ws, cx)
    }

    #[gpui::test]
    fn the_dialog_draws_and_a_file_shows_its_diff(cx: &mut TestAppContext) {
        let (git, _) = git(&[("/w/fix", "mani/fix")]);
        let fix = group("fix", vec![lane("mani/fix", "/w/fix")]);
        let (view, _ws, cx) = compare(cx, git, vec![fix]);
        let content = AnyView::from(view.clone());
        cx.update(|window, cx| {
            let close = Choice::new("Close", ChoiceKind::Normal, ());
            let mut opts = DialogOptions::new("Compare lanes", vec![close]);
            opts.content = Some(content);
            open_dialog(window, cx, opts, |_, _, _| {});
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("lane-detail").is_some(), "the cached view was not drawn");
        let detail = cx.update(|_, cx| view.read(cx).detail.clone());
        let file = cx.update(|_, cx| match &detail.read(cx).files {
            Some(Ok(files)) => files[0].clone(),
            other => panic!("no files: {other:?}"),
        });
        cx.update(|_, cx| detail.update(cx, |detail, cx| detail.pick_file(file, cx)));
        cx.run_until_parked();
        let texts = cx.update(|_, cx| match &detail.read(cx).diff {
            Some(Ok(rows)) => rows.iter().map(|row| row.text.clone()).collect::<Vec<_>>(),
            other => panic!("no diff: {other:?}"),
        });
        assert_eq!(texts, ["@@ -0,0 +1 @@", "+hello"]);
    }

    #[gpui::test]
    fn a_discard_removes_its_lane_without_force(cx: &mut TestAppContext) {
        let (git, calls) = git(&[("/w/fix", "mani/fix")]);
        let fix = lane("mani/fix", "/w/fix");
        let (view, _ws, cx) = compare(cx, git, vec![group("fix", vec![fix.clone()])]);
        cx.update(|_, cx| view.update(cx, |view, cx| view.discard(fix, cx)));
        cx.run_until_parked();
        let calls = calls.lock().unwrap();
        let removal = calls.iter().find(|call| call.contains("worktree remove"));
        let removal = removal.expect("nothing was removed");
        assert!(removal.ends_with("/w/fix"), "{removal}");
        assert!(!removal.contains("--force"), "{removal}");
    }

    #[gpui::test]
    fn a_lane_that_moved_to_another_branch_stays(cx: &mut TestAppContext) {
        let (git, calls) = git(&[("/w/fix", "merged-elsewhere")]);
        let fix = lane("mani/fix", "/w/fix");
        let (view, _ws, cx) = compare(cx, git, vec![group("fix", vec![fix.clone()])]);
        cx.update(|_, cx| view.update(cx, |view, cx| view.discard(fix, cx)));
        cx.run_until_parked();
        assert!(!calls.lock().unwrap().iter().any(|call| call.contains("worktree remove")));
        let note = cx.update(|_, cx| view.read(cx).note.clone());
        assert_eq!(note.as_ref(), "mani/fix moved to another branch");
    }

    #[gpui::test]
    fn the_view_stays_on_its_launch_as_lanes_go(cx: &mut TestAppContext) {
        let (git, _) = git(&[]);
        let add = group("add", vec![lane("mani/add", "/w/add")]);
        let fix = group("fix", vec![lane("mani/fix", "/w/fix"), lane("mani/fix-3", "/w/fix-3")]);
        let (view, _ws, cx) = compare(cx, git, vec![add.clone(), fix]);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.group = 1;
                // `mani/fix-3` alone is a launch under its own name now.
                let left = group("fix-3", vec![lane("mani/fix-3", "/w/fix-3")]);
                view.set_groups(vec![add, left], cx);
                assert_eq!(view.lanes()[0].branch, "mani/fix-3");
            })
        });
    }

    #[gpui::test]
    fn one_launch_keeps_one_lane(cx: &mut TestAppContext) {
        let (git, _) = git(&[]);
        let lanes = vec![lane("mani/fix", "/w/fix"), lane("mani/fix-2", "/w/fix-2")];
        let (view, ws, cx) = compare(cx, git, vec![group("fix", lanes)]);
        let kept = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ws.read(cx).kept_lanes.iter().cloned().collect::<Vec<_>>())
        };
        let toggle = |path: &str, cx: &mut VisualTestContext| {
            let path = path.to_owned();
            cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_keep(path, cx)));
        };
        toggle("/w/fix", cx);
        assert_eq!(kept(cx), ["/w/fix"]);
        toggle("/w/fix-2", cx);
        assert_eq!(kept(cx), ["/w/fix-2"]);
        toggle("/w/fix-2", cx);
        assert!(kept(cx).is_empty());
    }

    #[gpui::test]
    fn a_new_lane_drops_the_keep_mark_of_its_folder_in_any_spelling(cx: &mut TestAppContext) {
        let (git, _) = git(&[]);
        let (_view, ws, cx) = compare(cx, git, vec![]);
        let kept = cx.update(|_, cx| {
            ws.update(cx, |ws, _| {
                // As `git worktree list` prints them.
                ws.kept_lanes.insert("C:/x/app.worktrees/mani-fix".to_owned());
                ws.kept_lanes.insert("C:/x/app.worktrees/mani-fix-2".to_owned());
                // As `worktree_path` makes the new one on Windows.
                ws.forget_kept(r"C:\x\app.worktrees\mani-fix");
                ws.kept_lanes.iter().cloned().collect::<Vec<_>>()
            })
        });
        assert_eq!(kept, ["C:/x/app.worktrees/mani-fix-2"]);
    }

    #[gpui::test]
    fn an_agent_pane_in_a_lane_keeps_it_from_a_discard(cx: &mut TestAppContext) {
        let (git, calls) = git(&[("/w/fix", "mani/fix")]);
        let fix = lane("mani/fix", "/w/fix");
        // An agent pane, which is no terminal: its folder below the lane's root.
        let leaf = json!({"type": "leaf", "id": "pane-1", "cwd": "/w/fix/src", "acp": {}});
        let tab = Tab { title: "Lane".into(), tree: leaf, workspace_id: None, open_root: None };
        let tabs = Tabs::from_session(vec![tab], 0, 1).unwrap();
        let (view, ws, cx) = compare_in(cx, git, vec![group("fix", vec![fix.clone()])], tabs);
        cx.update(|_, cx| {
            let ws = ws.read(cx);
            assert!(ws.panes.is_empty());
            assert_eq!(ws.panes_in_repos().0, [("1".to_owned(), "/w/fix/src".to_owned())]);
            assert_eq!(ws.lane_state("/w/fix", cx), "Agent pane");
            assert_eq!(ws.lane_state("/w/fix-2", cx), "No pane");
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.discard(fix, cx)));
        cx.run_until_parked();
        assert!(!calls.lock().unwrap().iter().any(|call| call.contains("worktree remove")));
        let note = cx.update(|_, cx| view.read(cx).note.clone());
        assert_eq!(note.as_ref(), "A pane is running in this worktree");
    }
}
