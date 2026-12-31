//! "Clean up worktrees…": the worktrees of a project with how each stands, when somebody last worked
//! in it and how much room it takes, and under them the folders a build makes again. Those that are
//! merged and have nothing to lose are ticked. What is ticked goes in one turn, each looked at once
//! more right before; it asks first only where something would be lost, and one Undo brings the
//! worktrees back.
//!
//! The sizes are counted while the card is open, one folder at a time.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, ScrollHandle, SharedString, WeakEntity,
    Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::{age, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{GitState, Project, checkout_name};
use trunkr_core::sftp::{format_size, visible_name};
use trunkr_git::pulls::Mark;
use trunkr_git::removal::Lost;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, Removed};
use trunkr_git::tidy::{Made, Rests, measure};
use trunkr_ui::{
    BoxState, Button, ButtonVariant, CardHandle, CardOptions, Choice, ChoiceKind, DialogOptions,
    Pressed, ScrollArea, Size, Tip, chrome, cut_text, flash_refused, hsla, open_card, open_dialog,
    pressable, rpx, tick_box,
};

use super::bring_back::Gone;
use super::commands::NO_PROJECT;
use super::follow::RESTED_MS;
use super::manage::REMOVED;
use super::new_worktree::NO_GIT;
use super::remove::{
    Errand, LEFT, NOT_THE_LOST, Question, Shown, Stays, Target, all_lost, some_names,
};
use super::there::NOT_CONNECTED;
use super::{WINDOWS, on_disk, shown_folder};
use crate::workspace::git::service_on;
use crate::workspace::sidebar::locked;
use crate::workspace::{Message, Workspace};

// Ctrl+K's "Clean up worktrees…", of the project the user is in.
gpui::actions!(workspace, [CleanUpWorktrees]);

pub(in crate::workspace) const CLEAN_UP: &str = "Clean up worktrees";
const WIDTH: f32 = 680.0;
const QUESTION_W: f32 = 500.0;
/// The list shows so high; more of it scrolls.
const LIST_H: f32 = 384.0;
const ROW: f32 = 28.0;
const RING: f32 = 2.0;
const USED_W: f32 = 86.0;
const SIZE_W: f32 = 78.0;
/// How often the numbers move while folders are counted.
const COUNTS: Duration = Duration::from_millis(250);
const NEXT: Duration = Duration::from_millis(50);
/// So many checkouts git is asked of at a time.
const AT_ONCE: usize = 4;

const BUILDS: &str =
    "Folders git ignores and a build makes again. The next build there takes longer";
const FETCHES: &str = "It is fetched again from the network, not built";
const GOES_WITH: &str = "Goes with its worktree";

/// How much a folder takes, as far as it is counted.
#[derive(Clone, Default)]
struct Sum {
    bytes: Arc<AtomicU64>,
    counted: bool,
}

