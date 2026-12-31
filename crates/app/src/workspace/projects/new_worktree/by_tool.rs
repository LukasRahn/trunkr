//! A worktree an agent asks for in one of the user's projects (`create_worktree`): what it would be is
//! worked out first, for the card that shows all of it. Made, it gets its row as one of the user's
//! does, and with a brief an agent starts in it. Only a repository the user trusts gets one.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Context, Window};
use trunkr_core::agent_tools::{Outcome, WorktreeAsk};
use trunkr_core::agents;
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::setup::short_name;
use trunkr_core::projects::{GitState, Place, Project, Setup, Topic, folder_name};
use trunkr_core::sftp::visible_name;
use trunkr_git::branches::Branch;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git, NewBranch, NewWorktree};
use trunkr_git::worktrees::{Named, bases, named};
use trunkr_pulse::handoff::continue_line;
use trunkr_pulse::send::agent_line;

use super::{Form, Make, NO_COMMIT, Start, WORDS, branch_label, look, make_with};
use crate::config;
use crate::launch::is_there;
use crate::workspace::agent_asks::named as name_among;
use crate::workspace::projects::by_agent::Asked;
use crate::workspace::projects::pending::Begin;
use crate::workspace::projects::setup::Then;
use crate::workspace::projects::{WINDOWS, from_disk, on_disk};
use crate::workspace::{Message, Workspace};

/// The agent that starts there.
const CLAUDE: &str = "claude";
const CREATING: &str = "It is being created already.";
/// The most names an answer lists.
const MOST: usize = 12;

/// The file an agent's brief is in, the brief, and the account that agent runs on.
type Brief = (PathBuf, String, Option<String>);

/// The worktree an agent asks for, as its card shows it and as it is made.
#[derive(Clone)]
pub(in crate::workspace) struct AskedWorktree {
    /// One of the project's saved entries' ids.
    pub project: String,
    /// What the project is called.
    pub of: String,
    pub branch: String,
    make: Make,
    pub folder: String,
    /// The files it gets, and the command that runs in it before an agent starts there: only one the
    /// user agreed to.
    pub setup: Setup,
}

impl AskedWorktree {
    /// What its new branch starts from, by its name; `None`: the branch is there already.
    pub fn from(&self) -> Option<String> {
        match &self.make {
            Make::From(base) => Some(branch_label(base)),
            Make::Remote(remote) => Some(visible_name(&format!("{remote}/{}", self.branch))),
            Make::Local => None,
        }
    }
}

/// `names` for an answer, the first few of them.
fn some_of(names: impl ExactSizeIterator<Item = String>) -> String {
    let all = names.len();
    let shown: Vec<String> = names.take(MOST).map(|name| format!("\"{name}\"")).collect();
    match all.saturating_sub(MOST) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// The branch and the folder of what is `ask`ed for in the repository `root`, as git answers; or what
/// the agent hears where there is nothing to make.
fn work_out(git: &Git, root: &str, ask: &WorktreeAsk) -> Result<(String, Make, String), Outcome> {
    let refuse = |why: String| Err(Outcome::error(why));
    let name = &ask.branch;
    let repo = look(git, root).map_err(Outcome::error)?;
    let bases = bases(&repo.branches);
    let Some(usual) = bases.first() else { return refuse(format!("{NO_COMMIT}.")) };
    let (branch, make) = match named(&repo.branches, name, repo.folds) {
        Named::Open(folder) => {
            // As this system writes it: git has slashes everywhere.
            let folder: PathBuf = Path::new(folder).components().collect();
            let folder = folder.to_string_lossy();
            let says = format!("Branch \"{name}\" is checked out already, in \"{folder}\".");
            return Err(Outcome::ok(says));
        }
        Named::Barred(there) => {
            let there = branch_label(there);
            return refuse(format!(
                "Git makes no branch \"{name}\" beside \"{there}\". Give another name."
            ));
        }
        Named::Local(_) | Named::Remote(_) if ask.base.is_some() => {
            return refuse(format!(
                "There is a branch \"{name}\" already. Leave out `base` to check that out, or \
                 give another name."
            ));
        }
        Named::Local(there) => (there.name.clone(), Make::Local),
        Named::Remote(there) => {
            (name.clone(), Make::Remote(there.remote.clone().unwrap_or_default()))
        }
        Named::New => {
            let base = match &ask.base {
                None => usual,
                Some(wanted) => match base_called(&bases, wanted) {
                    Some(base) => base,
                    None => {
                        let there = some_of(bases.iter().map(|base| branch_label(base)));
                        return refuse(format!(
                            "There is no branch \"{wanted}\" to start from. There are: {there}."
                        ));
                    }
                },
            };
            (name.clone(), Make::From((*base).clone()))
        }
    };
    let folder = git.free_worktree_dir(root, &branch, &repo.entries, &Watch::default());
    let folder = folder.map_err(Outcome::error)?;
    match from_disk(&Disk::Here, &folder) {
        Some(folder) => Ok((branch, make, folder)),
        None => refuse("No folder can be called so. Give another name.".into()),
    }
}

/// The one of `bases` an agent names `wanted`: with its remote in front, or without, where the first
/// in the dialog's order counts.
fn base_called<'a, 'b>(bases: &'a [&'b Branch], wanted: &str) -> Option<&'a &'b Branch> {
    let whole = bases.iter().find(|base| branch_label(base) == wanted);
    whole.or_else(|| bases.iter().find(|base| base.name == wanted))
}

