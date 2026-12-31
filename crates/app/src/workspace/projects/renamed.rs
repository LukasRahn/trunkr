//! A repository that goes by another name at GitHub than the address here says
//! ([`trunkr_git::github::Renamed`]). A message says so, with the way to have the address follow, until
//! the user put it away; one quiet line in the tab Git says it until they had it changed, or want to
//! hear no more of that name.
//!
//! The tab Git hears of it with what it asks anyway. For a project nobody looks at there GitHub is asked
//! once a day while it is the one in front.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{Context, Task, Window};
use trunkr_core::folder_move::Moves;
use trunkr_core::projects::{GitState, folder_name_problem, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_git::github::{ELSEWHERE, Readdress, Renamed};
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, RepoAt};
use trunkr_ui::flash_refused;

use super::rename_folder::Wish;
use super::{WINDOWS, from_disk, on_disk};
use crate::folder_move::is_under_way;
use crate::workspace::git::service_on;
use crate::workspace::{Message, Workspace};

/// The one message there is of it at a time.
const KEY: &str = "repository-renamed";

/// How long a project is in front before GitHub is asked: the start and a walk through the projects ask
/// nothing.
const SETTLES: Duration = Duration::from_secs(20);
/// How long an answer lasts, and how soon GitHub is asked again when it gave none.
const LASTS: Duration = Duration::from_secs(24 * 60 * 60);
const ASK_AGAIN: Duration = Duration::from_secs(60 * 60);

/// What the window knows of new names.
#[derive(Default)]
pub(super) struct Names {
    /// By repository ([`RepoAt::repository`]).
    known: HashMap<String, Moved>,
    /// The new names that were told in this run.
    told: HashSet<(String, String)>,
    /// The repository the message on screen is about, or the next one is to be.
    offers: Option<String>,
    /// It is looked at whether that one's folder can get the new name too.
    looks: bool,
    /// The project in front that GitHub is asked about in a while, and what waits for that.
    front: Option<(String, Task<()>)>,
    /// When GitHub answered last, by the [`listing_key`] of the project's folder.
    asked: HashMap<String, Instant>,
}

/// A checkout of the repository, and its remotes that have another name now.
#[derive(Clone)]
struct Moved {
    at: RepoAt,
    all: Vec<Renamed>,
}

impl Moved {
    /// The repository's folder with the new name, where it is called as the repository was. It is
    /// GitHub's word: plain letters only, and none a folder cannot have.
    fn here_too(&self) -> Option<Wish> {
        let own = self.all.iter().find(|it| it.own && self.at.disk == Disk::Here)?;
        let (from, to) = (own.from.name(), own.to.name());
        let folder =
            self.at.common_dir.parent().filter(|_| self.at.common_dir.ends_with(".git"))?;
        let called = folder.file_name()?.to_str()?.eq_ignore_ascii_case(from);
        let fits = !from.eq_ignore_ascii_case(to) && folder_name_problem(to).is_none();
        (called && fits).then(|| Wish {
            folder: folder.to_string_lossy().into_owned(),
            name: to.to_owned(),
            addresses: self.all.clone(),
            ..Wish::default()
        })
    }
}

/// What more there is to say, on hover.
fn why(all: &[Renamed]) -> String {
    let names = |it: &Renamed| format!("{} is {} now", it.from.shown(), it.to.shown());
    let mut said: Vec<String> = all.iter().map(names).collect();
    said.dedup();
    format!("{}\nThe old address works until somebody else takes that name", said.join("\n"))
}

impl Names {
    /// The folders have the names `moves` gives them: the repositories in them are known by those.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        let known = std::mem::take(&mut self.known).into_values();
        let known = known.map(|Moved { at, all }| Moved { at: at.moved(moves), all });
        let known: Vec<Moved> = known.collect();
        self.offers = self.offers.take().map(|offers| moves.now(&offers));
        self.known = known.into_iter().map(|moved| (moved.at.repository(), moved)).collect();
        // It asks about the old folder.
        self.front.take_if(|(folder, _)| moves.to(folder).is_some());
        let asked = std::mem::take(&mut self.asked).into_iter();
        self.asked = asked.map(|(key, at)| (listing_key(&moves.now(&key), WINDOWS), at)).collect();
    }
}

impl Workspace {
    /// What was heard of the names of the remotes of `at`, by whomever.
    pub(crate) fn heard_names(
        &mut self,
        at: &RepoAt,
        mut all: Vec<Renamed>,
        cx: &mut Context<Self>,
    ) {
        // It would be known by a name that is about to go.
        if is_under_way(&at.root, cx) {
            return;
        }
        let repository = at.repository();
        all.retain(|it| !self.projects.kept.never.contains(&it.names()));
        let names = &mut self.projects.names;
        if names.known.get(&repository).map(|moved| &*moved.all).unwrap_or_default() == all {
            return self.tell_names(cx);
        }
        if all.is_empty() {
            return self.forget_names(&repository, cx);
        }
        names.known.insert(repository, Moved { at: at.clone(), all });
        self.names_changed(cx);
        self.tell_names(cx);
    }

