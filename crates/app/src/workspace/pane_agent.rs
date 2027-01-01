//! Which agent a pane is for, whether it runs right now, and a new tab for one.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{Action, App, Context, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::agents::{AgentDef, find, of_line};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_core::projects::Place;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::{Agent, Key, PulseInfo, Status};
use trunkr_ui::flash_refused;

use super::Workspace;
use super::projects::{JustStart, agents_there};
use crate::agents::{default_agent, found, look_if_old};
use crate::pane::{LIST_AGE, TerminalView, lately, runs_one};
use crate::servers;

/// A new tab with the agent `id` (`trunkr_core::agents`; the default one without), in the checkout
/// the user is in. Under `account` (`""`: the agent's own login), else the one its new panes get.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct NewAgent {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
}

/// What a pane's status says of its agent running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Runs {
    Yes,
    No,
    /// Only while the pane's shell has a program running: nobody says when it ended.
    IfBusy,
}

/// `by_line`: the pane's start command started an agent.
fn runs(info: Option<&PulseInfo>, by_line: bool) -> Runs {
    let silent = if by_line { Runs::IfBusy } else { Runs::No };
    let Some(info) = info else { return silent };
    match info.agent {
        // It took back what it had said.
        Agent::Program if info.key == Some(Key::Idle) => silent,
        // Codex is read off its title, which says nothing of its end; a program's last word stays.
        Agent::Program => Runs::IfBusy,
        // The shell ended, or the agent said that its session did.
        _ if info.status == Status::Exited || info.key == Some(Key::Idle) => Runs::No,
        Agent::Codex => Runs::IfBusy,
        Agent::Claude | Agent::OpenCode => Runs::Yes,
    }
}