impl Workspace {
    /// The project pane `pane`'s agent means with `wanted`: its name, what its folder is called, a folder
    /// of its, or its own tab's.
    fn project_meant(&self, pane: PaneId, wanted: Option<&str>) -> Result<&Project, String> {
        let built = &self.projects.built;
        let Some(wanted) = wanted else {
            let own = self.tab_index_of_pane(pane).and_then(|index| self.spot_of_tab(index));
            let none = "This tab is in no project: give `project`. list_projects shows them.";
            return own.map(|(at, _)| &built[at]).ok_or_else(|| none.to_owned());
        };
        let names: Vec<String> = built.iter().map(|project| visible_name(&project.name)).collect();
        match name_among(&names, wanted) {
            Ok(at) => return Ok(&built[at]),
            Err(true) => {
                return Err(format!(
                    "Several projects are called \"{wanted}\": give the folder of the one you mean."
                ));
            }
            Err(false) => {}
        }
        let called: Vec<String> =
            built.iter().map(|project| folder_name(&on_disk(&project.folder).1)).collect();
        if let Ok(at) = name_among(&called, wanted) {
            return Ok(&built[at]);
        }
        let has = |project: &&Project| {
            project.checkouts.iter().any(|at| same_path(&on_disk(&at.folder).1, wanted, WINDOWS))
        };
        built.iter().find(has).ok_or_else(|| match names.is_empty() {
            true => "The user has no projects.".to_owned(),
            false => {
                let names = some_of(names.into_iter());
                format!("No project is called \"{wanted}\". There are: {names}.")
            }
        })
    }

    /// The root of `project`'s repository, or why an agent gets no worktree there.
    fn root_for_agents(&self, project: &Project) -> Result<String, String> {
        const LATER: &str = "has no answer from git yet: try again in a moment";
        let why = match project.git {
            _ if project.server().is_some() => {
                "is on a server, where only the user can create a worktree"
            }
            _ if !is_there(Path::new(&project.folder)) => {
                "has no folder on this computer at the moment"
            }
            GitState::Untrusted => {
                "is a repository the user has not trusted: only they can, at its row in Trunkr"
            }
            GitState::Unsafe => "has git files that point outside of it, so git is not asked there",
            GitState::Folder => "is no git repository of its own",
            GitState::Unknown => LATER,
            GitState::Repo => match self.trusted_root(&project.id) {
                Some(root) => return Ok(root),
                None => LATER,
            },
        };
        Err(format!("\"{}\" {why}.", visible_name(&project.name)))
    }

