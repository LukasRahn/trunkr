//! "Finish" on a merged pull request: the branch it went into is brought up to date here, and its own
//! goes, with its worktree and the tabs there, or in the project's own folder with a switch back to
//! the base. It asks only where something would be lost, still runs or stays; one Undo brings back what
//! git has.

use gpui::{App, Context, SharedString, Window};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::GitState;
use trunkr_core::sftp::visible_name;
use trunkr_git::finish::{Base, Merged, Was};
use trunkr_git::pulls::RowPull;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, Removed, RepoAt};
use trunkr_ui::flash_refused;

use super::bring_back::Gone;
use super::new_worktree::NO_GIT;
use super::remove::{Errand, LEFT, Target, all_lost};
use super::there::NOT_CONNECTED;
use super::{WINDOWS, from_disk, on_disk};
use crate::workspace::sidebar::locked;
use crate::workspace::{Message, Workspace};

const FINISHING: &str = "Finishing\u{2026}";
const WORKS_THERE: &str = "An agent works in this folder";
const ANOTHER: &str = "Another branch is checked out by now";

/// A merged pull request while its checkout is finished.
#[derive(Clone)]
pub(super) struct Finishing {
    pub(super) number: u64,
    /// The branch it came from: with another one checked out there is nothing to finish.
    branch: String,
    merged: Merged,
    /// How the branch it went into stands here by now.
    base: Base,
}

/// What it takes to undo a "Finish" in the project's own folder.
#[derive(Clone)]
struct Undo {
    /// The project's folder, and the one that was finished.
    own: String,
    folder: String,
    disk: Disk,
    was: Was,
    /// How often folders had gone elsewhere as they were called so.
    went: usize,
}

/// How the branch `name` stands.
fn base_says(name: &str, base: &Base) -> Option<String> {
    let name = visible_name(name);
    match base {
        Base::None => None,
        Base::New(0) => Some(format!("{name} is up to date")),
        Base::New(1) => Some(format!("{name} has 1 new commit")),
        Base::New(new) => Some(format!("{name} has {new} new commits")),
        Base::Stays(why) => Some(format!("{name} was not updated: {why}")),
    }
}

impl Workspace {
    /// The checkout in just that folder.
    pub(super) fn spot_in(&self, folder: &str) -> Option<(usize, usize)> {
        let on = |c: &trunkr_core::projects::Checkout| same_path(&c.folder, folder, WINDOWS);
        let mut built = self.projects.built.iter().enumerate();
        built.find_map(|(at, project)| Some((at, project.checkouts.iter().position(on)?)))
    }

    /// Whether "Finish" would take the checkout at `spot` away, folder and all, not switch it back.
    fn finish_removes(&self, spot: (usize, usize)) -> bool {
        spot.1 > 0 && !self.projects.built[spot.0].checkouts[spot.1].main
    }

    /// What "Finish" does in the checkout at `root` of `disk` whose pull request went into `base`.
    /// `None`: no project has it, so there is nothing to finish.
    pub(crate) fn finish_tip(&self, disk: &Disk, root: &str, base: &str) -> Option<SharedString> {
        let spot = self.spot_in(&from_disk(disk, root)?)?;
        let base = visible_name(base);
        let tip = match self.finish_removes(spot) {
            true => format!("Updates {base} here, then removes this worktree and its branch"),
            false => format!("Updates {base} here, goes back to it and deletes this branch"),
        };
        Some(tip.into())
    }

    /// The pull request of `branch`, checked out at `root` of `disk`, where its row shows it merged.
    pub(crate) fn merged_in(&self, disk: &Disk, root: &str, branch: &str) -> Option<RowPull> {
        let spot = self.spot_in(&from_disk(disk, root)?)?;
        let row = &self.projects.built[spot.0].checkouts[spot.1];
        let pull = self.work_at(spot).pull.filter(|_| row.branch.as_deref() == Some(branch))?;
        pull.merged().is_some().then(|| pull.clone())
    }

    /// Whether the checkout at `root` of `disk` is being finished or removed.
    pub(crate) fn is_finishing(&self, disk: &Disk, root: &str) -> bool {
        from_disk(disk, root).is_some_and(|folder| self.is_removing(&folder))
    }

    /// Whether the agent in pane `id` is amid its turn: it works, or waits for the user's answer.
    pub(super) fn is_amid_turn(&self, id: PaneId, cx: &App) -> bool {
        self.agent_works(id, cx) || self.asks_user(id, cx)
    }