impl Workspace {
    /// The agent the start command of a pane with the picks `launch` starts. On a server only in a
    /// folder there, which the pane was opened for with that command; any other SSH pane is a
    /// login first.
    pub(super) fn agent_by_line(
        &self,
        pane: PaneId,
        launch: &PaneLaunch,
        cx: &App,
    ) -> Option<&'static AgentDef> {
        if launch.ssh.is_some() {
            launch.ssh_folder.as_ref()?;
            return of_line(launch.start_command.as_deref()?);
        }
        let line = self.launcher.start_command(launch, &self.workspace_launch(pane, cx))?;
        of_line(&line)
    }

    /// The start command of pane `pane` started `def`: what the catalog tells of that one holds for
    /// its title and its keys.
    pub(super) fn started_with(
        &mut self,
        pane: PaneId,
        def: Option<&'static AgentDef>,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.by_line = def;
        p.view.update(cx, |view, _| view.started_with(def));
        self.watch_end(pane, cx);
    }

    /// Whether pane `pane` has an agent whose end the pane's shell is asked for. One that says so
    /// itself is ended by force too, and one that said its session is over may be starting the next
    /// (Claude Code's `/clear`).
    pub(super) fn ends_unsaid(&self, pane: PaneId, cx: &App) -> bool {
        let p = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none());
        p.is_some_and(|p| p.agent.remembered.is_some() || self.agent_of(pane, cx).is_some())
    }

    /// The shell that pane `pane` started at `started` has no program running any more: the pane is
    /// a shell's again, not its agent's. Where no look saw one run, only a start command that never
    /// spoke is over, as a shell may have become the agent (`exec`).
    pub(super) fn agent_ended(&mut self, pane: PaneId, started: Instant, cx: &mut Context<Self>) {
        let over = !self.quit.under_way && self.ends_unsaid(pane, cx);
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.started == started) else { return };
        p.agent.end_watched = false;
        let spoke = p.view.read(cx).pulse().is_some_and(|info| info.status != Status::Exited);
        if over && (p.agent.seen || !spoke) {
            self.agent_over(pane, cx);
        }
    }

    /// Whether the agent of pane `pane` was seen to run and does not now: the watch looks only every
    /// 2 s.
    pub(super) fn just_ended(&self, pane: PaneId, cx: &App) -> bool {
        let p = self.panes.get(&pane).filter(|p| p.agent.seen);
        let pid = p.and_then(|p| p.view.read(cx).pid());
        pid.is_some_and(|pid| !runs_one(pid, Instant::now()))
    }

    /// The agent of pane `pane` is gone, whatever it said last, and its shell is back: its mark goes,
    /// its limit, what the user put on it, and the switch to another account that nobody picked. What
    /// it finished stays to be seen. The conversation it was in waits for the pane's next start, unless
    /// it took its leave.
    pub(super) fn agent_over(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        self.switch_over(pane, cx);
        let Some(p) = self.panes.get_mut(&pane) else { return };
        p.by_line = None;
        p.agent.gone(p.view.read(cx).took_leave());
        (p.agent.had, p.agent.seen) = (None, false);
        p.limit.over();
        p.pulse.put = None;
        p.view.update(cx, |view, cx| view.agent_ended(cx));
        self.set_conversation(pane, None, None, cx);
        self.agent_left(pane, cx);
        cx.notify();
    }

    /// Which agent pane `pane` is for: the one that reported, else Codex by the pane's title, else
    /// the one its start command started. For its icon, name and account; whether it runs is
    /// [`Workspace::runs_agent`].
    pub(super) fn agent_of(&self, pane: PaneId, cx: &App) -> Option<&'static AgentDef> {
        let p = self.panes.get(&pane)?;
        let view = p.view.read(cx);
        // The app's own word that the shell ended names no agent. Nor does, over SSH, that of an
        // agent that it ended: nothing here sees the shell it leaves behind.
        let left = |info: &PulseInfo| p.launch.ssh.is_some() && info.key == Some(Key::Idle);
        let left = view.pulse().is_some_and(left);
        let reported = view.pulse().filter(|info| info.status != Status::Exited && !left);
        let reported = reported.and_then(|info| find(info.agent.name()));
        let codex = || find(Agent::Codex.name()).filter(|_| view.is_codex());
        reported.or_else(codex).or(p.by_line.filter(|_| !left))
    }

    /// Whether an agent runs in pane `pane` right now: its status says so, or, where nobody says
    /// that it ended (Codex, a program's report, an agent without any), the pane's shell still has
    /// a program running. That answer may be 2 s old.
    pub(super) fn runs_agent(&self, pane: PaneId, cx: &App) -> bool {
        self.agent_runs(pane, |view| view.runs_program(lately(LIST_AGE)), cx)
    }

    /// The same as it was last seen, for what is drawn: it asks the system for nothing.
    pub(super) fn ran_agent(&self, pane: PaneId, cx: &App) -> bool {
        self.agent_runs(pane, TerminalView::ran_program, cx)
    }

    fn agent_runs(
        &self,
        pane: PaneId,
        busy: impl FnOnce(&TerminalView) -> Option<bool>,
        cx: &App,
    ) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        let view = p.view.read(cx);
        match runs(view.pulse(), p.by_line.is_some()) {
            _ if view.has_left() => false,
            Runs::Yes => true,
            Runs::No => false,
            // An SSH pane's program is ssh itself, which runs as long as the pane does.
            Runs::IfBusy => p.launch.ssh.is_none() && busy(view) == Some(true),
        }
    }

    pub(super) fn new_agent(
        &mut self,
        action: &NewAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_agent_in(action, self.chosen_place(), window, cx);
    }

    /// Whether the pane in front has a folder for an agent to work in: not the home folder, which is
    /// nobody's work.
    fn works_somewhere(&self) -> bool {
        let front = self.panes.get(&self.active).filter(|_| self.page.is_none());
        let at_home = |cwd: &Path| {
            let home = trunkr_config::paths::home_dir().unwrap_or_default();
            same_path(&cwd.to_string_lossy(), &home.to_string_lossy(), cfg!(windows))
        };
        front.is_some_and(|p| p.launch.ssh.is_none() && !at_home(&p.cwd))
    }

    /// [`NewAgent`] in checkout `place`; without one, in the folder of the pane in front, or in one of
    /// its own.
    pub(super) fn new_agent_in(
        &mut self,
        action: &NewAgent,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if place.as_ref().is_some_and(|place| !self.can_start_in(place, window, cx)) {
            return;
        }
        if let Some(there) = place.clone().filter(|place| place.server().is_some()) {
            return self.new_agent_there(action, there, window, cx);
        }
        if place.is_none() && !self.works_somewhere() {
            let NewAgent { id, account } = action.clone();
            return self.just_start(&JustStart { terminal: false, id, account }, window, cx);
        }
        let def = match action.id.as_deref() {
            Some(id) => found(cx).iter().map(|(def, _)| *def).find(|def| def.id == id),
            None => default_agent(cx),
        };
        let Some(def) = def else {
            // It may have been installed since the last look.
            look_if_old(cx);
            let name = action.id.as_deref().and_then(find).map(|def| def.name);
            let said = name.map_or("No agents found".into(), |n| format!("{n} is not installed"));
            return flash_refused(window, cx, said);
        };
        let folder = place.as_ref().map(|at| PathBuf::from(&at.folder));
        let folder = folder.or_else(|| Some(self.panes.get(&self.active)?.cwd.clone()));
        let account = self.account_to_start(def, action.account.as_deref());
        let folder = folder.unwrap_or_default();
        let launch = self.launcher.agent_launch(def, account.as_deref(), &folder);
        self.open_tab_at(launch, place, window, cx);
    }

    /// [`Self::new_agent_in`] for `place` on a server, by the login the agent has there.
    fn new_agent_there(
        &mut self,
        action: &NewAgent,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = place.server() else { return };
        let all = agents_there(servers::agents(&at.profile, cx).as_deref());
        let wanted = action.id.clone().or_else(|| Some(default_agent(cx)?.id.to_owned()));
        let wanted = all.iter().find(|(def, _)| Some(def.id) == wanted.as_deref());
        // Nobody named one: the first that is there will do.
        let there = wanted.filter(|(_, at)| action.id.is_some() || at.is_some()).or(all.first());
        let name = servers::name(&at.profile, cx).unwrap_or_default();
        match there {
            Some((def, Some(_))) => {
                self.reach(&place, cx);
                let launch = self.agent_in(def, None, &place, cx);
                self.open_tab_at(launch, Some(place), window, cx);
            }
            Some((def, None)) if action.id.is_some() => {
                flash_refused(window, cx, format!("{} not found on {name}", def.name));
            }
            _ => flash_refused(window, cx, format!("No agents found on {name}")),
        }
    }

    /// What a pane with the agent `def` in the folder of `place` starts as: under `account`, or on a
    /// server by the login the agent has there.
    pub(super) fn agent_in(
        &self,
        def: &'static AgentDef,
        account: Option<&str>,
        place: &Place,
        cx: &App,
    ) -> PaneLaunch {
        let Some(at) = place.server() else {
            return self.launcher.agent_launch(def, account, Path::new(&place.folder));
        };
        let all = agents_there(servers::agents(&at.profile, cx).as_deref());
        let command = all.into_iter().find(|(there, _)| there.id == def.id);
        self.launcher.server_agent_launch(def, command.and_then(|(_, command)| command), &at)
    }
}

