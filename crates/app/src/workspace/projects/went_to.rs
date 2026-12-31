//! A project's folder that was renamed or moved without the app is found again by the number Windows gives
//! it ([`FolderId`]). That is noted at every look at the folder while it is there; once it is not, its row
//! says where it is now, with "Follow", which goes the way of "Find folder…" ([`super::found_folder`]).
//! Never by itself.
//!
//! A repository the user vouched for stays vouched for as they follow it: it is the folder they meant,
//! whatever leads to it, its number is looked at once more under their click, and the mark that says so
//! lies beside the list of what they trust. Any other folder found in its place is asked about as ever.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, Context, Window};
use trunkr_config::atomic::write_atomic;
use trunkr_core::folder_marks::{Mark, Marks};
use trunkr_core::home::same_path;
use trunkr_core::path_links::remap_path;
use trunkr_core::projects::{GitState, Project, Trouble, listing_key};
use trunkr_core::sftp::visible_name;
use trunkr_git::service::{Git, PaneRoot, Trust};
use trunkr_process::folder_id::FolderId;
use trunkr_ui::flash_refused;

use super::manage::REMOVED;
use super::rename_folder::name_after;
use super::watch::is_whole;
use super::{WINDOWS, shown_folder};
use crate::config;
use crate::workspace::{Message, Workspace};

/// The marks, in the data folder.
const FILE: &str = "project-folders.json";
/// How often the ones that go after another look whether it is their turn.
const TURN: Duration = Duration::from_millis(100);

/// What the window knows of the folders' numbers, and of where the missing ones are.
#[derive(Default)]
pub(super) struct Whereabouts {
    marks: Marks,
    /// By the [`listing_key`] of where it was.
    now: HashMap<String, String>,
    /// `None`: nothing is kept.
    file: Option<PathBuf>,
    /// The marks on the disk are older, and whether they are being written.
    changed: bool,
    writing: bool,
}

impl Whereabouts {
    pub(super) fn load(cx: &App) -> Whereabouts {
        let file = config::data_dir(cx).map(|data| data.join(FILE));
        let text = file.as_ref().and_then(|file| std::fs::read_to_string(file).ok());
        let marks = text.map(|text| Marks::parse(&text)).unwrap_or_default();
        Whereabouts { marks, file, ..Whereabouts::default() }
    }

    /// What was noted of the folder `key`.
    pub(super) fn mark(&self, key: &str) -> Option<Mark> {
        self.marks.get(key).cloned()
    }

    fn of(&self, project: &Project) -> Option<&str> {
        self.now.get(&listing_key(&project.folder, WINDOWS)).map(String::as_str)
    }

    /// Whether it is known where the folder of `project` went.
    pub(super) fn knows(&self, project: &Project) -> bool {
        self.of(project).is_some()
    }
}

/// What a look at a project's folder says of the folder itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// It is where it was. `None`: it has no number.
    There(Option<Mark>),
    /// It is called so now.
    Elsewhere(String),
    Nowhere,
}

/// Looks for `folder`, of which `mark` was noted; `there`: something is under that name. What git says of it
/// is `state`. Blocks.
pub(super) fn seek(folder: &str, there: bool, state: GitState, mark: Option<&Mark>) -> Seen {
    let path = Path::new(folder);
    let find = || {
        let id = mark.and_then(|mark| FolderId::from_text(&mark.number))?;
        let now = id.find(path)?.to_string_lossy().into_owned();
        (!same_path(&now, folder, WINDOWS)).then_some(now)
    };
    if !there {
        return find().map_or(Seen::Nowhere, Seen::Elsewhere);
    }
    let number = FolderId::of(path).map(FolderId::to_text);
    // No answer of git takes back what the user said.
    let same = mark.filter(|mark| Some(&mark.number) == number.as_ref());
    let still = state == GitState::Unknown && same.is_some_and(|mark| mark.trusted);
    let trusted = state == GitState::Repo || still;
    // A program that still ran wrote where the repository was: that is the one to find, once this is gone.
    let was_one = same.is_none() && mark.is_some_and(|mark| mark.trusted);
    if was_one && state == GitState::Folder && find().is_some() {
        return Seen::There(None);
    }
    Seen::There(number.map(|number| Mark { number, trusted }))
}

