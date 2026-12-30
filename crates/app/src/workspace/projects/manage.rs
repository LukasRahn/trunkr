//! What the user changes about the projects: a repository's trust, a folder on this device, a name,
//! the order, and what is in the list at all. Whatever asks first keeps the project's id and looks
//! at the end whether it is still there: a sync may have removed it meanwhile.

use std::path::Path;
use std::rc::Rc;

use gpui::{Context, PathPromptOptions, Window};
use trunkr_core::folder_move::Moves;
use trunkr_core::path_links::{is_network_path, remap_path};
use trunkr_core::projects::{self, GitState, Kept, Place, Project, Trouble, checkout_name, names};
use trunkr_core::sftp::visible_name;
use trunkr_core::workspaces::{self, Taken};
use trunkr_core::{
    home::same_path,
    layout::{PaneId, TabKey},
};
use trunkr_git::service::{Git, PaneRoot, Trust};
use trunkr_ui::{CheckText, PromptOptions, agree, confirm, flash, flash_refused, prompt};

use super::add::HOME;
use super::watch::is_whole;
use super::{WINDOWS, change_server, on_disk, shown_folder};
use crate::config::{self, AppConfig};
use crate::folder_move::{Rename, mend_worktrees, past};
use crate::sync::Whose;
use crate::workspace::git::ask_trust;
use crate::workspace::{Message, Workspace};

pub(super) const REMOVED: &str = "This project was removed";

/// A project that was taken off the list, for Undo.
struct RemovedProject {
    project: Project,
    taken: Taken,
    whose: Whose,
    kept: Kept,
    /// Its open saved tabs, which run on as plain ones: the entry and the root each was opened with.
    tabs: Vec<(TabKey, String, Option<String>)>,
    /// Where the user was, if that was in it.
    was_in: Option<Place>,
}

impl Workspace {
    /// The project saved entry `id` is in.
    pub(in crate::workspace) fn project_of_entry(&self, id: &str) -> Option<&Project> {
        self.projects.built.iter().find(|p| p.entries.iter().any(|entry| entry == id))
    }

    /// "Trust…": whether the user vouches for project `id`'s repository.
    pub(in crate::workspace) fn ask_project_trust(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_trust_of(id, false, window, cx);
    }

    /// [`Self::ask_project_trust`]; `follows`: right after the project came into the list.
    pub(super) fn ask_trust_of(
        &mut self,
        id: &str,
        follows: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_to_vouch(id, follows, false, window, cx);
    }

    /// "Create repository" in the tab Git: makes one in the project on `folder`, which the user vouches
    /// for as for one that is there.
    pub(crate) fn ask_new_repository(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.project_on(folder).map(|project| project.id.clone()) {
            self.ask_to_vouch(&id, false, true, window, cx);
        }
    }

    /// [`Self::ask_trust_of`]; `new`: the repository is still to be made.
    fn ask_to_vouch(
        &mut self,
        id: &str,
        follows: bool,
        new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else { return };
        let (id, folder) = (id.to_owned(), project.folder.clone());
        // A sync can bring one, or point its server at another machine.
        let (_, path) = on_disk(&folder);
        let there = self.projects.there(project);
        let which = there.map_or_else(|| shown_folder(&path), |there| there.folder(&path));
        let this = cx.weak_entity();
        ask_trust(which, follows, window, cx, move |window, cx| {
            let _ = this.update(cx, |ws, cx| ws.vouch(&id, folder, new, window, cx));
        });
    }

    /// The user vouched for the repository on `folder`, the one the question was about.
    pub(super) fn trust_project(
        &mut self,
        id: &str,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vouch(id, folder, false, window, cx);
    }

