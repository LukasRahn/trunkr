//! A line typed into a pane's agent, for whoever sends one (a memory note, a prompt, a hand-off, an
//! agent's message): typed at the agent's own prompt, queued while it works (`sendToAgent`), and a
//! brief for a pane just opened, typed in once its agent reports ready (`task-brief.ts`).

use std::time::Duration;

use gpui::{App, AsyncWindowContext, Context, Window, WindowHandle};
use manifold_core::layout::{self, PaneId};
use manifold_pulse::send::{Route, SUBMIT_GAP_MS, agent_line, agent_route};
use manifold_pulse::{Key, queue};
use manifold_ui::{mono_ms, toast};

use super::Workspace;

const NO_AGENT: &str = "Not sent: no agent";
/// Pulse says Claude waits at its prompt, but its composer is not on the pane's screen.
const NO_PROMPT: &str = "Not sent: Claude's prompt is not on screen";
/// The agent moved on before the line could be submitted: the text waits in its input.
const NOT_SUBMITTED: &str = "Not submitted: it's in the agent's input";

/// A pane with a live agent, as a menu lists it.
pub(super) struct AgentPane {
    pub pane: PaneId,
    pub name: String,
    pub tab: String,
    /// A line would reach it now: not one on another machine, nor another agent than Claude Code.
    pub can_send: bool,
}

/// How often a waiting brief looks at its pane, and how long it waits for the agent: Claude Code
/// asks whether to trust the new folder first, so minutes (`BRIEF_TICK_MS`, `BRIEF_WAIT_MS`).
const BRIEF_TICK: Duration = Duration::from_secs(1);
const BRIEF_WAIT_MS: u64 = 10 * 60_000;

/// A line waiting for the agent of a new pane to come up. Kept nowhere else: one that is never
/// handed over is gone.
pub(super) struct Brief {
    pane: PaneId,
    /// Whose it is, in the toasts of what goes wrong.
    name: String,
    pub(super) line: String,
    /// The toast once it went.
    done: String,
    since: u64,
    /// The pane sat at its prompt on the previous look: the line goes out on the look after, so
    /// the agent's input has a moment to come up behind its own report.
    seen_ready: bool,
}

impl Workspace {
    /// How a line to `pane` would travel now (`agentRoute`); `None` with nobody to read it, and
    /// for a pane that runs on another machine (`collectTaskPanes` leaves SSH panes out).
    pub(super) fn send_route(&self, pane: PaneId, cx: &App) -> Option<Route> {
        self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        agent_route(self.pulse_of(pane, cx).as_ref())
    }

    /// `line` into `pane`'s prompt queue, which Claude Code's Stop hook delivers.
    pub(super) fn queue_line(&self, pane: PaneId, line: &str) -> Sent {
        let Some(root) = self.launcher.queue_root() else { return Sent::NoAgent };
        match queue::enqueue(&root, &layout::leaf_id(pane), line) {
            Ok(entry) => Sent::Queued(entry),
            // The system's words may not be English: they go to the log.
            Err(e) => {
                log::warn!("a line for the agent was not queued: {e}");
                Sent::NotQueued
            }
        }
    }

    /// Every pane with a live agent, tab by tab: "Send to pane…" in the Memory panel.
    pub(super) fn agent_panes(&self, cx: &App) -> Vec<AgentPane> {
        let mut agents = Vec::new();
        for index in 0..self.tabs.count() {
            for pane in self.panes_in_tab(index) {
                if manifold_pulse::display::is_agent(self.pulse_of(pane, cx).as_ref()) {
                    agents.push(AgentPane {
                        pane,
                        name: self.pane_label(pane).to_string(),
                        tab: self.tabs.title(index).to_owned(),
                        can_send: self.send_route(pane, cx).is_some(),
                    });
                }
            }
        }
        agents
    }

    /// `line` for `pane`'s agent, typed in once it sits at its own prompt. `name` says whose in
    /// the toasts of what goes wrong; `done` is the toast when it went.
    pub(super) fn arm_brief(
        &mut self,
        pane: PaneId,
        name: String,
        line: String,
        done: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let idle = self.briefs.is_empty();
        let brief = Brief { pane, name, line, done, since: mono_ms(), seen_ready: false };
        self.briefs.push(brief);
        if idle {
            self.look_at_briefs(window, cx);
        }
    }

    /// Whether pane `pane`'s brief is still to be typed into it once its agent is ready.
    pub(super) fn brief_pending(&self, pane: PaneId) -> bool {
        self.briefs.iter().any(|b| b.pane == pane)
    }

