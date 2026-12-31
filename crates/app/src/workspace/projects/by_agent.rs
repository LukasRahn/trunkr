//! A project that an agent asks for: of its own session, on a new folder, on one that is there, or
//! cloned. What it would be is worked out first, for the card that shows all of it; only what the
//! user agrees to there is made. Neither a folder nor a clone comes in trusted: that stays the
//! user's to say, at the project's row.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::{Context, Window};
use trunkr_core::agent_tools::{Outcome, ProjectAsk};
use trunkr_core::home::{inside, same_path};
use trunkr_core::layout::{PaneId, TabKey};
use trunkr_core::projects::{self, Place, drafts_folders, folder_name, free_folder};
use trunkr_core::sftp::visible_name;
use trunkr_core::workspaces;
use trunkr_git::clone::clone_percent;
use trunkr_git::service::Git;

use super::add::{Found, HOME, look_into};
use super::clone::{CLONE, CloneForm};
use super::pending::Begin;
use super::{WINDOWS, home, on_disk};
use crate::agent_tools::Reply;
use crate::config::AppConfig;
use crate::workspace::{Message, Workspace};

/// The line of a message about a project that no click of the user's made.
const BY_AGENT: &str = "An agent made this project";
const NO_ROOM: &str = "There is no folder on this computer to put it in.";
/// Where the agent stands once a project is made that is not of its own tab.
const STAYS: &str = "Your own session stays where it is; open_workspace opens a tab there.";

/// What a project is made of.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) enum Of {
    /// This tab, which is in it then.
    Session(TabKey),
    /// A folder that is not there yet.
    New,
    Folder,
    /// The address.
    Clone(String),
}

/// A project an agent asks for, as its card shows it and as it is made.
#[derive(Clone, Debug)]
pub(in crate::workspace) struct NewProject {
    pub of: Of,
    pub name: String,
    pub folder: String,
    /// The repository its folder is only a part of.
    pub part_of: Option<String>,
    /// It is a repository the user has not vouched for.
    untrusted: bool,
}

/// The call of an agent's that something is made for.
#[derive(Clone)]
pub(in crate::workspace) struct Asked {
    pub pane: PaneId,
    pub reply: Option<Reply>,
    /// When the call stops waiting.
    pub until: Instant,
    /// How its answer begins: "The user agreed".
    pub agreed: &'static str,
    /// By the user's own click, no setting's.
    pub clicked: bool,
}

impl Asked {
    /// The first answer counts: the call is over with it.
    pub fn tell(&self, done: Result<String, String>) {
        let Some(reply) = &self.reply else { return };
        let _ = reply.try_send(match done {
            Ok(what) => Outcome::ok(format!("{}: {what}", self.agreed)),
            Err(why) => Outcome::error(format!("{}, but it did not happen: {why}", self.agreed)),
        });
    }

    /// The call hears `says` once it stops waiting, unless it is answered by then. One that stopped
    /// before the user agreed leaves what comes of it for the pane's next call.
    pub fn tell_if_late(&self, says: String, cx: &mut Context<Workspace>) {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let asked = self.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(left).await;
            asked.tell(Ok(says));
        })
        .detach();
    }
}

/// Where the project would be, as the disk says.
enum Look {
    There(Found),
    New(Option<PathBuf>),
}

/// Makes the empty folder `folder`, and the one it is in where that is not there yet.
fn make_folder(folder: &str) -> Result<(), String> {
    let folder = Path::new(folder);
    let made = folder.parent().map_or(Ok(()), std::fs::create_dir_all);
    made.and_then(|()| std::fs::create_dir(folder)).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "Not made: that folder is there by now".to_owned(),
        _ => "Not made: no folder can be made there".to_owned(),
    })
}

/// What an agent hears of a repository in `untrusted` hands.
pub(super) fn of_trust(untrusted: bool) -> &'static str {
    match untrusted {
        true => {
            " The user has not trusted its repository: only they can, in Trunkr. Until then it \
             has no branches and no worktrees here."
        }
        false => "",
    }
}

