//! The cards of what an agent makes in the user's list of projects (`create_project`,
//! `create_worktree`), and what `list_projects` says of that list. What is made, and how, is
//! [`crate::workspace::projects`]' own.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use gpui::{App, Context, Window};
use serde_json::{Value, json};
use trunkr_core::agent_tools::{
    Outcome, ProjectAsk, UNKNOWN_PANE, WorktreeAsk, loose_start, project_list, worktree_list,
};
use trunkr_core::layout::{PaneId, TabKey};
use trunkr_core::projects::{Checkout, GitState, Project, Trouble, checkout_name};
use trunkr_core::sftp::visible_name;
use trunkr_pulse::state::AgentState;

use super::{Card, Line, Look, NO_BRIEF, brief_lines, keep_brief, setup_lines, shown_folder};
use crate::agent_tools::Reply;
use crate::workspace::Workspace;
use crate::workspace::projects::{Asked, AskedWorktree, NewProject, Of, Picture, on_disk};

/// What an agent hears of a no to making its own tab a project.
pub(super) const NOT_AGAIN: &str =
    "The user declined. Do not offer it again unless they ask for it.";

/// The project `name`.
fn project(name: &str) -> Line {
    Line { look: Look::Project, ..Line::from(visible_name(name)) }
}

/// The folder at `path` that is made for it.
fn into(path: &str) -> Line {
    Line { whole: Some(path.to_owned()), ..Line::row("Into", &shown_folder(path)) }
}

/// The card for `plan`: its title, all that is made, and its button.
pub(super) fn project_text(plan: &NewProject) -> (String, Vec<Line>, &'static str) {
    let folder = Line::folder(Path::new(&plan.folder));
    let part = plan.part_of.as_ref().map(|whole| {
        let shown = format!("Part of the repository {}", shown_folder(whole));
        Line { whole: Some(whole.clone()), ..Line::from(shown) }
    });
    let there = std::iter::once(folder).chain(part);
    let (title, rest, yes) = match &plan.of {
        Of::Session(_) => {
            let rest = there.chain(["This tab goes on as it is".into()]).collect();
            ("Make it a project?", rest, "Make project")
        }
        Of::New => {
            let shown = format!("New folder {}", shown_folder(&plan.folder));
            let new = Line { whole: Some(plan.folder.clone()), ..Line::from(shown) };
            ("Create a project?", vec![new], "Create")
        }
        Of::Folder => ("Add a project?", there.collect(), "Add"),
        Of::Clone(address) => {
            let from = Line::row("From", &visible_name(address));
            ("Clone a project?", vec![from, into(&plan.folder)], "Clone")
        }
    };
    let lines = std::iter::once(project(&plan.name)).chain(rest).collect();
    (title.to_owned(), lines, yes)
}

/// The same for a worktree, and the `brief` an agent starts with in it: whole and as it is, as that
/// agent works from all of it.
pub(super) fn worktree_text(
    plan: &AskedWorktree,
    brief: Option<&str>,
) -> (String, Vec<Line>, &'static str) {
    let from = plan.from().unwrap_or_else(|| "The branch that is there".to_owned());
    let mut lines = vec![project(&plan.of), Line::row("From", &from), into(&plan.folder)];
    lines.extend(setup_lines(&plan.setup));
    if let Some(brief) = brief {
        lines.push("An agent starts in it, which this one can read and message".into());
        lines.extend(brief_lines(brief));
    }
    (format!("Create worktree {}?", visible_name(&plan.branch)), lines, "Create")
}

/// What the card asks where only one line of it shows.
pub(super) fn project_in_short(plan: &NewProject) -> String {
    let name = visible_name(&plan.name);
    match plan.of {
        Of::Session(_) => format!("Make it the project {name}?"),
        Of::New => format!("Create the project {name}?"),
        Of::Folder => format!("Add the project {name}?"),
        Of::Clone(_) => format!("Clone the project {name}?"),
    }
}

impl Workspace {
    /// The picture beside the project's name on `card`: the project's own, where there is one yet.
    pub(super) fn picture_on(&self, card: &Card) -> Picture {
        let there = match card {
            Card::CreateWorktree { plan, .. } => self.project_of_entry(&plan.project),
            _ => None,
        };
        there.map_or(Picture::Letter { hides: false }, |project| self.picture_of(project))
    }

    /// `create_project`: the card with what it would be, or at once why there is nothing to ask.
    pub(super) fn ask_create_project(
        &mut self,
        pane: PaneId,
        ask: ProjectAsk,
        until: Instant,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plan_project(pane, ask, window, cx, move |ws, plan, cx| match plan {
            _ if !ws.panes.contains_key(&pane) => ws.refuse(pane, &reply, UNKNOWN_PANE),
            Ok(plan) => {
                let card = Card::CreateProject { plan: Box::new(plan), until };
                ws.put_card(pane, card, Some(reply), cx)
            }
            Err(answer) => ws.answer_at_once(pane, &reply, answer),
        });
    }