    /// The addresses of `repository` have the new names.
    pub(super) fn names_followed(&mut self, repository: &str, cx: &mut Context<Self>) {
        self.forget_names(repository, cx);
    }

    /// The new names of `repository` are nothing to speak of any more.
    fn forget_names(&mut self, repository: &str, cx: &mut Context<Self>) {
        let names = &mut self.projects.names;
        names.known.remove(repository);
        if names.offers.take_if(|offers| offers == repository).is_some() {
            self.unsay(KEY, cx);
        }
        self.names_changed(cx);
    }

    /// The tab Git draws its line anew.
    fn names_changed(&self, cx: &mut Context<Self>) {
        let Some(panel) = self.git_panel.clone() else { return };
        // Who heard it may be the panel itself.
        cx.defer(move |cx| panel.update(cx, |_, cx| cx.notify()));
    }

    /// Tells the user of one new name they have not heard of, once the message about the one before is
    /// gone.
    fn tell_names(&mut self, cx: &mut Context<Self>) {
        let names = &mut self.projects.names;
        if names.looks || self.messages.stack.kept(KEY).is_some() {
            return;
        }
        names.offers = None;
        let heard = &self.projects.kept.heard;
        let new = |it: &Renamed| !names.told.contains(&it.names()) && !heard.contains(&it.names());
        let mut known = names.known.iter();
        let Some((repository, moved)) = known.find(|(_, moved)| moved.all.iter().any(new)) else {
            return;
        };
        let (repository, moved) = (repository.clone(), moved.clone());
        names.told.extend(moved.all.iter().map(Renamed::names));
        names.offers = Some(repository.clone());
        let Some(wish) = moved.here_too() else { return self.offer_names(repository, None, cx) };
        names.looks = true;
        let can = self.can_be_called(wish.clone(), cx);
        cx.spawn(async move |this, cx| {
            let can = can.await.is_ok();
            let _ = this.update(cx, |ws, cx| {
                ws.projects.names.looks = false;
                ws.offer_names(repository, can.then_some(wish), cx);
            });
        })
        .detach();
    }

