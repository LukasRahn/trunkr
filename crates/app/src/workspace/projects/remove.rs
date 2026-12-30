//! "Remove worktree…": a look at what would be lost, the question that says so, and the removal, which
//! looks once more after the programs in the folder ended. Nothing goes that the question did not
//! name: git's `--force` only after it, and a branch only once it is merged. Also "Clean up…", for a
//! worktree whose folder is gone and that git still lists.

use std::thread;
use std::time::{Duration, Instant};

use gpui::{App, Context, IntoElement, SharedString, Task, Window, div, prelude::*, px};
use trunkr_askpass::peer;
use trunkr_core::chrome::tokens;
use trunkr_core::folder_move::Moves;
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::PaneId;
use trunkr_core::projects::{
    Place, TabFacts, checkout_name, folder_of, has_folder, listing_key, place_of,
};
use trunkr_core::session::Tab;
use trunkr_core::sftp::visible_name;
use trunkr_core::tree;
use trunkr_git::removal::{Lost, RemovalCheck};
use trunkr_git::service::{Git, RemoveFailed, Removed};
use trunkr_ui::{
    Choice, ChoiceKind, DialogOptions, Tip, chrome, cut_text, flash_refused, hsla, open_dialog,
};

use super::manage::REMOVED;
use super::new_worktree::NO_GIT;
use super::there::NOT_CONNECTED;
use super::{WINDOWS, on_disk, shown_folder};
use crate::servers;
use crate::workspace::{Message, Workspace};

/// How long a look takes before the row says that there is one.
const QUIET: Duration = Duration::from_millis(300);
/// How long the programs of the folder get to end.
const ENDS_WITHIN: Duration = Duration::from_secs(5);
/// How many files a row of the question names, and how many its tooltip.
const NAMED: usize = 3;
const NAMED_ON_HOVER: usize = 20;
const WIDTH: f32 = 500.0;

/// A worktree on its way out.
pub(in crate::workspace) struct Removing {
    folder: String,
    /// What its row says; nothing yet where a look just began.
    says: Option<&'static str>,
    /// Its programs end and git deletes it: nothing new starts there.
    ends: bool,
}

impl Removing {
    pub(super) fn is_in(&self, moves: &Moves) -> bool {
        moves.to(&self.folder).is_some()
    }
}

/// The worktree a removal is about.
#[derive(Clone)]
struct Target {
    root: String,
    place: Place,
    name: String,
}

/// What a question said, to be true once more when the worktree goes.
#[derive(Clone)]
struct Shown {
    check: RemovalCheck,
    /// The panes that end with it.
    panes: Vec<PaneId>,
    /// The open document that is not saved.
    unsaved: Option<String>,
}

enum End {
    /// There is more to lose than the question said.
    More(RemovalCheck),
    Removed(Removed),
    Failed(RemoveFailed),
}

/// Waits until none of `programs` (a process and its start) runs any more.
fn wait_until_ended(programs: &[(u32, u64)]) {
    let until = Instant::now() + ENDS_WITHIN;
    let runs = |program: &(u32, u64)| peer::root(program.0) == Some(*program);
    while programs.iter().any(runs) && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
}

/// Removes the worktree in `folder`, as long as nothing is lost that `shown` does not name.
fn remove(
    git: &Git,
    root: &str,
    folder: &str,
    panes: &[(String, String)],
    shown: &RemovalCheck,
) -> End {
    let panes: Vec<(&str, &str)> = panes.iter().map(|(id, at)| (&**id, &**at)).collect();
    let look = || {
        let failed = |error| End::Failed(RemoveFailed { error, needs_force: false, in_use: false });
        match git.removal_check(root, folder) {
            Err(why) => Err(failed(why)),
            Ok(check) if check.says_more_than(shown) => Err(End::More(check)),
            Ok(check) => Ok(check),
        }
    };
    let check = match look() {
        Ok(check) => check,
        Err(end) => return end,
    };
    let force = check.force || !check.changed.is_empty();
    match git.remove_worktree(root, &panes, folder, force) {
        Ok(removed) => End::Removed(removed),
        // A file changed after the look.
        Err(failed) if failed.needs_force => look().map_or_else(|end| end, |_| End::Failed(failed)),
        Err(failed) => End::Failed(failed),
    }
}

