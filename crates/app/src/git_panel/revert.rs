//! A commit's own steps, in the history and under "To push": everything it changed as one scroll,
//! and "Revert", which takes it back with another commit.

use gpui::{Context, Window};
use trunkr_core::sftp::visible_name;
use trunkr_git::changes::NO_IDENTITY;
use trunkr_git::history::Commit;
use trunkr_git::revert::{Moved, Reverted};
use trunkr_git::service::{Git, RepoAt};
use trunkr_ui::{MenuFamily, MenuItem, Place, open_menu};

use super::changes::Later;
use super::history::copy;
use super::next::Offer;
use super::whole::Of;
use super::{Asked, GitPanel, Job, Shows};
use crate::icons;

const REVERT: &str = "Revert";
/// Under a menu's row.
pub(super) const REVERT_SAYS: &str = "A new commit takes back what this one changed";

impl GitPanel {
    /// Everything the commit changed, against the one before it.
    pub(super) fn show_commit(&mut self, at: RepoAt, commit: &Commit, cx: &mut Context<Self>) {
        let (parent, subject) = (commit.parents.first().copied(), commit.subject.clone());
        self.show_whole(at, Of::Commit { id: commit.id, parent, subject }, None, cx);
    }

    /// Takes the commit back with a new one, on the branch that is checked out.
    pub(super) fn revert(
        &mut self,
        at: &RepoAt,
        commit: Commit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.still_at(at, window, cx) || self.may_change(window, cx).is_none() {
            return;
        }
        if self.open().is_none_or(|open| open.standing.branch.is_none()) {
            return self.tell(Err("Switch to a branch first"), window, cx);
        }
        let (title, what) = ("Revert this commit?", "It changes files.");
        let step = Asked { title, what, yes: REVERT };
        self.past_agent(at, step, window, cx, |this, window, cx| {
            if let Some(at) = this.may_change(window, cx) {
                this.revert_now(at, commit, window, cx)
            }
        });
    }

    fn revert_now(
        &mut self,
        at: RepoAt,
        commit: Commit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(branch) = self.open().and_then(|open| open.standing.branch.clone()) else {
            return;
        };
        let (id, on, back) = (commit.id, branch.clone(), at.clone());
        let work = move |git: &Git, at: &RepoAt| git.revert(at, &on, id);
        let job = Job::new(Shows::Late, "Reverting\u{2026}");
        self.run(at, job, window, cx, work, move |this, done, here, window, cx| match done {
            Ok(Reverted::Done(moved)) => {
                let said = format!("Reverted {}", visible_name(&commit.subject));
                if !here || !this.in_panel {
                    return this.worked(REVERT, said, here, window, cx);
                }
                let undo = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    let branch = branch.clone();
                    let undo = Later::Do(Box::new(move |this: &mut Self, at, window, cx| {
                        this.undo_revert(at, branch, moved, window, cx)
                    }));
                    this.start(back.clone(), undo, window, cx)
                };
                let undo = Offer { of: Some(moved.after), ..Offer::new("Undo", undo) };
                this.say_done(said, Some(undo), cx);
            }
            Ok(Reverted::Stopped(None)) if here && this.in_panel => {
                // The bar over the conflicts says what there is to do.
                this.show_part(super::Part::Changes, cx)
            }
            Ok(Reverted::Stopped(why)) => {
                let why = why.unwrap_or_else(|| "It stopped at a conflict".into());
                this.failed(REVERT, why, here, window, cx)
            }
            Err(why) if why == NO_IDENTITY && here => {
                let again = move |this: &mut Self, at, window: &mut Window, cx: &mut Context<_>| {
                    this.revert_now(at, commit, window, cx)
                };
                this.ask_identity(back, REVERT, REVERT, again, window, cx)
            }
            Err(why) => this.failed(REVERT, why, here, window, cx),
        });
    }

    fn undo_revert(
        &mut self,
        at: RepoAt,
        branch: String,
        moved: Moved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = move |git: &Git, at: &RepoAt| git.undo_revert(at, &branch, moved);
        let job = Job::new(Shows::Late, "Undoing\u{2026}");
        self.run(at, job, window, cx, work, |this, done, here, window, cx| match done {
            Ok(()) => this.worked("Undo", "The commit is back", here, window, cx),
            Err(why) => this.failed("Undo", why, here, window, cx),
        });
    }

    /// The menu of a commit under "To push".
    pub(super) fn unpushed_menu(
        &mut self,
        commit: Commit,
        place: impl Into<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.open().map(|open| open.at.clone()) else { return };
        let (id, this) = (commit.id, cx.weak_entity());
        let branch = {
            let (this, at) = (this.clone(), at.clone());
            MenuItem::item("New branch here\u{2026}", move |window, cx| {
                let _ = this.update(cx, |this, cx| this.ask_branch_at(at.clone(), id, window, cx));
            })
        };
        let revert = MenuItem::item(REVERT, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.revert(&at, commit.clone(), window, cx));
        });
        let hash = MenuItem::item("Copy hash", move |window, cx| copy(id.to_string(), window, cx));
        let items = vec![
            hash.right(id.short()).icon(icons::COPY),
            MenuItem::Separator,
            branch.icon(icons::BRANCH),
            revert.icon(icons::DISCARD).tip(REVERT_SAYS),
        ];
        open_menu(window, cx, MenuFamily::Floating, place, items);
    }
}
