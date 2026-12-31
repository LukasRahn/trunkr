//! Which running agents lack a change of the Library, and the restart of those that rest. An agent
//! loads its servers, skills and plugins as it starts, so one that runs has what there was then:
//! that is kept with its pane at the first change it misses, and says later whether what there is
//! by now differs for it.

use gpui::{App, Context, Div, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::PaneId;
use trunkr_core::library_items::{Installed, Kind};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::{Run, Server};
use trunkr_core::mcp_targets::{Way, way};
use trunkr_pulse::Status;
use trunkr_pulse::state::AgentState;
use trunkr_ui::{Button, IconButton, IconKind, Size, cut_text, hsla, info_tip};

use super::{LibraryPage, tagged};
use crate::agent_files::{self, Seen};
use crate::config::setting;
use crate::library_items as lib;
use crate::mcp_library as app;
use crate::shared_skills::READERS;
use crate::workspace::Workspace;
use crate::workspace::failover::Say;

/// All there is to load, as the config has it at one moment.
#[derive(Clone, PartialEq)]
pub(super) struct Stock {
    servers: Vec<Server>,
    /// The skills and the plugins.
    items: Vec<Installed>,
    /// Trunkr's own tools are on.
    tools: bool,
    /// The files of the agents that read their servers from one of their own.
    pub(super) files: Vec<Seen>,
}

/// What of it one agent loads in one project as it starts.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workspace) struct Loads {
    /// Each with what it runs, and whether it is signed in to here.
    servers: Vec<(String, Run, bool)>,
    items: Vec<(Kind, String, String, Option<String>)>,
    tools: bool,
    /// Its own file has that, where it reads one.
    written: bool,
}

impl Stock {
    pub(super) fn now(cx: &App) -> Stock {
        let items = [Kind::Skill, Kind::Plugin].into_iter();
        let servers = app::servers(cx);
        Stock {
            files: agent_files::look(cx, &servers),
            servers,
            items: items.flat_map(|kind| lib::installed(cx, kind)).collect(),
            tools: setting(cx, "agentTools", true),
        }
    }

    /// What `agent` loads in the project of all the entries `project`; `None`: nothing of the
    /// Library reaches it.
    fn loads(&self, agent: &str, project: &[String]) -> Option<Loads> {
        let own = matches!(way(agent)?, Way::File(_));
        let file = self.files.iter().find(|file| file.agent == agent);
        let gets = |scope: &Scope| scope.for_agent(agent) && scope.in_project(project);
        // Only what the helper stands for is written into a file, and not under a name the agent has
        // already.
        let reaches = |s: &Server| {
            !own || s.has_launcher() && !file.is_some_and(|file| file.has_another(&s.id))
        };
        let servers = self.servers.iter().filter(|s| s.on && gets(&s.scope) && reaches(s));
        let items = self.items.iter().filter_map(|i| match &i.shared {
            _ if agent == "claude" => {
                gets(&i.scope).then(|| (i.kind, i.id.clone(), i.sha.clone(), i.manifest.clone()))
            }
            // The copy of a skill in the folder these read, in every project.
            Some(copy) if READERS.contains(&agent) => {
                Some((i.kind, i.id.clone(), copy.clone(), None))
            }
            _ => None,
        });
        Some(Loads {
            servers: servers.map(|s| (s.id.clone(), s.run.clone(), s.signed_in)).collect(),
            items: items.collect(),
            tools: self.tools,
            written: !own || file.is_some_and(Seen::current),
        })
    }
}

impl LibraryPage {
    /// The Library, or an agent's own file, may have changed: the agents that run now had what
    /// there was before.
    pub(super) fn follow_stock(&mut self, cx: &mut Context<Self>) {
        let now = Stock::now(cx);
        if now == self.stock {
            return;
        }
        let was = std::mem::replace(&mut self.stock, now);
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |ws, cx| ws.keep_loads(&was, cx));
        }
        cx.notify();
    }

    /// Asks to restart the agents that lack a change, with a button for those of them that rest; ✕
    /// puts it away.
    pub(super) fn render_restart(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let workspace = self.workspace.upgrade()?;
        let ws = workspace.read(cx);
        let lacking = ws.lacking(&self.stock, cx);
        if lacking.is_empty() {
            return None;
        }
        let idle = lacking.iter().filter(|&&pane| ws.can_restart(pane, cx)).count();
        let close = IconButton::close("library-restart-close", IconKind::Nav);
        let close = close.on_press(cx.listener(|page, _, _, cx| {
            let _ = page.workspace.update(cx, |ws, _| ws.forget_loads());
            cx.notify();
        }));
        let restart = (idle > 0).then(|| {
            let label = match idle {
                1 => "Restart 1 idle agent".to_owned(),
                n => format!("Restart {n} idle agents"),
            };
            let restart = Button::new("library-restart-idle", label).size(Size::Compact);
            let press = cx.listener(|page, _, window, cx| page.restart_idle(window, cx));
            tagged("library-restart-idle", restart.on_press(press))
        });
        let text = cut_text("library-restart-text", "Restart running agents to load the change");
        let bar = div()
            .debug_selector(|| "library-restart".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(36.0))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_XS))
            .bg(hsla(t.bg_active))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .text_size(px(tokens::UI_FONT_SM))
            .child(text)
            .child(info_tip("library-restart-tip", RESTART_TIP))
            .child(div().flex_1())
            .children(restart)
            .child(tagged("library-restart-close", close));
        Some(bar)
    }

    fn restart_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stock = self.stock.clone();
        let _ = self.workspace.update(cx, |ws, cx| {
            let mut panes = ws.lacking(&stock, cx);
            panes.retain(|&pane| ws.can_restart(pane, cx));
            for pane in panes {
                let account = ws.panes.get(&pane).and_then(|p| p.launch.account.clone());
                ws.move_pane(pane, account, Say::Nothing, window, cx);
            }
        });
        cx.notify();
    }
}