    /// `create_worktree`: the same for a worktree, and for the agent that starts in it with a brief.
    pub(super) fn ask_create_worktree(
        &mut self,
        pane: PaneId,
        mut ask: WorktreeAsk,
        until: Instant,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let brief = ask.brief.take();
        if let (Some(_), Err(why)) = (&brief, self.can_hand_off(pane, cx)) {
            return self.refuse(pane, &reply, why);
        }
        self.plan_asked_worktree(pane, ask, window, cx, move |ws, plan, cx| {
            let plan = match plan {
                _ if !ws.panes.contains_key(&pane) => {
                    return ws.refuse(pane, &reply, UNKNOWN_PANE);
                }
                Ok(plan) => Box::new(plan),
                Err(answer) => return ws.answer_at_once(pane, &reply, answer),
            };
            let kept = brief.map(|brief| Some((keep_brief(&brief, cx)?, brief)));
            let brief = match kept {
                Some(None) => return ws.refuse(pane, &reply, NO_BRIEF),
                Some(kept) => kept,
                None => None,
            };
            ws.put_card(pane, Card::CreateWorktree { plan, brief, until }, Some(reply), cx)
        });
    }

    /// A call that waited hears `answer` with no card: its pane may ask again.
    fn answer_at_once(&self, pane: PaneId, reply: &Reply, answer: Outcome) {
        self.launcher.tool_answered(pane);
        let _ = reply.try_send(answer);
    }

    /// The user's yes to `card`, where that makes a project or a worktree: the call hears what came of
    /// it once that is known. Whether it was one.
    pub(super) fn make_for_agent(
        &mut self,
        card: &Card,
        asked: impl FnOnce(Instant) -> Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match card {
            Card::CreateProject { plan, until } => {
                self.make_asked_project((**plan).clone(), asked(*until), window, cx)
            }
            Card::CreateWorktree { plan, brief, until } => {
                let brief = brief.clone();
                self.make_asked_worktree((**plan).clone(), brief, asked(*until), window, cx)
            }
            _ => return false,
        }
        true
    }

    /// The user said no to a project of pane `pane`'s tab: the tab's row does not offer it either.
    pub(super) fn offer_no_more(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        match self.draft_of_tab(index).map(|draft| draft.folder.clone()) {
            Some(folder) => self.decline_project(&folder, cx),
            // Of a folder of the user's own nothing is kept: it holds while the tab is open.
            None => self.refused_tabs.extend(self.tabs.tab_key(index)),
        }
    }

    /// What pane `pane`'s agent hears at its start while its tab is in no project; nothing for one on a
    /// server, whose folder can be none here.
    pub(super) fn loose_start(&self, pane: PaneId) -> String {
        let here = self.panes.get(&pane).is_some_and(|p| p.launch.ssh.is_none());
        let index = self.tab_index_of_pane(pane).filter(|_| here);
        let loose = index.filter(|index| self.level_of_tab(*index).ids.is_empty());
        let Some(index) = loose else { return String::new() };
        loose_start(self.project_declined(index)).to_owned()
    }

    /// Whether the user said no to making tab `index` a project, by its row or on a card.
    pub(super) fn project_declined(&self, index: usize) -> bool {
        let refused = |tab| self.refused_tabs.contains(&tab);
        self.spot_of_tab(index).is_none()
            && match self.draft_of_tab(index) {
                Some(draft) => draft.declined,
                None => self.tabs.tab_key(index).is_some_and(refused),
            }
    }

    /// Whether an agent's card asks to make tab `tab` a project: nothing else offers that meanwhile.
    pub(in crate::workspace) fn asks_to_make(&self, tab: TabKey) -> bool {
        let of = |card: &Card| matches!(card, Card::CreateProject { plan, .. } if plan.of == Of::Session(tab));
        self.asks.iter().any(|ask| of(&ask.card))
    }

    /// The user made tab `tab` a project themselves while an agent's card asked for it: the card goes,
    /// and the call hears what the project is called.
    pub(in crate::workspace) fn made_meanwhile(&mut self, tab: TabKey, name: &str) {
        let of = |card: &Card| matches!(card, Card::CreateProject { plan, .. } if plan.of == Of::Session(tab));
        let Some(at) = self.asks.iter().position(|ask| of(&ask.card)) else { return };
        let ask = self.asks.remove(at);
        self.asks_moved();
        self.launcher.tool_answered(ask.pane);
        if let Some(reply) = &ask.reply {
            let name = visible_name(name);
            let says = format!("The user made this tab a project themselves: \"{name}\".");
            let _ = reply.try_send(Outcome::ok(says));
        }
    }