#[cfg(test)]
mod tests {
    use super::super::agent_asks::tests as asks;
    use super::super::failover::tests as failover;
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_pulse::agent_session::Thread;
    use trunkr_pulse::state::AgentState;

    fn info(agent: Agent, status: Status, key: Key) -> PulseInfo {
        PulseInfo { agent, status, key: Some(key), ..PulseInfo::default() }
    }

    #[test]
    fn an_agent_runs_until_it_or_its_shell_says_otherwise() {
        assert_eq!(runs(None, false), Runs::No, "a plain shell");
        assert_eq!(runs(None, true), Runs::IfBusy, "started by the line, silent");
        for agent in [Agent::Claude, Agent::OpenCode] {
            assert_eq!(runs(Some(&info(agent, Status::Working, Key::Tool)), true), Runs::Yes);
            // `/exit`: back at the shell.
            assert_eq!(runs(Some(&info(agent, Status::Idle, Key::Idle)), true), Runs::No);
        }
        let ready = info(Agent::Codex, Status::Idle, Key::Ready);
        assert_eq!(runs(Some(&ready), false), Runs::IfBusy, "its title never says it ended");
        let failed = info(Agent::Program, Status::Exited, Key::Done);
        assert_eq!(runs(Some(&failed), false), Runs::IfBusy, "an error report, no exit");
        let exited = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
        assert_eq!(runs(Some(&exited), true), Runs::No, "the shell ended");
        let cleared = trunkr_pulse::program::cleared();
        let silent = [false, true].map(|by_line| runs(Some(&cleared), by_line));
        assert_eq!(silent, [Runs::No, Runs::IfBusy], "it took back what it had said");
    }

