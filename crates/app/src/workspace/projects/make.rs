//! "Make it a project": the folder of a tab of no project becomes one, under a name typed over the
//! tab's row, or in a small dialog where the sidebar is hidden. The tab keeps its panes, their
//! conversations and its place, and nothing in it restarts.

use std::path::Path;

use gpui::{Context, Window, actions};
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::{PaneId, TabKey};
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{
    self, Place, begins_here, folder_name, folder_name_problem, suggested_name, takes_what_is_in,
};
use trunkr_core::sftp::visible_name;
use trunkr_ui::{PromptOptions, prompt_saying};

use super::rename_folder::Wish;
use super::{WINDOWS, shown_folder};
use crate::workspace::{Message, RenameAt, Renamed, Workspace};

actions!(workspace, [MakeProject]);

/// The tab a project is made of, and the name it gets.
#[derive(Clone)]
pub(super) struct Making {
    pub(super) tab: TabKey,
    pub(super) name: String,
    /// The folder is a draft's own.
    pub(super) draft: bool,
}

impl Workspace {
    /// The folder "Make it a project" makes one of for the tab that holds `pane`; `None` where the
    /// tab is a project's or its folder can be none. The folder its terminal went to meanwhile,
    /// else the one it was opened in.
    pub(in crate::workspace) fn folder_to_make(&self, pane: PaneId) -> Option<String> {
        let index = self.tab_index_of_pane(pane)?;
        let own = self.addable_folder(pane);
        let there = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none());
        let there = there.or_else(|| self.panes.get(self.panes_in_tab(index).first()?));
        let went = there.filter(|_| self.spot_of_tab(index).is_none()).and_then(|p| {
            let at = p.git.works_in(&p.cwd).to_string_lossy().into_owned();
            let begun_in = p.cwd.to_string_lossy();
            // A `cd` around in the folder the tab was opened in, or out of it, is no other work.
            let elsewhere = !inside(&begun_in, &at, WINDOWS)
                && self.can_be_project(&at)
                && (!inside(&at, &begun_in, WINDOWS) || begins_here(Path::new(&at)));
            elsewhere.then_some(at)
        });
        went.or(own)
    }

    /// Whether `folder` is there and neither holds projects or the home folder nor is a part of one.
    fn can_be_project(&self, folder: &str) -> bool {
        let holds = |checkout: &str| {
            inside(checkout, folder, WINDOWS)
                || inside(folder, checkout, WINDOWS)
                    && takes_what_is_in(checkout, &self.projects.home, WINDOWS)
        };
        let mut checkouts = self.projects.built.iter().flat_map(|p| &p.checkouts);
        !is_network_path(folder)
            && !inside(&self.projects.home, folder, WINDOWS)
            && !checkouts.any(|c| holds(&c.folder))
            && Path::new(folder).is_dir()
    }

    /// The name the field begins with: a draft's is what its agent works on, any other folder has
    /// one the user gave it.
    pub(super) fn project_name_for(&self, pane: PaneId, folder: &str) -> String {
        let index = self.tab_index_of_pane(pane);
        let given = index.and_then(|index| self.tabs.given_title(index)).map(str::to_owned);
        let topic = given.or_else(|| self.topic_of_pane(pane));
        let name = suggested_name(topic.as_deref().filter(|_| self.is_draft(folder)), folder);
        self.free_project_name(&name)
    }

    pub(super) fn is_draft(&self, folder: &str) -> bool {
        self.projects.kept.drafts.iter().any(|draft| same_path(&draft.folder, folder, WINDOWS))
    }

    /// `name`, or with a number where one of that name is there already.
    pub(super) fn free_project_name(&self, name: &str) -> String {
        let taken: Vec<&str> = self.projects.built.iter().map(|p| p.name.as_str()).collect();
        projects::free_name(&visible_name(name), &taken)
    }

    pub(in crate::workspace) fn make_project(
        &mut self,
        _: &MakeProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_to_make(self.active, window, cx);
    }

    /// Asks for the name of the project the tab that holds `pane` becomes: one field, over its row.
    pub(in crate::workspace) fn ask_to_make(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.folder_to_make(pane) else { return };
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let name = self.project_name_for(pane, &folder);
        if self.sidebar.visible {
            let Some(&first) = self.panes_in_tab(index).first() else { return };
            let edit = (Renamed::Project(first), RenameAt::Row);
            self.begin_inline_edit(edit, &name, None, window, cx);
            return self.show_row_of_tab(first, cx);
        }
        let opts = PromptOptions {
            title: "Make it a project".into(),
            initial: name.into(),
            placeholder: "Name".into(),
            ok_label: "Make project".into(),
            cancel_label: "Cancel".into(),
            validate: None,
        };
        let says = Some(shown_folder(&folder).into());
        let this = cx.weak_entity();
        prompt_saying(window, cx, says, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |ws, cx| ws.make_project_of(pane, &name, window, cx));
        });
    }

    /// The tab that holds `pane` becomes the project `name`; blank, that is what was suggested.
    pub(in crate::workspace) fn make_project_of(
        &mut self,
        pane: PaneId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Gone, or a project's, while the name was typed.
        let Some(folder) = self.folder_to_make(pane) else { return };
        let Some(tab) = self.tab_index_of_pane(pane).and_then(|at| self.tabs.tab_key(at)) else {
            return;
        };
        let typed = name.trim();
        let name = match typed.is_empty() {
            true => self.project_name_for(pane, &folder),
            false => self.free_project_name(typed),
        };
        let draft = self.is_draft(&folder);
        self.add_named(folder, Making { tab, name, draft }, window, cx);
    }

    /// The project of tab `tab` is in the list, at `place`: the tab is in it, whatever folder it was
    /// opened in, and stays in front if it was. Where git finds a repository the user has not vouched
    /// for, the project's row says so; nothing is asked on top of the name.
    pub(super) fn made(
        &mut self,
        tab: TabKey,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, place)) = self.tabs.index_of_key(tab).zip(place) else { return };
        if let Some((project, _)) = self.spot_of_place(&place) {
            let name = self.projects.built[project].name.clone();
            self.made_meanwhile(tab, &name);
        }
        if self.spot_of_tab(index) != self.spot_of_place(&place) {
            self.tabs.set_place(index, Some(place));
            self.refresh_projects(cx);
        }
        if self.page.is_none() && self.is_front_tab(index) {
            self.strip_shifts(cx);
            self.activate_in_tab(window, cx);
        }
        cx.notify();
    }

    /// A draft's folder, "draft-…", says nothing once it is the project `id`: it can be called as that is.
    /// What runs in it would start again with that, so the user is offered it and nothing is renamed by
    /// itself.
    pub(super) fn offer_folder_name(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(project) = self.project_of_entry(id) else { return };
        if folder_name_problem(&project.name).is_some() {
            return;
        }
        let (folder, name) = (project.folder.clone(), project.name.clone());
        let wish = Wish { folder, name, ..Wish::default() };
        let can = self.can_be_called(wish.clone(), cx);
        cx.spawn(async move |this, cx| {
            if can.await.is_err() {
                return;
            }
            let line = format!("Its folder is still {}", visible_name(&folder_name(&wish.folder)));
            let offer = Message::news(visible_name(&wish.name), line);
            let offer = offer.action("Rename folder\u{2026}", move |ws, window, cx| {
                ws.rename_folder(wish.clone(), None, window, cx)
            });
            let _ = this.update(cx, |ws, cx| ws.say(offer, cx));
        })
        .detach();
    }

    /// The name in the config of the project that leads `id`.
    #[cfg(test)]
    pub(super) fn name_of_project(&self, id: &str, cx: &gpui::App) -> Option<String> {
        let config = &cx.try_global::<crate::config::AppConfig>()?.0.config;
        let entry = trunkr_core::workspaces::find(config, id)?;
        Some(projects::project_name(entry).to_owned())
    }
}