    /// What `list_projects` says to pane `pane`'s agent.
    pub(super) fn projects_for_agent(&self, pane: PaneId, cx: &App) -> Outcome {
        let own = self.tab_index_of_pane(pane);
        let here = own.and_then(|index| self.spot_of_tab(index));
        let mut running: HashMap<Option<(usize, usize)>, Vec<PaneId>> = HashMap::new();
        for index in 0..self.tabs.count() {
            running.entry(self.spot_of_tab(index)).or_default().extend(self.panes_in_tab(index));
        }
        let runs = |spot: Option<(usize, usize)>| {
            let panes = running.get(&spot).map(Vec::as_slice).unwrap_or_default();
            self.running_for_agent(pane, panes, cx)
        };
        let projects = self.projects.built.iter().enumerate().map(|(at, project)| {
            let mut said = json!({
                "name": project.name,
                "folder": on_disk(&project.folder).1,
                "git": match self.trouble((at, 0)) {
                    Some(Trouble::Missing | Trouble::NotThere | Trouble::Gone) => {
                        "the folder is not there"
                    }
                    _ => git_word(project.git),
                },
                "branch": project.checkouts[0].branch,
                "running": runs(Some((at, 0))),
            });
            let flags = [
                ("here", here == Some((at, 0))),
                ("on_a_server", project.server().is_some()),
                ("hidden", project.hidden),
            ];
            flags.into_iter().filter(|(_, is)| *is).for_each(|(flag, _)| said[flag] = true.into());
            let worktrees: Vec<Value> = (1..project.checkouts.len())
                .map(|checkout| {
                    let mut said = worktree_for_agent(project, &project.checkouts[checkout]);
                    said["running"] = runs(Some((at, checkout)));
                    if here == Some((at, checkout)) {
                        said["here"] = true.into();
                    }
                    said
                })
                .collect();
            if !worktrees.is_empty() {
                said["worktrees"] = worktree_list(worktrees);
            }
            said
        });
        let being_made = self.projects.pending.iter().map(|pending| {
            json!({
                "name": pending.begun.name,
                "folder": on_disk(&pending.begun.folder).1,
                "project": pending.begun.project.as_deref().map(|folder| on_disk(folder).1),
                "state": pending.says(),
            })
        });
        let mut said = json!({
            "projects": project_list(projects.collect()),
            "other_tabs": runs(None),
            "this_tab_is_in_a_project": here.is_some(),
        });
        let being_made: Vec<Value> = being_made.collect();
        if !being_made.is_empty() {
            said["being_made"] = worktree_list(being_made);
        }
        Outcome::ok(said.to_string())
    }

    /// What runs in `panes`, for the agent in pane `asker`: every agent with what it does, and how many
    /// terminals there are beside.
    fn running_for_agent(&self, asker: PaneId, panes: &[PaneId], cx: &App) -> Value {
        let agents = panes.iter().filter(|pane| self.runs_agent(**pane, cx)).map(|&pane| {
            let doing = match self.pane_state(pane, cx) {
                Some(AgentState::Working) => "working",
                Some(AgentState::NeedsYou) => "needs the user",
                Some(AgentState::Done) => "done",
                None => "idle",
            };
            let agent = self.agent_of(pane, cx).map_or("an agent", |def| def.name);
            let mut said = json!({"agent": agent, "doing": doing});
            if pane == asker {
                said["you"] = true.into();
            }
            said
        });
        let plain = |pane: &&PaneId| {
            !self.is_browser(**pane)
                && !self.is_block(**pane)
                && self.is_live(**pane)
                && !self.runs_agent(**pane, cx)
        };
        json!({
            "agents": worktree_list(agents.collect()),
            "terminals": panes.iter().filter(plain).count(),
        })
    }
}

fn git_word(git: GitState) -> &'static str {
    match git {
        GitState::Repo => "repository",
        GitState::Untrusted => "not trusted by the user",
        GitState::Unsafe => "its git files point outside of it",
        GitState::Folder => "none",
        GitState::Unknown => "not known yet",
    }
}

fn worktree_for_agent(project: &Project, checkout: &Checkout) -> Value {
    let mut said = json!({
        "name": checkout_name(checkout, false),
        "branch": checkout.branch,
        "folder": on_disk(&checkout.folder).1,
    });
    if checkout.gone && project.server().is_none() {
        said["gone"] = true.into();
    }
    said
}

#[cfg(test)]
mod tests;
