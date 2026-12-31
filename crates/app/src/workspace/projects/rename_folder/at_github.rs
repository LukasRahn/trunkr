//! A repository gets another name at GitHub from here. That comes first: when GitHub refuses, nothing has
//! changed. After it what names the repository here follows, whatever becomes of its folder: GitHub leads
//! the old address on only until somebody takes that name.

use gpui::{AppContext as _, Context, Task, Window};
use trunkr_core::projects;
use trunkr_core::sftp::visible_name;
use trunkr_git::github::{Readdress, Renamed, Repository};
use trunkr_git::service::{Git, RepoAt};

use super::{Agreed, Back, Renaming, Stage, Wish, follow_addresses, last_name, no_repo};
use crate::config;
use crate::workspace::git::service_on;
use crate::workspace::projects::on_disk;
use crate::workspace::{Message, Workspace};

/// The name a repository is to have at GitHub.
#[derive(Clone)]
pub(in crate::workspace) struct There {
    /// As it is called now, or was before.
    pub repository: Repository,
    pub name: String,
    /// GitHub did it.
    pub done: bool,
}

impl There {
    pub(super) fn renamed(&self) -> Repository {
        self.repository.called(&self.name)
    }

    /// The way back.
    pub(super) fn undo(&self) -> There {
        There { repository: self.renamed(), name: self.repository.name().to_owned(), done: false }
    }
}

impl Wish {
    /// What is left of it when only the folder kept its name.
    pub(super) fn folder_alone(&self) -> Wish {
        if !self.is_there() {
            return self.clone();
        }
        let back = |back: &Back| Back { addresses: Vec::new(), ..back.clone() };
        Wish {
            addresses: Vec::new(),
            there: None,
            back: self.back.as_ref().map(back),
            ..self.clone()
        }
    }
}