/// The user vouched for the repository in this very folder, when that was called otherwise.
fn vouch_again(git: &Git, folder: &str) {
    let Ok(root) = git.resolve_root(folder) else { return };
    if !is_whole(git, &root, folder) {
        return;
    }
    if let Trust::Refused(why) = git.trust(&PaneRoot { root, reported: false }, None) {
        log::warn!("a repository that was followed is not trusted: {why}");
    }
}

/// The folder `path` lies in, and its name.
fn split(path: &str) -> Option<(String, String)> {
    let path = path.trim_end_matches(['/', '\\']);
    let at = path.rfind(|c| c == '/' || (WINDOWS && c == '\\'))?;
    Some((path[..at].to_owned(), path[at + 1..].to_owned()))
}

/// The folder that got another name or place, of `from` and `to`, which lie in it under the same names:
/// "/code" and "/dev" of "/code/shop" and "/dev/shop". `None`: it is that folder itself.
fn went_with(from: &str, to: &str) -> Option<(String, String)> {
    let (mut from, mut to) = (from.to_owned(), to.to_owned());
    let mut along = None;
    while let (Some((above, name)), Some((new_above, new_name))) = (split(&from), split(&to)) {
        if !same_path(&name, &new_name, WINDOWS) || same_path(&above, &new_above, WINDOWS) {
            break;
        }
        (from, to) = (above, new_above);
        along = Some((from.clone(), to.clone()));
    }
    along
}

impl Workspace {
    /// Where the folder of project `project` is now, if it is missing.
    pub(in crate::workspace) fn went_to(&self, project: usize) -> Option<&str> {
        let moved = self.trouble((project, 0)) == Some(Trouble::Moved);
        self.projects.whereabouts.of(self.projects.built.get(project)?).filter(|_| moved)
    }

    /// "Now in ~\dev\shop"
    pub(in crate::workspace) fn went_says(&self, project: usize) -> Option<String> {
        Some(Trouble::Moved.tip(&shown_folder(self.went_to(project)?), false))
    }

    /// The same for a narrow row, by what is new of it: "Now store", or "Now in ~\dev" of one that is
    /// called as it was. That is "~\dev" where "Follow" stands on the same row.
    pub(in crate::workspace) fn went_says_shortly(&self, project: usize) -> Option<String> {
        let (above, name) = split(self.went_to(project)?)?;
        let project = &self.projects.built[project];
        let (_, was) = split(&project.folder)?;
        Some(match same_path(&name, &was, WINDOWS) {
            true if project.checkouts.len() == 1 => shown_folder(&above),
            true => Trouble::Moved.tip(&shown_folder(&above), false),
            false => format!("Now {}", visible_name(&name)),
        })
    }

    /// Whether what hangs on `project` is on its way to where that is now: the panes that did not start
    /// without its folder do after that.
    pub(in crate::workspace) fn is_on_its_way(&self, project: usize) -> bool {
        let there = !self.trouble((project, 0)).is_some_and(Trouble::has_no_folder);
        self.projects.coming > 0 && there
    }

    /// A look at the folder `key` is over.
    pub(super) fn folder_seen(&mut self, key: &str, seen: Seen, cx: &mut Context<Self>) {
        let own = &mut self.projects.whereabouts;
        let was = own.now.get(key).cloned();
        match seen {
            Seen::There(mark) => {
                own.now.remove(key);
                own.changed |= mark.is_some_and(|mark| own.marks.note(key, mark));
            }
            Seen::Elsewhere(now) => drop(own.now.insert(key.to_owned(), now)),
            Seen::Nowhere => drop(own.now.remove(key)),
        }
        if own.now.get(key) != was.as_ref() {
            cx.notify();
        }
        self.save_marks(cx);
    }

    fn save_marks(&mut self, cx: &mut Context<Self>) {
        let own = &mut self.projects.whereabouts;
        let Some(file) = own.file.clone().filter(|_| own.changed && !own.writing) else { return };
        (own.changed, own.writing) = (false, true);
        let projects: Vec<String> =
            self.projects.built.iter().map(|it| listing_key(&it.folder, WINDOWS)).collect();
        own.marks.keep(|key| projects.iter().any(|project| project == key));
        let text = own.marks.to_json();
        let write =
            cx.background_executor().spawn(async move { write_atomic(&file, text.as_bytes()) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = write.await {
                log::error!("{FILE}: not saved: {e}");
            }
            let _ = this.update(cx, |ws, cx| {
                ws.projects.whereabouts.writing = false;
                ws.save_marks(cx);
            });
        })
        .detach();
    }