/// `2 agents and 1 terminal in it end.`; `None`: nothing runs there.
fn what_ends(agents: usize, terminals: usize) -> Option<String> {
    let end = if agents + terminals == 1 { "ends" } else { "end" };
    let runs = trunkr_core::dialog::Running { agents, terminals };
    runs.said().map(|what| format!("{what} in it {end}."))
}

/// What the question says over the list of what is lost.
fn says(folder: &str, check: &RemovalCheck, runs: (usize, usize), saved: usize) -> Vec<String> {
    let mut lines = vec![match check.gone {
        true => "Its folder is gone already. git forgets it.".to_owned(),
        false => format!("Folder {folder} is deleted."),
    }];
    lines.extend(check.branch.as_ref().map(|(_, merged)| {
        let line =
            if *merged { "The branch is merged and is deleted too." } else { "The branch stays." };
        line.to_owned()
    }));
    lines.extend(what_ends(runs.0, runs.1));
    lines.extend(match saved {
        0 => None,
        1 => Some("Its saved tab stays.".to_owned()),
        n => Some(format!("Its {n} saved tabs stay.")),
    });
    lines
}

/// Everything that is lost: what git's folder has, and the document that is open and not saved.
fn all_lost(check: &RemovalCheck, unsaved: Option<&str>) -> Vec<Lost> {
    let open = unsaved.map(|path| {
        let name = visible_name(path.rsplit('/').next().unwrap_or(path));
        Lost { what: format!("{name} is not saved."), names: Vec::new() }
    });
    check.lost().into_iter().chain(open).collect()
}

/// `a.rs, b.rs, c.rs, 2 more`
fn some_names(names: &[String], most: usize, between: &str) -> String {
    let mut shown: Vec<String> = names.iter().take(most).cloned().collect();
    if names.len() > most {
        shown.push(format!("{} more", names.len() - most));
    }
    shown.join(between)
}

/// The text of the question.
struct Question {
    folder: String,
    lines: Vec<String>,
    lost: Vec<Lost>,
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let lines = self.lines.iter().enumerate().map(|(at, line)| {
            let text = cut_text(("remove-line", at), line.clone());
            match at {
                0 => Tip::new("remove-folder", shown_folder(&self.folder), text).into_any_element(),
                _ => text.into_any_element(),
            }
        });
        let row = |(at, lost): (usize, &Lost)| {
            let names = some_names(&lost.names, NAMED, ", ");
            let whole = some_names(&lost.names, NAMED_ON_HOVER, "\n");
            let what = div().flex_none().text_color(hsla(t.text)).child(lost.what.clone());
            let row = div().flex().gap(px(tokens::SPACE_MD)).min_w(px(0.0)).child(what);
            if lost.names.is_empty() {
                return row.into_any_element();
            }
            let names = div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(names);
            let id = SharedString::from(format!("remove-lost-{at}"));
            row.child(Tip::new(id, whole, names).flex_1().min_w(px(0.0))).into_any_element()
        };
        let lost = (!self.lost.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .mt(px(tokens::SPACE_MD))
                .child(div().text_color(hsla(t.danger)).child("These are lost:"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .pl(px(tokens::SPACE_MD))
                        .children(self.lost.iter().enumerate().map(row)),
                )
        });
        div()
            .flex()
            .flex_col()
            .mb(px(tokens::SPACE_LG))
            .text_size(px(tokens::UI_FONT_MD))
            .line_height(gpui::relative(1.5))
            .text_color(hsla(t.text_dim))
            .children(lines)
            .children(lost)
    }
}

impl Workspace {
    fn removing(&self, folder: &str) -> Option<&Removing> {
        self.projects.removing.iter().find(|r| same_path(&r.folder, folder, WINDOWS))
    }

    /// Whether the worktree in `folder` is looked at for its removal, or goes.
    pub(in crate::workspace) fn is_removing(&self, folder: &str) -> bool {
        self.removing(folder).is_some()
    }

    /// Whether what runs in `folder` ends, and the folder with it.
    pub(super) fn is_ending(&self, folder: &str) -> bool {
        self.removing(folder).is_some_and(|removing| removing.ends)
    }