const RESTART_TIP: &str = "Agents load their MCP servers, skills and plugins when they start. A \
                           restarted one goes on with its conversation. Working agents and \
                           terminals are left alone.";

impl Workspace {
    /// The panes whose agent runs and is one the Library reaches, each with what it would load of
    /// `stock` if it started now. An agent on a server gets nothing of this device.
    fn loaders(&self, stock: &Stock, cx: &App) -> Vec<(PaneId, &'static str, Loads)> {
        let local = self.panes.iter().filter(|(_, p)| p.launch.ssh.is_none());
        let mut found: Vec<_> = local
            .filter_map(|(&pane, _)| {
                let agent = self.agent_of(pane, cx).filter(|_| self.runs_agent(pane, cx))?.id;
                let project = self.workspace_launch(pane, cx).project;
                Some((pane, agent, stock.loads(agent, &project)?))
            })
            .collect();
        found.sort_by_key(|(pane, ..)| *pane);
        found
    }

    /// The Library was `was` until now: an agent that runs and has not missed a change before has
    /// that.
    fn keep_loads(&mut self, was: &Stock, cx: &App) {
        for (pane, _, loads) in self.loaders(was, cx) {
            if let Some(p) = self.panes.get_mut(&pane) {
                p.agent.had.get_or_insert(loads);
            }
        }
    }

    /// The panes whose agent has something else of the Library than it would load of `stock` now.
    /// One whose own file is not up to date is none of them: a restart would change nothing.
    fn lacking(&self, stock: &Stock, cx: &App) -> Vec<PaneId> {
        let differs = |(pane, _, now): &(PaneId, &str, Loads)| {
            let had = self.panes.get(pane).and_then(|p| p.agent.had.as_ref());
            now.written && had.is_some_and(|had| had != now)
        };
        self.loaders(stock, cx).into_iter().filter(differs).map(|(pane, ..)| pane).collect()
    }

    /// The user put the notice away: the next change is told anew.
    fn forget_loads(&mut self) {
        for p in self.panes.values_mut() {
            p.agent.had = None;
        }
    }

    /// Whether pane `pane`'s agent can start again and lose nothing: it rests, is in a conversation
    /// it can go on with, and none of the user's words wait in its prompt.
    pub(in crate::workspace) fn can_restart(&self, pane: PaneId, cx: &App) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        let view = p.view.read(cx);
        let Some(agent) = self.agent_of(pane, cx) else { return false };
        let goes_on = p.agent.remembered.as_ref().map(|t| t.agent.name());
        let rests = view.pulse().is_some_and(|info| {
            let done = matches!(info.status, Status::Idle | Status::Done);
            done && info.sub.is_none_or(|n| n <= 0.0)
        });
        let free = matches!(self.pane_state(pane, cx), None | Some(AgentState::Done));
        let elsewhere = p.limit.is_met() || self.failover.contains_key(&pane);
        goes_on == Some(agent.id) && rests && free && !elsewhere && !view.holds_words(agent)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use trunkr_pulse::{Agent, PulseInfo};

    use super::*;
    use crate::agent_files::Holds;
    use crate::workspace::failover::tests::{SID, news, runs, setup, until, write};

    fn time() -> Server {
        Server {
            id: "time".into(),
            name: "Time".into(),
            run: Run::Url { url: "https://mcp.example.com/mcp".into(), secrets: Vec::new() },
            on: true,
            catalog: None,
            at: None,
            scope: Scope::default(),
            signed_in: false,
        }
    }