    /// Whether an agent is amid its turn in the checkout at `spot`, or in a tab of it.
    pub(super) fn works_at(&self, spot: (usize, usize), cx: &App) -> bool {
        let folder = &self.projects.built[spot.0].checkouts[spot.1].folder;
        let panes = self.panes_in(folder).into_iter();
        // One in a worktree below this folder is not in this checkout.
        let here = panes.filter(|(_, at)| self.spot_of_folder(at) == Some(spot));
        let place = self.place_at(spot);
        let tabs = place.iter().flat_map(|place| self.panes_of(place));
        here.map(|(pane, _)| pane).chain(tabs).any(|pane| self.is_amid_turn(pane, cx))
    }

    /// The checkouts of project `at` an agent works in, as paths on their disk: no file changes under
    /// it.
    pub(super) fn busy_in(&self, at: usize, cx: &App) -> Vec<String> {
        let rows = self.projects.built[at].checkouts.iter().enumerate();
        let busy = rows.filter(|(row, _)| self.works_at((at, *row), cx));
        busy.map(|(_, checkout)| on_disk(&checkout.folder).1).collect()
    }

    /// [`Self::finish_pull`] in the checkout the tab Git shows.
    pub(crate) fn finish_at(
        &mut self,
        at: &RepoAt,
        branch: &str,
        pull: &RowPull,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(folder) = from_disk(&at.disk, &at.root) {
            self.finish_pull(&folder, branch, pull, window, cx);
        }
    }

    /// "Finish" on `pull`, the merged pull request of `branch` in the checkout in `folder`.
    pub(in crate::workspace) fn finish_pull(
        &mut self,
        folder: &str,
        branch: &str,
        pull: &RowPull,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(merged) = pull.merged() else { return };
        let Some(spot) = self.spot_in(folder) else {
            return flash_refused(window, cx, "It is no longer listed");
        };
        let branch = branch.to_owned();
        let it = Finishing { number: pull.number, branch, merged, base: Base::None };
        if !self.finish_removes(spot) {
            return self.finish_folder(spot, it, window, cx);
        }
        let project = &self.projects.built[spot.0];
        let checkout = &project.checkouts[spot.1];
        if let Some(why) = &checkout.locked {
            return flash_refused(window, cx, locked(why));
        }
        let (id, folder) = (project.id.clone(), checkout.folder.clone());
        let errand = Errand::Finish(it.clone());
        let Some(target) = self.target_in(&id, &folder, errand, window, cx) else { return };
        if self.is_used_from_outside(&target, cx) {
            return;
        }
        self.mark_removing(&folder, Some(FINISHING), false, cx);
        self.steps_moved(cx);
        let busy = self.busy_in(spot.0, cx);
        let (disk, path) = on_disk(&folder);
        let (root, own) = (target.root.clone(), it.clone());
        let look = move |git: &Git| {
            let on = git.what_was(&root, &path).map(|was| was.branch);
            if on.is_ok_and(|on| on.as_ref() != Some(&own.branch)) {
                return (Base::None, Err(ANOTHER.to_owned()));
            }
            let base = git.renew(&root, &own.merged, &path, &busy, &Watch::default());
            (base, git.removal_check(&root, &path))
        };
        self.in_background_on(&disk, window, cx, look, move |ws, (base, check), window, cx| {
            ws.unmark_removing(&folder, cx);
            ws.project_changed(&target.place.project, cx);
            let target = Target { errand: Errand::Finish(Finishing { base, ..it }), ..target };
            match check {
                Ok(check) => ws.finish_or_ask(target, check, window, cx),
                Err(why) => ws.not_removed(&target, &why, cx),
            }
            ws.steps_moved(cx);
        });
    }

    /// Nothing is asked where all of it comes back with Undo.
    fn finish_or_ask(
        &mut self,
        target: Target,
        check: trunkr_git::removal::RemovalCheck,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.shown_now(&target, check, cx);
        let saved = self
            .spot_of_place(&target.place)
            .is_some_and(|(at, row)| !self.projects.built[at].checkouts[row].saved.is_empty());
        let stays = shown.check.branch.as_ref().is_some_and(|(_, merged)| !merged);
        let lost = !all_lost(&shown.check, shown.unsaved.as_deref()).is_empty();
        if lost || stays || saved || self.ends_in(&shown.panes, cx).said().is_some() {
            return self.ask_removal(target, shown.check, window, cx);
        }
        self.remove_worktree(target, shown, window, cx);
    }

    /// The worktree of `it` is gone.
    pub(super) fn say_finished(
        &mut self,
        it: &Finishing,
        removed: &Removed,
        gone: Option<Gone>,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Finished #{}", it.number);
        if removed.left {
            return self.say(Message::failed(title, LEFT), cx);
        }
        let of_base = base_says(&it.merged.base, &it.base);
        let (line, why) = match removed.branch {
            None => ("The branch stays".to_owned(), of_base),
            Some(_) => (of_base.unwrap_or("Its worktree and its branch are gone".into()), None),
        };
        let said = Message::news(title, line);
        let said = match why {
            Some(why) => said.why(why),
            None => said,
        };
        let said = match gone {
            Some(gone) => Self::with_undo(said, vec![gone]),
            None => said,
        };
        self.say(said, cx);
    }