    /// Looks at the waiting briefs every [`BRIEF_TICK`] until none waits.
    fn look_at_briefs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(BRIEF_TICK).await;
                match this.update_in(cx, |ws, window, cx| ws.look_briefs(window, cx)) {
                    Ok(true) => {}
                    // No window for a moment (see `start_wait_sweep`): the next tick looks.
                    Err(_) if this.upgrade().is_some() => {}
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// One look (`TaskBriefs.look`): a pane whose agent sat at its own prompt on two looks in a
    /// row gets its brief; one that waited too long is given up, and said so. A closed pane has
    /// nobody left to take it. Whether any still waits.
    fn look_briefs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let now = mono_ms();
        let mut due = Vec::new();
        for mut brief in std::mem::take(&mut self.briefs) {
            if !self.panes.contains_key(&brief.pane) {
                continue;
            }
            if now.saturating_sub(brief.since) >= BRIEF_WAIT_MS {
                let name = &brief.name;
                let text = format!(
                    "No Claude prompt seen in \u{201c}{name}\u{201d}, so its task was not sent."
                );
                self.notice("Task", text, cx);
                continue;
            }
            let pulse = self.pulse_of(brief.pane, cx);
            let ready = pulse.as_ref().is_some_and(|p| p.key == Some(Key::Ready))
                && self.at_claudes_prompt(brief.pane, cx);
            if ready && brief.seen_ready {
                due.push(brief);
            } else {
                brief.seen_ready = ready;
                self.briefs.push(brief);
            }
        }
        for brief in due {
            self.hand_over(brief, window, cx);
        }
        !self.briefs.is_empty()
    }

    /// Whether `pane`'s Claude sits at its prompt (Pulse) and the screen shows its composer: a
    /// Pulse line alone is output any program can print (#510).
    fn at_claudes_prompt(&self, pane: PaneId, cx: &App) -> bool {
        agent_route(self.pulse_of(pane, cx).as_ref()) == Some(Route::Type)
            && self.panes.get(&pane).is_some_and(|p| p.view.read(cx).shows_claude_composer())
    }