impl Workspace {
    /// What pane `pane`'s agent `ask`s for, once the disk was looked at: `then` gets it, or the answer
    /// where there is nothing to ask the user.
    pub(in crate::workspace) fn plan_project(
        &mut self,
        pane: PaneId,
        ask: ProjectAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<NewProject, Outcome>, &mut Context<Self>) + 'static,
    ) {
        let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()).unwrap_or_default();
        if workspaces::is_full(&config) {
            return then(self, Err(Outcome::error(workspaces::FULL)), cx);
        }
        let (of, name, at) = match ask {
            ProjectAsk::Session { name, folder } => match self.session_to_make(pane, folder) {
                Ok((tab, folder)) => (Of::Session(tab), name, Ok(folder)),
                Err(answer) => return then(self, Err(answer), cx),
            },
            ProjectAsk::New { name, folder } => (Of::New, Some(name), Err(folder)),
            ProjectAsk::Folder { name, folder } => {
                (Of::Folder, name, Ok(folder.to_string_lossy().into_owned()))
            }
            ProjectAsk::Clone { address, .. } if address.name.is_empty() => {
                let why = "No folder can be named after the end of that address.";
                return then(self, Err(Outcome::error(why)), cx);
            }
            ProjectAsk::Clone { name, address } => {
                (Of::Clone(address.address), name, Err(address.name))
            }
        };
        let (built, home) = (self.projects.built.clone(), home());
        let runs = self.projects.pending.iter().filter(|pending| pending.failed.is_none());
        let busy: Vec<String> = runs.map(|pending| pending.begun.folder.clone()).collect();
        let look = move |git: &Git| {
            let called = match at {
                Ok(folder) if inside(&home, &folder, WINDOWS) => {
                    return Look::There(Found::Not(HOME));
                }
                Ok(folder) => return Look::There(look_into(git, &folder, &home)),
                Err(called) => called,
            };
            let parents = drafts_folders(&config, &built, &home, WINDOWS);
            Look::New(parents.first().map(|parent| {
                let taken = |name: &str| {
                    let folder = parent.join(name);
                    let made = |busy: &String| same_path(busy, &folder.to_string_lossy(), WINDOWS);
                    busy.iter().any(made) || folder.exists()
                };
                parent.join(free_folder(&called, taken))
            }))
        };
        self.in_background(window, cx, look, move |ws, found, _, cx| {
            let plan = ws.planned(pane, of, name, found, cx);
            then(ws, plan, cx)
        });
    }

    /// The tab a project is made of for pane `pane`'s agent, and the folder: the one it `named`, else
    /// the one "Make it a project" takes.
    fn session_to_make(
        &self,
        pane: PaneId,
        named: Option<PathBuf>,
    ) -> Result<(TabKey, String), Outcome> {
        let index = self.tab_index_of_pane(pane);
        let Some((index, tab)) = index.and_then(|index| Some((index, self.tabs.tab_key(index)?)))
        else {
            return Err(Outcome::error("This pane is in no tab."));
        };
        if let Some((at, _)) = self.spot_of_tab(index) {
            let project = &self.projects.built[at];
            let (name, folder) = (visible_name(&project.name), on_disk(&project.folder).1);
            return Err(Outcome::ok(format!(
                "This tab is in the project \"{name}\" already, in \"{folder}\"."
            )));
        }
        if let Some(folder) = named {
            return Ok((tab, folder.to_string_lossy().into_owned()));
        }
        self.folder_to_make(pane).map(|folder| (tab, folder)).ok_or_else(|| {
            Outcome::error(
                "This tab's own folder cannot be a project (it is the home folder, or on a \
                 server). Give `folder`, the one its work is in.",
            )
        })
    }

    /// What there is to ask about the project of `of` in what was `found`, called `name` by the agent.
    fn planned(
        &self,
        pane: PaneId,
        of: Of,
        name: Option<String>,
        found: Look,
        cx: &mut Context<Self>,
    ) -> Result<NewProject, Outcome> {
        let (folder, untrusted, whole) = match found {
            Look::New(None) => return Err(Outcome::error(NO_ROOM)),
            Look::New(Some(folder)) => (folder.to_string_lossy().into_owned(), false, None),
            Look::There(Found::Not(why)) => return Err(Outcome::error(format!("{why}."))),
            Look::There(Found::Own { folder, untrusted }) => (folder, untrusted, None),
            // A draft lies in that repository only because its folder was made there.
            Look::There(Found::Part { folder, untrusted, .. })
                if matches!(of, Of::Session(_)) && self.is_draft(&folder) =>
            {
                (folder, untrusted, None)
            }
            Look::There(Found::Part { folder, untrusted, whole }) => {
                (folder, untrusted, Some(whole))
            }
        };
        let there = self.checkout_with(&folder, whole.as_deref().unwrap_or(&folder));
        if let Some((at, _)) = there.and_then(|place| self.spot_of_place(&place)) {
            let project = &self.projects.built[at];
            let name = visible_name(&project.name);
            let hidden = if project.hidden { ", which the user has hidden" } else { "" };
            return Err(Outcome::ok(format!(
                "\"{folder}\" is in the project \"{name}\" already{hidden}."
            )));
        }
        let config = cx.try_global::<AppConfig>().map(|c| c.0.config.clone()).unwrap_or_default();
        let taken = projects::names(&config, None);
        let name = match name {
            Some(name) => {
                if taken.iter().any(|taken| taken.to_lowercase() == name.to_lowercase()) {
                    return Err(Outcome::error(format!(
                        "A project or saved tab named \"{name}\" is there already. Give another \
                         name; list_projects shows the projects."
                    )));
                }
                name
            }
            None if matches!(of, Of::Session(_)) => self.project_name_for(pane, &folder),
            None => {
                let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
                projects::free_name(&visible_name(&folder_name(&folder)), &taken)
            }
        };
        Ok(NewProject { of, name, folder, part_of: whole, untrusted })
    }

    /// Makes the project of `plan`, which the user agreed to; the agent that `asked` hears of it.
    pub(in crate::workspace) fn make_asked_project(
        &mut self,
        plan: NewProject,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Of::Clone(address) = plan.of.clone() {
            return self.clone_asked(address, plan, asked, window, cx);
        }
        let (folder, new) = (plan.folder.clone(), plan.of == Of::New);
        let work = move |_: &Git| match new {
            true => make_folder(&folder),
            false if Path::new(&folder).is_dir() => Ok(()),
            false => Err("Not made: its folder is gone".to_owned()),
        };
        self.in_background(window, cx, work, move |ws, there, window, cx| {
            let made = there.and_then(|()| {
                let made = ws.add_asked(&plan, asked.clicked, window, cx);
                if made.is_err() && plan.of == Of::New {
                    // Empty, and from this call.
                    let _ = std::fs::remove_dir(&plan.folder);
                }
                made
            });
            if let Err(why) = &made {
                let who = ws.pane_label(asked.pane, cx).to_string();
                ws.say(Message::failed(who, why).pane(asked.pane), cx);
            }
            asked.tell(made);
        });
    }

    /// The project of `plan` in the list, as its card showed it, and what its agent hears of that.
    fn add_asked(
        &mut self,
        plan: &NewProject,
        clicked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let name = visible_name(&plan.name);
        let tab = match plan.of {
            Of::Session(tab) => {
                let index = self.tabs.index_of_key(tab).ok_or("Not made: the tab is gone")?;
                if self.spot_of_tab(index).is_some() {
                    return Err("Not made: the tab is in a project by now".into());
                }
                Some((tab, index))
            }
            _ => None,
        };
        if self.checkout_with(&plan.folder, &plan.folder).is_some() {
            return Err("Not made: its folder is a project by now".into());
        }
        if self.free_project_name(&plan.name) != name {
            return Err(format!("Not made: a project is called \"{name}\" by now"));
        }
        let place = self
            .add_as(&plan.folder, &plan.name, tab.map(|(tab, _)| tab), cx)
            .map_err(|why| format!("Not made: {why}"))?;
        if let Some((tab, index)) = tab {
            let typing = self.keys_outside(index, window, cx);
            self.made(tab, Some(place.clone()), window, cx);
            // Whatever the user types in keeps the keyboard.
            if let Some(typing) = typing {
                window.focus(&typing, cx);
            }
        }
        // What the user clicked for is there to be seen, unless the list is not.
        if !clicked || !self.sidebar.visible {
            let says = if clicked { "Made" } else { BY_AGENT };
            self.tell_place(plan.name.clone(), says, place, cx);
        }
        let (folder, trust) = (&plan.folder, of_trust(plan.untrusted));
        Ok(match plan.of {
            Of::Session(_) => format!(
                "this tab is the project \"{name}\" now, in \"{folder}\". Nothing in it started \
                 again.{trust}"
            ),
            Of::New => format!(
                "the project \"{name}\" is made. Its new folder is \"{folder}\", empty and no git \
                 repository. {STAYS}"
            ),
            _ => format!("the project \"{name}\" is made, on \"{folder}\". {STAYS}{trust}"),
        })
    }

    /// A message about what was made, whose Open leads there.
    pub(super) fn tell_place(
        &mut self,
        name: String,
        says: &'static str,
        place: Place,
        cx: &mut Context<Self>,
    ) {
        let open = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if ws.spot_of_place(&place).is_some() {
                ws.go_to_place(place.clone(), window, cx);
            }
        };
        self.say(Message::news(visible_name(&name), says).action("Open", open), cx);
    }

    /// Clones `address` for the agent that `asked`, with a row in the sidebar meanwhile as for a clone
    /// of the user's.
    fn clone_asked(
        &mut self,
        address: String,
        plan: NewProject,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = Path::new(&plan.folder);
        let into = folder.parent().unwrap_or(folder).to_string_lossy().into_owned();
        if self.is_pending(&plan.folder) {
            return asked.tell(Err("Something is being made in that folder already".into()));
        }
        let form = CloneForm { address, into, folder: folder_name(&plan.folder) };
        let again = form.clone();
        let begin = Begin {
            name: visible_name(&plan.name),
            folder: plan.folder.clone(),
            project: None,
            words: &CLONE,
            percent: clone_percent,
            again: Rc::new(move |ws, key, why, window, cx| {
                ws.ask_clone(again.clone(), Some(why), Some(key), window, cx)
            }),
        };
        asked.tell_if_late(
            format!(
                "it is still being cloned into \"{}\". It becomes the project \"{}\" by itself; \
                 list_projects shows how far it is.",
                plan.folder, plan.name
            ),
            cx,
        );
        let heard = asked.clone();
        self.begin(
            begin,
            move |git, watch| {
                let made = std::fs::create_dir_all(&form.into)
                    .map_err(|_| format!("No folder can be made in {}", form.into));
                let made = made.and_then(|()| {
                    git.clone_untrusted(&form.address, &form.into, &form.folder, watch)
                });
                heard.tell_failed(&made, watch.cancelled());
                made
            },
            move |ws, folder, _, cx| ws.cloned_asked(folder, &plan.name, &asked, cx),
            window,
            cx,
        );
    }

    fn cloned_asked(&mut self, folder: String, name: &str, asked: &Asked, cx: &mut Context<Self>) {
        // One of that name may have come while it was cloned.
        let name = self.free_project_name(name);
        let place = match self.add_as(&folder, &name, None, cx) {
            Ok(place) => place,
            Err(why) => {
                asked.tell(Err(format!("it is cloned into \"{folder}\", but no project: {why}")));
                return self.say(Message::failed(name, why), cx);
            }
        };
        self.tell_place(name.clone(), "Cloned", place, cx);
        let trust = of_trust(true);
        asked.tell(Ok(format!(
            "it is cloned into \"{folder}\" and is the project \"{name}\" now. {STAYS}{trust}"
        )));
    }
}

impl Asked {
    /// The call hears why nothing was `made`, from the thread that tried.
    pub(super) fn tell_failed<T>(&self, made: &Result<T, String>, cancelled: bool) {
        let Err(why) = made else { return };
        let why = if cancelled { "The user cancelled it" } else { why };
        self.tell(Err(why.lines().next().unwrap_or_default().to_owned()));
    }
}

#[cfg(test)]
mod tests;