    /// [`Self::trust_project`]; `new`: the repository is made first.
    fn vouch(
        &mut self,
        id: &str,
        folder: String,
        new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there = self.project_of_entry(id).is_some_and(|p| p.folder == folder);
        if !there {
            return flash_refused(window, cx, REMOVED);
        }
        let (disk, on) = on_disk(&folder);
        let past = past(cx);
        let work = move |git: &Git| {
            if new {
                git.init(&on)?;
            }
            let root = git.resolve_root(&on).map_err(|why| why.message().to_owned())?;
            if !is_whole(git, &root, &on) {
                return Err("The folder changed. Try again".to_owned());
            }
            match git.trust(&PaneRoot { root, reported: false }, None) {
                // Its folder may have gone elsewhere without the app.
                Trust::Trusted(root) => {
                    mend_worktrees(git, &root, &past, &Moves::default());
                    Ok(())
                }
                Trust::Refused(why) => Err(why.into()),
                Trust::Confirm(_) => Err("The folder changed. Try again".into()),
            }
        };
        let shown = self.git_shows(&folder);
        if shown {
            self.tell_vouched(false, cx);
        }
        self.in_background_on(&disk, window, cx, work, move |ws, done, window, cx| {
            if let Err(why) = done {
                flash_refused(window, cx, why);
            }
            ws.project_changed(&folder, cx);
            ws.refresh_git(cx);
            if shown {
                ws.tell_vouched(true, cx);
            }
        });
    }