    /// Types the brief into its pane's agent, and Enter on its own a moment later, only if that
    /// agent still sits at its prompt then (`sendToAgent`): one large write would be read as a
    /// paste, and an Enter must never answer a question that came up in between.
    fn hand_over(&mut self, brief: Brief, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.panes.get(&brief.pane) else { return };
        pane.view.read(cx).type_text(&brief.line);
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
            let _ = this.update_in(cx, |ws, window, cx| {
                let at_prompt = ws.at_claudes_prompt(brief.pane, cx);
                let name = &brief.name;
                match ws.panes.get(&brief.pane).filter(|_| at_prompt) {
                    Some(pane) => {
                        pane.view.read(cx).type_text("\r");
                        toast(window, cx, brief.done.clone());
                    }
                    // Long after the hand-off, with no click before it: it stays (#394).
                    None => ws.notice(
                        "Task",
                        format!(
                            "The prompt of \u{201c}{name}\u{201d} was not sent: The agent moved \
                             on before the line could be submitted. The text is in its input."
                        ),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }
}

/// How a line went to an agent ([`send_line`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Sent {
    /// Its queue entry's file name.
    Queued(String),
    Typed,
    NoAgent,
    /// Pulse says the agent sits at its prompt, but the screen shows no Claude composer.
    NoPrompt,
    NotQueued,
    /// The agent moved on before the Enter: the text waits in its input.
    NotSubmitted,
}

impl Sent {
    /// How it went, in the toast's words.
    pub(super) fn words(&self) -> &'static str {
        match self {
            Sent::Queued(_) => "Queued for the agent",
            Sent::Typed => "Sent to the agent",
            Sent::NoAgent => NO_AGENT,
            Sent::NoPrompt => NO_PROMPT,
            Sent::NotQueued => "Not sent",
            Sent::NotSubmitted => NOT_SUBMITTED,
        }
    }

    /// Its words, `Err` unless it reached the agent or its queue: a refusal's toast.
    pub(super) fn said(&self) -> Result<&'static str, &'static str> {
        match self {
            Sent::Queued(_) | Sent::Typed => Ok(self.words()),
            _ => Err(self.words()),
        }
    }
}

/// `text` to the agent in `pane`, and how it went in the toast's words: `Err` for a refusal.
pub(super) async fn send_text(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    text: &str,
    cx: &mut AsyncWindowContext,
) -> Result<&'static str, &'static str> {
    let Some(line) = agent_line(text) else { return Err("Not sent: Nothing to send") };
    send_line(main, pane, &line, false, cx).await.said()
}

/// One line ([`agent_line`]) to the agent in `pane` (`sendToAgent`): typed only while it sits at
/// its own prompt, with the Enter on its own a moment later and only if it still sits there;
/// through its prompt queue otherwise.
pub(super) async fn send_line(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    line: &str,
    echoed: bool,
    cx: &mut AsyncWindowContext,
) -> Sent {
    let route = main.update(cx, |ws, _, cx| ws.send_route(pane, cx)).ok().flatten();
    match route {
        None => Sent::NoAgent,
        Some(Route::Queue) => {
            main.update(cx, |ws, _, _| ws.queue_line(pane, line)).unwrap_or(Sent::NoAgent)
        }
        Some(Route::Type) => {
            // Only where the screen shows Claude's composer too: a Pulse line is output, which any
            // program in the pane can print (#510).
            let typed = main.update(cx, |ws, _, cx| {
                let view = ws.panes.get(&pane)?.view.read(cx);
                let shown = view.shows_claude_composer();
                if shown {
                    view.type_text(line);
                }
                Some(shown)
            });
            match typed {
                Ok(Some(true)) => {}
                Ok(Some(false)) => return Sent::NoPrompt,
                _ => return Sent::NoAgent,
            }
            press_enter(main, pane, echoed.then_some(line), cx).await
        }
    }
}

/// The Enter after text in the agent's input: on its own a moment later, and only if the agent
/// still sits at its prompt. With `echo` (a line an agent wrote, #761) only once Claude's prompt
/// row shows it: a frame a dead Claude left over its shell would take the line as a command.
pub(super) async fn press_enter(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    echo: Option<&str>,
    cx: &mut AsyncWindowContext,
) -> Sent {
    let typed = manifold_core::clock::epoch_now_ms();
    cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
    // An Enter only ever goes to an agent at its own prompt, at the moment of the Enter, and not
    // when the user typed there meanwhile: it would send their half-typed words too (#761).
    let sent = main.update(cx, |ws, _, cx| {
        let user = ws.typed_at.get(&pane).is_some_and(|at| *at >= typed);
        let still = !user && ws.send_route(pane, cx) == Some(Route::Type);
        let view = ws.panes.get(&pane).map(|p| p.view.read(cx));
        let echoed =
            |v: &crate::pane::TerminalView| echo.is_none_or(|line| v.composer_echoes(line));
        let ready = view.filter(|v| still && v.shows_claude_composer() && echoed(v));
        if let Some(view) = ready {
            view.type_text("\r");
        }
        ready.is_some()
    });
    if sent.unwrap_or(false) { Sent::Typed } else { Sent::NotSubmitted }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use manifold_pulse::{PulseInfo, Status};

    /// #510: a hand-off's brief is typed only once the screen shows Claude's composer too: a shell
    /// that printed Pulse's "ready" gets nothing typed.
    #[gpui::test]
    fn a_brief_waits_for_claudes_composer(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        // Even a terminal that runs nothing has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                manifold_core::palette::ThemeId::default(),
            ));
            view.update(cx, |ws, cx| {
                let launch = manifold_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
            })
        });
        // Its shell's end marks it exited (#419): before the status below, not over it.
        super::super::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let ready =
                    PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..Default::default() };
                ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(ready, cx));
                let (line, done) = ("fix it".to_owned(), "Sent".to_owned());
                let name = "Fixer".to_owned();
                let since = mono_ms();
                ws.briefs.push(Brief { pane: 1, name, line, done, since, seen_ready: false });
            })
        });
        let look = |screen: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let shown = format!("\x1b[2J\x1b[H{screen}");
                    ws.panes[&1].view.read(cx).feed_output(shown.as_bytes());
                    // Ready on two looks in a row: the brief goes.
                    ws.look_briefs(window, cx);
                    ws.look_briefs(window, cx);
                })
            });
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(SUBMIT_GAP_MS));
            cx.run_until_parked();
            cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent())
        };
        assert_eq!(look("user@box:~$ ", cx), "", "typed into a shell");
        cx.update(|_, cx| assert_eq!(view.read(cx).briefs.len(), 1, "the brief still waits"));
        let rule = "─".repeat(30);
        let claude = format!("\u{25cf} ok\r\n\r\n{rule}\r\n\u{276f} \r\n{rule}");
        assert_eq!(look(&claude, cx), "fix it\r");
        cx.update(|_, cx| assert!(view.read(cx).briefs.is_empty()));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }
}
