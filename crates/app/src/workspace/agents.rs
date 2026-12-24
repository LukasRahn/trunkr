//! Agent panes in the workspace (#360, flag `ACP_PANE`): a leaf that carries `acp` shows an agent
//! over ACP ([`AgentPane`]) instead of a terminal. It never gets a shell, in any build; without
//! the flag it says so in its place and starts nothing.
//!
//! A pane is made the first time its leaf is drawn and goes with its leaf, its agent's process
//! with it. The limit is counted here, across every tab: a split past [`MAX_AGENT_PANES`] is
//! refused before it is made.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    App, Context, Div, Entity, FocusHandle, SharedString, Subscription, Window, actions, div,
    prelude::*, px,
};
use manifold_acp::Status as AgentStatus;
use manifold_core::agent_pane::{MAX_AGENT_PANES, is_agent_leaf, leaf_state};
use manifold_core::flags::Flags;
use manifold_core::layout::{self, Dir, PaneId};
use manifold_core::path_links::is_network_path;
use manifold_core::shell::PaneLaunch;
use manifold_ui::{chrome, hsla};
use serde_json::Value;

use super::Workspace;
use crate::agent_pane::{AgentPane, AgentPaneEvent};

// The picker's "Agent pane": one beside the active pane.
actions!(workspace, [SplitAgent]);

#[derive(Default)]
pub(super) struct Agents {
    panes: HashMap<PaneId, Agent>,
}

struct Agent {
    view: Entity<AgentPane>,
    _events: Subscription,
}

impl Agents {
    /// Whether agent pane `id` is open.
    pub(super) fn has(&self, id: PaneId) -> bool {
        self.panes.contains_key(&id)
    }
}

impl Workspace {
    /// The window came to the front: every agent pane's ask waits again (#919).
    pub(super) fn agents_window_activated(&self, cx: &mut App) {
        for agent in self.agents.panes.values() {
            agent.view.update(cx, |pane, _| pane.window_activated());
        }
    }

    /// Whether `pane` is an agent pane.
    pub(super) fn is_agent(&self, pane: PaneId) -> bool {
        self.tabs.leaf(pane).is_some_and(is_agent_leaf)
    }

    /// Whether `pane` has no terminal: a browser, an agent or a block's pane.
    pub(super) fn no_shell(&self, pane: PaneId) -> bool {
        self.is_browser(pane) || self.is_agent(pane) || self.is_block(pane)
    }

    /// What takes the keys when agent pane `pane` becomes the active one.
    pub(super) fn agent_focus(&self, pane: PaneId, cx: &App) -> FocusHandle {
        let pane = self.agents.panes.get(&pane);
        pane.map_or_else(|| self.focus.clone(), |a| a.view.read(cx).focus_target(cx))
    }

