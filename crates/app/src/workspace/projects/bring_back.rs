//! Undo of a worktree that went: its branch and its folder come again from the commit they were at, and
//! then the tabs that closed with it, each agent with its conversation, and what the user wrote there
//! for a commit or an agent. What git did not have (a file that was not committed, one it ignores) is
//! gone; what the project's setup copies and runs, it copies and runs again. A project whose folder got
//! another name since gets it back there, with all of that.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use gpui::{Context, Window};
use trunkr_core::home::same_path;
use trunkr_core::layout::{Closed, PaneId};
use trunkr_core::projects::{Place, TabFacts, Topic, folder_of, has_folder, place_of};
use trunkr_core::session::Tab;
use trunkr_core::tree;
use trunkr_git::finish::Was;
use trunkr_git::service::{Disk, NewWorktree};

use super::pending::{Begin, Words};
use super::remove::Target;
use super::{Projects, WINDOWS, on_disk};
use crate::git_panel::{Written, give_written, take_written};
use crate::workspace::{Kept, Message, ReopenTab, Workspace};

const UNDO: &str = "Undo";
const BACK: Words = Words {
    doing: "Coming back",
    failed: "Not brought back",
    quit: "A worktree is coming back and will be cancelled.",
};

/// The tabs of a worktree, closed with it.
#[derive(Default)]
pub(super) struct ClosedTabs {
    /// Closed by the user before that, for Alt+T.
    before: Vec<ClosedTab>,
    /// In the order they closed.
    now: Vec<ClosedTab>,
}

type ClosedTab = (Closed, HashMap<PaneId, Kept>);

/// A worktree that went, with what it takes to have it again.
pub(super) struct Gone {
    root: String,
    place: Place,
    /// What its row said.
    name: String,
    /// What the user called it, and what its agent works on.
    named: Option<String>,
    topic: Option<Topic>,
    was: Was,
    tabs: ClosedTabs,
    written: Written,
    /// How often folders had gone elsewhere when it says where it was ([`Projects::since`]).
    went: usize,
}

impl Gone {
    /// It goes back to where its folders are by now.
    fn follow(&mut self, projects: &Projects) {
        // One on a server has paths that may read as some of this disk.
        let here = on_disk(&self.place.folder).0 == Disk::Here;
        for moves in projects.since(self.went).iter().filter(|_| here) {
            self.root = moves.now(&self.root);
            self.place = moves.place(&self.place);
            let tabs = self.tabs.before.iter_mut().chain(&mut self.tabs.now);
            tabs.for_each(|(closed, _)| closed.move_folders(moves));
            self.written.move_folders(moves);
        }
        self.went = projects.went.len();
    }
}