    /// "Find folder…", "Change folder…": the folder picked is the project's on this device.
    pub(in crate::workspace) fn pick_project_folder(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use this folder".into()),
        });
        let id = id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let _ =
                this.update_in(cx, |ws, window, cx| ws.move_project_folder(&id, &path, window, cx));
        })
        .detach();
    }

    /// "Change server…", "Pick a server…": the folder on a server that project `id` is on
    /// from now on.
    pub(in crate::workspace) fn pick_project_server(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else {
            return flash_refused(window, cx, REMOVED);
        };
        let Some(at) = project.server() else { return };
        change_server::open(id, &at, window, cx);
    }

    /// The project's folder is `path` on this device from now on; its open tabs may restart there.
    /// Not one another project has: the two would be one from then on, and nothing parts them. Only
    /// one that was not found here may join it, as a project synced under another path is the one
    /// that is here already; the user is asked.
    pub(super) fn move_project_folder(
        &mut self,
        id: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id).cloned() else {
            return flash_refused(window, cx, REMOVED);
        };
        if same_path(path, &self.projects.home, WINDOWS) {
            return flash_refused(window, cx, HOME);
        }
        let other = self.project_with(path).filter(|other| other.id != project.id);
        let Some(name) = other.map(|other| visible_name(&other.name)) else {
            return self.put_and_offer(&project, path, window, cx);
        };
        let at = self.projects.built.iter().position(|p| p.id == project.id);
        if at.and_then(|at| self.trouble((at, 0))) != Some(Trouble::Missing) {
            let line = format!("That folder is in \u{201c}{name}\u{201d} already");
            return flash_refused(window, cx, line);
        }
        let own = visible_name(&project.name);
        let (this, id, path) = (cx.weak_entity(), project.id.clone(), path.to_owned());
        confirm(
            window,
            cx,
            format!("Join \u{201c}{own}\u{201d} with \u{201c}{name}\u{201d}?"),
            "Both are one project on this device then. You cannot part them here again.",
            "Join",
            "Cancel",
            move |join, window, cx| {
                let _ = this.update(cx, |ws, cx| {
                    let project = ws.project_of_entry(&id).filter(|_| join).cloned();
                    if let Some(project) = project {
                        ws.put_and_offer(&project, &path, window, cx);
                    }
                });
            },
        );
    }

    fn put_and_offer(
        &mut self,
        project: &Project,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.project_goes_to(project, path, cx) {
            Some(along) => self.come_along(along, project.entries.clone(), cx),
            None => self.offer_restart(&project.entries, window, cx),
        }
    }

    /// `project` is on `path` on this device from now on, every saved tab of its folder with it. Its
    /// open tabs stay in it, and their panes where they run.
    pub(in crate::workspace) fn put_project_on(
        &mut self,
        project: &Project,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(along) = self.project_goes_to(project, path, cx) {
            self.come_along(along, Vec::new(), cx);
        }
    }

    /// [`Self::put_project_on`]: what hung on its old folder, if that is to come along.
    fn project_goes_to(
        &mut self,
        project: &Project,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<Rename> {
        // Another folder of a server is `put_project_there`'s.
        if project.server().is_some() {
            return None;
        }
        let from = project.folder.as_str();
        let along = self.notes_found(project, path, cx);
        config::update(cx, |c| projects::relink(c, project, &self.saved.missing, path, WINDOWS));
        if !from.is_empty() {
            let moved = |place: &Place| {
                let there = same_path(&place.project, from, WINDOWS);
                (there || place.project == project.id).then(|| {
                    let own = if there { path } else { &place.project };
                    Place::here(own, &remap_path(&place.folder, from, path))
                })
            };
            for index in 0..self.tabs.count() {
                if let Some(place) = self.tabs.place(index).and_then(moved) {
                    self.tabs.set_place(index, Some(place));
                }
            }
            if let Some(place) = self.projects.chosen.as_ref().and_then(moved) {
                self.projects.chosen = Some(place);
            }
            self.projects.kept.move_folders(|folder| remap_path(folder, from, path), WINDOWS);
        }
        self.refresh_projects(cx);
        self.refresh_missing(cx);
        self.look_at_project(path, true, cx);
        cx.notify();
        along
    }

    /// The open tabs of the saved `entries` that run in another folder than theirs is now restart
    /// there once the user says so: that ends what runs in them. Moved back to where they run after a
    /// Later, nothing is asked.
    pub(in crate::workspace) fn offer_restart(
        &mut self,
        entries: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let elsewhere = |id: &&String| {
            let tab = self.tabs.tab_of_workspace(id).and_then(|index| self.tabs.tab(index));
            let root = self.workspace_root(id, cx);
            tab.is_some_and(|tab| {
                workspaces::restart_after_move(tab.open_root.as_deref(), root.as_deref())
            })
        };
        let ids: Vec<String> = entries.iter().filter(elsewhere).cloned().collect();
        if ids.is_empty() {
            return;
        }
        let this = cx.weak_entity();
        confirm(
            window,
            cx,
            "Restart panes in the new folder?",
            "What runs in them ends. Later leaves them in the old folder.",
            "Restart panes",
            "Later",
            move |restart, window, cx| {
                if restart {
                    let _ = this.update(cx, |ws, cx| {
                        ids.iter().for_each(|id| ws.reroot_open_tab(id, window, cx));
                    });
                }
            },
        );
    }

    /// Whether saved entry `id` is the one a project stands on.
    pub(in crate::workspace) fn leads_project(&self, id: &str) -> bool {
        self.projects.built.iter().any(|project| project.id == id)
    }

    /// Asks for a new name of project `id`: its saved tabs keep theirs.
    pub(in crate::workspace) fn ask_rename_project(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else { return };
        let (id, name) = (project.id.clone(), project.name.clone());
        self.ask_name(("Rename project", "project"), &id, name, Self::rename_project, window, cx);
    }

    /// Asks for a new name of closed saved tab `id`: its project keeps its own.
    pub(in crate::workspace) fn ask_rename_saved(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let Some(entry) = config.and_then(|c| workspaces::find(c, id)) else { return };
        let name = entry["name"].as_str().unwrap_or_default().to_owned();
        self.ask_name(("Rename saved tab", "saved tab"), id, name, Self::rename_saved, window, cx);
    }

    fn ask_name(
        &mut self,
        (title, noun): (&'static str, &'static str),
        id: &str,
        initial: String,
        rename: impl Fn(&mut Self, &str, &str, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let taken = config.map(|config| names(config, Some(id))).unwrap_or_default();
        let validate: CheckText = Rc::new(move |name: &str| {
            let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
            workspaces::validate_unique_name(name, &taken, noun)
                .map_or(Ok(()), |why| Err(why.into()))
        });
        let opts = PromptOptions {
            title: title.into(),
            initial: initial.into(),
            placeholder: "Name".into(),
            ok_label: "Rename".into(),
            cancel_label: "Cancel".into(),
            validate: Some(validate),
        };
        let (this, id) = (cx.weak_entity(), id.to_owned());
        prompt(window, cx, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |ws, cx| rename(ws, &id, &name, window, cx));
        });
    }

    pub(in crate::workspace) fn rename_project(
        &mut self,
        id: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leads_project(id) {
            return flash_refused(window, cx, REMOVED);
        }
        config::update(cx, |c| projects::rename_project(c, id, name));
        self.refresh_projects(cx);
        cx.notify();
    }

    /// Its tab, opened meanwhile, follows.
    pub(super) fn rename_saved(
        &mut self,
        id: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        if config.and_then(|c| workspaces::find(c, id)).is_none() {
            return flash_refused(window, cx, REMOVED);
        }
        let leads = self.leads_project(id);
        config::update(cx, |c| projects::rename_tab(c, id, name, leads));
        if let Some(index) = self.tabs.tab_of_workspace(id) {
            self.tabs.rename_tab(index, name);
        }
        self.refresh_projects(cx);
        cx.notify();
    }

    /// A name for the row of the checkout in `folder`, on this device: the one in use to begin with,
    /// which is not the user's while they leave it so. Blank brings the automatic one back. The
    /// branch keeps its name.
    pub(in crate::workspace) fn ask_rename_checkout(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut all = self.projects.built.iter().flat_map(|p| &p.checkouts);
        let Some(checkout) = all.find(|c| c.folder == folder) else { return };
        let name = visible_name(&checkout_name(checkout, false).unwrap_or_default());
        let opts = PromptOptions {
            title: "Rename worktree".into(),
            initial: name.clone().into(),
            placeholder: "Automatic name".into(),
            ok_label: "Rename".into(),
            cancel_label: "Cancel".into(),
            validate: Some(Rc::new(|_| Ok(()))),
        };
        let (this, folder) = (cx.weak_entity(), folder.to_owned());
        prompt(window, cx, opts, move |typed, _, cx| {
            let Some(typed) = typed.filter(|typed| typed.trim() != name) else { return };
            let _ = this.update(cx, |ws, cx| {
                ws.keep(|kept, _| kept.set_name(&folder, &typed, WINDOWS), cx);
            });
        });
    }

    /// Hides project `id`, on every device, or shows it again. Its tabs run on. The user goes on to
    /// the project beside it when they were in this one: no row of the list would be theirs.
    pub(in crate::workspace) fn hide_project(
        &mut self,
        id: &str,
        hide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else {
            return flash_refused(window, cx, REMOVED);
        };
        let ids = project.entries.clone();
        let next_place =
            Some(project).filter(|p| hide && !p.hidden).and_then(|p| self.after_leaving(p));
        config::update(cx, |c| workspaces::set_hidden(c, &ids, hide).unwrap_or_else(|_| c.clone()));
        self.refresh_projects(cx);
        self.go_on_at(next_place, window, cx);
        flash(window, cx, if hide { "Moved to Hidden" } else { "Shown again" });
        cx.notify();
    }

    /// Where the user goes once `project` leaves the list: to the one beside it, else (`Some(None)`)
    /// to the start page. `None`: they are not in it.
    fn after_leaving(&self, project: &Project) -> Option<Option<Place>> {
        let built = &self.projects.built;
        let (at, _) = self.chosen_spot().filter(|_| self.page.is_none())?;
        if built[at].entries != project.entries {
            return None;
        }
        let shown = |p: &Project| !p.hidden;
        let after = built[at + 1..].iter().position(shown).map(|next| at + 1 + next);
        let next = after.or_else(|| built[..at].iter().rposition(shown));
        Some(next.and_then(|next| self.place_at((next, 0))))
    }

    fn go_on_at(
        &mut self,
        next_place: Option<Option<Place>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match next_place {
            Some(Some(place)) => self.go_to_place(place, window, cx),
            Some(None) => self.show_home(window, cx),
            None => {}
        }
    }

    /// Asks, then takes the project off the list with all its saved tabs. The disk is left alone;
    /// its open tabs run on under "Other tabs".
    pub(in crate::workspace) fn ask_remove_project(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_of_entry(id) else { return };
        let what = match project.checkouts.iter().skip(1).any(|c| !c.gone) {
            true => "Its files and worktrees",
            false => "Its files",
        };
        let place = if self.projects.there(project).is_some() { "the server" } else { "disk" };
        let name = visible_name(&project.name);
        let mut body = format!("\u{201c}{name}\u{201d} leaves Trunkr. {what} stay on {place}.");
        let everywhere = crate::sync::everywhere(cx);
        let saved = project.checkouts.iter().flat_map(|c| &c.saved).filter(|s| !s.bare).count();
        match saved {
            0 => {}
            1 if project.entries.len() == 1 => {}
            1 => body += &format!(" Its saved tab is deleted{everywhere}."),
            _ => body += &format!(" Its {saved} saved tabs are deleted{everywhere}."),
        }
        let (this, ids) = (cx.weak_entity(), project.entries.clone());
        agree(window, cx, "Remove project?", body, "Remove", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| ws.remove_project(&ids, window, cx));
            }
        });
    }

    /// The project of saved `entries` is taken off the list; Undo brings it back as it was. Who was
    /// in it without a tab goes to the one beside it.
    pub(super) fn remove_project(
        &mut self,
        entries: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ours = |p: &&Project| p.entries.iter().any(|id| entries.contains(id));
        let Some(project) = self.projects.built.iter().find(ours).cloned() else {
            return flash_refused(window, cx, REMOVED);
        };
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let tabs = (0..self.tabs.count()).filter_map(|index| {
            let tab = self.tabs.tab(index)?;
            let id = tab.workspace_id.clone().filter(|id| entries.contains(id))?;
            Some((self.tabs.tab_key(index)?, id, tab.open_root.clone()))
        });
        // One that is in a tab stays there: it runs on.
        let next_place = self.on_empty_place().then(|| self.after_leaving(&project)).flatten();
        let back = RemovedProject {
            taken: config.map(|c| Taken::of(c, entries)).unwrap_or_default(),
            whose: Whose::of(cx, entries),
            kept: self.projects.kept.clone(),
            tabs: tabs.collect(),
            was_in: self.chosen_place().filter(|_| next_place.is_some()),
            project,
        };
        self.remove_entries(entries, window, cx);
        self.go_on_at(next_place, window, cx);
        let undo = Message::news(visible_name(&back.project.name), "Removed")
            .action("Undo", move |ws, window, cx| ws.project_back(&back, window, cx));
        self.say(undo, cx);
    }

    /// Undo of [`Self::remove_project`].
    fn project_back(&mut self, back: &RemovedProject, window: &mut Window, cx: &mut Context<Self>) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let next = match config.map(|c| back.taken.put_back(c)) {
            Some(Ok(next)) => next,
            Some(Err(why)) => return flash_refused(window, cx, why),
            None => return,
        };
        back.whose.put_back(cx);
        config::update(cx, |_| next);
        for (key, id, root) in &back.tabs {
            let index = (0..self.tabs.count()).find(|&i| self.tabs.tab_key(i) == Some(*key));
            let plain = |&i: &usize| self.tabs.tab(i).is_some_and(|t| t.workspace_id.is_none());
            if let Some(index) = index.filter(plain) {
                let root = root.clone().or_else(|| self.workspace_root(id, cx));
                self.tabs.set_workspace(index, Some((id.clone(), root.unwrap_or_default())));
            }
        }
        let folders: Vec<&str> = back.project.checkouts.iter().map(|c| c.folder.as_str()).collect();
        // Before what is kept of it goes again, as nothing of a project that is not there.
        self.refresh_projects(cx);
        self.keep(
            |kept, _| kept.take_back(&back.kept, &back.project.entries, &folders, WINDOWS),
            cx,
        );
        self.refresh_missing(cx);
        self.look_at_project(&back.project.folder, true, cx);
        if let Some(place) = back.was_in.clone() {
            self.go_to_place(place, window, cx);
        }
        cx.notify();
    }

    /// Asks, then deletes the closed saved tab `id`. The one its project stands on only loses its
    /// layout, so the project keeps its id, its name and its About.
    pub(in crate::workspace) fn ask_delete_saved(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let Some(entry) = config.and_then(|c| workspaces::find(c, id)) else { return };
        let name = visible_name(entry["name"].as_str().unwrap_or_default());
        let everywhere = crate::sync::everywhere(cx);
        let body = format!("\u{201c}{name}\u{201d} is deleted{everywhere}. Your files stay.");
        let (this, id) = (cx.weak_entity(), id.to_owned());
        agree(window, cx, "Delete saved tab?", body, "Delete", "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| ws.delete_saved(id, window, cx));
            }
        });
    }

    pub(super) fn delete_saved(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.projects.built.iter().any(|p| p.id == id) {
            config::update(cx, |c| workspaces::clear_layout(c, &id));
            self.refresh_projects(cx);
            cx.notify();
        } else {
            self.remove_entries(&[id], window, cx);
        }
    }

    pub(super) fn remove_entries(
        &mut self,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        if !config.is_some_and(|c| ids.iter().any(|id| workspaces::find(c, id).is_some())) {
            return flash_refused(window, cx, REMOVED);
        }
        config::update(cx, |c| ids.iter().fold(c.clone(), |c, id| workspaces::remove(&c, id)));
        // Their tabs become plain ones, which stay in the project while it has another entry.
        self.refresh_projects(cx);
        self.commit_layouts(cx);
        cx.notify();
    }

    /// The project dragged onto another one's row takes its place, on this device.
    pub(in crate::workspace) fn move_project(
        &mut self,
        id: &str,
        onto: &str,
        cx: &mut Context<Self>,
    ) {
        self.keep(|kept, projects| kept.move_project(projects, id, onto), cx);
    }

    /// Folds the project of saved entry `id`, or unfolds it. One with a single checkout is folded as
    /// that is: their row is the same.
    pub(in crate::workspace) fn fold_project(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(project) = self.project_of_entry(id).cloned() else { return };
        if project.checkouts.len() == 1 {
            return self.fold_checkout(&project.folder, cx);
        }
        // Folded, it lists the first few again.
        self.projects.all_shown.remove(&project.id);
        self.keep(|kept, _| kept.fold(&project, !kept.is_folded(&project)), cx);
    }

    pub(in crate::workspace) fn fold_checkout(&mut self, folder: &str, cx: &mut Context<Self>) {
        let here = self.chosen_place().is_some_and(|at| same_path(&at.folder, folder, WINDOWS));
        self.keep(|kept, _| kept.turn_checkout(folder, here, WINDOWS), cx);
    }

    /// Lists the tabs of no project, or folds them.
    pub(in crate::workspace) fn fold_other_tabs(&mut self, cx: &mut Context<Self>) {
        let here = self.in_other_tabs();
        self.keep(|kept, _| kept.lists.turn(projects::OTHER_TABS.to_owned(), here), cx);
    }

    /// The user is in a tab that belongs to no project.
    pub(in crate::workspace) fn in_other_tabs(&self) -> bool {
        self.projects.chosen.is_none() && self.tabs.count() > 0 && self.chosen_spot().is_none()
    }

    /// The folder the loose tab holding `pane` can be added as a project with: its first local
    /// pane's, as long as it is there and is not the home folder.
    pub(in crate::workspace) fn addable_folder(&self, pane: PaneId) -> Option<String> {
        let index = self.tab_index_of_pane(pane)?;
        if self.spot_of_tab(index).is_some() {
            return None;
        }
        let folder = self.tab_folder(index)?;
        let away = !is_network_path(&folder) && !same_path(&folder, &self.projects.home, WINDOWS);
        (away && crate::launch::is_there(Path::new(&folder))).then_some(folder)
    }

    /// The loose tab's folder becomes a project, and the tab is in it.
    pub(in crate::workspace) fn add_as_project(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = self.addable_folder(pane) else { return };
        self.add_projects(vec![folder], window, cx);
    }

    /// The root git works in for project `id`: only a repository the user trusted has one here.
    pub(in crate::workspace) fn trusted_root(&self, id: &str) -> Option<String> {
        let project = self.project_of_entry(id)?;
        let repo = project.git == GitState::Repo;
        self.root_of(&project.folder).filter(|_| repo)
    }

    /// Opens `folder` in the system's file manager: nothing but a folder, whatever a synced path
    /// names.
    pub(in crate::workspace) fn open_in_system(
        &mut self,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let look = cx.background_executor().spawn({
            let folder = folder.clone();
            async move { Path::new(&folder).is_dir() }
        });
        cx.spawn_in(window, async move |this, cx| {
            let there = look.await;
            let _ = this.update_in(cx, |_, window, cx| {
                if there {
                    cx.open_with_system(Path::new(&folder));
                } else {
                    flash_refused(
                        window,
                        cx,
                        concat!("The folder is not on ", trunkr_core::here!()),
                    );
                }
            });
        })
        .detach();
    }
}