    /// The pane's report names its agent, else its start command does.
    #[gpui::test]
    fn a_pane_is_for_the_agent_that_reports_else_its_lines(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        let of = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).agent_of(1, cx).map(|def| def.id))
        };
        assert_eq!(of(cx), None);
        let gemini = PaneLaunch { start_command: Some("gemini -i".into()), ..Default::default() };
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let by_line = ws.agent_by_line(1, &gemini, cx);
                ws.panes.get_mut(&1).unwrap().by_line = by_line;
            })
        });
        assert_eq!(of(cx), Some("gemini"));
        let mut report = |info: PulseInfo| {
            let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
            cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(info, cx)));
            of(cx)
        };
        assert_eq!(report(info(Agent::Program, Status::Working, Key::Tool)), Some("gemini"));
        assert_eq!(report(info(Agent::Codex, Status::Working, Key::Tool)), Some("codex"));
        let exited = PulseInfo { status: Status::Exited, ..PulseInfo::default() };
        assert_eq!(report(exited), Some("gemini"), "the shell's end names no agent");
    }

    /// Once the shell has no program left, the pane is a shell's again: only what the agent
    /// finished stays to be seen.
    #[gpui::test]
    fn an_agent_that_quit_leaves_no_mark(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        let ended = |status: Option<PulseInfo>, seen: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let pane = ws.panes.get_mut(&1).unwrap();
                    (pane.by_line, pane.agent.seen) = (find("codex"), seen);
                    let (started, pane) = (pane.started, pane.view.clone());
                    if let Some(info) = status {
                        pane.update(cx, |pane, cx| pane.set_status(info, cx));
                    }
                    assert_eq!(ws.agent_of(1, cx).map(|def| def.id), Some("codex"));
                    ws.agent_ended(1, started, cx);
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.agent_of(1, cx).map(|def| def.id), ws.pane_state(1, cx))
            })
        };
        assert_eq!(ended(None, false, cx), (None, None), "a start command that never ran one");
        let works = info(Agent::Codex, Status::Working, Key::Tool);
        let on = (Some("codex"), Some(AgentState::Working));
        assert_eq!(ended(Some(works.clone()), false, cx), on, "the shell may be the agent");
        assert_eq!(ended(Some(works), true, cx), (None, None));
        let done = info(Agent::Codex, Status::Done, Key::Done);
        assert_eq!(ended(Some(done), true, cx), (None, Some(AgentState::Done)));
    }

    /// WHEN an agent that had finished is quit, or a program that said it is done ends, THEN its pane
    /// is a terminal again that has only the mark left: it goes by what runs there next, and that is
    /// no agent.
    #[gpui::test]
    fn a_shell_whose_agent_was_quit_is_a_plain_one_again(cx: &mut TestAppContext) {
        let here = tempfile::tempdir().unwrap();
        let (view, cx) = asks::setup_with(cx, here.path(), 2, None);
        let line = if cfg!(windows) { "ping -n 60 127.0.0.1" } else { "sleep 60" };
        let name = line.split(' ').next().unwrap();
        cx.update(|window, cx| {
            cx.set_global(crate::pulse::PulseSettings(serde_json::json!({"enabled": true})));
            view.update(cx, |ws, cx| {
                for pane in [1, 2] {
                    ws.start_pane(pane, PaneLaunch::default(), window, cx);
                }
            })
        });
        let of = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&pane].view.clone())
        };
        let until = |what: &str, cx: &mut VisualTestContext, ok: &dyn Fn(&App) -> bool| {
            let done = (0..500).any(|_| {
                cx.executor().advance_clock(std::time::Duration::from_millis(250));
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(20));
                cx.update(|_, cx| ok(cx))
            });
            assert!(done, "{what}");
        };
        let (one, two) = (of(1, cx), of(2, cx));
        cx.update(|_, cx| {
            let done = info(Agent::Claude, Status::Done, Key::Done);
            one.update(cx, |pane, cx| pane.runs_for_test(Some("claude"), cx));
            one.update(cx, |pane, cx| pane.set_status(done, cx));
            view.update(cx, |ws, cx| ws.agent_over(1, cx));
            two.update(cx, |pane, cx| pane.hear("state=done", "", cx));
            two.read(cx).type_text("echo there\r");
        });
        until("its end was not seen", cx, &|cx| two.read(cx).has_left());
        let plain = cx.update(|_, cx| view.read(cx).pane_label(1, cx));
        assert!(!plain.contains("Claude"), "{plain}");
        let marks = cx.update(|_, cx| [1, 2].map(|pane| view.read(cx).pane_state(pane, cx)));
        assert_eq!(marks, [None, Some(AgentState::Done)], "the first was looked at");
        cx.update(|_, cx| [&one, &two].map(|pane| pane.read(cx).type_text(&format!("{line}\r"))));
        for pane in [1, 2] {
            until("its command does not name it", cx, &|cx| {
                view.read(cx).pane_label(pane, cx).starts_with(name)
            });
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let mark = marks[usize::try_from(pane).unwrap() - 1];
                assert_eq!(ws.pane_state(pane, cx), mark, "its mark stays");
                assert_eq!(ws.panes[&pane].view.read(cx).runs_program(Instant::now()), Some(true));
                assert!(!ws.runs_agent(pane, cx), "{line} is no agent");
            });
        }
        for pane in [1, 2] {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        }
    }

    /// WHEN an agent is ended before it can say so THEN its pane shows it no more once its shell
    /// runs nothing, also where that was while the app was closed, and its conversation waits for the
    /// pane's next start; WHEN the shell itself became the agent, so that nothing runs in it, THEN
    /// its state stays; WHEN a session ends in an agent that runs on (`/clear`) THEN its icon stays.
    #[gpui::test]
    fn an_agent_ended_by_force_leaves_no_mark(cx: &mut TestAppContext) {
        let here = tempfile::tempdir().unwrap();
        let (view, cx) = asks::setup_with(cx, here.path(), 2, None);
        // What pane 1's shell runs is its agent; pane 2's runs nothing, so it is the agent.
        asks::one_is_busy(&view, cx);
        let says = |key: Key, cx: &mut VisualTestContext| {
            for pane in [1, 2] {
                let info = info(Agent::Claude, key.status(), key);
                let info = PulseInfo { sid: Some("one".into()), ..info };
                let pane = cx.update(|_, cx| view.read(cx).panes[&pane].view.clone());
                cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(info, cx)));
            }
            asks::some_looks(cx);
        };
        let shows = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.agent_of(pane, cx).map(|def| def.id), ws.pane_state(pane, cx))
            })
        };
        let claude = Some("claude");
        says(Key::Thinking, cx);
        assert_eq!(shows(1, cx), (claude, Some(AgentState::Working)));
        says(Key::Idle, cx);
        assert_eq!(shows(1, cx), (claude, None), "the next session begins");
        says(Key::Input, cx);
        let asks_user = (claude, Some(AgentState::NeedsYou));
        assert_eq!(shows(1, cx), asks_user);
        assert_eq!(shows(2, cx), asks_user);
        let just_ended =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).just_ended(1, cx));
        assert!(!just_ended(cx), "it runs");
        let shell = cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).pid()).unwrap();
        end_what_runs_in(shell);
        let ended = (0..500).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            asks::busy(&view, 1, cx) == Some(false)
        });
        assert!(ended, "it runs on");
        assert!(just_ended(cx), "a countdown need not wait for the next look");
        asks::some_looks(cx);
        assert_eq!(shows(1, cx), (None, None));
        let one = Thread::new(Agent::Claude, "one");
        let had = cx.update(|_, cx| {
            let agent = &view.read(cx).panes[&1].agent;
            (agent.remembered.clone(), agent.waits.clone())
        });
        assert_eq!(had, (None, one), "it is in none, and goes on with that one");
        assert_eq!(shows(2, cx), asks_user, "its shell is the agent");
        // What a kept terminal says as the app is back is from before: nothing runs there now. What
        // it says from then on is news.
        let kept = cx.update(|_, cx| view.read(cx).panes[&2].view.clone());
        cx.update(|_, cx| kept.update(cx, |pane, _| pane.pretend_ran_on()));
        asks::some_looks(cx);
        assert_eq!(shows(2, cx), (None, None), "it ended while the app was closed");
        says(Key::Input, cx);
        assert_eq!(shows(2, cx), asks_user);
        for pane in [1, 2] {
            let close = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                ws.close_pane(pane, window, cx)
            };
            cx.update(|window, cx| view.update(cx, |ws, cx| close(ws, window, cx)));
        }
    }

    /// WHEN an agent is gone without a word, also on a start so slow that it never spoke, THEN the
    /// next start of its pane goes on with the conversation; WHEN it said that its session is over,
    /// through its hook or, where that had no time left, as any program does (OSC 7501), THEN the pane
    /// starts with a shell alone.
    #[gpui::test]
    fn only_an_agent_that_was_quit_does_not_come_back(cx: &mut TestAppContext) {
        let (view, cx, two) = failover::setup(cx);
        let says = |key: Key, cx: &mut VisualTestContext| {
            let sid = Some(failover::SID.to_owned());
            let info = PulseInfo { sid, ..info(Agent::OpenCode, key.status(), key) };
            let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
            cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(info, cx)));
            cx.run_until_parked();
            pane
        };
        let gone = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let p = ws.panes.get_mut(&1).unwrap();
                    p.agent.seen = true;
                    let started = p.started;
                    ws.agent_ended(1, started, cx);
                })
            });
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).session_state().0.to_string().contains(failover::SID))
        };
        let restart = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.restart_ended(1, false, window, cx));
            });
            failover::until(cx, "the pane's start", |cx| failover::runs(&view, 1, cx));
            two.starts.lock().unwrap().pop().unwrap().lines
        };
        let resumes = [format!("opencode --session {}", failover::SID)];
        says(Key::Done, cx);
        assert!(gone(cx), "the next start of the app has it too");
        assert_eq!(restart(cx), resumes);
        assert!(gone(cx), "it said nothing yet, as something else still started there");
        assert_eq!(restart(cx), resumes);

        says(Key::Done, cx);
        says(Key::Idle, cx);
        assert!(!gone(cx), "/exit");
        assert_eq!(restart(cx), [""; 0]);

        let pane = says(Key::Done, cx);
        cx.update(|_, cx| pane.update(cx, |pane, cx| pane.hear("state=clear", "", cx)));
        assert!(!gone(cx), "its hook had no time left");
        assert_eq!(restart(cx), [""; 0]);

        // Its hook's word comes only after its end was seen.
        says(Key::Done, cx);
        assert!(gone(cx));
        says(Key::Idle, cx);
        assert_eq!(restart(cx), [""; 0]);
    }

    /// WHEN a shell starts slowly, so that for a moment none of its programs runs, THEN its pane stays
    /// the agent's; WHEN none runs at the next look either THEN not.
    #[gpui::test]
    fn a_pause_in_a_slow_start_is_not_the_agents_end(cx: &mut TestAppContext) {
        let (view, cx, _two) = failover::setup(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let p = ws.panes.get_mut(&1).unwrap();
                p.agent.seen = true;
                p.view.update(cx, |view, _| view.pretend_empty());
                ws.watch_end(1, cx);
            })
        });
        let mut look = || {
            cx.executor().advance_clock(super::super::conversation::STILL_THERE);
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).agent_of(1, cx).map(|def| def.id))
        };
        assert_eq!((look(), look()), (Some("claude"), None));
    }

    /// WHEN the conversation that waits in a pane goes on in another one THEN the first does not
    /// begin with it too.
    #[gpui::test]
    fn a_conversation_goes_on_in_one_pane_only(cx: &mut TestAppContext) {
        let (view, cx, _two) = failover::setup(cx);
        let waits = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.agent_over(1, cx);
                let before = ws.panes[&1].agent.waits.clone();
                ws.set_conversation(2, before.clone(), None, cx);
                (before.is_some(), ws.panes[&1].agent.waits.clone())
            })
        });
        assert_eq!(waits, (true, None));
    }

    /// WHEN the Codex of a pane on a server ends THEN the pane is a shell's again, and Shift+Enter is
    /// Enter there: at Codex's own word, and where tmux keeps that back at its title's.
    #[gpui::test]
    fn a_codex_that_ended_on_a_server_leaves_no_mark(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        let config = serde_json::json!({"settings": {"pulse": {"enabled": true}}});
        let config = serde_json::from_value(config).unwrap();
        cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings::from_config(&config)));
        let launch = PaneLaunch {
            ssh: Some(serde_json::json!({"profileId": "nas"})),
            ssh_folder: Some("/srv/shop".into()),
            start_command: Some("codex".into()),
            ..PaneLaunch::default()
        };
        // What came of the pane once it heard each report and title in turn.
        let after = |hears: &[(&str, &str)], cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let (mut shell, runs) = crate::pane::Shell::silent("");
                    std::mem::forget(runs);
                    shell.ssh_label = Some("nas".into());
                    ws.new_pane(1, shell, launch.clone(), window, cx);
                    ws.activate(1, window, cx);
                });
            });
            for (report, title) in hears {
                cx.update(|_, cx| {
                    let pane = view.read(cx).panes[&1].view.clone();
                    pane.update(cx, |pane, cx| pane.hear(report, title, cx));
                });
                cx.run_until_parked();
            }
            cx.simulate_keystrokes("shift-enter");
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let agent = ws.agent_of(1, cx).map(|def| def.id);
                (agent, ws.pane_state(1, cx), ws.panes[&1].view.read(cx).take_sent())
            })
        };
        let codex = Some("codex");
        let shell = |state| (None, state, "\r".to_owned());
        assert_eq!(after(&[], cx), (codex, None, "\x1b\r".into()), "it starts");
        let direct = [("state=idle:app=codex", "shop"), ("state=clear", "shop")];
        assert_eq!(after(&direct, cx), shell(None));
        // Under tmux: nothing but titles.
        let turn = [("", "shop"), ("", "\u{2819} shop"), ("", "shop")];
        assert_eq!(after(&turn, cx), (codex, None, "\x1b\r".into()), "at rest");
        assert_eq!(after(&[turn[0], ("", "")], cx), shell(None), "no turn");
        let quit = [&turn[..], &[("", "")]].concat();
        assert_eq!(after(&quit, cx), shell(None));
        let back = [&turn[..], &[("", "me@nas: /srv/shop")]].concat();
        assert_eq!(after(&back, cx), shell(None), "the shell's title came at once");
    }

    /// Ends what process `shell` started, as Task Manager or a crash does.
    fn end_what_runs_in(shell: u32) {
        let mut end =
            std::process::Command::new(if cfg!(windows) { "powershell" } else { "pkill" });
        let line = format!(
            "Get-CimInstance Win32_Process -Filter 'ParentProcessId={shell}' | \
             ForEach-Object {{ Stop-Process -Force -Id $_.ProcessId }}"
        );
        match cfg!(windows) {
            true => end.args(["-NoProfile", "-Command", &line]),
            false => end.args(["-KILL", "-P", &shell.to_string()]),
        };
        assert!(end.output().unwrap().status.success());
    }
}
