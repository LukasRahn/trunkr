//! Folders that have another name from now on, in the window: all it knows of them follows in one go, so no
//! row is drawn under the old name, and nothing looks like a project that went and another one that came.
//! What git, the agents and the files have of them is `crate::folder_move`'s.

use gpui::{Context, Window};
use trunkr_core::folder_move::Moves;
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::listing_key;
use trunkr_pulse::carry::folder::Bucket;

use super::{Projects, WINDOWS, clash};
use crate::file_lists::lists;
use crate::git_panel::{Unsaved, move_notes};
use crate::page_store::store;
use crate::workspace::Workspace;
use crate::workspace::memory::moved::NewNames;

/// What was written for the checkouts, as the files are to have it now.
pub(in crate::workspace) struct Texts(Vec<Unsaved>);

impl Texts {
    /// Writes them; `false`: a file does not have it. Blocks.
    pub(in crate::workspace) fn are_saved(&self) -> bool {
        // Not `all`, which stops at the first.
        self.0.iter().filter(|text| !text.is_saved()).count() == 0
    }
}

impl Projects {
    fn move_folders(&mut self, moves: &Moves) {
        self.chosen = self.chosen.as_ref().map(|place| moves.place(place));
        self.kept.move_folders(|folder| moves.now(folder), WINDOWS);
        let listings = std::mem::take(&mut self.listings).into_iter();
        let (went, stayed): (Vec<_>, Vec<_>) =
            listings.partition(|(key, _)| moves.to(key).is_some());
        let went = went.into_iter().map(|(key, mut listing)| {
            listing.rows.iter_mut().for_each(|row| row.folder = moves.now(&row.folder));
            (listing_key(&moves.now(&key), WINDOWS), listing)
        });
        // What was known of another folder under the new name does not count.
        self.listings = stayed.into_iter().chain(went).collect();
        let naming = std::mem::take(&mut self.naming).into_iter();
        self.naming = naming.map(|(folder, it)| (moves.now(&folder), it)).collect();
        for begun in self.pending.iter_mut().map(|pending| &mut pending.begun) {
            begun.folder = moves.now(&begun.folder);
            begun.project = begun.project.take().map(|project| moves.now(&project));
        }
        self.setups.iter_mut().for_each(|run| run.move_folders(moves));
        self.following.iter_mut().for_each(|it| it.move_folders(moves));
        self.updated.retain(|folder| moves.to(folder).is_none());
        let seen = std::mem::take(&mut self.clash_seen).into_iter();
        self.clash_seen = seen.map(|clash| clash::seen_by_now(&clash, moves)).collect();
        self.works.move_folders(moves);
        self.watch.move_folders(moves);
        self.pictures.move_folders(moves);
        self.names.move_folders(moves);
        self.went.push(moves.clone());
    }

    /// The folder of `moves` was said to be somewhere else before, by mistake: that never happened, for
    /// whoever asks where it went. The later moves keep their place in the list.
    pub(super) fn went_there_instead(&mut self, moves: &Moves) {
        let from = |it: &Moves| it.folders().next().map(|(from, _)| from);
        let Some(own) = from(moves) else { return };
        let its = |it: &Moves| from(it).is_some_and(|from| same_path(&from, &own, WINDOWS));
        if let Some(wrong) = self.went.iter_mut().rfind(|it| its(it)) {
            *wrong = Moves::default();
        }
    }

    /// Where folders went after there had been `went` such moves.
    pub(super) fn since(&self, went: usize) -> &[Moves] {
        self.went.get(went..).unwrap_or_default()
    }

    /// What `folder` is called now, as it was called after `went` moves.
    pub(super) fn called_now(&self, folder: &str, went: usize) -> String {
        self.since(went).iter().fold(folder.to_owned(), |folder, moves| moves.now(&folder))
    }
}

impl Workspace {
    /// The tabs and panes in the folders of `moves` are in them under their new names, those that were
    /// closed too.
    pub(super) fn move_panes(&mut self, moves: &Moves) {
        self.tabs.move_folders(moves);
        self.saved.move_folders(moves);
        self.move_panes_of(moves, |_| true);
        self.move_rested(&|folder| moves.path(folder));
        self.trusted = self.trusted.iter().map(|folder| moves.path(folder)).collect();
    }