    /// What the row of the checkout in `folder` says while it goes.
    pub(in crate::workspace) fn removal_says(&self, folder: &str) -> Option<&'static str> {
        self.removing(folder)?.says
    }

    fn mark_removing(
        &mut self,
        folder: &str,
        says: Option<&'static str>,
        ends: bool,
        cx: &mut Context<Self>,
    ) {
        self.unmark_removing(folder, cx);
        self.projects.removing.push(Removing { folder: folder.to_owned(), says, ends });
    }

    fn unmark_removing(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.projects.removing.retain(|r| !same_path(&r.folder, folder, WINDOWS));
        cx.notify();
    }

    /// "Remove worktree…" and "Clean up…" on the checkout in `folder` of project `id`.
    pub(in crate::workspace) fn ask_remove_worktree(
        &mut self,
        id: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.project_of_entry(id);
        let on = |p: &&trunkr_core::projects::Project| {
            p.checkouts.iter().skip(1).position(|c| same_path(&c.folder, folder, WINDOWS))
        };
        let there = project.and_then(|p| Some((p, &p.checkouts[on(&p)? + 1])));
        let Some((project, checkout)) = there else {
            let why = if project.is_none() { REMOVED } else { "It is no longer listed" };
            return flash_refused(window, cx, why);
        };
        let Some(root) = self.trusted_root(id) else {
            return flash_refused(window, cx, NO_GIT);
        };
        if !self.is_reachable(&project.folder) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        let name = checkout_name(checkout, false).unwrap_or_else(|| shown_folder(folder));
        let target = Target {
            root,
            place: Place::here(&project.folder, &checkout.folder),
            name: visible_name(&name),
        };
        if self.is_removing(folder) || self.is_used_from_outside(&target, cx) {
            return;
        }
        self.check_removal(target, window, cx);
    }

    /// Says so where a pane of a tab that belongs elsewhere works in the folder: it would not end with
    /// the worktree, and nobody closes it unasked.
    fn is_used_from_outside(&mut self, target: &Target, cx: &mut Context<Self>) -> bool {
        let folder = &target.place.folder;
        let own = |pane: PaneId| {
            self.place_of_pane(pane).is_some_and(|at| at.same(&target.place, WINDOWS))
        };
        let mut used = self.panes_in(folder);
        used.retain(|&(pane, _)| !own(pane));
        let Some(pane) = used.into_iter().map(|(pane, _)| pane).min() else { return false };
        let line = format!(
            "\u{201c}{}\u{201d} still works in this folder",
            visible_name(&self.pane_label(pane, cx))
        );
        let said = Message::failed(target.name.clone(), line);
        let show = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.select_tab_of(pane, window, cx);
            ws.activate_in_main(pane, window, cx);
        };
        self.say(said.action("Show it", show), cx);
        true
    }

    /// The panes that run in `folder` or below it, and where. On a server a pane is where it was
    /// opened.
    fn panes_in(&self, folder: &str) -> Vec<(PaneId, String)> {
        let live = self.panes.iter().filter(|&(&pane, _)| self.is_live(pane));
        let at = live.filter_map(|(&pane, p)| match p.launch.ssh {
            Some(_) => Some((pane, p.launch.server_place()?.text())),
            None => Some((pane, self.pane_folder(pane)?.to_string_lossy().into_owned())),
        });
        at.filter(|(_, at)| inside(at, folder, WINDOWS)).collect()
    }

    /// Looks at what would be lost, then asks.
    fn check_removal(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let folder = target.place.folder.clone();
        self.mark_removing(&folder, None, false, cx);
        cx.spawn({
            let folder = folder.clone();
            async move |this, cx| {
                cx.background_executor().timer(QUIET).await;
                let _ = this.update(cx, |ws, cx| {
                    let here = |r: &&mut Removing| r.folder == folder && !r.ends;
                    if let Some(removing) = ws.projects.removing.iter_mut().find(here) {
                        removing.says = Some("Checking\u{2026}");
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let root = target.root.clone();
        let (disk, path) = on_disk(&folder);
        let look = move |git: &Git| git.removal_check(&root, &path);
        self.in_background_on(&disk, window, cx, look, move |ws, check, window, cx| {
            ws.unmark_removing(&folder, cx);
            match check {
                Ok(check) => ws.ask_removal(target, check, window, cx),
                Err(why) => ws.not_removed(&target, &why, cx),
            }
        });
    }

    fn not_removed(&mut self, target: &Target, why: &str, cx: &mut Context<Self>) {
        self.say(Message::failed(target.name.clone(), format!("Not removed. {why}")), cx);
    }

    /// The tabs that belong to `place`.
    fn tabs_of(&self, place: &Place) -> Vec<usize> {
        let here = |&i: &usize| self.place_of_tab(i).is_some_and(|at| at.same(place, WINDOWS));
        (0..self.tabs.count()).filter(here).collect()
    }

    /// What the window knows of the worktree now, beside what git said of it.
    fn shown_now(&self, target: &Target, check: RemovalCheck, cx: &App) -> Shown {
        let tabs = self.tabs_of(&target.place);
        let panes = tabs.into_iter().flat_map(|index| self.panes_in_tab(index)).collect();
        let files = self.files.as_ref();
        let unsaved = files.and_then(|f| f.read(cx).unsaved_in(&target.place.folder, cx));
        Shown { check, panes, unsaved }
    }

    fn ask_removal(
        &mut self,
        target: Target,
        check: RemovalCheck,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project, checkout)) = self.spot_of_place(&target.place) else {
            return flash_refused(window, cx, "It is no longer listed");
        };
        let shown = self.shown_now(&target, check, cx);
        let agents = self.agents_in(&target.place, cx).len();
        let runs = shown.panes.iter().filter(|&&pane| self.is_live(pane) && !self.no_shell(pane));
        let terminals = runs.count().saturating_sub(agents);
        let saved = &self.projects.built[project].checkouts[checkout].saved;
        let folder = shown_folder(&target.place.folder);
        let lines = says(&folder, &shown.check, (agents, terminals), saved.len());
        let lost = all_lost(&shown.check, shown.unsaved.as_deref());
        let (what, yes, kind) = match (shown.check.gone, lost.is_empty()) {
            (true, _) => ("Clean up", "Clean up", ChoiceKind::Primary),
            (_, true) => ("Remove worktree", "Remove", ChoiceKind::Danger),
            (_, false) => ("Remove worktree", "Remove and lose them", ChoiceKind::Danger),
        };
        let yes = Choice::new(yes, kind, true);
        let question = Question { folder: target.place.folder.clone(), lines, lost };
        let title = format!("{what} \u{201c}{}\u{201d}?", target.name);
        let no = Choice::new("Cancel", ChoiceKind::Normal, false);
        let mut opts = DialogOptions::new(title, vec![no, yes]);
        opts.content = Some(cx.new(|_| question).into());
        opts.width = WIDTH;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| ws.remove_worktree(target, shown, window, cx));
            }
        });
    }

    /// The user agreed to lose what `shown` says: the tabs close, their programs end, and once nothing
    /// new is found the worktree goes.
    fn remove_worktree(
        &mut self,
        target: Target,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = target.place.folder.clone();
        if self.is_removing(&folder) || self.is_used_from_outside(&target, cx) {
            return;
        }
        // The question may have been up for long.
        if !self.is_reachable(&folder) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        if let Some(check) = self.found_more(&target, &shown, cx) {
            return self.ask_removal(target, check, window, cx);
        }
        self.mark_removing(&folder, Some("Removing\u{2026}"), true, cx);
        // On a server they end with their terminals there, not with the ssh of their panes. Their
        // tabs know those, so they stay until each has ended: git would remove the folder under an
        // agent at work.
        let there = shown.panes.iter().filter_map(|pane| {
            let launch = &self.panes.get(pane)?.launch;
            Some((launch.server_place()?.profile, launch.ssh_session.clone()?))
        });
        let there: Vec<(String, String)> = there.collect();
        if there.is_empty() {
            return self.close_and_remove(target, shown, window, cx);
        }
        let end =
            |(profile, id): &(String, String)| servers::end_terminal(profile, id, &target.name, cx);
        let ends = there.iter().map(end);
        let ends: Vec<Task<bool>> = ends.collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut all = true;
            for end in ends {
                all &= end.await;
            }
            let _ = this.update_in(cx, |ws, window, cx| {
                if all {
                    if let Some(check) = ws.found_more(&target, &shown, cx) {
                        ws.unmark_removing(&folder, cx);
                        return ws.ask_removal(target, check, window, cx);
                    }
                    return ws.close_and_remove(target, shown, window, cx);
                }
                for (profile, session) in &there {
                    servers::take_back(profile, session, cx);
                }
                ws.unmark_removing(&folder, cx);
                let why = "A terminal in it did not end";
                ws.say_again(why.into(), target, shown, cx);
            });
        })
        .detach();
    }

    /// Says `why` the worktree stays, with a button that tries again what the user agreed to.
    fn say_again(&mut self, why: String, target: Target, shown: Shown, cx: &mut Context<Self>) {
        let said = Message::failed(target.name.clone(), why);
        let again = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.remove_worktree(target.clone(), shown.clone(), window, cx)
        };
        self.say(said.action("Try again", again), cx);
    }

    /// What there is to lose by now, if it is more than the user agreed to: an agent opened a pane
    /// there meanwhile, or a file was typed into.
    fn found_more(&self, target: &Target, shown: &Shown, cx: &App) -> Option<RemovalCheck> {
        let now = self.shown_now(target, shown.check.clone(), cx);
        let new = now.panes.iter().any(|pane| !shown.panes.contains(pane));
        (new || (now.unsaved.is_some() && now.unsaved != shown.unsaved)).then_some(now.check)
    }

    /// The tabs close, and git removes the worktree once their programs here ended.
    fn close_and_remove(
        &mut self,
        target: Target,
        shown: Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(files) = self.files.clone() {
            files.update(cx, |files, cx| files.forget_in(&target.place.folder, cx));
        }
        let programs =
            shown.panes.iter().filter_map(|pane| self.panes.get(pane)?.view.read(cx).pid());
        let programs: Vec<(u32, u64)> = programs.filter_map(peer::root).collect();
        self.close_place(&target.place, window, cx);
        let root = target.root.clone();
        let (disk, folder) = on_disk(&target.place.folder);
        let panes = self.panes_in(&target.place.folder).into_iter();
        let panes = panes.map(|(pane, at)| (pane.to_string(), on_disk(&at).1));
        let panes: Vec<(String, String)> = panes.collect();
        let check = shown.check.clone();
        let work = move |git: &Git| {
            wait_until_ended(&programs);
            remove(git, &root, &folder, &panes, &check)
        };
        self.in_background_on(&disk, window, cx, work, move |ws, end, window, cx| {
            ws.unmark_removing(&target.place.folder, cx);
            match end {
                End::More(check) => ws.ask_removal(target, check, window, cx),
                End::Removed(removed) => ws.worktree_removed(&target, removed, cx),
                End::Failed(failed) if failed.in_use => {
                    ws.say_again(failed.error, target, shown, cx)
                }
                End::Failed(failed) => ws.not_removed(&target, &failed.error, cx),
            }
        });
    }

    /// Closes the tabs of `place` for good: none of them comes back with Alt+T, into a folder that is
    /// no more. Who was there is in the project's own folder then.
    fn close_place(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        let was_there = self.chosen_place().is_some_and(|at| at.same(place, WINDOWS));
        let page = self.page.is_some();
        for index in self.tabs_of(place).into_iter().rev() {
            self.close_tab_at(index, window, cx);
        }
        let (built, home) = (&self.projects.built, &self.projects.home);
        let spot = self.spot_of_place(place);
        let there = |tab: &Tab| {
            let leaf = tree::all_leaves(&tab.tree).into_iter().find(|leaf| has_folder(leaf));
            let folder = leaf.and_then(folder_of);
            let folder = folder.as_deref();
            let (entry, own) = (tab.workspace_id.as_deref(), tab.place.as_ref());
            spot.is_some()
                && place_of(&TabFacts { entry, place: own, folder }, built, home, WINDOWS) == spot
        };
        if self.tabs.forget_closed(there) {
            self.drop_undo();
        }
        self.closed_kept.retain(|&key, _| self.tabs.is_closed(key));
        if was_there && !page {
            self.go_to_place(Place::here(&place.project, &place.project), window, cx);
        }
    }

    /// The worktree in `folder` is gone, and with it the notes and the commit that were written for it.
    pub(super) fn forget_written(&self, folder: &str, cx: &mut Context<Self>) {
        crate::git_panel::forget_notes(folder, cx);
        if let Some(git) = &self.git_panel {
            git.update(cx, |git, cx| git.forget_drafts(folder, cx));
        }
    }

    /// The worktree is gone: its row too, before git lists again.
    fn worktree_removed(&mut self, target: &Target, removed: Removed, cx: &mut Context<Self>) {
        let Place { project, folder, .. } = &target.place;
        if let Some(listing) = self.projects.listings.get_mut(&listing_key(project, WINDOWS)) {
            listing.rows.retain(|row| !same_path(&row.folder, folder, WINDOWS));
        }
        self.projects.kept.forget(folder, WINDOWS);
        self.refresh_projects(cx);
        self.project_changed(project, cx);
        self.tell_git_panel(cx);
        self.forget_written(folder, cx);
        // Its saved tabs stay, in a folder that is no more.
        self.refresh_missing(cx);
        cx.notify();
        let title = format!("Removed {}", target.name);
        if removed.left {
            self.say(Message::failed(title, "Some files are still in its folder"), cx);
        } else if removed.branch.is_some() {
            self.say(Message::news(title, "The branch is deleted"), cx);
        } else if removed.branch_error.is_some() {
            self.say(Message::news(title, "The branch stays"), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::workspace::git::WriteCommit;
    use crate::workspace::projects::clone::tests::{draw, title, until};
    use crate::workspace::projects::tests::{
        change, folders, plain, real_repository, shown, tab, window,
    };
    use crate::workspace::side_panel::ShowSideTab;

    #[test]
    fn the_question_counts_what_ends_and_what_is_lost() {
        let ends = |agents, terminals| what_ends(agents, terminals).unwrap_or_default();
        assert_eq!(ends(0, 0), "");
        assert_eq!(ends(1, 0), "1 agent in it ends.");
        assert_eq!(ends(0, 2), "2 terminals in it end.");
        assert_eq!(ends(2, 1), "2 agents and 1 terminal in it end.");
        let names: Vec<String> = ["a", "b", "c", "d", "e"].map(str::to_owned).into();
        assert_eq!(some_names(&names[..3], 3, ", "), "a, b, c");
        assert_eq!(some_names(&names, 3, ", "), "a, b, c, 2 more");

        let clean = RemovalCheck::default();
        assert_eq!(says("x", &clean, (0, 0), 0), ["Folder x is deleted."]);
        let merged = RemovalCheck { branch: Some(("fix".into(), true)), ..clean.clone() };
        let want = [
            "Folder x is deleted.",
            "The branch is merged and is deleted too.",
            "1 terminal in it ends.",
            "Its saved tab stays.",
        ];
        assert_eq!(says("x", &merged, (0, 1), 1), want);
        assert!(all_lost(&merged, None).is_empty());
        let open = all_lost(&merged, Some("src/a.rs"));
        assert_eq!(
            open.iter().map(|lost| lost.what.as_str()).collect::<Vec<_>>(),
            ["a.rs is not saved."]
        );
    }

    /// The project "Shop" with a worktree on the branch "fix", in a window with a tab elsewhere and
    /// one in that worktree. Its folders: the project's own, and the worktree's.
    fn with_worktree<'a>(
        root: &tempfile::TempDir,
        cx: &'a mut TestAppContext,
    ) -> ([String; 2], Entity<Workspace>, &'a mut VisualTestContext) {
        let [shop, other] = folders(root, ["shop", "other"]);
        real_repository(&shop, true, cx);
        let fix = Path::new(&shop).with_file_name("fix").to_string_lossy().into_owned();
        plain(&shop, &["worktree", "add", "-q", "-b", "fix", &fix]);
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": shop, "grid": {"rows": 1, "cols": 1}},
            {"id": "other", "name": "Other", "rootCwd": other, "grid": {"rows": 1, "cols": 1}},
        ]);
        let tabs = vec![tab(1, "1", &other, None), tab(2, "2", &fix, None)];
        let (view, cx) = window(entries, tabs, cx);
        crate::workspace::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).projects.built[0].checkouts.len(), 2));
        change(&view, cx, |ws, window, cx| ws.select_tab_of(2, window, cx));
        ([shop, fix], view, cx)
    }

    /// The worktree `fix` is called "Mine", and nobody has said yet what there is for the project
    /// "Other", as for one on a drive that is not there.
    fn name_it(view: &Entity<Workspace>, [shop, fix]: &[String; 2], cx: &mut VisualTestContext) {
        change(view, cx, |ws, _, cx| {
            ws.projects.kept.set_name(fix, "Mine", WINDOWS);
            ws.projects.listings.retain(|key, _| *key == listing_key(shop, WINDOWS));
            ws.refresh_projects(cx);
        });
    }

    fn names(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).projects.kept.names.len())
    }

    fn ask(view: &Entity<Workspace>, folder: &str, cx: &mut VisualTestContext) {
        change(view, cx, |ws, window, cx| ws.ask_remove_worktree("shop", folder, window, cx));
    }

    /// Cancel has the keyboard first: a question that says yes on a mere Enter is none.
    fn yes(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
    }

    /// The question's lines among all the window shows.
    fn asked(cx: &mut VisualTestContext) -> Vec<String> {
        let lines = shown(cx);
        let from = lines.iter().position(|line| line.starts_with("Remove worktree \u{201c}"));
        lines[from.expect("there is no question")..].to_vec()
    }

    fn says_line(lines: &[String], line: &str) -> bool {
        lines.iter().any(|l| l == line)
    }

    /// Nothing is lost: the worktree goes with its tab and its merged branch, no tab of it comes back,
    /// and the user is in the project's own folder.
    #[gpui::test]
    fn a_worktree_goes_with_its_tabs(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let ([shop, fix], view, cx) = with_worktree(&root, cx);
        name_it(&view, &[shop.clone(), fix.clone()], cx);
        ask(&view, &fix, cx);
        let lines = asked(cx);
        assert!(says_line(&lines, "The branch is merged and is deleted too."), "{lines:?}");
        assert!(says_line(&lines, "Remove") && !says_line(&lines, "These are lost:"), "{lines:?}");
        assert!(Path::new(&fix).exists());

        yes(cx);
        until(&view, cx, |ws| ws.projects.removing.is_empty());
        assert!(!Path::new(&fix).exists());
        assert_eq!(names(&view, cx), 0, "another one in its folder would have its name");
        assert_eq!(plain(&shop, &["branch", "--list", "fix"]), "");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.projects.built[0].checkouts.len(), 1);
            assert_eq!(ws.tabs.count(), 1);
            assert!(!ws.tabs.has_closed(), "its tab can be reopened");
            assert_eq!(ws.chosen_place().unwrap().folder, shop);
            let said = ("Removed Mine".to_owned(), "The branch is deleted".to_owned());
            assert_eq!(ws.messages(), [said]);
        });
    }

    /// One removed by an agent or in a terminal: its name goes with it too.
    #[gpui::test]
    fn a_worktree_removed_outside_takes_its_name_along(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (at, view, cx) = with_worktree(&root, cx);
        change(&view, cx, |ws, window, cx| ws.close_tab_at(1, window, cx));
        name_it(&view, &at, cx);
        plain(&at[0], &["worktree", "remove", "--force", &at[1]]);
        change(&view, cx, |ws, _, cx| ws.project_changed(&at[0], cx));
        until(&view, cx, |ws| ws.projects.built[0].checkouts.len() == 1);
        assert_eq!(names(&view, cx), 0);
    }

    /// So does the commit message that was written for it, though a tab is still there: the next
    /// worktree in that folder is another one. What was written in the project's own folder stays.
    #[gpui::test]
    fn a_worktree_removed_outside_takes_what_was_written_along(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let (at, view, cx) = with_worktree(&root, cx);
        change(&view, cx, |ws, window, cx| {
            ws.show_side_tab(&ShowSideTab { tab: "git".into() }, window, cx)
        });
        for folder in &at {
            fs::write(Path::new(folder).join("a.txt"), "typed\n").unwrap();
            change(&view, cx, |ws, window, cx| ws.choose(Place::here(&at[0], folder), window, cx));
            draw(cx);
            change(&view, cx, |ws, window, cx| ws.write_commit(&WriteCommit, window, cx));
            draw(cx);
            cx.simulate_input("Fix the login");
            cx.run_until_parked();
        }
        let written = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let git = view.read(cx).git_panel.as_ref().unwrap().read(cx);
                at.each_ref().map(|folder| git.has_draft(folder))
            })
        };
        assert_eq!(written(cx), [true, true]);
        change(&view, cx, |ws, window, cx| ws.choose(Place::here(&at[0], &at[0]), window, cx));
        plain(&at[0], &["worktree", "remove", "--force", &at[1]]);
        change(&view, cx, |ws, _, cx| ws.project_changed(&at[0], cx));
        let listed = listing_key(&at[0], WINDOWS);
        until(&view, cx, |ws| ws.projects.listings[&listed].rows.len() == 1);
        assert_eq!(written(cx), [true, false]);
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.count(), 2));
    }

    /// The question names what is lost. What came while it was up is asked about once more, and only
    /// then goes; a branch with commits of its own stays.
    #[gpui::test]
    fn removing_asks_again_when_a_file_changed_meanwhile(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let ([shop, fix], view, cx) = with_worktree(&root, cx);
        fs::write(Path::new(&fix).join("a.txt"), "b\n").unwrap();
        plain(&fix, &["commit", "-qam", "second"]);
        ask(&view, &fix, cx);
        let lines = asked(cx);
        assert!(says_line(&lines, "The branch stays."), "{lines:?}");
        assert!(!says_line(&lines, "These are lost:"), "{lines:?}");

        fs::write(Path::new(&fix).join("new.txt"), "work").unwrap();
        yes(cx);
        until(&view, cx, |ws| ws.projects.removing.is_empty());
        assert!(Path::new(&fix).join("new.txt").exists(), "it went without a word");
        let lines = asked(cx);
        assert!(says_line(&lines, "These are lost:") && says_line(&lines, "new.txt"), "{lines:?}");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(title(&view, cx), None);
        assert!(Path::new(&fix).join("new.txt").exists());

        ask(&view, &fix, cx);
        assert!(says_line(&asked(cx), "Remove and lose them"));
        yes(cx);
        until(&view, cx, |ws| ws.projects.removing.is_empty());
        assert!(!Path::new(&fix).exists());
        assert!(plain(&shop, &["branch", "--list", "fix"]).ends_with("fix"));
    }

    /// Text typed into a file of the worktree and not saved is lost with it: the question says so,
    /// also where that began while it was up.
    #[gpui::test]
    fn an_unsaved_file_is_asked_about(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let ([_, fix], view, cx) = with_worktree(&root, cx);
        change(&view, cx, |ws, window, cx| {
            let id = ws.files_id(2).unwrap();
            ws.open_path(2, &id, "a.txt".into(), None, None, window, cx);
        });
        let files = cx.update(|_, cx| view.read(cx).files.clone().unwrap());
        let doc = cx.update(|_, cx| files.read(cx).doc_for_test());
        cx.update(|_, cx| assert_eq!(doc.read(cx).path(), Some("a.txt")));
        ask(&view, &fix, cx);
        assert!(!says_line(&asked(cx), "These are lost:"));
        cx.update(|_, cx| doc.update(cx, |doc, cx| doc.type_text("x", cx)));
        yes(cx);
        assert!(Path::new(&fix).exists(), "the typed text went without a word");
        let lines = asked(cx);
        assert!(says_line(&lines, "a.txt is not saved."), "{lines:?}");
        yes(cx);
        until(&view, cx, |ws| ws.projects.removing.is_empty());
        assert!(!Path::new(&fix).exists());
        cx.update(|_, cx| assert_eq!(doc.read(cx).path(), None));
    }

    /// A pane of another project's tab works in the folder: it is named, and nothing is asked.
    #[gpui::test]
    fn a_pane_from_elsewhere_keeps_the_worktree(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let ([_, fix], view, cx) = with_worktree(&root, cx);
        change(&view, cx, |ws, window, cx| {
            let other = ws.place_of_pane(1).unwrap();
            let launch =
                trunkr_core::shell::PaneLaunch { cwd: Some((&fix).into()), ..ws.launcher.fresh() };
            ws.open_tab_at(launch, Some(other), window, cx);
            let pane = ws.active;
            ws.tabs.rename(pane, "pnpm dev");
            ws.ask_remove_worktree("shop", &fix, window, cx);
            let line = "\u{201c}pnpm dev\u{201d} still works in this folder".to_owned();
            assert_eq!(ws.messages(), [("fix".to_owned(), line)]);
            ws.close_pane(pane, window, cx);
        });
        assert_eq!(title(&view, cx), None);
        assert!(Path::new(&fix).exists());
    }

    /// A worktree whose folder someone deleted: git still lists it, until it is cleaned up.
    #[gpui::test]
    fn a_worktree_whose_folder_is_gone_is_cleaned_up(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let ([shop, fix], view, cx) = with_worktree(&root, cx);
        fs::remove_dir_all(&fix).unwrap();
        ask(&view, &fix, cx);
        assert_eq!(title(&view, cx).as_deref(), Some("Clean up \u{201c}fix\u{201d}?"));
        // No file is deleted, so Enter is the yes.
        cx.simulate_keystrokes("enter");
        until(&view, cx, |ws| ws.projects.removing.is_empty());
        assert_eq!(plain(&shop, &["worktree", "list"]).lines().count(), 1);
        cx.update(|_, cx| assert_eq!(view.read(cx).projects.built[0].checkouts.len(), 1));
    }
}