    /// The worktree pane `pane`'s agent `ask`s for, once git was asked: `then` gets it, or the answer
    /// where there is nothing to ask the user.
    pub(in crate::workspace) fn plan_asked_worktree(
        &mut self,
        pane: PaneId,
        ask: WorktreeAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<AskedWorktree, Outcome>, &mut Context<Self>) + 'static,
    ) {
        let project = self.project_meant(pane, ask.project.as_deref());
        let there = project.and_then(|project| {
            let root = self.root_for_agents(project)?;
            let setup = self.setup_agreed(project, cx);
            Ok((project.id.clone(), visible_name(&project.name), root, setup))
        });
        let (project, of, root, setup) = match there {
            Ok(there) => there,
            Err(why) => return then(self, Err(Outcome::error(why)), cx),
        };
        let look = move |git: &Git| work_out(git, &root, &ask);
        self.in_background(window, cx, look, move |ws, found, _, cx| {
            let plan = found.and_then(|(branch, make, folder)| match ws.is_pending(&folder) {
                true => Err(Outcome::error(CREATING)),
                false => Ok(AskedWorktree { project, of, branch, make, folder, setup }),
            });
            then(ws, plan, cx)
        });
    }

    /// Makes the worktree of `plan`, which the user agreed to, with a row under its project meanwhile;
    /// an agent starts in it with the `brief`, which is in the file beside it. The agent that `asked`
    /// hears what came of it.
    pub(in crate::workspace) fn make_asked_worktree(
        &mut self,
        plan: AskedWorktree,
        brief: Option<(PathBuf, String)>,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there = self.repository_of(&plan.project).map_err(|why| format!("Not created: {why}"));
        let there = there.and_then(|there| match self.is_pending(&plan.folder) {
            true => Err(format!("Not created: {CREATING}").trim_end_matches('.').to_owned()),
            false => Ok(there),
        });
        let (project, root) = match there {
            Ok(there) => there,
            Err(why) => {
                if let Some((path, _)) = &brief {
                    let _ = std::fs::remove_file(path);
                }
                let who = self.pane_label(asked.pane, cx).to_string();
                self.say(Message::failed(who, &why).pane(asked.pane), cx);
                return asked.tell(Err(why));
            }
        };
        // Its row is to be seen.
        if self.projects.kept.is_folded(&project) {
            self.keep(|kept, _| kept.fold(&project, false), cx);
        }
        let claude = agents::find(CLAUDE).map_or(Start::Nothing, Start::Agent);
        let line = brief.as_ref().map(|(path, _)| continue_line(path, true));
        let again = Form {
            branch: plan.branch.clone(),
            from: match &plan.make {
                Make::From(base) => Some(base.full.clone()),
                Make::Local | Make::Remote(_) => None,
            },
            start: Some(if brief.is_some() { claude } else { Start::Nothing }),
            account: self.account_beside(asked.pane, CLAUDE, cx).filter(|_| brief.is_some()),
            message: line.unwrap_or_default(),
            setup: true,
        };
        // Not one the user took back since the card came up.
        let command = Some(&plan.setup.run).filter(|run| !run.is_empty());
        let command = command.filter(|run| config::confirmed(cx, run)).cloned();
        let account = again.account.clone();
        let id = plan.project.clone();
        let begin = Begin {
            name: plan.branch.clone(),
            folder: plan.folder.clone(),
            project: Some(project.folder.clone()),
            words: &WORDS,
            percent: |_| None,
            again: Rc::new(move |ws, key, why, window, cx| {
                ws.ask_worktree(&id, again.clone(), Some(why), Some(key), window, cx)
            }),
        };
        let agent = if brief.is_some() { " and the agent starts in it by itself" } else { "" };
        asked.tell_if_late(
            format!(
                "the worktree is still being made in \"{}\"{agent}. list_projects shows how far \
                 it is.",
                plan.folder
            ),
            cx,
        );
        let (branch, make, files) = (plan.branch, plan.make, plan.setup.files);
        let (heard, written) = (asked.clone(), brief.as_ref().map(|(path, _)| path.clone()));
        self.begin(
            begin,
            move |git, watch| {
                let new = match &make {
                    Make::From(base) => NewBranch::From { name: &branch, base },
                    Make::Local => NewBranch::Local { name: &branch },
                    Make::Remote(remote) => NewBranch::Remote { name: &branch, remote },
                };
                let made = make_with(git, &root, &new, &files, watch);
                heard.tell_failed(&made, watch.cancelled());
                // The row of one that failed leads back to the dialog, whose message names the file.
                if let (Some(path), true) = (&written, made.is_err() && watch.cancelled()) {
                    let _ = std::fs::remove_file(path);
                }
                made
            },
            move |ws, (new, problem), window, cx| {
                let starts = brief.map(|(path, brief)| (path, brief, account));
                let made = (new, problem, command);
                ws.asked_worktree_made(&project.folder, made, starts, asked, window, cx)
            },
            window,
            cx,
        );
    }

    /// The worktree an agent asked for is there.
    fn asked_worktree_made(
        &mut self,
        project: &str,
        (mut new, problem, command): (NewWorktree, Option<String>, Option<String>),
        brief: Option<Brief>,
        asked: Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = visible_name(&new.branch);
        // Its branch is no word of the user's: what an agent works on there names its row.
        let Some(place) = self.enter_made(project, &mut new, Topic::default(), cx) else {
            asked.tell(Err(format!(
                "it is in \"{}\", but its project was removed from Trunkr",
                new.path
            )));
            return self.say(Message::news(name, "Created. Its project was removed"), cx);
        };
        self.save_session(|_, _| {}, cx);
        for note in new.note.take().into_iter().chain(problem) {
            self.say(Message::failed(name.clone(), note), cx);
        }
        let there = format!("branch \"{}\" has a worktree now, in \"{}\"", new.branch, new.path);
        let Some(command) = command else {
            self.offer_setup(project, cx);
            return self.start_asked((name, place, there), brief, &asked, window, cx);
        };
        let runs = visible_name(&short_name(&command));
        let Some(brief) = brief else {
            asked.tell(Ok(format!(
                "{there}. {runs} runs there now, as the user wants it for this project; no agent \
                 does. Your own session stays where it is."
            )));
            self.tell_place(name.clone(), "Created", place.clone(), cx);
            return self.begin_setup(place, name, command, None, window, cx);
        };
        asked.tell(Ok(format!(
            "{there}. {runs} runs there first, as the user wants it for this project; then the \
             agent starts in it by itself, and get_context lists its pane."
        )));
        let (at, called) = (place.clone(), name.clone());
        let then = Then {
            who: agents::find(CLAUDE).map_or("", |def| def.name).into(),
            go: Box::new(move |ws, window, cx| {
                if ws.spot_of_place(&at).is_none() || ws.is_ending(&at.folder) {
                    let _ = std::fs::remove_file(&brief.0);
                    return;
                }
                ws.start_asked((called, at, there), Some(brief), &asked, window, cx)
            }),
        };
        self.begin_setup(place, name, command, Some(then), window, cx);
    }

    /// What was asked for starts in the new worktree `place`, `there` in words for the agent that
    /// `asked`: an agent with the `brief`, or nothing.
    fn start_asked(
        &mut self,
        (name, place, there): (String, Place, String),
        brief: Option<Brief>,
        asked: &Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, brief, account)) = brief else {
            self.tell_place(name, "Created", place, cx);
            return asked.tell(Ok(format!(
                "{there}. Nothing runs there. Your own session stays where it is."
            )));
        };
        // The pane that asked is closed, or in a window of its own: the user agreed to it all the same.
        if self.tabs.tab_of(asked.pane).is_none() {
            let claude = agents::find(CLAUDE).map_or(Start::Nothing, Start::Agent);
            let pane = self.start_in((claude, account.as_deref()), &place, false, window, cx);
            if let Some((pane, line)) = pane.zip(agent_line(&continue_line(&path, true))) {
                self.arm_brief(pane, name.clone(), line, None, cx);
            }
            return self.tell_place(name, "Created", place, cx);
        }
        let folder = PathBuf::from(on_disk(&place.folder).1);
        let goes = self.claude_beside(asked.pane, cx);
        match self.start_successor(asked.pane, &goes, &path, &brief, Some(folder), window, cx) {
            Ok(at) => asked.tell(Ok(format!(
                "{there}. A new agent starts {at} and gets the brief once it is ready."
            ))),
            Err(why) => {
                let _ = std::fs::remove_file(&path);
                self.say(Message::failed(name, &why), cx);
                asked.tell(Err(format!("{there}, but no agent runs there. {why}")));
            }
        }
    }
}

#[cfg(test)]
mod tests;