    /// The restart ends an idle agent alone and goes on with its conversation in its place, under
    /// its account; the user stays where they are. A working one, one with words in its prompt and
    /// one that reports no conversation are left alone.
    #[gpui::test]
    fn only_idle_agents_restart_and_go_on_with_their_conversation(cx: &mut TestAppContext) {
        let (view, cx, two) = setup(cx);
        write(&two.log(&view, None, cx), "{}\n");
        let status =
            |pane: PaneId, status: Status, sid: Option<&str>, cx: &mut gpui::VisualTestContext| {
                let info = PulseInfo { status, sid: sid.map(Into::into), ..PulseInfo::default() };
                cx.update(|_, cx| {
                    let view = view.read(cx).panes[&pane].view.clone();
                    view.update(cx, |view, cx| view.set_status(info, cx));
                });
                cx.run_until_parked();
            };
        status(2, Status::Working, Some("0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92"), cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_library(None, window, cx)));
        cx.run_until_parked();
        let page = cx.update(|_, cx| view.read(cx).library.clone().unwrap());
        cx.update(|_, cx| app::add(cx, time()));
        cx.run_until_parked();
        let lacking = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let panes = ws.lacking(&page.read(cx).stock, cx);
                panes.into_iter().map(|p| (p, ws.can_restart(p, cx))).collect::<Vec<_>>()
            })
        };
        assert_eq!(lacking(cx), [(1, true), (2, false)]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            ws.panes[&1].view.read(cx).set_draft(true);
            assert!(!ws.can_restart(1, cx), "the user's words would go");
            ws.panes[&1].view.read(cx).set_draft(false);
        });
        let before = cx.update(|_, cx| view.read(cx).panes[&2].view.entity_id());
        cx.update(|window, cx| page.update(cx, |page, cx| page.restart_idle(window, cx)));
        until(cx, "the pane's start", |cx| runs(&view, 1, cx));
        let start = two.starts.lock().unwrap().pop().unwrap();
        assert_eq!((start.lines, start.profile), (vec![format!("claude --resume {SID}")], None));
        assert_eq!(start.cwd, two.work);
        assert!(two.starts.lock().unwrap().is_empty(), "a working agent was ended");
        assert_eq!(lacking(cx), [(2, false)]);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&2].view.entity_id(), before);
            assert_eq!(ws.hint_of(1).map(|(text, _)| text), Some("Restarted".into()));
            assert!(ws.on_library(), "the page went");
        });
        assert_eq!(news(&view, cx), []);
        // It is done by now, without a conversation the app can name: there is nothing to go on
        // with.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&2).unwrap().agent.remembered = None)
        });
        status(2, Status::Done, None, cx);
        assert_eq!(lacking(cx), [(2, false)]);
        // It ended, and one that starts there now has all of it.
        status(2, Status::Exited, None, cx);
        status(2, Status::Idle, Some("0b1e5a3b-2d4f-4a6e-9b8c-1f0e3d5a7b92"), cx);
        assert_eq!(lacking(cx), []);
    }

    /// Nobody said a word yet: the agent starts as it began, in its folder, though it was started
    /// by hand in a plain terminal.
    #[gpui::test]
    fn an_agent_nobody_talked_to_starts_anew(cx: &mut TestAppContext) {
        let (view, cx, two) = setup(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.move_pane(1, None, Say::Nothing, window, cx))
        });
        until(cx, "the pane's start", |cx| runs(&view, 1, cx));
        let start = two.starts.lock().unwrap().pop().unwrap();
        assert_eq!((start.lines, start.cwd), (vec!["claude".to_owned()], two.work.clone()));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&1].agent.remembered, None);
            assert_eq!(ws.agent_of(1, cx).map(|def| def.id), Some("claude"));
        });
        assert_eq!(news(&view, cx), []);
    }

    /// Codex reads its own file: a change reaches it only once that is written, and so does no
    /// server whose name it has already.
    #[test]
    fn codex_lacks_a_change_only_once_its_file_has_it() {
        let program = Run::Program {
            command: "uvx".into(),
            args: vec!["time".into()],
            env: Vec::new(),
            secrets: Vec::new(),
        };
        let stock = |servers: Vec<Server>, written: bool| {
            let taken = Vec::new();
            let file = Seen {
                agent: "codex",
                name: "Codex",
                shown: "~/.codex/config.toml".into(),
                allowed: true,
                wanted: true,
                holds: if written { Holds::All { taken } } else { Holds::Old { taken } },
            };
            Stock { servers, items: Vec::new(), tools: true, files: vec![file] }
        };
        let loads = |stock: &Stock, agent: &str| stock.loads(agent, &[]);
        let none = stock(Vec::new(), true);
        let added = vec![Server { run: program, ..time() }];
        let (old, new) = (stock(added.clone(), false), stock(added.clone(), true));
        assert_ne!(loads(&none, "codex"), loads(&new, "codex"));
        assert!(!loads(&old, "codex").unwrap().written && loads(&old, "claude").unwrap().written);
        let online = |url: &str| {
            let run = Run::Url { url: url.into(), secrets: Vec::new() };
            stock(vec![Server { run, ..time() }], true)
        };
        assert_ne!(loads(&none, "codex"), loads(&online("https://a.example/mcp"), "codex"));
        let old = online("https://a.example/sse");
        assert_eq!(loads(&none, "codex"), loads(&old, "codex"), "not written there");
        assert_ne!(loads(&none, "opencode"), loads(&old, "opencode"));
        assert_eq!(loads(&new, Agent::Program.name()), None);
        let mut its_own = stock(added, true);
        its_own.files[0].holds = Holds::All { taken: vec!["time".into()] };
        assert_eq!(loads(&none, "codex"), loads(&its_own, "codex"));
        its_own.files[0].allowed = false;
        assert!(!loads(&its_own, "codex").unwrap().written, "not before the user's yes");
    }
}