    /// The mark of the agent agent pane `pane` runs (#990), the spark before one is chosen.
    pub(super) fn agent_mark(&self, pane: PaneId, cx: &App) -> &'static [u8] {
        let agent = self.agents.panes.get(&pane).and_then(|a| a.view.read(cx).agent_id());
        crate::icons::acp_icon(agent)
    }

    /// The name in its header; in screenshot mode which agent it is, not its session's title,
    /// which can hold anything (#762).
    pub(super) fn agent_title(&self, pane: PaneId, cx: &App) -> SharedString {
        let pane = self.agents.panes.get(&pane);
        let masked = super::screenshot::on(cx);
        pane.map_or_else(
            || "Agent pane".into(),
            |a| if masked { a.view.read(cx).kind() } else { a.view.read(cx).title() },
        )
    }

    /// Its status for the header and the sidebar.
    pub(super) fn acp_status(&self, pane: PaneId, cx: &App) -> Option<AgentStatus> {
        self.agents.panes.get(&pane)?.view.read(cx).status()
    }

    /// Whether agent pane `pane` is mid-session, which closing it ends (#859): starting, at work,
    /// or waiting on the user.
    pub(super) fn agent_running(&self, pane: PaneId, cx: &App) -> bool {
        use AgentStatus::{Starting, Waiting, Working};
        matches!(self.acp_status(pane, cx), Some(Starting | Working | Waiting))
    }

    /// The agent panes a quit would end mid-session.
    pub(super) fn running_agents(&self, cx: &App) -> Vec<PaneId> {
        self.agents.panes.keys().copied().filter(|&p| self.agent_running(p, cx)).collect()
    }

    /// `line` as agent pane `pane`'s next prompt; false when its agent takes none now.
    pub(super) fn prompt_agent(&self, pane: PaneId, line: &str, cx: &mut App) -> bool {
        let Some(agent) = self.agents.panes.get(&pane) else { return false };
        agent.view.update(cx, |view, cx| view.prompt(line, cx))
    }

    /// What its card shows under the header.
    pub(super) fn render_agent_body(&self, pane: PaneId, cx: &App) -> Div {
        let view = self.agents.panes.get(&pane).map(|a| a.view.clone());
        if view.is_none() {
            let t = *chrome(cx);
            let why = if Flags::this_build().acp_pane { "" } else { "Agent pane unavailable" };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(t.text_faint))
                .child(why);
        }
        div().flex_1().min_h(px(0.0)).relative().children(view)
    }

    /// Before the panes are drawn: a pane for each agent leaf drawn now (under the flag); the
    /// pane of a leaf that left goes, and its agent with it.
    pub(super) fn prepare_agents(
        &mut self,
        drawn: &[PaneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tabs = &self.tabs;
        self.agents.panes.retain(|id, _| tabs.leaf(*id).is_some_and(is_agent_leaf));
        if !Flags::this_build().acp_pane {
            return;
        }
        for &id in drawn {
            if self.is_agent(id) && !self.agents.panes.contains_key(&id) {
                self.make_agent(id, window, cx);
            }
        }
    }

    fn make_agent(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_started(id);
        let raw = self.tabs.leaf(id).and_then(|l| l.get("acp")).cloned().unwrap_or(Value::Null);
        let cwd = self.agent_cwd(id);
        // The MCP servers its workspace chose (#631), or all of them.
        let choice = self.workspace_launch(id, cx).mcp_servers;
        let tools = self.launcher.agent_pane_tools(id, choice.as_deref());
        let env = self.launcher.agent_env(id);
        let view = cx.new(|cx| AgentPane::new(&raw, cwd, tools, env, window, cx));
        let events =
            cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
                AgentPaneEvent::Save(state) => {
                    this.tabs.set_acp(id, state.clone());
                    cx.notify();
                }
                AgentPaneEvent::Activate => {
                    if this.active != id {
                        this.activate(id, window, cx);
                    }
                }
                AgentPaneEvent::Status => cx.notify(),
                AgentPaneEvent::Started(pid) => this.launcher.bind_pane(id, *pid),
            });
        if id == self.active {
            let target = view.read(cx).focus_target(cx);
            window.focus(&target, cx);
        }
        self.agents.panes.insert(id, Agent { view, _events: events });
    }

    /// Every open agent pane and the folder its agent runs in: a worktree with one in it is in use.
    pub(super) fn agent_folders(&self) -> Vec<(PaneId, String)> {
        let folder = |id: PaneId| self.agent_cwd(id).to_string_lossy().into_owned();
        self.agents.panes.keys().map(|&id| (id, folder(id))).collect()
    }

    /// The folder agent pane `id` works in: its leaf's, else the user's home. A network path (a
    /// synced leaf's) is never started in: the start alone would hand the user's login to that
    /// host.
    pub(super) fn agent_cwd(&self, id: PaneId) -> PathBuf {
        let leaf = self.tabs.leaf(id).and_then(|l| l.get("cwd")).and_then(Value::as_str);
        match leaf.filter(|c| !c.is_empty() && !is_network_path(c)) {
            Some(cwd) => PathBuf::from(cwd),
            None => dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
        }
    }

    /// "Agent pane": an agent pane beside the active pane, in the folder the active pane is in,
    /// listing the agents to pick from. Refused without the flag, without a pane, and past the
    /// limit.
    pub(super) fn split_agent(
        &mut self,
        _: &SplitAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().acp_pane || layout::panes(self.tabs.active()).is_empty() {
            return;
        }
        let open = self.tabs.iter().flat_map(layout::panes).filter(|p| self.is_agent(*p)).count();
        if open >= MAX_AGENT_PANES {
            manifold_ui::toast_refused(
                window,
                cx,
                format!("At most {MAX_AGENT_PANES} agent panes"),
            );
            return;
        }
        let cwd = self.pane_folder(self.active).or_else(|| {
            self.agents.panes.contains_key(&self.active).then(|| self.agent_cwd(self.active))
        });
        self.restore();
        let id = self.tabs.next_pane_id();
        let launch = PaneLaunch { cwd, ..PaneLaunch::default() };
        if !self.tabs.split(self.active, Dir::Row, id, &launch) {
            return manifold_ui::toast_refused(window, cx, super::NO_ROOM);
        }
        self.tabs.set_acp(id, leaf_state(None));
        self.activate(id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::agent_pane::ASK_GUARD;
    use crate::config::AppConfig;
    use gpui::{Focusable, TestAppContext, VisualTestContext};
    use manifold_core::layout::Tabs;
    use manifold_core::session::Tab;
    use serde_json::json;

    /// One tab holding `tree`.
    fn setup(cx: &mut TestAppContext, tree: Value) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tab = Tab { title: "Agents".into(), tree, workspace_id: None, open_root: None };
        let tabs = Tabs::from_session(vec![tab], 0, 1).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// Runs the app until `done` holds; the demo agent answers from threads of its own. Gives up
    /// after 10 s with a clear panic.
    fn until(
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(cx) {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn an_agent_leaf_never_gets_a_shell_and_keeps_its_state(cx: &mut TestAppContext) {
        let tree = json!({"type": "leaf", "id": "pane-1", "cwd": "/tmp", "acp": {}});
        let (view, cx) = setup(cx, tree);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.panes.is_empty());
            assert!(ws.is_agent(1) && ws.no_shell(1));
            assert_eq!(ws.active, 1);
            assert_eq!(ws.session_state().0["tabs"][0]["tree"]["acp"], json!({}));
            // Drawn once, so its pane exists; nothing picked yet, nothing runs.
            assert_eq!(ws.agents.panes.len(), 1);
            assert_eq!(ws.acp_status(1, cx), None);
            assert_eq!(ws.agent_title(1, cx), "Agent pane");
            // Its agent will start with the environment of an agent pane.
            assert_eq!(ws.agents.panes[&1].view.read(cx).env(), ws.launcher.agent_env(1));
        });
    }

    /// #990: an agent pane shows its agent's own mark in its header and its sidebar row; one with
    /// no agent chosen yet, the spark.
    #[gpui::test]
    fn an_agent_pane_shows_its_agents_mark(cx: &mut TestAppContext) {
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [
                {"type": "leaf", "id": "pane-1", "acp": {"agent": "qwen"}},
                {"type": "leaf", "id": "pane-2", "acp": {}}]});
        let (view, cx) = setup(cx, tree);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.agent_mark(1, cx), crate::icons::QWEN, "the header's mark");
            assert_eq!(ws.pane_mark(1, None, cx), crate::icons::QWEN, "the sidebar's mark");
            assert_eq!(ws.agent_mark(2, cx), crate::icons::AGENT);
            assert_eq!(ws.pane_mark(2, None, cx), crate::icons::AGENT);
        });
    }

    /// #990: Ctrl+K's list of open panes shows each pane's mark as the sidebar does: Claude Code's
    /// and Codex's own, a shell's for a shell.
    #[gpui::test]
    fn ctrl_k_shows_each_panes_mark(cx: &mut TestAppContext) {
        use manifold_pulse::{Agent, PulseInfo, Status};
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        let working = |agent| PulseInfo { agent, status: Status::Working, ..PulseInfo::default() };
        let claude = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
        cx.update(|_, cx| {
            claude.update(cx, |pane, cx| pane.set_status(working(Agent::Claude), cx))
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_picker(&Default::default(), window, cx))
        });
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let picker = ws.open.picker.as_ref().expect("Ctrl+K is open").0.read(cx);
            assert_eq!(picker.mark_of(1), Some(crate::icons::CLAUDE));
            assert_eq!(picker.mark_of(2), Some(crate::icons::SHELL));
            let codex = working(Agent::Codex);
            assert_eq!(ws.pane_mark(2, Some(&codex), cx), crate::icons::CODEX);
        });
    }

    #[gpui::test]
    fn an_agent_never_starts_in_a_network_folder(cx: &mut TestAppContext) {
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [
                {"type": "leaf", "id": "pane-1", "cwd": r"\\nohost.invalid\share", "acp": {}},
                {"type": "leaf", "id": "pane-2", "cwd": "//nohost.invalid/share", "acp": {}}]});
        let (view, cx) = setup(cx, tree);
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let home = home.to_string_lossy().into_owned();
        cx.update(|_, cx| {
            let mut folders = view.read(cx).agent_folders();
            folders.sort();
            assert_eq!(folders, [(1, home.clone()), (2, home)]);
        });
    }

    #[gpui::test]
    fn an_unknown_agent_is_named_and_never_run(cx: &mut TestAppContext) {
        let tree = json!({"type": "leaf", "id": "pane-1", "acp": {"agent": "no-such-agent"}});
        let (view, cx) = setup(cx, tree);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.acp_status(1, cx), Some(AgentStatus::Ended));
            assert!(ws.agents.panes[&1].view.read(cx).session().is_none());
        });
    }

    #[gpui::test]
    fn agent_panes_open_beside_the_active_one_in_its_folder_up_to_the_limit(
        cx: &mut TestAppContext,
    ) {
        let tree = json!({"type": "leaf", "id": "pane-1", "cwd": "/work", "acp": {}});
        let (view, cx) = setup(cx, tree);
        for _ in 0..MAX_AGENT_PANES {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.split_agent(&SplitAgent, window, cx))
            });
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let panes = layout::panes(ws.tabs.active());
            // The last split was refused: the first pane counts too.
            assert_eq!(panes.len(), MAX_AGENT_PANES);
            assert!(panes.iter().all(|p| ws.is_agent(*p)));
            assert_eq!(ws.active, panes[MAX_AGENT_PANES - 1]);
            let leaf = ws.tabs.leaf(ws.active).unwrap();
            assert_eq!(leaf["acp"], json!({}));
            assert_eq!(leaf["cwd"], "/work");
            assert!(ws.panes.is_empty());
            assert_eq!(ws.agents.panes.len(), MAX_AGENT_PANES);
        });
        // A closed pane's view (and its agent) goes with its leaf.
        let last = cx.update(|_, cx| view.read(cx).active);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(last, window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).agents.panes.len(), MAX_AGENT_PANES - 1));
    }

    #[gpui::test]
    fn a_turn_with_the_demo_agent_runs_through_the_pane(cx: &mut TestAppContext) {
        // The demo agent answers from threads of its own, which wake the pane's task from outside
        // the test's thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let tree = json!({"type": "leaf", "id": "pane-1", "cwd": "/tmp", "acp": {}});
        let (view, cx) = setup(cx, tree);
        let pane = cx.update(|_, cx| view.read(cx).agents.panes[&1].view.clone());
        cx.update(|window, cx| pane.update(cx, |p, cx| p.pick(DEMO_PICK, window, cx)));
        // The pick is the leaf's.
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).tabs.leaf(1).unwrap()["acp"], json!({"agent": "demo"}));
        });
        let status =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).acp_status(1, cx));
        until(cx, "the session", |cx| status(cx) == Some(AgentStatus::Ready));
        cx.update(|_, cx| assert_eq!(view.read(cx).agent_title(1, cx), "Demo agent"));
        // Typed and sent with Enter, as the user does.
        cx.update(|window, cx| {
            let target = pane.read(cx).focus_target(cx);
            window.focus(&target, cx);
        });
        cx.simulate_input("Make it friendlier");
        cx.simulate_keystrokes("enter");
        until(cx, "the permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        cx.update(|_, cx| {
            let s = pane.read(cx).session().unwrap();
            assert_eq!(s.ask().unwrap().title, "Edit src/greeting.rs");
            assert_eq!(
                s.transcript().entries()[0],
                manifold_acp::transcript::Entry::User("Make it friendlier".into())
            );
        });
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.with_session(cx, |s| s.answer(s.ask().unwrap().number, "allow"))
            })
        });
        until(cx, "the end of the turn", |cx| status(cx) == Some(AgentStatus::Ready));
        cx.update(|_, cx| {
            let s = pane.read(cx).session().unwrap();
            let last = s.transcript().entries().last().cloned();
            assert!(
                matches!(&last, Some(manifold_acp::transcript::Entry::Agent { text, .. })
                    if text.starts_with("Done.")),
                "{last:?}"
            );
            // The composer was emptied by the send.
            assert!(pane.read(cx).composer_text(cx).is_empty());
        });
        // Esc in a turn stops it.
        cx.simulate_input("again");
        cx.simulate_keystrokes("enter");
        until(cx, "the second permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        cx.simulate_keystrokes("escape");
        until(cx, "the cancel", |cx| status(cx) == Some(AgentStatus::Ready));
    }

    #[gpui::test]
    fn the_agents_are_looked_up_off_the_ui_thread_then_the_named_one_starts(
        cx: &mut TestAppContext,
    ) {
        // The demo agent answers from threads of its own (see the turn above).
        cx.executor().allow_parking();
        let (_ws, cx) = setup(cx, json!({"type": "leaf", "id": "pane-1", "acp": {}}));
        let raw = json!({"agent": DEMO_PICK});
        let pane = cx.update(|window, cx| {
            let pane = cx.new(|cx| {
                AgentPane::new(&raw, PathBuf::from("/tmp"), Vec::new(), Vec::new(), window, cx)
            });
            // Made while drawing: a PATH entry on a dead share must not hold that up.
            assert!(pane.read(cx).session().is_none());
            pane
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(pane.read(cx).session().is_some(), "the named agent"));
    }

    #[gpui::test]
    fn a_restored_agent_leaves_the_keys_with_the_active_pane(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        // The active pane first, the agent that starts at once beside it: drawn in that order.
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [
                {"type": "leaf", "id": "pane-1", "acp": {}},
                {"type": "leaf", "id": "pane-2", "acp": {"agent": DEMO_PICK}}]});
        let (view, cx) = setup(cx, tree);
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.active, 1);
            let started = ws.agents.panes[&2].view.read(cx);
            assert!(started.session().is_some(), "the restored agent did not start");
            assert!(ws.agent_focus(1, cx).is_focused(window), "the restored agent took the keys");
        });
        // A pick that cannot start draws no composer: the keys stay where they are.
        let first = cx.update(|_, cx| view.read(cx).agents.panes[&1].view.clone());
        cx.update(|window, cx| first.update(cx, |p, cx| p.pick("no-such-agent", window, cx)));
        cx.update(|window, cx| assert!(first.read(cx).focus_handle(cx).is_focused(window)));
        // A pick is the user's own, in that pane: its composer takes the keys.
        cx.update(|window, cx| first.update(cx, |p, cx| p.pick(DEMO_PICK, window, cx)));
        cx.update(|window, cx| assert!(first.read(cx).focus_target(cx).is_focused(window)));
    }

    /// Acceptance (#891): a pane brought forward while a dialog is open (an agent's notice
    /// clicked) leaves the keys in the dialog; that pane gets them once the dialog is answered.
    #[gpui::test]
    fn a_pane_brought_forward_under_a_dialog_gets_the_keys_after_it(cx: &mut TestAppContext) {
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [
                {"type": "leaf", "id": "pane-1", "acp": {}},
                {"type": "leaf", "id": "pane-2", "acp": {}}]});
        let (view, cx) = setup(cx, tree);
        cx.update(|window, cx| {
            manifold_ui::confirm(window, cx, "Close?", "Body", "Close", "Cancel", |_, _, _| {});
        });
        cx.run_until_parked();
        let (first, second) = cx.update(|_, cx| {
            let ws = view.read(cx);
            (ws.agent_focus(1, cx), ws.agent_focus(2, cx))
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(view.read(cx).active, 2, "the pane was not brought forward");
            assert!(!second.is_focused(window), "the keys left the dialog for the pane");
            assert!(!first.is_focused(window), "the keys left the dialog");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0, "the dialog stayed");
            assert!(second.is_focused(window), "the pane brought forward did not get the keys");
        });
    }

    #[gpui::test]
    fn a_press_in_the_first_moment_of_an_ask_does_not_answer_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tree = json!({"type": "leaf", "id": "pane-1", "acp": {"agent": DEMO_PICK}});
        let (view, cx) = setup(cx, tree);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let pane = cx.update(|_, cx| view.read(cx).agents.panes[&1].view.clone());
        // Restored as the active pane, it starts once the lookup answered: its composer has the keys.
        cx.update(|window, cx| assert!(pane.read(cx).focus_target(cx).is_focused(window)));
        let status =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).acp_status(1, cx));
        until(cx, "the session", |cx| status(cx) == Some(AgentStatus::Ready));
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.with_session(cx, |s| {
                    s.prompt("go");
                })
            })
        });
        until(cx, "the permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        let ask = cx.update(|_, cx| pane.read(cx).session().unwrap().ask().unwrap().number);
        // As it shows up: a double click on the ask before, a held Enter.
        cx.update(|window, cx| pane.update(cx, |p, cx| p.press(ask, "allow", window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = pane.read(cx).session().unwrap();
            assert_eq!(s.ask().map(|a| a.number), Some(ask), "answered unseen");
        });
        std::thread::sleep(ASK_GUARD);
        // #919: out of the front, a press is the click that brings the window back: it answers
        // nothing, and once in front the ask waits as one that just came up.
        cx.deactivate_window();
        cx.update(|window, cx| pane.update(cx, |p, cx| p.press(ask, "allow", window, cx)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.update(|window, cx| pane.update(cx, |p, cx| p.press(ask, "allow", window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = pane.read(cx).session().unwrap();
            assert_eq!(s.ask().map(|a| a.number), Some(ask), "answered as the window came back");
        });
        std::thread::sleep(ASK_GUARD);
        // The keys on the card's button, as after a click: they go back to the composer.
        cx.update(|window, cx| {
            let root = pane.read(cx).focus_handle(cx);
            window.focus(&root, cx);
        });
        cx.update(|window, cx| pane.update(cx, |p, cx| p.press(ask, "allow", window, cx)));
        cx.update(|window, cx| assert!(pane.read(cx).focus_target(cx).is_focused(window)));
        until(cx, "the end of the turn", |cx| status(cx) == Some(AgentStatus::Ready));
    }

    /// Acceptance (#860): a tool row's title and an ask's title too long for their rows end in
    /// "…" and show whole on hover.
    #[gpui::test]
    fn a_cut_tool_or_ask_title_shows_whole_on_hover(cx: &mut TestAppContext) {
        use manifold_acp::transcript::Entry;
        cx.executor().allow_parking();
        let tree = json!({"type": "leaf", "id": "pane-1", "acp": {"agent": DEMO_PICK}});
        let (view, cx) = setup(cx, tree);
        // An agent pane prints no shell output, which ends the boot screen over the panes and
        // their pointer.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.boot = super::super::Boot::Gone));
        let pane = cx.update(|_, cx| view.read(cx).agents.panes[&1].view.clone());
        let status =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).acp_status(1, cx));
        until(cx, "the session", |cx| status(cx) == Some(AgentStatus::Ready));
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.with_session(cx, |s| {
                    s.prompt("go");
                })
            })
        });
        until(cx, "the permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        let (tool, ask) = cx.update(|_, cx| {
            let s = pane.read(cx).session().unwrap();
            let read = |e: &Entry| matches!(e, Entry::Tool(c) if c.title == "Read src/greeting.rs");
            let at = s.transcript().entries().iter().position(read).expect("the read");
            (s.transcript().dropped() + at, s.ask().unwrap().number)
        });
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        draw(cx);
        // Narrowed until the ask's row has about 150 px, room for neither title; tall, so the
        // transcript needs no scrolling. The pane need not shrink as the window does (a side
        // column may give way): measured again each round.
        let head: &'static str = format!("agent-ask-head-{ask}").leak();
        let height = px(2000.0);
        for _ in 0..6 {
            let off = cx.debug_bounds(head).expect("the ask is drawn").size.width - px(150.0);
            if f32::from(off).abs() < 2.0 {
                break;
            }
            let size = cx.update(|window, _| window.viewport_size());
            cx.simulate_resize(gpui::size(size.width - off, height));
            draw(cx);
        }
        let row = cx.debug_bounds(head).expect("the ask is drawn");
        assert!((f32::from(row.size.width) - 150.0).abs() < 2.0, "not narrowed: {row:?}");
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let hovered = |at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay = Duration::from_millis(manifold_core::timers::TooltipClock::DELAY_MS + 20);
            std::thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            cx.update(|_, cx| overlay.read(cx).tip_text().cloned())
        };
        let row = cx.debug_bounds(format!("agent-tool-{tool}").leak()).expect("the tool row");
        assert!(row.top() >= px(0.0) && row.bottom() <= height, "out of sight: {row:?}");
        // Past its padding, the chevron and the gaps (its kind is in its title): on the title.
        let on_title = gpui::point(row.left() + px(50.0), row.center().y);
        let tip = hovered(on_title, cx);
        assert_eq!(tip.as_deref(), Some("Read src/greeting.rs"), "tool row {row:?}");
        let row = cx.debug_bounds(head).expect("the ask is drawn");
        let on_title = gpui::point(row.right() - px(4.0), row.center().y);
        let tip = hovered(on_title, cx);
        assert_eq!(tip.as_deref(), Some("Edit src/greeting.rs"), "ask row {row:?}");
    }

    /// #400: the note on a failed smoke check is an agent pane's next prompt while its agent is
    /// ready (the pane is open, not "closed"); while it works, the toast says it was not sent.
    #[gpui::test]
    fn a_smoke_note_is_the_agent_panes_next_prompt(cx: &mut TestAppContext) {
        use manifold_core::smoke_checks::{Checks, Origin, failed_prompt};
        cx.executor().allow_parking();
        let tree = json!({"type": "leaf", "id": "pane-1", "acp": {"agent": DEMO_PICK}});
        let (view, cx) = setup(cx, tree);
        let status =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).acp_status(1, cx));
        until(cx, "the session", |cx| status(cx) == Some(AgentStatus::Ready));
        let mut list = Checks::default();
        list.add("Open Settings", Origin { pane: Some(1), ..Origin::default() }, 0).unwrap();
        let check = list.list()[0].clone();
        let note = |cx: &mut VisualTestContext| {
            view.update_in(cx, |ws, window, cx| ws.send_smoke_note(&check, "it wraps", window, cx));
            let said = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
            said.map(|s| s.to_string()).unwrap_or_default()
        };
        assert_eq!(note(cx), "Sent to the agent");
        // The demo's turn asks for a permission: the agent works on the note.
        until(cx, "the permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        assert_eq!(note(cx), "Not sent: the agent isn't ready");
        let line = manifold_pulse::send::agent_line(&failed_prompt("Open Settings", "it wraps"));
        cx.update(|_, cx| {
            let pane = view.read(cx).agents.panes[&1].view.read(cx);
            let entries = pane.session().unwrap().transcript().entries();
            assert_eq!(entries[0], manifold_acp::transcript::Entry::User(line.unwrap()));
        });
    }

    /// #859: an agent pane mid-turn counts as running: closing its tab asks first, and so does a
    /// quit, which counts it among what ends.
    #[gpui::test]
    fn an_agent_mid_turn_is_asked_about_before_its_tab_or_the_app_closes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tree = json!({"type": "leaf", "id": "pane-1", "acp": {"agent": DEMO_PICK}});
        let (view, cx) = setup(cx, tree);
        let pane = cx.update(|_, cx| view.read(cx).agents.panes[&1].view.clone());
        let status =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).acp_status(1, cx));
        until(cx, "the session", |cx| status(cx) == Some(AgentStatus::Ready));
        cx.update(|_, cx| {
            pane.update(cx, |p, cx| {
                p.with_session(cx, |s| {
                    s.prompt("go");
                })
            })
        });
        until(cx, "the permission", |cx| status(cx) == Some(AgentStatus::Waiting));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_of(1, window, cx)));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 1, "the tab closed unasked");
            assert_eq!(ws.overlay.read(cx).dialog_count(), 1, "\u{201c}Close Agents?\u{201d}");
        });
        let quits = cx.update(|window, cx| view.update(cx, |ws, cx| ws.should_close(window, cx)));
        assert!(!quits, "the app quit unasked");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.quit.asking && !ws.quit.under_way);
            assert_eq!(ws.running_agents(cx), [1]);
            // The agent tools' Close tab card counts as the question does; the update's restart
            // ends it too.
            assert_eq!(ws.running_in_tab(0, cx), 1);
            assert_eq!(ws.live_outside_holders(cx), 1);
        });
    }

    const DEMO_PICK: &str = manifold_acp::agents::DEMO_ID;
}