    /// Tells of the new names of `repository`; with `wish` its folder can get the name too.
    fn offer_names(&mut self, repository: String, wish: Option<Wish>, cx: &mut Context<Self>) {
        // The user heard of it elsewhere meanwhile.
        let Some(Moved { at, all }) = self.projects.names.known.get(&repository) else {
            return self.tell_names(cx);
        };
        let offer = Message::news(self.repository_name(at), all[0].line()).why(why(all));
        let follow = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.follow_names(&repository, window, cx)
        };
        let offer = match wish {
            None => offer.action("Change the address", follow),
            Some(wish) => {
                let here = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    ws.rename_folder(wish.clone(), None, window, cx)
                };
                offer.action("Rename here too\u{2026}", here).or("Only the address", follow)
            }
        };
        self.say(offer.stays(KEY), cx);
    }

    /// The button of the line in the tab Git: the folder of `repository` gets the new name too where it
    /// had the old one, else the addresses alone do.
    pub(crate) fn change_names(
        &mut self,
        repository: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = self.projects.names.known.get(repository);
        match moved.and_then(Moved::here_too) {
            Some(wish) => self.rename_folder(wish, None, window, cx),
            None => self.follow_names(repository, window, cx),
        }
    }

    /// The user closed the message `key`: if it was the one about new names, it does not come back.
    pub(in crate::workspace) fn names_put_away(&mut self, key: &str, cx: &mut Context<Self>) {
        let names = &mut self.projects.names;
        let offered = names.offers.take_if(|_| key == KEY);
        let Some(moved) = offered.and_then(|offers| names.known.get(&offers).cloned()) else {
            return;
        };
        self.keep(|kept, _| moved.all.iter().for_each(|it| kept.heard_of(it.names())), cx);
        // The next one, if there is another.
        self.tell_names(cx);
    }

    /// What the repository of `at` is called here: its project's name, else its folder's.
    fn repository_name(&self, at: &RepoAt) -> String {
        let folder = from_disk(&at.disk, &at.root).unwrap_or_default();
        let name = self.project_with(&folder).map(|project| visible_name(&project.name));
        let of_folder = || visible_name(at.root.rsplit(['/', '\\']).next().unwrap_or(&at.root));
        name.filter(|name| !name.is_empty()).unwrap_or_else(of_folder)
    }

    /// The line the tab Git has about the checkout `at`, what it says on hover, and whether its folder
    /// may get the new name too.
    pub(crate) fn names_line(&self, at: &RepoAt) -> Option<(String, String, bool)> {
        let moved = self.projects.names.known.get(&at.repository())?;
        Some((moved.all[0].line(), why(&moved.all), moved.here_too().is_some()))
    }

    /// The addresses of `repository` follow its new name.
    pub(crate) fn follow_names(
        &mut self,
        repository: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(moved) = self.projects.names.known.get(repository).cloned() else { return };
        let Moved { at, all } = moved.clone();
        let work = move |git: &Git| {
            let addresses = git.old_addresses(&at, &all)?;
            if addresses.is_empty() {
                return Err(ELSEWHERE.to_owned());
            }
            git.set_addresses(&at, &addresses)?;
            Ok(addresses)
        };
        let (disk, repository) = (moved.at.disk.clone(), repository.to_owned());
        self.in_background_on(&disk, window, cx, work, move |ws, done, window, cx| match done {
            Ok(addresses) => {
                ws.forget_names(&repository, cx);
                ws.tell_git_panel(cx);
                let back: Vec<Readdress> = addresses.iter().map(Readdress::undo).collect();
                let said = Message::news(ws.repository_name(&moved.at), "Address changed")
                    .sign(crate::icons::LINK);
                let undo = said.action("Undo", move |ws, window, cx| {
                    ws.unfollow_names(moved.clone(), back.clone(), window, cx)
                });
                ws.say(undo, cx);
            }
            Err(why) => flash_refused(window, cx, why),
        });
    }

    /// The addresses go `back` to the old name, which the tab Git tells again.
    fn unfollow_names(
        &mut self,
        moved: Moved,
        back: Vec<Readdress>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = moved.at.clone();
        let work = move |git: &Git| git.set_addresses(&at, &back);
        let disk = moved.at.disk.clone();
        self.in_background_on(&disk, window, cx, work, move |ws, done, window, cx| match done {
            Ok(()) => {
                ws.heard_names(&moved.at, moved.all, cx);
                ws.tell_git_panel(cx);
            }
            Err(why) => flash_refused(window, cx, why),
        });
    }

    /// The user wants to hear nothing more of the names `repository` has now.
    pub(crate) fn never_these_names(&mut self, repository: &str, cx: &mut Context<Self>) {
        let Some(moved) = self.projects.names.known.get(repository).cloned() else { return };
        self.keep(|kept, _| moved.all.iter().for_each(|it| kept.never_again(it.names())), cx);
        self.forget_names(repository, cx);
    }

    /// GitHub is asked about the project in front once it has been there for a while, and once a day
    /// from then on.
    pub(super) fn watch_name(&mut self, cx: &mut Context<Self>) {
        let front = self.chosen_spot().filter(|_| cx.active_window().is_some());
        let project = front.and_then(|(project, _)| self.projects.built.get(project));
        let project = project.filter(|p| p.git == GitState::Repo && self.is_reachable(&p.folder));
        let folder = project.map(|project| project.folder.clone());
        let watched = self.projects.names.front.as_ref().map(|(folder, _)| folder);
        if watched == folder.as_ref() {
            return;
        }
        self.projects.names.front = folder.map(|folder| {
            let on = folder.clone();
            let watch = cx.spawn(async move |this, cx| {
                let mut wait = SETTLES;
                loop {
                    cx.background_executor().timer(wait).await;
                    let Ok(ask) = this.update(cx, |ws, cx| ws.ask_repository_name(&on, cx)) else {
                        return;
                    };
                    wait = if ask.await { LASTS } else { ASK_AGAIN };
                }
            });
            (folder, watch)
        });
    }

    /// What was heard and told in this run is not known any more, as after a start.
    #[cfg(test)]
    pub(in crate::workspace) fn hear_names_anew(&mut self, cx: &mut Context<Self>) {
        self.projects.names = Names::default();
        self.watch_name(cx);
    }

    /// Asks GitHub what the repository of the project on `folder` is called, if that is not known since
    /// the day before. Whether it is known now.
    fn ask_repository_name(&self, folder: &str, cx: &mut Context<Self>) -> Task<bool> {
        let key = listing_key(folder, WINDOWS);
        if self.projects.names.asked.get(&key).is_some_and(|at| at.elapsed() < LASTS) {
            return Task::ready(true);
        }
        let (disk, path) = on_disk(folder);
        let (git, gh) = (service_on(&disk, cx), crate::git_panel::gh_on(&disk, cx));
        let ask = cx.background_executor().spawn(async move {
            let at = git.repo_at(&path).ok()?;
            let all = gh.ask_name(&git, &at, &Watch::default()).ok()?;
            Some((at, all))
        });
        cx.spawn(async move |this, cx| {
            let Some((at, all)) = ask.await else { return false };
            let _ = this.update(cx, |ws, cx| {
                ws.projects.names.asked.insert(key, Instant::now());
                ws.heard_names(&at, all, cx);
            });
            true
        })
    }
}