    /// The panes that `which` takes start in the folders by their new names from now on.
    pub(super) fn move_panes_of(&mut self, moves: &Moves, which: impl Fn(PaneId) -> bool) {
        let detached = self.detached.panes.iter_mut().filter(|(id, _)| which(**id));
        detached.for_each(|(_, detached)| moves.follow_tree(&mut detached.leaf));
        for (_, pane) in self.panes.iter_mut().filter(|(id, _)| which(**id)) {
            pane.launch.cwd = pane.launch.cwd.take().map(|cwd| moves.path(&cwd));
            pane.cwd = moves.path(&pane.cwd);
            pane.git.move_folders(moves);
            pane.agent.place.move_folders(moves);
            if let Some((_, folder)) = &mut pane.agent.began {
                *folder = moves.path(folder);
            }
        }
    }

    /// The projects and the panels know the folders by the names `moves` gives them, and what Claude Code
    /// has of them by where that `went`. After the config and the panes.
    pub(super) fn move_folders(
        &mut self,
        moves: &Moves,
        names: &NewNames,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Texts {
        self.projects.move_folders(moves);
        self.tell_trunk_anew(moves, cx);
        let mut texts = Vec::new();
        texts.extend(move_notes(moves, cx));
        if let Some(git) = self.git_panel.clone() {
            texts.extend(git.update(cx, |git, cx| {
                git.move_folders(moves, cx);
                git.unsaved_drafts(cx)
            }));
        }
        if let Some(files) = self.files.clone() {
            files.update(cx, |files, cx| files.move_folders(moves, cx));
        }
        if let Some(memory) = self.memory.clone() {
            memory.update(cx, |memory, cx| memory.move_folders(moves, names, cx));
        }
        self.side.move_folders(moves);
        self.move_pages(moves, window, cx);
        store(cx).read(cx).move_folders(moves);
        lists(cx).update(cx, |lists, cx| lists.move_folders(moves, cx));
        self.move_left(moves, names, cx);
        self.refresh_projects(cx);
        self.refresh_missing(cx);
        self.refresh_detached_origins(cx);
        cx.notify();
        Texts(texts)
    }

    /// Whether anything in the folders of `moves` is being made, removed or changed by the app now: they
    /// cannot get other names meanwhile.
    pub(super) fn is_at_work_in(&self, moves: &Moves, cx: &gpui::App) -> bool {
        let there = |folder: &str| moves.to(folder).is_some();
        let is_made = |begun: &super::pending::Begin| {
            there(&begun.folder) || begun.project.as_deref().is_some_and(there)
        };
        self.projects.pending.iter().any(|it| it.failed.is_none() && is_made(&it.begun))
            || self.projects.removing.iter().any(|it| it.is_in(moves))
            || self.projects.cleaning.as_ref().is_some_and(|it| it.is_in(moves))
            || self.projects.setups.iter().any(|run| run.runs() && run.is_in(moves))
            // Its rows are the folders by name.
            || self.clean_up_of().is_some_and(|(project, _)| there(project))
            || self.git_panel.as_ref().is_some_and(|git| git.read(cx).is_at_work_in(moves))
            || self.files.as_ref().is_some_and(|files| files.read(cx).is_at_work_in(moves))
    }

    /// The folder of the project on `folder` has its name, or did not get another one: what looks into it
    /// reads anew.
    pub(super) fn look_anew(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.project_changed(folder, cx);
        if let Some(git) = self.git_panel.clone() {
            git.update(cx, |git, cx| git.read_anew(cx));
        }
        if let Some(files) = self.files.clone() {
            files.update(cx, |files, cx| files.read_anew(cx));
        }
        if let Some(memory) = self.memory.clone() {
            memory.update(cx, |memory, cx| memory.read_anew(cx));
        }
        self.refresh_missing(cx);
        self.refresh_panes(None, cx).detach();
    }
}

/// What [`Workspace::move_folders`] goes by.
pub(super) fn new_names(moves: &Moves, went: &[Bucket]) -> NewNames {
    NewNames::of(moves, went)
}
