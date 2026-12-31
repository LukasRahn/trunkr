//! The versions of the agents' programs in the panes: which one each agent runs, the panes whose agent
//! runs an older one than is installed by now, and the restart of those that rest. What is installed
//! is [`crate::programs`]'.
//!
//! A pane's version is what was installed as its agent first spoke in it, looked up then. One whose
//! terminal ran on while the app was closed has it from the session; one that nobody knows it of
//! counts for none.

use gpui::{App, Context, Window};
use trunkr_core::agent_programs::{Version, maker, restart_label};
use trunkr_core::agents::{AgentDef, is_bare_line};
use trunkr_core::layout::PaneId;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::{PulseInfo, Status};
use trunkr_ui::MenuItem;

use super::Workspace;
use super::failover::Say;
use crate::icons;
use crate::programs;

/// Which version a pane's agent runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Runs {
    /// Its agent has not spoken yet: what is installed then is what it runs.
    #[default]
    New,
    /// It is looked up, or nobody can say.
    Unknown,
    Known(Version),
}

impl Runs {
    /// That of a pane whose terminal ran on, by what the session has of it.
    pub(super) fn kept(version: Option<Version>) -> Runs {
        version.map_or(Runs::Unknown, Runs::Known)
    }

    pub(super) fn version(self) -> Option<Version> {
        match self {
            Runs::Known(version) => Some(version),
            Runs::New | Runs::Unknown => None,
        }
    }
}

impl Workspace {
    /// Pane `pane`'s agent said `info`: the first word of a new one is the moment to look which
    /// version it is.
    pub(super) fn learn_version(&mut self, pane: PaneId, info: &PulseInfo, cx: &mut Context<Self>) {
        let agent = self.agent_of(pane, cx).map(|def| def.id);
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if info.status == Status::Exited {
            p.agent.runs = Runs::New;
            return;
        }
        // One on a server is that computer's.
        let Some(agent) = agent.filter(|agent| p.launch.ssh.is_none() && maker(agent).is_some())
        else {
            return;
        };
        if p.agent.runs != Runs::New {
            return;
        }
        p.agent.runs = Runs::Unknown;
        let (started, this) = (p.started, cx.weak_entity());
        let known = move |version: Version, cx: &mut App| {
            let _ = this.update(cx, |ws, cx| {
                let p = ws.panes.get_mut(&pane).filter(|p| p.started == started);
                let Some(p) = p.filter(|p| p.agent.runs == Runs::Unknown) else { return };
                p.agent.runs = Runs::Known(version);
                cx.notify();
            });
        };
        programs::look(agent, known, cx);
    }

    /// The panes here whose `agent` runs an older version than the one installed.
    pub(super) fn older_agents(&self, agent: &str, cx: &App) -> Vec<PaneId> {
        let Some(here) = programs::installed(agent, cx) else { return Vec::new() };
        let older = self.panes.iter().filter(|(_, p)| {
            p.launch.ssh.is_none() && p.agent.runs.version().is_some_and(|version| version < here)
        });
        let panes = older.map(|(&pane, _)| pane).filter(|&pane| {
            self.agent_of(pane, cx).is_some_and(|def| def.id == agent) && self.ran_agent(pane, cx)
        });
        let mut panes: Vec<PaneId> = panes.collect();
        panes.sort_unstable();
        panes
    }

    /// Those of them that can start again and lose nothing.
    pub(super) fn older_at_rest(&self, agent: &str, cx: &App) -> Vec<PaneId> {
        let mut panes = self.older_agents(agent, cx);
        panes.retain(|&pane| self.can_restart(pane, cx));
        panes
    }

    /// Starts them again, each with its conversation and under its account.
    pub(super) fn restart_older(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for pane in self.older_at_rest(agent, cx) {
            let account = self.panes.get(&pane).and_then(|p| p.launch.account.clone());
            self.move_pane(pane, account, Say::Nothing, window, cx);
        }
    }

    /// The rows of a menu that starts agents: for each of `agents` with older ones at rest, their
    /// restart.
    pub(super) fn older_items(
        &self,
        agents: &[&'static AgentDef],
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let mut items = Vec::new();
        for &def in agents {
            let (all, idle) = (self.older_agents(def.id, cx), self.older_at_rest(def.id, cx));
            let Some(here) = programs::installed(def.id, cx).filter(|_| !idle.is_empty()) else {
                continue;
            };
            let this = cx.weak_entity();
            let label = restart_label(idle.len());
            let row = MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |ws, cx| ws.restart_older(def.id, window, cx));
            });
            let tip = tip(def, here, all.len(), idle.len());
            items.push(row.icon(icons::RELOAD).right(format!("{} {here}", def.name)).tip(tip));
        }
        items
    }

    /// Runs `line`, the maker's own way to update `def`, in a tab of its own: the user sees what it
    /// does and says.
    pub(super) fn update_agent(
        &mut self,
        def: &'static AgentDef,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The user asked for it with that button.
        if !is_bare_line(line) {
            self.confirm_commands([line], cx);
        }
        let launch = PaneLaunch {
            start_command: Some(line.to_owned()),
            cwd: trunkr_config::paths::home_dir(),
            ..PaneLaunch::default()
        };
        let pane = self.open_pane(launch.clone(), window, cx);
        self.tabs.open_tab(pane, &launch);
        let index = self.tabs.active_index();
        self.tabs.rename_tab(index, &format!("Update {}", def.name));
        self.activate(pane, window, cx);
    }
}

/// What the row that restarts `idle` of `all` older ones says on hover.
fn tip(def: &AgentDef, here: Version, all: usize, idle: usize) -> String {
    let left = match all - idle {
        0 => String::new(),
        1 => "\n1 more is busy and is left alone".to_owned(),
        n => format!("\n{n} more are busy and are left alone"),
    };
    let older = match all {
        1 => format!("1 agent runs {} from before {here}", def.name),
        n => format!("{n} agents run {} from before {here}", def.name),
    };
    format!("{older}\nA restarted one goes on with its conversation{left}")
}

#[cfg(test)]
mod tests;