impl Workspace {
    /// Closes the tabs of `place`: none of them comes back with Alt+T, into a folder that is no more.
    /// Who was there is in the project's own folder then.
    pub(super) fn close_place(
        &mut self,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ClosedTabs {
        let was_there = self.chosen_place().is_some_and(|at| at.same(place, WINDOWS));
        let page = self.page.is_some();
        let before = self.take_closed_of(place);
        for index in self.tabs_of(place).into_iter().rev() {
            self.close_tab_at(index, window, cx);
        }
        let now = self.take_closed_of(place);
        if !(before.is_empty() && now.is_empty()) {
            self.drop_undo();
        }
        if was_there && !page {
            self.go_to_place(Place::here(&place.project, &place.project), window, cx);
        }
        ClosedTabs { before, now }
    }

    /// The closed tabs of `place`, out of what Alt+T brings back.
    fn take_closed_of(&mut self, place: &Place) -> Vec<ClosedTab> {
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
        let closed = self.tabs.take_closed(there).into_iter();
        let kept = |closed: Closed| {
            let kept = self.closed_kept.remove(&closed.key()).unwrap_or_default();
            (closed, kept)
        };
        let closed = closed.map(kept).collect();
        self.closed_kept.retain(|&key, _| self.tabs.is_closed(key));
        closed
    }

    /// The tabs of a worktree that stays after all: Alt+T brings them back.
    pub(super) fn keep_again(&mut self, tabs: ClosedTabs) {
        for tab in tabs.before.into_iter().chain(tabs.now) {
            self.give_closed(tab);
        }
    }

    fn give_closed(&mut self, (closed, kept): ClosedTab) {
        self.closed_kept.insert(closed.key(), kept);
        self.tabs.give_closed(closed);
    }

    /// The worktree of `target`, which `was` at that, as it went with its `tabs`. Asked before its row
    /// is forgotten.
    pub(super) fn gone(
        &self,
        target: &Target,
        was: Was,
        tabs: ClosedTabs,
        cx: &mut Context<Self>,
    ) -> Gone {
        let kept = &self.projects.kept;
        let folder = &target.place.folder;
        let here = |at: &String| same_path(at, folder, WINDOWS);
        Gone {
            root: target.root.clone(),
            place: target.place.clone(),
            name: target.name.clone(),
            named: kept.names.iter().find(|(at, _)| here(at)).map(|(_, name)| name.clone()),
            topic: kept.topics.iter().find(|(at, _)| here(at)).map(|(_, topic)| topic.clone()),
            was,
            tabs,
            written: take_written(self.git_panel.as_ref(), folder, cx),
            went: self.projects.went.len(),
        }
    }

    /// `said`, with the way back for all of `gone`.
    pub(super) fn with_undo(said: Message, gone: Vec<Gone>) -> Message {
        let gone = RefCell::new(gone);
        said.sign(crate::icons::TRASH).action(UNDO, move |ws, window, cx| {
            // git makes one worktree after the other: two at once get into each other's way.
            let turn = Arc::new(Mutex::new(()));
            for gone in gone.take() {
                ws.worktree_again(Rc::new(RefCell::new(Some(gone))), turn.clone(), window, cx);
            }
        })
    }

    fn worktree_again(
        &mut self,
        gone: Rc<RefCell<Option<Gone>>>,
        turn: Arc<Mutex<()>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut held = gone.borrow_mut();
        let Some(it) = held.as_mut() else { return };
        it.follow(&self.projects);
        let (root, folder, was) = (it.root.clone(), on_disk(&it.place.folder).1, it.was.clone());
        let (again, next) = (gone.clone(), turn.clone());
        let begin = Begin {
            name: it.name.clone(),
            folder: it.place.folder.clone(),
            project: Some(it.place.project.clone()),
            words: &BACK,
            percent: |_| None,
            again: Rc::new(move |ws, key, _, window, cx| {
                ws.drop_pending(key, cx);
                ws.worktree_again(again.clone(), next.clone(), window, cx);
            }),
        };
        drop(held);
        let work = move |git: &trunkr_git::service::Git, watch: &trunkr_git::run::Watch| {
            let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
            git.bring_back(&root, &folder, &was, watch)
        };
        let done = move |ws: &mut Self, (): (), window: &mut Window, cx: &mut Context<Self>| {
            if let Some(gone) = gone.take() {
                ws.is_back(gone, window, cx);
            }
        };
        self.begin(begin, work, done, window, cx);
    }

    /// The worktree is there again: its row and what it was called, then its tabs.
    fn is_back(&mut self, gone: Gone, window: &mut Window, cx: &mut Context<Self>) {
        let Gone { place, named, topic, was, tabs, written, .. } = gone;
        give_written(self.git_panel.as_ref(), written, cx);
        let new = NewWorktree {
            path: place.folder.clone(),
            branch: was.branch.clone().unwrap_or_default(),
            note: None,
        };
        let folder = place.folder.clone();
        let own = move |kept: &mut trunkr_core::projects::Kept| {
            if let Some(name) = &named {
                kept.set_name(&folder, name, WINDOWS);
            }
            if let Some(topic) = topic {
                *kept.topic_mut(&folder, WINDOWS) = topic;
            }
        };
        self.keep(|kept, _| own(kept), cx);
        self.list_checkout(&place.project, &new, cx);
        self.refresh_missing(cx);
        if self.spot_of_place(&place).is_none() {
            return;
        }
        for tab in tabs.before {
            self.give_closed(tab);
        }
        let none = tabs.now.is_empty();
        // The first of them closed last.
        for tab in tabs.now.into_iter().rev() {
            self.give_closed(tab);
            self.reopen_tab(&ReopenTab, window, cx);
        }
        if none {
            self.go_to_place(place.clone(), window, cx);
        }
        // One nobody agreed to on this device would ask first, about something else than the undo.
        let project = self.spot_of_place(&place).map(|spot| &self.projects.built[spot.0]);
        let setup = project.and_then(|project| self.setup_of(project));
        let agreed = |run: &String| run.is_empty() || crate::config::confirmed(cx, run);
        if setup.is_some_and(|setup| !setup.is_empty() && agreed(&setup.run)) {
            self.run_setup(&place.folder, window, cx);
        }
        self.save_session(|_, _| {}, cx);
    }
}