impl Sum {
    fn now(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

/// A checkout of the project; the first is its own folder, which stays.
struct Row {
    folder: String,
    name: SharedString,
    /// `None` while git is asked.
    rests: Option<Result<Rests, String>>,
    /// All that git says of it is there.
    looked: bool,
    /// What is in it beside [`Row::made`].
    rest: Sum,
    made: Vec<Output>,
    /// The user's own tick.
    tick: Option<bool>,
}

struct Output {
    made: Made,
    sum: Sum,
    tick: Option<bool>,
}

impl Row {
    fn new(folder: &str, name: String) -> Row {
        Row {
            folder: folder.to_owned(),
            name: name.into(),
            rests: None,
            looked: false,
            rest: Sum::default(),
            made: Vec::new(),
            tick: None,
        }
    }

    fn size(&self) -> u64 {
        self.rest.now() + self.made.iter().map(|it| it.sum.now()).sum::<u64>()
    }

    fn is_counted(&self) -> bool {
        self.rest.counted && self.made.iter().all(|it| it.sum.counted)
    }

    fn used(&self) -> u64 {
        self.rests.as_ref().and_then(|it| it.as_ref().ok()).map_or(0, |rests| rests.used)
    }

    /// Nobody worked there for long.
    fn has_rested(&self) -> bool {
        let (used, now) = (self.used(), epoch_now_ms());
        used > 0 && now.saturating_sub(used) >= RESTED_MS
    }
}

/// What the window knows of a checkout, beside git.
#[derive(Default)]
struct Facts {
    /// Why it cannot go, in a word, and whole.
    kept: Option<(String, String)>,
    /// What runs in it and does not come back.
    ends: Option<String>,
    works: bool,
    unsaved: Option<String>,
    pull: Option<(u64, Mark)>,
}

/// How a worktree stands, in a few words each, and whether something of it would be lost.
fn stands(rests: &Rests, facts: &Facts) -> (Vec<String>, bool) {
    let mut words = Vec::new();
    let check = &rests.check;
    if let Some((short, _)) = &facts.kept {
        words.push(short.clone());
    }
    if check.gone {
        let what = if rests.away { "Its drive may be unplugged" } else { "Its folder is gone" };
        words.push(what.into());
        return (words, false);
    }
    let lost = all_lost(check, facts.unsaved.as_deref());
    match (facts.works, &facts.ends) {
        (true, _) => words.push("An agent works in it".into()),
        (_, Some(_)) => words.push("In use".into()),
        _ => {}
    }
    words.extend(lost.iter().map(|lost| lost.what.trim_end_matches('.').to_owned()));
    let merged = check.branch.as_ref().is_some_and(|(_, merged)| *merged);
    let pull = facts.pull.map(|(number, mark)| match mark {
        Mark::Merged => format!("#{number} merged"),
        Mark::Closed => format!("#{number} closed"),
        Mark::Draft => format!("#{number} is a draft"),
        _ => format!("#{number} open"),
    });
    match (pull, merged, rests.fresh) {
        (Some(pull), ..) => words.push(pull),
        (None, _, true) if !lost.is_empty() => {}
        (None, _, true) => words.push("Nothing committed yet".into()),
        (None, true, _) => words.push("Merged".into()),
        _ => {}
    }
    if rests.own > 0 {
        let many = if rests.own == 1 { "commit" } else { "commits" };
        words.push(format!("{} {many} only here", rests.own));
    } else if words.is_empty() {
        words.push(if check.branch.is_some() { "Pushed" } else { "On no branch" }.into());
    }
    (words, !lost.is_empty() || facts.ends.is_some())
}

/// Whether it goes unless the user says otherwise: its work is all taken in, or there never was any and
/// nobody was there for long. One whose pull request is still open is still worked on.
fn goes(row: &Row, facts: &Facts) -> bool {
    let Some(Ok(rests)) = &row.rests else { return false };
    let over = |(_, mark)| matches!(mark, Mark::Merged | Mark::Closed);
    if facts.kept.is_some() || stands(rests, facts).1 || !facts.pull.is_none_or(over) {
        return false;
    }
    let merged = rests.check.branch.as_ref().is_some_and(|(_, merged)| *merged);
    match rests.check.gone {
        true => !rests.away,
        false => merged && (!rests.fresh || row.has_rested()),
    }
}

/// `Remove 2 and free 14.4 GB`
fn does(worktrees: usize, bytes: u64) -> String {
    let size = (bytes > 0).then(|| format_size(bytes as f64));
    match (worktrees, size) {
        (0, None) => "Nothing ticked".into(),
        (0, Some(size)) => format!("Free {size}"),
        (n, None) => format!("Remove {n}"),
        (n, Some(size)) => format!("Remove {n} and free {size}"),
    }
}

pub(super) struct CleanUpCard {
    workspace: WeakEntity<Workspace>,
    /// One of the project's saved entries' ids.
    project: String,
    root: String,
    git: Arc<Git>,
    rows: Vec<Row>,
    /// The folders are counted.
    counted: bool,
    /// It counts, and asks git, as long as the card is open.
    watch: Watch,
    focus: FocusHandle,
    scroll: ScrollHandle,
    card: Option<CardHandle>,
}

impl Drop for CleanUpCard {
    fn drop(&mut self) {
        self.watch.cancel();
    }
}

/// The buttons, which stay in view under a long list.
struct Footer(Entity<CleanUpCard>);

impl CleanUpCard {
    /// Asks git of some checkouts at a time, and counts what each has once that is known.
    fn look(&self, cx: &mut Context<Self>) {
        let many = self.rows.len();
        for first in 0..AT_ONCE {
            self.look_at(first, cx);
        }
        cx.spawn(async move |this, cx| {
            for at in 0..many {
                let count = loop {
                    let count = |this: &mut Self, cx: &mut Context<Self>| {
                        this.rows[at].looked.then(|| this.count(at, cx))
                    };
                    match this.update(cx, count) {
                        Ok(Some(count)) => break count,
                        Ok(None) => cx.background_executor().timer(NEXT).await,
                        Err(_) => return,
                    }
                };
                count.await;
                let counted = this.update(cx, |this, cx| {
                    let row = &mut this.rows[at];
                    row.rest.counted = true;
                    row.made.iter_mut().for_each(|made| made.sum.counted = true);
                    this.counted = at + 1 == many;
                    this.changed(cx);
                });
                if counted.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(COUNTS).await;
                let goes_on = this.update(cx, |this, cx| {
                    this.changed(cx);
                    !this.counted
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Asks git of the checkout in row `first`, then of every [`AT_ONCE`]th after it.
    fn look_at(&self, first: usize, cx: &mut Context<Self>) {
        let all = (first..self.rows.len()).step_by(AT_ONCE);
        cx.spawn(async move |this, cx| {
            for at in all {
                let Ok(look) = this.update(cx, |this, cx| {
                    let (git, root) = (this.git.clone(), this.root.clone());
                    let path = on_disk(&this.rows[at].folder).1;
                    cx.background_executor().spawn(async move {
                        let rests = (at > 0).then(|| git.rests(&root, &path));
                        let gone = matches!(&rests, Some(Ok(rests)) if rests.check.gone);
                        let made = if gone { Ok(Vec::new()) } else { git.made_again(&root, &path) };
                        (rests, made.unwrap_or_default())
                    })
                }) else {
                    return;
                };
                let (rests, made) = look.await;
                let taken = this.update(cx, |this, cx| {
                    let row = &mut this.rows[at];
                    row.rests = rests;
                    let output = |made| Output { made, sum: Sum::default(), tick: None };
                    row.made = made.into_iter().map(output).collect();
                    row.looked = true;
                    this.changed(cx);
                });
                if taken.is_err() {
                    return;
                }
            }
            // GitHub may have answered while git was asked.
            if let Ok(workspace) = this.read_with(cx, |this, _| this.workspace.clone()) {
                let _ = workspace.update(cx, |ws, cx| ws.tell_clean_up(cx));
            }
        })
        .detach();
    }

    /// The pull requests of the worktrees in `folders` were merged, which git did not know of when it
    /// was asked: a squashed one has none of the branch's commits.
    fn were_merged(&self, folders: &[String], cx: &mut Context<Self>) {
        let unknown = |rests: &Option<Result<Rests, String>>| {
            let rests = rests.as_ref().and_then(|it| it.as_ref().ok());
            rests.and_then(|it| it.check.branch.as_ref()).is_some_and(|(_, merged)| !merged)
        };
        for (at, row) in self.rows.iter().enumerate().skip(1) {
            if !unknown(&row.rests) || !folders.contains(&row.folder) {
                continue;
            }
            let (git, root, path) =
                (self.git.clone(), self.root.clone(), on_disk(&row.folder).1.clone());
            let look = cx.background_executor().spawn(async move { git.rests(&root, &path) });
            cx.spawn(async move |this, cx| {
                let rests = look.await;
                let _ = this.update(cx, |this, cx| {
                    this.rows[at].rests = Some(rests);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Counts the folders of row `at`.
    fn count(&self, at: usize, cx: &App) -> gpui::Task<()> {
        let row = &self.rows[at];
        let folder = Path::new(&on_disk(&row.folder).1).to_owned();
        let outputs = row.made.iter().map(|it| (folder.join(&it.made.path), it.sum.bytes.clone()));
        let outputs: Vec<_> = outputs.collect();
        // Of the project's own folder only what can go is of interest.
        let rest = (at > 0).then(|| row.rest.bytes.clone());
        let watch = self.watch.clone();
        cx.background_executor().spawn(async move {
            for (output, sum) in &outputs {
                measure(output, &[], sum, &watch);
            }
            if let Some(rest) = rest {
                let without: Vec<&Path> = outputs.iter().map(|(output, _)| &**output).collect();
                measure(&folder, &without, &rest, &watch);
            }
        })
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn facts(&self, at: usize, cx: &App) -> Facts {
        let row = &self.rows[at];
        self.workspace.upgrade().map(|ws| ws.read(cx).facts_of(&row.folder, cx)).unwrap_or_default()
    }

    /// Whether the worktree of row `at` is ticked.
    fn is_ticked(&self, at: usize, facts: &Facts) -> bool {
        let row = &self.rows[at];
        let can = at > 0 && facts.kept.is_none() && matches!(row.rests, Some(Ok(_)));
        can && row.tick.unwrap_or_else(|| goes(row, facts))
    }

    /// Whether the build output `of` row `at` is ticked by itself.
    fn frees(&self, at: usize, of: usize, facts: &Facts) -> bool {
        let (row, output) = (&self.rows[at], &self.rows[at].made[of]);
        let in_use = facts.ends.is_some();
        !in_use && output.tick.unwrap_or_else(|| !output.made.fetched && row.has_rested())
    }

    /// The rows that go whole, the outputs that go alone, and how much that is.
    fn picked(&self, cx: &App) -> (Vec<usize>, Vec<(usize, usize)>, u64) {
        let (mut rows, mut outputs, mut bytes) = (Vec::new(), Vec::new(), 0);
        for (at, row) in self.rows.iter().enumerate() {
            let facts = self.facts(at, cx);
            if self.is_ticked(at, &facts) {
                rows.push(at);
                bytes += row.size();
                continue;
            }
            for (of, output) in row.made.iter().enumerate() {
                if self.frees(at, of, &facts) {
                    outputs.push((at, of));
                    bytes += output.sum.now();
                }
            }
        }
        (rows, outputs, bytes)
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.card.take() {
            card.close(window, cx);
        }
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (rows, outputs, _) = self.picked(cx);
        let Some(workspace) = self.workspace.upgrade() else { return };
        if rows.is_empty() && outputs.is_empty() {
            return;
        }
        let worktrees = rows.iter().filter_map(|&at| {
            let row = &self.rows[at];
            let check = row.rests.as_ref()?.as_ref().ok()?.check.clone();
            Some((row.folder.clone(), check, row.size()))
        });
        let worktrees = worktrees.collect();
        let outputs = outputs.iter().map(|&(at, of)| {
            let (row, output) = (&self.rows[at], &self.rows[at].made[of]);
            Free {
                folder: row.folder.clone(),
                of: row.name.to_string(),
                path: output.made.path.clone(),
                bytes: output.sum.now(),
            }
        });
        let outputs = outputs.collect();
        let (id, root) = (self.project.clone(), self.root.clone());
        let card = cx.entity();
        // It asks the card nothing, but may close it.
        workspace
            .update(cx, |ws, cx| ws.ask_clean_up(&id, root, worktrees, outputs, card, window, cx));
    }

    fn line(&self, row: Div, t: &ChromeTheme) -> Div {
        row.flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(ROW))
            .px(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
    }

    fn head(&self, title: &'static str, tip: Option<&'static str>, t: &ChromeTheme) -> AnyElement {
        let title = div().text_size(px(tokens::UI_FONT_XS)).child(title);
        let head = self.line(div(), t).text_color(hsla(t.text_faint)).items_end().pb(px(4.0));
        match tip {
            Some(tip) => head.child(Tip::new("clean-builds", tip, title)).into_any_element(),
            None => head.child(title).into_any_element(),
        }
    }

    fn size(&self, id: (&'static str, usize), sum: u64, counted: bool, t: &ChromeTheme) -> Div {
        let text = match (sum, counted) {
            (0, false) => "\u{2026}".to_owned(),
            (sum, _) => format_size(sum as f64),
        };
        let colour = if counted { t.text_dim } else { t.text_faint };
        div()
            .flex_none()
            .w(px(SIZE_W))
            .text_right()
            .text_color(hsla(colour))
            .debug_selector(move || format!("{}-{}", id.0, id.1))
            .child(text)
    }

    /// A row that a press ticks; `can`: whether it does.
    fn pressed_row(
        &self,
        id: SharedString,
        (ticked, can): (bool, bool),
        t: &ChromeTheme,
        press: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
        cells: impl FnOnce(Div) -> Div,
    ) -> AnyElement {
        let selector = id.clone();
        let state = if ticked { BoxState::Yes } else { BoxState::No };
        let tick = tick_box(state, t).when(!can, |tick| tick.opacity(0.4));
        let line = cells(self.line(div(), t).child(tick));
        let hover = hsla(t.hover_on(t.bg_elev));
        let line = line
            .id(id.clone())
            .rounded(rpx(tokens::CTL_RADIUS_SM))
            .debug_selector(move || selector.to_string())
            .when(can, |line| line.cursor_pointer().hover(move |line| line.bg(hover)));
        if !can {
            return line.into_any_element();
        }
        let this = cx.weak_entity();
        pressable(id, line, tokens::CTL_RADIUS_SM, move |_: &Pressed, window, cx| {
            let _ = this.update(cx, |this, cx| {
                press(this, window, cx);
                cx.notify();
            });
        })
        .into_any_element()
    }

    fn worktree_row(&self, at: usize, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let (row, facts) = (&self.rows[at], self.facts(at, cx));
        let ticked = self.is_ticked(at, &facts);
        let can = facts.kept.is_none() && matches!(row.rests, Some(Ok(_)));
        let (words, loses) = match &row.rests {
            None => ("Looking\u{2026}".to_owned(), false),
            Some(Err(why)) => (visible_name(why), false),
            Some(Ok(rests)) => {
                let (words, loses) = stands(rests, &facts);
                (words.join(" \u{b7} "), loses)
            }
        };
        let used = age(row.used(), epoch_now_ms()).unwrap_or_default();
        let gone = matches!(&row.rests, Some(Ok(rests)) if rests.check.gone);
        let size = (!gone).then(|| self.size(("clean-size", at), row.size(), row.is_counted(), t));
        let name = cut_text(("clean-name", at), row.name.clone());
        let words = cut_text(("clean-words", at), words).text_color(hsla(if loses {
            t.text
        } else {
            t.text_dim
        }));
        let words = match facts.kept.as_ref().map(|(_, whole)| whole.clone()) {
            Some(whole) => Tip::new(("clean-kept", at), whole, words).into_any_element(),
            None => words.into_any_element(),
        };
        let cells = |line: Div| {
            line.child(div().flex_1().min_w(px(0.0)).text_color(hsla(t.text)).child(name))
                .child(div().flex_1().min_w(px(0.0)).child(words))
                .child(div().flex_none().w(px(USED_W)).text_right().child(Tip::new(
                    ("clean-used", at),
                    "Last worked in",
                    div().child(used),
                )))
                .child(div().flex_none().w(px(SIZE_W)).children(size))
        };
        let press = move |this: &mut Self, _: &mut Window, _: &mut Context<Self>| {
            this.rows[at].tick = Some(!ticked);
        };
        self.pressed_row(format!("clean-row-{at}").into(), (ticked, can), t, press, cx, cells)
    }

    fn output_row(
        &self,
        (at, of): (usize, usize),
        with_its_row: bool,
        facts: &Facts,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (row, output) = (&self.rows[at], &self.rows[at].made[of]);
        let in_use = facts.ends.is_some();
        let ticked = with_its_row || self.frees(at, of, facts);
        let can = !with_its_row && !in_use;
        let n = at * 1000 + of;
        let words = match (with_its_row, facts.works, in_use) {
            (true, ..) => GOES_WITH,
            (_, true, _) => "An agent works there",
            (_, _, true) => "In use",
            _ if output.made.fetched => "Needs the network",
            _ => "",
        };
        let words = div().flex_1().min_w(px(0.0)).text_color(hsla(t.text_faint)).child(words);
        let words = match output.made.fetched && !with_its_row && !in_use {
            true => Tip::new(("clean-out-tip", n), FETCHES, words).flex_1().into_any_element(),
            false => words.into_any_element(),
        };
        let name = cut_text(("clean-out-name", n), visible_name(&output.made.path));
        let whose = cut_text(("clean-out-of", n), row.name.clone()).text_color(hsla(t.text_faint));
        let size = self.size(("clean-out-size", n), output.sum.now(), output.sum.counted, t);
        let cells = |line: Div| {
            let name = div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(tokens::SPACE_SM))
                .child(div().min_w(px(0.0)).text_color(hsla(t.text)).child(name))
                .child(div().flex_1().min_w(px(40.0)).child(whose));
            line.child(name).child(words).child(div().flex_none().w(px(USED_W))).child(size)
        };
        let press = move |this: &mut Self, _: &mut Window, _: &mut Context<Self>| {
            this.rows[at].made[of].tick = Some(!ticked);
        };
        self.pressed_row(format!("clean-out-{at}-{of}").into(), (ticked, can), t, press, cx, cells)
    }
}

impl Render for CleanUpCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let says = |text: &'static str| {
            let line = self.line(div(), &t).text_color(hsla(t.text_faint)).child(text);
            line.into_any_element()
        };
        let mut lines = Vec::new();
        if self.rows.len() > 1 {
            lines.push(self.head("Worktrees", None, &t));
            lines.extend((1..self.rows.len()).map(|at| self.worktree_row(at, &t, cx)));
        }
        let mut outputs = Vec::new();
        for at in 0..self.rows.len() {
            let facts = self.facts(at, cx);
            let goes = self.is_ticked(at, &facts);
            let its = 0..self.rows[at].made.len();
            outputs.extend(its.map(|of| self.output_row((at, of), goes, &facts, &t, cx)));
        }
        if !outputs.is_empty() {
            lines.push(self.head("Build output", Some(BUILDS), &t));
            lines.append(&mut outputs);
        } else if self.rows.len() == 1 {
            lines.push(says(match self.counted {
                true => "No worktree beside the project's folder, and no build output",
                false => "Looking\u{2026}",
            }));
        }
        let height = (lines.len() as f32 * ROW).min(LIST_H);
        // The ring of the row with the keyboard is around it.
        let list = div().flex().flex_col().pl(px(RING)).pr(px(8.0)).children(lines);
        let list = ScrollArea::new("clean-list", &self.scroll).bar_in_margin().child(list);
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .ml(px(-tokens::SPACE_SM - RING))
            .mr(px(-tokens::SPACE_SM))
            .pb(px(tokens::SPACE_SM))
            .child(div().h(px(height)).child(list))
    }
}

impl Render for Footer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, outputs, bytes) = self.0.read(cx).picked(cx);
        let looks = self.0.read(cx).rows.iter().any(|row| !row.looked);
        let nothing = rows.is_empty() && outputs.is_empty();
        let says = match (rows.len(), nothing) {
            (_, true) if looks => "Looking\u{2026}".into(),
            (_, true) => does(0, 0),
            // Not counted yet.
            (0, _) if bytes == 0 => "Free build output".into(),
            (n, _) => does(n, bytes),
        };
        let card = self.0.clone();
        let cancel = Button::new("clean-cancel", "Cancel").size(Size::Regular);
        let cancel = cancel.on_press(move |_, window, cx| {
            card.update(cx, |card, cx| card.close(window, cx));
        });
        let card = self.0.clone();
        let go = Button::new("clean-go", says)
            .variant(ButtonVariant::Primary)
            .size(Size::Regular)
            .disabled(nothing)
            .on_press(move |_, window, cx| card.update(cx, |card, cx| card.go(window, cx)));
        div().flex().justify_end().gap(px(tokens::SPACE_SM)).child(cancel).child(go)
    }
}

/// A folder of build output that goes.
struct Free {
    /// The checkout it is in, and what that is called.
    folder: String,
    of: String,
    path: String,
    bytes: u64,
}

enum Step {
    Remove { target: Box<Target>, shown: Shown, bytes: u64 },
    Free(Free),
}

/// What was ticked, while it goes.
pub(super) struct Cleaning {
    /// The project's folder, and git's root of it.
    project: String,
    root: String,
    left: VecDeque<Step>,
    /// What the worktree takes that goes now.
    bytes: u64,
    /// How many worktrees should go, and those that went.
    worktrees: usize,
    removed: Vec<String>,
    gone: Vec<Gone>,
    /// The question named what is lost.
    loses: bool,
    freed: u64,
    outputs: Vec<String>,
    /// What is still there, and why.
    stays: Vec<(String, String)>,
}

impl Cleaning {
    pub(super) fn is_in(&self, moves: &Moves) -> bool {
        moves.to(&self.project).is_some()
    }
}

impl Workspace {
    pub(in crate::workspace) fn clean_up_here(
        &mut self,
        _: &CleanUpWorktrees,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.chosen_project() {
            Some(id) => self.clean_up_worktrees(&id, window, cx),
            None => flash_refused(window, cx, NO_PROJECT),
        }
    }

    /// "Clean up worktrees…" of project `id`.
    pub(in crate::workspace) fn clean_up_worktrees(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).cloned() else {
            return flash_refused(window, cx, REMOVED);
        };
        if on_disk(&project.folder).0 != Disk::Here {
            return flash_refused(window, cx, "Not for projects on a server");
        }
        if !self.is_reachable(&project.folder) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        let root = self.trusted_root(id).filter(|_| project.git == GitState::Repo);
        let Some(root) = root else { return flash_refused(window, cx, NO_GIT) };
        if self.projects.cleaning.is_some() {
            return flash_refused(window, cx, "Still cleaning up");
        }
        let rows = project.checkouts.iter().enumerate().map(|(row, checkout)| {
            let name = match row {
                0 => "Main folder".to_owned(),
                _ => {
                    checkout_name(checkout, false).unwrap_or_else(|| shown_folder(&checkout.folder))
                }
            };
            Row::new(&checkout.folder, visible_name(&name))
        });
        let rows: Vec<Row> = rows.collect();
        let (git, workspace) = (service_on(&Disk::Here, cx), cx.weak_entity());
        let card = cx.new(|cx| {
            let card = CleanUpCard {
                workspace,
                project: project.id.clone(),
                root,
                git,
                rows,
                counted: false,
                watch: Watch::default(),
                focus: cx.focus_handle(),
                scroll: ScrollHandle::new(),
                card: None,
            };
            card.look(cx);
            card
        });
        let opts = CardOptions {
            title: format!("{CLEAN_UP} \u{b7} {}", visible_name(&project.name)).into(),
            content: card.clone().into(),
            focus: card.read(cx).focus.clone(),
            width: WIDTH,
            form: true,
            can_dismiss: None,
            close_button: true,
        };
        let handle = open_card(window, cx, opts, |_, _| {});
        if let Some(handle) = &handle {
            let footer = cx.new(|cx| {
                cx.observe(&card, |_, _, cx| cx.notify()).detach();
                Footer(card.clone())
            });
            handle.footer(footer, cx);
        }
        self.projects.clean_up_card = Some((project.folder.clone(), card.downgrade()));
        card.update(cx, |card, _| card.card = handle);
        // Also of the rows that the sidebar does not show.
        self.look_at_work(cx);
    }

    /// The card while it is open, with the folder of its project.
    pub(super) fn clean_up_of(&self) -> Option<(&str, Entity<CleanUpCard>)> {
        let (folder, card) = self.projects.clean_up_card.as_ref()?;
        Some((folder, card.upgrade()?))
    }

    /// Tells the card which pull requests were merged.
    pub(super) fn tell_clean_up(&self, cx: &mut Context<Self>) {
        let Some((folder, card)) = self.clean_up_of() else { return };
        let is = |project: &Project| same_path(&project.folder, folder, WINDOWS);
        let Some(at) = self.projects.built.iter().position(is) else { return };
        let rows = self.projects.built[at].checkouts.iter().enumerate();
        let merged = rows.filter(|(row, _)| {
            self.work_at((at, *row)).pull.is_some_and(|pull| pull.merged().is_some())
        });
        let merged: Vec<String> = merged.map(|(_, row)| row.folder.clone()).collect();
        card.update(cx, |card, cx| card.were_merged(&merged, cx));
    }

    /// What the window knows of the checkout in `folder`.
    fn facts_of(&self, folder: &str, cx: &App) -> Facts {
        let Some(spot) = self.spot_in(folder) else {
            let gone = "No longer listed".to_owned();
            return Facts { kept: Some((gone.clone(), gone)), ..Facts::default() };
        };
        let checkout = &self.projects.built[spot.0].checkouts[spot.1];
        let Some(place) = self.place_at(spot) else { return Facts::default() };
        let both = |text: String| Some((text.clone(), text));
        let used = (spot.1 > 0).then(|| self.used_from_outside(&place)).flatten();
        let kept = match () {
            _ if checkout.locked.is_some() => {
                Some(("Locked".into(), locked(checkout.locked.as_deref().unwrap_or_default())))
            }
            _ if self.is_removing(folder) => both("Being removed".into()),
            _ if self.is_setting_up(folder) => both("Its setup is running".into()),
            _ => used.map(|pane| {
                let pane = visible_name(&self.pane_label(pane, cx));
                ("In use".into(), format!("\u{201c}{pane}\u{201d} still works in this folder"))
            }),
        };
        let panes: Vec<PaneId> = self
            .panes_in(folder)
            .into_iter()
            .filter(|(_, at)| self.spot_of_folder(at) == Some(spot))
            .map(|(pane, _)| pane)
            .chain(self.panes_of(&place))
            .collect();
        let panes = without_twice(panes);
        let files = self.files.as_ref();
        Facts {
            kept,
            ends: self.ends_in(&panes, cx).said(),
            works: panes.iter().any(|&pane| self.is_amid_turn(pane, cx)),
            unsaved: files.and_then(|files| files.read(cx).unsaved_in(folder, cx)),
            pull: self.work_at(spot).pull.map(|pull| (pull.number, pull.mark())),
        }
    }

    /// Removes `worktrees` (each with what the list was drawn from) and frees `outputs`, once the user
    /// agreed to what is lost. `card` closes then.
    #[allow(clippy::too_many_arguments)]
    fn ask_clean_up(
        &mut self,
        id: &str,
        root: String,
        worktrees: Vec<(String, trunkr_git::removal::RemovalCheck, u64)>,
        outputs: Vec<Free>,
        card: Entity<CleanUpCard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).map(|project| project.folder.clone()) else {
            return flash_refused(window, cx, REMOVED);
        };
        let (mut left, mut lost, mut ends) = (VecDeque::new(), Vec::new(), Vec::new());
        let mut stays = Vec::new();
        for (folder, check, bytes) in worktrees {
            let Some(target) = self.target_in(id, &folder, Errand::CleanUp, window, cx) else {
                return;
            };
            let shown = self.shown_now(&target, check, cx);
            let all = all_lost(&shown.check, shown.unsaved.as_deref()).into_iter();
            lost.extend(all.map(|it| Lost { what: format!("{}: {}", target.name, it.what), ..it }));
            let runs = self.ends_in(&shown.panes, cx).said();
            ends.extend(runs.map(|runs| format!("{}: {runs}", target.name)));
            if shown.check.branch.as_ref().is_some_and(|(_, merged)| !merged) {
                stays.push(target.name.clone());
            }
            left.push_back(Step::Remove { target: Box::new(target), shown, bytes });
        }
        let worktrees = left.len();
        left.extend(outputs.into_iter().map(Step::Free));
        let loses = !lost.is_empty();
        let cleaning = Cleaning {
            project,
            root,
            left,
            bytes: 0,
            worktrees,
            removed: Vec::new(),
            gone: Vec::new(),
            loses,
            freed: 0,
            outputs: Vec::new(),
            stays: Vec::new(),
        };
        if !loses && ends.is_empty() {
            window.defer(cx, move |window, cx| {
                card.update(cx, |card, cx| card.close(window, cx));
            });
            return self.clean_up(cleaning, window, cx);
        }
        let mut lines = vec![match worktrees {
            1 => "Its folder is deleted.".to_owned(),
            n => format!("The {n} folders are deleted."),
        }];
        match stays.len() {
            0 => {}
            1 if worktrees == 1 => lines.push("The branch stays.".into()),
            _ => lines.push(format!("The branch stays of {}.", some_names(&stays, 3, ", "))),
        }
        lines.append(&mut ends);
        let title = match worktrees {
            1 => "Remove 1 worktree?".to_owned(),
            n => format!("Remove {n} worktrees?"),
        };
        let yes = if loses { "Remove and lose them" } else { "Remove" };
        let yes = Choice::new(yes, ChoiceKind::Danger, true);
        let no = Choice::new("Cancel", ChoiceKind::Normal, false);
        let mut opts = DialogOptions::new(title, vec![no, yes]);
        let question = Question { tip: shown_folder(&cleaning.project), lines, lost };
        opts.content = Some(cx.new(|_| question).into());
        opts.width = QUESTION_W;
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            open_dialog(window, cx, opts, move |yes, window, cx| {
                if yes {
                    card.update(cx, |card, cx| card.close(window, cx));
                    let _ = this.update(cx, |ws, cx| ws.clean_up(cleaning, window, cx));
                }
            });
        });
    }

    fn clean_up(&mut self, cleaning: Cleaning, window: &mut Window, cx: &mut Context<Self>) {
        if self.projects.cleaning.is_some() {
            return flash_refused(window, cx, "Still cleaning up");
        }
        self.projects.cleaning = Some(cleaning);
        self.clean_up_next(window, cx);
    }

    fn clean_up_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cleaning) = &mut self.projects.cleaning else { return };
        match cleaning.left.pop_front() {
            Some(Step::Remove { target, shown, bytes }) => {
                cleaning.bytes = bytes;
                self.remove_worktree(*target, shown, window, cx)
            }
            Some(Step::Free(free)) => self.free(free, window, cx),
            None => {
                if let Some(cleaning) = self.projects.cleaning.take() {
                    self.say_clean(cleaning, cx);
                }
            }
        }
    }

    fn free(&mut self, free: Free, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cleaning) = &mut self.projects.cleaning else { return };
        let (root, whole) = (cleaning.root.clone(), format!("{} in {}", free.path, free.of));
        let facts = self.facts_of(&free.folder, cx);
        let why = match facts.ends.or(facts.kept.map(|(_, why)| why)) {
            Some(why) => Some(why),
            None => (!self.is_reachable(&free.folder)).then(|| NOT_CONNECTED.to_owned()),
        };
        if let Some(why) = why {
            return self.it_stayed(whole, why, window, cx);
        }
        self.mark_removing(&free.folder, Some("Freeing\u{2026}"), false, cx);
        let (disk, path) = on_disk(&free.folder);
        let name = free.path.clone();
        let work = move |git: &Git| git.free(&root, &path, &name);
        self.in_background_on(&disk, window, cx, work, move |ws, done, window, cx| {
            ws.unmark_removing(&free.folder, cx);
            if let Err(why) = done {
                return ws.it_stayed(whole, why, window, cx);
            }
            if let Some(cleaning) = &mut ws.projects.cleaning {
                cleaning.freed += free.bytes;
                cleaning.outputs.push(whole);
            }
            ws.clean_up_next(window, cx);
        });
    }

    fn it_stayed(
        &mut self,
        what: String,
        why: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cleaning) = &mut self.projects.cleaning {
            cleaning.stays.push((what, why.trim_end_matches('.').to_owned()));
        }
        self.clean_up_next(window, cx);
    }

    /// The worktree of `target` did not go. The others do.
    pub(super) fn clean_up_stays(
        &mut self,
        target: &Target,
        why: Stays,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let why = match why {
            Stays::More(_) => "Somebody worked in it meanwhile".to_owned(),
            Stays::UsedBy(pane) => {
                let pane = visible_name(&self.pane_label(pane, cx));
                format!("\u{201c}{pane}\u{201d} works in this folder")
            }
            Stays::InUse(why) | Stays::Failed(why) => why,
        };
        self.it_stayed(target.name.clone(), why, window, cx);
    }

    /// The worktree of `target` went.
    pub(super) fn cleaned_up(
        &mut self,
        target: &Target,
        removed: &Removed,
        gone: Option<Gone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cleaning) = &mut self.projects.cleaning {
            cleaning.removed.push(target.name.clone());
            cleaning.freed += cleaning.bytes;
            match removed.left {
                true => cleaning.stays.push((target.name.clone(), LEFT.into())),
                false => cleaning.gone.extend(gone),
            }
        }
        self.clean_up_next(window, cx);
    }