    /// "Finish" in the project's own folder: it goes back to the branch the pull request went into.
    fn finish_folder(
        &mut self,
        spot: (usize, usize),
        it: Finishing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = &self.projects.built[spot.0];
        let folder = project.checkouts[spot.1].folder.clone();
        let (id, own) = (project.id.clone(), project.folder.clone());
        if project.git != GitState::Repo || self.trusted_root(&id).is_none() {
            return flash_refused(window, cx, NO_GIT);
        }
        if !self.is_reachable(&folder) {
            return flash_refused(window, cx, NOT_CONNECTED);
        }
        if self.works_at(spot, cx) {
            return flash_refused(window, cx, WORKS_THERE);
        }
        if self.is_removing(&folder) {
            return;
        }
        self.mark_removing(&folder, Some(FINISHING), false, cx);
        self.steps_moved(cx);
        let busy = self.busy_in(spot.0, cx);
        let (disk, root) = on_disk(&folder);
        let own_one = it.clone();
        let work = move |git: &Git| {
            let was = match git.what_was(&root, &root) {
                Ok(was) if was.branch.as_ref() != Some(&own_one.branch) => {
                    return (Base::None, Err(ANOTHER.to_owned()));
                }
                Ok(was) => was,
                Err(why) => return (Base::None, Err(why)),
            };
            let base = git.renew(&root, &own_one.merged, &root, &busy, &Watch::default());
            let gone = git.go_to_base(&root, &was, &own_one.merged);
            (base, gone.map(|gone| (gone, was)))
        };
        self.in_background_on(&disk.clone(), window, cx, work, move |ws, (base, done), _, cx| {
            ws.unmark_removing(&folder, cx);
            ws.checkout_moved(&own, &folder, cx);
            let (title, name) = (format!("Finished #{}", it.number), visible_name(&it.merged.base));
            let (gone, was) = match done {
                Ok(done) => done,
                Err(why) => {
                    let said = Message::failed(format!("#{} not finished", it.number), why);
                    return ws.say(said, cx);
                }
            };
            let line = match (gone, &base) {
                (false, _) => format!("Back on {name}, the branch stays"),
                (_, Base::Stays(why)) => format!("Back on {name}, not updated: {why}"),
                (_, Base::New(1)) => format!("Back on {name}, with 1 new commit"),
                (_, Base::New(new)) if *new > 1 => {
                    format!("Back on {name}, with {new} new commits")
                }
                _ => format!("Back on {name}"),
            };
            let said = Message::news(title, line);
            let said = match &base {
                Base::Stays(why) if !gone => said.why(format!("{name} was not updated: {why}")),
                _ => said,
            };
            let undo = Undo { own, folder, disk, was, went: ws.projects.went.len() };
            let undo = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                ws.undo_finish(undo.clone(), window, cx)
            };
            ws.say(said.sign(crate::icons::GIT_MERGED).action("Undo", undo), cx);
        });
    }

    /// The branch that was finished is checked out again, in the folder as it is called now.
    fn undo_finish(&mut self, undo: Undo, window: &mut Window, cx: &mut Context<Self>) {
        let [own, folder] =
            [&undo.own, &undo.folder].map(|it| self.projects.called_now(it, undo.went));
        let works = self.spot_in(&folder).is_some_and(|spot| self.works_at(spot, cx));
        if works || self.is_removing(&folder) {
            return self.not_undone(undo, WORKS_THERE.to_owned(), cx);
        }
        let (root, was, disk) = (on_disk(&folder).1, undo.was.clone(), undo.disk.clone());
        let back = move |git: &Git| git.bring_back(&root, &root, &was, &Watch::default());
        self.in_background_on(&disk, window, cx, back, move |ws, done, _, cx| {
            ws.checkout_moved(&own, &folder, cx);
            if let Err(why) = done {
                ws.not_undone(undo, why, cx);
            }
        });
    }

    /// Its Undo went with the message that had it: this one has it again.
    fn not_undone(&mut self, undo: Undo, why: String, cx: &mut Context<Self>) {
        let again = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.undo_finish(undo.clone(), window, cx)
        };
        self.say(Message::failed("Not undone", why).action("Try again", again), cx);
    }

    /// Another branch, or another commit, is checked out in `folder` of the project on `project`.
    pub(super) fn checkout_moved(&mut self, project: &str, folder: &str, cx: &mut Context<Self>) {
        self.work_moved(Some(folder));
        self.project_changed(project, cx);
        self.tell_git_panel(cx);
        self.steps_moved(cx);
    }
}