impl Workspace {
    /// GitHub gives the repository of `wish` its name, and `done` hears the new names of the remotes here,
    /// or why it has none. A folder without an answer of git asks nothing of GitHub.
    fn rename_at_github(
        &self,
        wish: &Wish,
        window: &Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<Vec<Renamed>, String>, &mut Window, &mut Context<Self>)
        + 'static,
    ) {
        let Some(there) = wish.there.clone() else { return };
        let (disk, folder) = on_disk(&wish.folder);
        let gh = crate::git_panel::gh_on(&disk, cx);
        let work = move |git: &Git| {
            let at = git.repo_at(&folder).map_err(no_repo)?;
            let new = gh.rename(&there.repository, &there.name).map_err(|why| why.line())?;
            let mut all = gh.renamed(git, &at);
            all.retain(|it| it.to == new);
            Ok(all)
        };
        self.in_background_on(&disk, window, cx, work, done);
    }

    /// GitHub first, and then the folder, for as much as the user `agreed` to.
    pub(super) fn rename_there_first(
        &mut self,
        mut wish: Wish,
        agreed: Agreed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = wish.folder.clone();
        self.projects.renaming = Some(Renaming { folder, stage: Stage::AtGitHub });
        if let Some(card) = &wish.card {
            card.working("Renaming\u{2026}", cx);
        }
        cx.notify();
        self.rename_at_github(&wish.clone(), window, cx, move |ws, done, window, cx| {
            ws.projects.renaming = None;
            cx.notify();
            match done {
                Ok(addresses) => {
                    if let Some(there) = &mut wish.there {
                        there.done = true;
                    }
                    if wish.back.is_none() {
                        wish.addresses = addresses;
                    }
                    // What it asked for is no more to choose from now on.
                    if let Some(card) = wish.card.take() {
                        card.close(window, cx);
                    }
                    ws.rename_folder(wish, Some(agreed), window, cx);
                }
                Err(why) if wish.fails(&why, window, cx) => {}
                Err(why) => ws.keeps_its_name(&wish, why, true, cx),
            }
        });
    }

    /// The addresses here that name the repository of `wish` follow GitHub. What to put back.
    fn addresses_follow(
        &self,
        wish: &Wish,
        cx: &mut Context<Self>,
    ) -> Task<Result<(RepoAt, Vec<Readdress>), String>> {
        let (disk, folder) = on_disk(&wish.folder);
        let git = service_on(&disk, cx);
        let (renamed, back) = (wish.addresses.clone(), wish.back.clone());
        cx.background_spawn(async move {
            let at = git.repo_at(&folder).map_err(no_repo)?;
            let changed = match back {
                Some(back) => git.set_addresses(&at, &back.addresses).map(|()| Vec::new()),
                None => follow_addresses(&git, &at, &renamed),
            };
            Ok((at, changed?))
        })
    }

    /// The project of `wish` has its name from now on. The one it had, by its id.
    fn call_project(&mut self, wish: &Wish, cx: &mut Context<Self>) -> Option<(String, String)> {
        let (id, name) = wish.called.as_ref()?;
        let project = self.project_of_entry(id)?;
        let was = (project.id.clone(), project.name.clone());
        config::update(cx, |config| projects::rename_project(config, &was.0, name));
        self.refresh_projects(cx);
        cx.notify();
        Some(was)
    }

    /// GitHub has the new name of `wish` and the folder keeps its own: all but that follows.
    pub(super) fn only_there(&mut self, wish: &Wish, cx: &mut Context<Self>) {
        self.call_project(wish, cx);
        let (follow, name) = (self.addresses_follow(wish, cx), wish.name.clone());
        cx.spawn(async move |this, cx| {
            let done = follow.await;
            let _ = this.update(cx, |ws, cx| ws.addresses_followed(done, &name, cx));
        })
        .detach();
    }

    /// What there is to put back of the addresses.
    fn addresses_followed(
        &mut self,
        done: Result<(RepoAt, Vec<Readdress>), String>,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Vec<Readdress> {
        match done {
            Ok((at, changed)) => {
                self.names_followed(&at.repository(), cx);
                self.tell_git_panel(cx);
                changed
            }
            Err(why) => {
                self.say(Message::failed(visible_name(name), visible_name(&why)), cx);
                Vec::new()
            }
        }
    }

    /// GitHub gives the repository of `wish` its name, its project here has the one in it, and the folder
    /// stays as it is.
    pub(super) fn rename_repository(
        &mut self,
        wish: Wish,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(card) = &wish.card {
            card.working("Renaming\u{2026}", cx);
        }
        self.rename_at_github(&wish.clone(), window, cx, move |ws, done, window, cx| match done {
            Ok(addresses) => {
                if let Some(card) = &wish.card {
                    card.close(window, cx);
                }
                let addresses = if wish.back.is_some() { Vec::new() } else { addresses };
                ws.repository_renamed(Wish { addresses, card: None, ..wish }, cx);
            }
            Err(why) if wish.fails(&why, window, cx) => {}
            Err(why) => {
                let title = visible_name(last_name(&wish.folder));
                let said = Message::failed(title, format!("Not renamed. {}", visible_name(&why)));
                let again = said.action("Try again", move |ws, window, cx| {
                    ws.rename_repository(wish.clone(), window, cx)
                });
                ws.say(again, cx);
            }
        });
    }

    fn repository_renamed(&mut self, wish: Wish, cx: &mut Context<Self>) {
        let called = self.call_project(&wish, cx);
        let follow = self.addresses_follow(&wish, cx);
        cx.spawn(async move |this, cx| {
            let done = follow.await;
            let _ = this.update(cx, |ws, cx| {
                let there = wish.there.as_ref().map(There::undo);
                let changed = ws.addresses_followed(done, &wish.name, cx);
                if wish.back.is_some() {
                    return;
                }
                let line = match changed.is_empty() {
                    true => "The repository has its new name",
                    false => "Repository and address went along",
                };
                let shown = wish.called.as_ref().map_or(&wish.name, |(_, called)| called);
                let name = visible_name(shown);
                let back = Back {
                    went: Vec::new(),
                    addresses: changed.iter().map(Readdress::undo).collect(),
                };
                let back = Wish { called, there, back: Some(back), ..wish };
                let said =
                    Message::news(format!("Renamed to {name}"), line).sign(crate::icons::PENCIL);
                let undo = said.action("Undo", move |ws, window, cx| {
                    ws.rename_repository(back.clone(), window, cx)
                });
                ws.say(undo, cx);
            });
        })
        .detach();
    }
}