    /// One message for all of it.
    fn say_clean(&mut self, done: Cleaning, cx: &mut Context<Self>) {
        self.project_changed(&done.project, cx);
        let size = (done.freed > 0).then(|| format_size(done.freed as f64));
        let title = match (done.removed.as_slice(), done.outputs.len()) {
            ([], 0) => "Nothing went".to_owned(),
            ([], _) => format!("Freed {}", size.clone().unwrap_or_else(|| "build output".into())),
            ([one], _) if done.worktrees == 1 => format!("Removed {one}"),
            (some, _) if some.len() < done.worktrees => {
                format!("Removed {} of {} worktrees", some.len(), done.worktrees)
            }
            (all, _) => format!("Removed {} worktrees", all.len()),
        };
        let stays: Vec<String> =
            done.stays.iter().map(|(what, why)| format!("{what}: {why}")).collect();
        let line = match (stays.as_slice(), &size) {
            ([], _) if done.removed.is_empty() => some_names(&done.outputs, 2, ", "),
            ([], Some(size)) => format!("{size} free again"),
            ([], None) => "Undo brings them back".to_owned(),
            ([one], _) => one.clone(),
            (many, _) => format!("{} are still there", many.len()),
        };
        let mut why = stays;
        if done.loses && !done.gone.is_empty() {
            why.push(NOT_THE_LOST.to_owned());
        }
        let said = match done.stays.is_empty() {
            true => Message::news(title, line),
            false => Message::failed(title, line),
        };
        let said = if why.is_empty() { said } else { said.why(why.join("\n")) };
        let said = match done.gone.is_empty() {
            true => said,
            false => Self::with_undo(said, done.gone),
        };
        self.say(said, cx);
    }
}

/// `panes`, each once: a tab of a checkout works in its folder too.
fn without_twice(mut panes: Vec<PaneId>) -> Vec<PaneId> {
    panes.sort_unstable();
    panes.dedup();
    panes
}