    /// "Follow": project `id` is where its folder is now, with all that hung on it, as if the user had
    /// found it themselves. Those that went there with it are one press away.
    pub(in crate::workspace) fn follow_project(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_after(id, true, window, cx);
    }

    /// `offers`: the others that went there with it.
    fn go_after(&mut self, id: &str, offers: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project_of_entry(id).cloned() else {
            return flash_refused(window, cx, REMOVED);
        };
        let key = listing_key(&project.folder, WINDOWS);
        let own = &self.projects.whereabouts;
        // It is there again, or gone for good, since the row was drawn.
        let Some((now, mark)) = own.now.get(&key).cloned().zip(own.mark(&key)) else {
            return self.pick_project_folder(id, window, cx);
        };
        // Of a folder that is another project's by now the user has said what they think.
        let vouched = mark.trusted && self.project_with(&now).is_none();
        let to = now.clone();
        let work = move |git: &Git| {
            let is = FolderId::of(Path::new(&to)).map(FolderId::to_text) == Some(mark.number);
            if is && vouched {
                vouch_again(git, &to);
            }
            is
        };
        let id = project.id.clone();
        self.in_background(window, cx, work, move |ws, is, window, cx| {
            if !is {
                ws.look_at_project(&project.folder, true, cx);
                return flash_refused(window, cx, "It is not there any more");
            }
            let others = ws.went_along(&project, &now).filter(|_| offers);
            ws.move_project_folder(&id, &now, window, cx);
            // Not where the user is asked first.
            if ws.project_of_entry(&id).is_some_and(|it| same_path(&it.folder, &now, WINDOWS)) {
                if let Some(name) = name_after(&project, &now, cx) {
                    ws.rename_project(&id, &name, window, cx);
                }
                ws.offer_others(others, cx);
            }
        });
    }

    /// The projects that went the way `project` did to `now`, as the folder all of them lie in got another
    /// name or place, and what that is called now.
    fn went_along(&self, project: &Project, now: &str) -> Option<(Vec<String>, String)> {
        let (from, to) = went_with(&project.folder, now)?;
        let went = |(at, it): (usize, &Project)| {
            let there = self.went_to(at).filter(|_| it.id != project.id)?;
            let new = remap_path(&it.folder, &from, &to);
            let along = new != it.folder && same_path(&new, there, WINDOWS);
            along.then(|| it.id.clone())
        };
        let all: Vec<String> = self.projects.built.iter().enumerate().filter_map(went).collect();
        (!all.is_empty()).then_some((all, to))
    }

    fn offer_others(&mut self, others: Option<(Vec<String>, String)>, cx: &mut Context<Self>) {
        let Some((others, to)) = others else { return };
        let (title, act) = match others.len() {
            1 => ("1 more went there".to_owned(), "Follow"),
            n => (format!("{n} more went there"), "Follow all"),
        };
        let said = Message::news(title, format!("Now in {}", shown_folder(&to)));
        let follow = move |_: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            Self::follow_all(others.clone(), window, cx)
        };
        self.say(said.action(act, follow), cx);
    }

    /// One after the other: what the agents keep of all folders is in one file.
    fn follow_all(all: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for id in all {
                let begun = this.update_in(cx, |ws, window, cx| {
                    let went = ws.project_of_entry(&id).map(|it| it.folder.clone())?;
                    ws.projects.whereabouts.now.contains_key(&listing_key(&went, WINDOWS)).then(
                        || {
                            ws.go_after(&id, false, window, cx);
                            went
                        },
                    )
                });
                let Ok(Some(was)) = begun else { continue };
                // Whoever holds it up holds up the ones after it for a while at most.
                for _ in 0..100 {
                    cx.background_executor().timer(TURN).await;
                    let done = this.update(cx, |ws, _| {
                        let goes = ws.project_of_entry(&id).is_some_and(|it| it.folder == was);
                        !goes && ws.projects.coming == 0
                    });
                    if done.unwrap_or(true) {
                        break;
                    }
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
