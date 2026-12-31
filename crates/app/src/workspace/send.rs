//! A text into a pane's agent. [`Workspace::deliver`] is the way for every text a part of the app
//! puts there, one at work included: its prompt takes text then too. [`send_line`] types one line
//! for whoever waits for the outcome (a hand-off, an agent's message): at the agent's own prompt,
//! and it waits for the turn's end while the agent works. A brief for a pane just opened is typed in
//! once its agent reports ready.

use std::time::{Duration, Instant};

use gpui::{App, AsyncWindowContext, ClipboardItem, Context, Window, WindowHandle};
use trunkr_core::layout::{self, PaneId};
use trunkr_pulse::prompts::agent_text;
use trunkr_pulse::queue;
use trunkr_pulse::send::{Route, SUBMIT_GAP_MS, agent_route};
use trunkr_pulse::state::AgentState;
use trunkr_pulse::wait::wait_kind_of;
use trunkr_ui::{flash_refused, mono_ms};

use super::{Message, Workspace};
use crate::icons::PaneMark;

const NO_AGENT: &str = "Not sent: no agent";
/// Pulse says Claude waits at its prompt, but its composer is not on the pane's screen.
const NO_PROMPT: &str = "Not sent: Claude's prompt is not on screen";
/// The agent moved on before the line could be submitted: the text waits in its input.
const NOT_SUBMITTED: &str = "Not submitted: it's in the agent's input";

/// Text of ours never goes to a shell.
const NOT_RUNNING: &str = "No agent at its prompt";
/// It shows something that a paste could answer, or that takes none.
const TAKES_NONE: &str = "The agent does not take text now";

/// What [`Workspace::deliver`] does with a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Put {
    /// Into the agent's input, for the user's Enter.
    Insert,
    /// The same on a line of its own, under what waits there; behind it where a line break sends
    /// ([`Workspace::takes_breaks`]).
    Below,
    /// Sent, where the app can see that it reaches the agent's prompt; inserted elsewhere.
    Send,
}

/// Where a text went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Delivered {
    Inserted,
    /// Typed in; its Enter follows a moment later, and a flash says so if it could not.
    Sent,
}

/// A pane with a live agent, as a menu lists it.
pub(super) struct AgentPane {
    pub pane: PaneId,
    pub name: String,
    pub mark: PaneMark,
    pub tab: String,
    /// A line would reach it now: not one on another machine, nor another agent than Claude Code.
    pub can_send: bool,
}

/// How often a waiting brief looks at its pane, and how long it waits for the agent: Claude Code
/// asks whether to trust the new folder first, so minutes (`BRIEF_TICK_MS`, `BRIEF_WAIT_MS`).
const BRIEF_TICK: Duration = Duration::from_secs(1);
const BRIEF_WAIT_MS: u64 = 10 * 60_000;

/// A line waiting for the agent of a new pane to come up. Kept nowhere else: one that is never
/// handed over is gone, but for the copy its message offers of a line the user typed.
pub(super) struct Brief {
    pane: PaneId,
    /// Whose it is: the title of what is said about it.
    pub(super) name: String,
    pub(super) line: String,
    /// What is said once it went. `None`: the user typed the line, and sees it go.
    done: Option<String>,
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
        if self.chat_in(pane, cx).is_some() {
            return self.chat_takes(pane, cx).map(|free| match free {
                true => Route::Type,
                false => Route::Queue,
            });
        }
        agent_route(self.pulse_of(pane, cx).as_ref())
    }

    /// `text` into the prompt of the agent in `pane`: the only way a text of ours gets there. A
    /// quoted line of code, a page's text or a server's log must never reach a shell, so a pane
    /// without a running agent is refused, and only the characters of a plain text go through.
    ///
    /// An Enter goes to Claude Code alone, whose prompt can be told on the screen: [`Put::Send`]
    /// types the text at its composer and presses Enter, while it works too (it reads that at its
    /// next step), and leaves it without an Enter where the user's own words wait there. Any other
    /// agent gets it inserted, as one bracketed paste. None gets it while it needs the user, whose
    /// question the paste could answer.
    ///
    /// The text's first words are to be the app's or the user's own: `!` or `/` in front is a
    /// command to some agents.
    pub(super) fn deliver(
        &mut self,
        pane: PaneId,
        text: &str,
        put: Put,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Delivered, &'static str> {
        let Some(text) = agent_text(text) else { return Err("Nothing to send") };
        let running = self.panes.get(&pane).filter(|_| self.runs_agent(pane, cx));
        let Some(p) = running else { return Err(NOT_RUNNING) };
        if let Some(chat) = p.view.read(cx).chat().cloned() {
            let draft = p.view.read(cx).has_draft();
            return Ok(chat.update(cx, |chat, cx| match put {
                // It waits its turn there; the user's own words stay in the field.
                Put::Send if !draft => {
                    chat.tell(&text, cx);
                    Delivered::Sent
                }
                _ => {
                    chat.insert(&text, cx);
                    Delivered::Inserted
                }
            }));
        }
        let here = p.launch.ssh.is_none();
        let view = p.view.read(cx);
        if self.agent_gone(pane, cx) {
            return Err(NOT_RUNNING);
        }
        let sends = put == Put::Send && self.send_route(pane, cx).is_some();
        let asks = self.asks_user(pane, cx);
        if self.agent_of(pane, cx).is_some_and(|def| def.prompt_ready) {
            // A Pulse line is output any program can print: the screen must show the composer too
            // (#510).
            if !view.shows_claude_composer() {
                return Err(if asks { TAKES_NONE } else { NO_PROMPT });
            }
            if asks || !view.takes_whole(&text) {
                return Err(TAKES_NONE);
            }
        } else if asks || !here || !view.bracketed_paste() {
            // Over SSH nobody here can tell the agent from the shell it was started in.
            return Err(TAKES_NONE);
        }
        let draft = view.has_draft();
        if put == Put::Below {
            // Outside of a bracketed paste the line break is an Enter.
            if !view.bracketed_paste() {
                return Err(TAKES_NONE);
            }
            let gap = if self.takes_breaks(pane, cx) { '\n' } else { ' ' };
            view.paste_whole(&format!("{gap}{text}"));
            return Ok(Delivered::Inserted);
        }
        view.paste_whole(&text);
        // An Enter would send the user's words with it.
        let main = self.main_window.downcast::<Workspace>().filter(|_| sends && !draft);
        let Some(main) = main else { return Ok(Delivered::Inserted) };
        cx.spawn_in(window, async move |_, cx| {
            if let Err(why) = press_enter(main, pane, Enter::AtWorkToo, cx).await.said() {
                let _ = cx.update(|window, cx| flash_refused(window, cx, why));
            }
        })
        .detach();
        Ok(Delivered::Sent)
    }

    /// Whether a line break pasted alone into the agent in `pane` is one of its text and no Enter.
    /// On Windows a program that does not read the terminal's own sequences hears a paste as keys:
    /// there only of the agent whose prompt is known.
    pub(super) fn takes_breaks(&self, pane: PaneId, cx: &App) -> bool {
        let known = || self.agent_of(pane, cx).is_some_and(|def| def.prompt_ready);
        self.panes.get(&pane).is_some_and(|p| {
            let view = p.view.read(cx);
            view.chat().is_some() || view.bracketed_paste() && (!cfg!(windows) || known())
        })
    }

    /// [`Self::deliver`], sent where that can be, for the parts of the app around the panes. The answer
    /// is what the button says then.
    pub(crate) fn send_text(
        &mut self,
        pane: PaneId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<&'static str, &'static str> {
        self.deliver(pane, text, Put::Send, window, cx).map(|delivered| match delivered {
            Delivered::Inserted => "Inserted",
            Delivered::Sent => "Sent",
        })
    }

    /// Whether `pane`'s agent waits for the user's answer, which a text or an Enter could give.
    pub(super) fn asks_user(&self, pane: PaneId, cx: &App) -> bool {
        // One that waits since a restart rests at its prompt.
        let rests = self.waits_since_restart(pane).is_some();
        !rests && self.pane_state(pane, cx) == Some(AgentState::NeedsYou)
            || wait_kind_of(self.pulse_of(pane, cx).as_ref()).is_some()
    }

    /// Whether `pane`'s shell runs nothing any more: an agent that was killed leaves its last report
    /// behind, and its prompt on the screen, over the shell that would get the text. Asked now, not
    /// from memory.
    fn agent_gone(&self, pane: PaneId, cx: &App) -> bool {
        let here = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none());
        here.is_some_and(|p| p.view.read(cx).runs_program(Instant::now()) == Some(false))
    }

    /// `line` into `pane`'s prompt queue, which Claude Code's Stop hook delivers.
    fn queue_line(&self, pane: PaneId, line: &str) -> Sent {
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
                if self.runs_agent(pane, cx) {
                    agents.push(AgentPane {
                        pane,
                        name: self.pane_label(pane, cx).to_string(),
                        mark: self.pane_mark(pane, cx),
                        tab: self.tab_label(index, cx).to_string(),
                        can_send: self.send_route(pane, cx).is_some(),
                    });
                }
            }
        }
        agents
    }

    /// `line` for `pane`'s agent, typed in once it sits at its own prompt. `name` says whose
    /// in the message of what came of it; `done` is that message when it went, of a line that is
    /// not the user's own.
    pub(super) fn arm_brief(
        &mut self,
        pane: PaneId,
        name: String,
        line: String,
        done: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let idle = self.briefs.is_empty();
        let brief = Brief { pane, name, line, done, since: mono_ms(), seen_ready: false };
        self.briefs.push(brief);
        if idle {
            self.look_at_briefs(cx);
        }
    }

    /// Whether pane `pane`'s brief is still to be typed into it once its agent is ready.
    pub(super) fn brief_pending(&self, pane: PaneId) -> bool {
        self.briefs.iter().any(|b| b.pane == pane)
    }

    /// Looks at the waiting briefs every [`BRIEF_TICK`] until none waits.
    fn look_at_briefs(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BRIEF_TICK).await;
                let Ok(true) = this.update(cx, |ws, cx| ws.look_briefs(cx)) else { return };
            }
        })
        .detach();
    }

    /// One look (`TaskBriefs.look`): a pane whose agent sat at its own prompt on two looks in a
    /// row gets its brief; one that waited too long is given up, and said so. A closed pane has
    /// nobody left to take it. Whether any still waits.
    fn look_briefs(&mut self, cx: &mut Context<Self>) -> bool {
        let now = mono_ms();
        let mut due = Vec::new();
        for mut brief in std::mem::take(&mut self.briefs) {
            if !self.panes.contains_key(&brief.pane) {
                continue;
            }
            // An Enter would send the user's words with it: it goes once theirs went.
            let draft = self.panes[&brief.pane].view.read(cx).has_draft();
            if now.saturating_sub(brief.since) >= BRIEF_WAIT_MS {
                let why = match draft {
                    true => "Task not sent: your own text is in the prompt",
                    false => "Task not sent: no Claude prompt came up",
                };
                let said = Message::failed(brief.name, why);
                let said = said.pane(brief.pane);
                let line = ClipboardItem::new_string(brief.line);
                let said = match brief.done {
                    None => said.action("Copy it", move |_, _, cx| {
                        cx.write_to_clipboard(line.clone());
                    }),
                    Some(_) => said,
                };
                self.say(said, cx);
                continue;
            }
            let ready = !draft && self.at_claudes_prompt(brief.pane, cx);
            if ready && brief.seen_ready && !self.agent_gone(brief.pane, cx) {
                due.push(brief);
            } else {
                brief.seen_ready = ready;
                self.briefs.push(brief);
            }
        }
        for brief in due {
            self.hand_over(brief, cx);
        }
        !self.briefs.is_empty()
    }

    /// Whether `pane`'s Claude sits at its prompt (Pulse) and the screen shows its composer: a
    /// Pulse line alone is output any program can print (#510).
    fn at_claudes_prompt(&self, pane: PaneId, cx: &App) -> bool {
        if self.chat_in(pane, cx).is_some() {
            return self.chat_takes(pane, cx) == Some(true);
        }
        agent_route(self.pulse_of(pane, cx).as_ref()) == Some(Route::Type)
            && self.panes.get(&pane).is_some_and(|p| p.view.read(cx).shows_claude_composer())
    }

    /// Types the brief into its pane's agent, and Enter on its own a moment later, only if that
    /// agent still sits at its prompt then (`sendToAgent`): one large write would be read as a
    /// paste, and an Enter must never answer a question that came up in between, nor send what the
    /// user typed behind it.
    fn hand_over(&mut self, brief: Brief, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat_in(brief.pane, cx) {
            chat.update(cx, |chat, cx| chat.tell(&brief.line, cx));
            if let Some(done) = brief.done {
                self.say(Message::news(brief.name, done).pane(brief.pane), cx);
            }
            return;
        }
        let Some(pane) = self.panes.get(&brief.pane) else { return };
        let typed = trunkr_core::clock::epoch_now_ms();
        pane.view.read(cx).type_text(&brief.line);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
            let _ = this.update(cx, |ws, cx| {
                let user = ws.typed_at.get(&brief.pane).is_some_and(|at| *at >= typed);
                let free = !user && ws.at_claudes_prompt(brief.pane, cx);
                match ws.panes.get(&brief.pane).filter(|_| free) {
                    Some(pane) => {
                        pane.view.read(cx).type_text("\r");
                        if let Some(done) = brief.done {
                            ws.say(Message::news(brief.name, done).pane(brief.pane), cx);
                        }
                    }
                    // Long after the hand-off, with no click before it (#394).
                    None => {
                        let line = "Task not sent: the text is still in its input";
                        ws.say(Message::failed(&brief.name, line).pane(brief.pane), cx);
                    }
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
    /// How it went, in a few words.
    pub(super) fn words(&self) -> &'static str {
        match self {
            Sent::Queued(_) => "The agent gets it when it is done",
            Sent::Typed => "Sent to the agent",
            Sent::NoAgent => NO_AGENT,
            Sent::NoPrompt => NO_PROMPT,
            Sent::NotQueued => "Not sent",
            Sent::NotSubmitted => NOT_SUBMITTED,
        }
    }

    /// Its words, `Err` unless it reached the agent or waits for it.
    pub(super) fn said(&self) -> Result<&'static str, &'static str> {
        match self {
            Sent::Queued(_) | Sent::Typed => Ok(self.words()),
            _ => Err(self.words()),
        }
    }
}

/// One line ([`agent_line`]) to the agent in `pane` (`sendToAgent`): typed only while it sits at
/// its own prompt, with the Enter on its own a moment later and only if it still sits there;
/// through its prompt queue otherwise. Not what the user sends ([`Workspace::deliver`]).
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
            let told = main.update(cx, |ws, _, cx| {
                let chat = ws.chat_in(pane, cx)?;
                Some(chat.update(cx, |chat, cx| chat.tell(line, cx)))
            });
            match told {
                Ok(Some(true)) => return Sent::Typed,
                Ok(Some(false)) => return Sent::NoAgent,
                _ => {}
            }
            // Only where the screen shows Claude's composer too: a Pulse line is output, which any
            // program in the pane can print (#510).
            let typed = main.update(cx, |ws, _, cx| {
                let view = ws.panes.get(&pane).filter(|_| !ws.agent_gone(pane, cx))?.view.read(cx);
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
            let when = if echoed { Enter::Echoed(line) } else { Enter::AtPrompt };
            press_enter(main, pane, when, cx).await
        }
    }
}

/// When the Enter after a text of ours goes.
#[derive(Clone, Copy)]
enum Enter<'a> {
    /// The agent sits at its prompt.
    AtPrompt,
    /// And Claude's prompt row shows this line, which an agent wrote (#761): a frame a dead Claude
    /// left over its shell would take the line as a command.
    Echoed(&'a str),
    /// At its prompt or at work, whose prompt takes text of the user's then too.
    AtWorkToo,
}

/// The Enter after text in the agent's input: on its own a moment later, and only if the agent
/// still is as `when` says, and never while it waits for the user's answer.
async fn press_enter(
    main: WindowHandle<Workspace>,
    pane: PaneId,
    when: Enter<'_>,
    cx: &mut AsyncWindowContext,
) -> Sent {
    let typed = trunkr_core::clock::epoch_now_ms();
    cx.background_executor().timer(Duration::from_millis(SUBMIT_GAP_MS)).await;
    // An Enter only ever goes to an agent whose own prompt takes it, at the moment of the Enter,
    // and not when the user typed there meanwhile: it would send their half-typed words too (#761).
    let sent = main.update(cx, |ws, _, cx| {
        let user = ws.typed_at.get(&pane).is_some_and(|at| *at >= typed);
        let takes = match ws.send_route(pane, cx) {
            Some(Route::Type) => true,
            Some(Route::Queue) => matches!(when, Enter::AtWorkToo) && !ws.asks_user(pane, cx),
            None => false,
        };
        let still = !user && takes;
        let view = ws.panes.get(&pane).map(|p| p.view.read(cx));
        let echoed = |v: &crate::pane::TerminalView| match when {
            Enter::Echoed(line) => v.composer_echoes(line),
            _ => true,
        };
        let ready = view.filter(|v| still && v.shows_claude_composer() && echoed(v));
        if let Some(view) = ready {
            view.type_text("\r");
        }
        ready.is_some()
    });
    if sent.unwrap_or(false) { Sent::Typed } else { Sent::NotSubmitted }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_pulse::{Agent, Key, PulseInfo, Status};

    pub(in crate::workspace) const CLAUDE: &str = "\x1b[2J\x1b[H\u{25cf} ok\r\n\r\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\r\n\u{276f} \r\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}";

    /// A text of ours into pane 1, which shows `screen` and reported `info`; what came back, and
    /// what its program got, before and after the Enter's gap.
    fn delivered(
        view: &gpui::Entity<Workspace>,
        (screen, info): (&str, PulseInfo),
        (text, put): (&str, Put),
        cx: &mut VisualTestContext,
    ) -> (Result<Delivered, &'static str>, String) {
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| {
                pane.feed_output(b"\x1b[?2004l");
                pane.feed_output(screen.as_bytes());
                pane.set_status(info, cx);
                pane.take_sent();
            });
        });
        cx.run_until_parked();
        let said =
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.deliver(1, text, put, window, cx)));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(SUBMIT_GAP_MS));
        cx.run_until_parked();
        let sent = cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).take_sent());
        (said, sent)
    }

    pub(in crate::workspace) fn setup(
        cx: &mut TestAppContext,
    ) -> (gpui::Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = crate::workspace::saved::tests::setup(cx, false);
        // Even a terminal that runs nothing has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            view.update(cx, |ws, cx| {
                let launch = trunkr_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
            })
        });
        // Its shell's end marks it exited (#419): before a test's status, not over it.
        super::super::ssh_exit::wait_until_ended(&view, cx);
        (view, cx)
    }

    pub(in crate::workspace) fn reports(agent: Agent, status: Status, key: Key) -> PulseInfo {
        PulseInfo { agent, status, key: Some(key), ..Default::default() }
    }

    #[gpui::test]
    fn a_text_of_ours_never_reaches_a_shell(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        for put in [Put::Insert, Put::Send] {
            let shell = PulseInfo { status: Status::Exited, ..Default::default() };
            // It takes bracketed pastes too.
            let (said, sent) = delivered(&view, ("\x1b[?2004h$ ", shell), ("rm x", put), cx);
            assert_eq!((said, sent.as_str()), (Err(NOT_RUNNING), ""));
            let ended = reports(Agent::Claude, Status::Idle, Key::Idle);
            let (said, sent) = delivered(&view, (CLAUDE, ended), ("rm x", put), cx);
            assert_eq!((said, sent.as_str()), (Err(NOT_RUNNING), ""), "back at the shell");
            // Its report stands, its prompt does not.
            let ready = reports(Agent::Claude, Status::Idle, Key::Ready);
            let (said, sent) = delivered(&view, ("\x1b[2J\x1b[H$ ", ready), ("rm x", put), cx);
            assert_eq!((said, sent.as_str()), (Err(NO_PROMPT), ""));
        }
    }

    #[gpui::test]
    fn claude_gets_the_enter_only_when_nobody_elses_words_wait(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let ready = || reports(Agent::Claude, Status::Idle, Key::Ready);
        let note = "look\x1b[31m here";
        let (said, sent) = delivered(&view, (CLAUDE, ready()), (note, Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Ok(Delivered::Sent), "look[31m here\r"));
        let (said, sent) = delivered(&view, (CLAUDE, ready()), ("one", Put::Insert), cx);
        assert_eq!((said, sent.as_str()), (Ok(Delivered::Inserted), "one"));
        // That one waits for the user's Enter now: another send does not press it.
        let (said, sent) = delivered(&view, (CLAUDE, ready()), ("two", Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Ok(Delivered::Inserted), "two"));
    }

    /// WHEN the user sends a text to an agent at work THEN it goes into its prompt and is submitted
    /// right away; none goes to one that asks something, nor an Enter behind the user's own words.
    #[gpui::test]
    fn a_working_claude_gets_it_at_once_and_a_question_no_paste(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let home = tempfile::TempDir::new().unwrap();
        let root = cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.launcher.set_queues(home.path().to_path_buf(), "key");
                ws.launcher.queue_root().unwrap()
            })
        });
        let works = || reports(Agent::Claude, Status::Working, Key::Tool);
        let (said, sent) = delivered(&view, (CLAUDE, works()), ("fix it", Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Ok(Delivered::Sent), "fix it\r"));
        assert!(queue::list(&root, &layout::leaf_id(1)).is_empty(), "it waits as well");
        let (said, sent) = delivered(&view, ("\x1b[2J\x1b[H$ ", works()), ("rm x", Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Err(NO_PROMPT), ""), "no prompt of Claude's there");
        for put in [Put::Insert, Put::Send] {
            let input = reports(Agent::Claude, Status::Waiting, Key::Input);
            let allow = PulseInfo { needs_approval: true, ..works() };
            for asks in [input, allow] {
                let (said, sent) = delivered(&view, (CLAUDE, asks), ("1", put), cx);
                assert_eq!((said, sent.as_str()), (Err(TAKES_NONE), ""));
            }
        }
        // The user's own words wait there.
        let (said, _) = delivered(&view, (CLAUDE, works()), ("one", Put::Insert), cx);
        assert_eq!(said, Ok(Delivered::Inserted));
        let (said, sent) = delivered(&view, (CLAUDE, works()), ("two", Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Ok(Delivered::Inserted), "two"));
    }

    /// A question that comes up between a text and its Enter gets no Enter.
    #[gpui::test]
    fn no_enter_for_a_question_that_came_up_at_work(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let works = reports(Agent::Claude, Status::Working, Key::Tool);
        let asks = PulseInfo { needs_approval: true, ..works.clone() };
        cx.update(|window, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| {
                pane.feed_output(CLAUDE.as_bytes());
                pane.set_status(works, cx);
                pane.take_sent();
            });
            let said = view.update(cx, |ws, cx| ws.deliver(1, "yes", Put::Send, window, cx));
            assert_eq!(said, Ok(Delivered::Sent));
            pane.update(cx, |pane, cx| pane.set_status(asks, cx));
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(SUBMIT_GAP_MS));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&1].view.read(cx).take_sent(), "yes", "an Enter answered it");
            assert_eq!(ws.overlay.read(cx).last_flash().as_deref(), Some(NOT_SUBMITTED));
        });
    }

    #[gpui::test]
    fn another_agent_gets_one_bracketed_paste_and_no_enter(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let ready = || reports(Agent::OpenCode, Status::Idle, Key::Ready);
        let on = "\x1b[?2004h";
        let (said, sent) = delivered(&view, (on, ready()), ("a\nb", Put::Send), cx);
        assert_eq!(said, Ok(Delivered::Inserted));
        assert_eq!(sent.replace("\r", "\n"), "\x1b[200~a\nb\x1b[201~");
        // A paste that begins with a line break could begin with the Enter there.
        let (said, sent) = delivered(&view, (on, ready()), ("a", Put::Below), cx);
        let gap = if cfg!(windows) { ' ' } else { '\n' };
        assert_eq!(said, Ok(Delivered::Inserted));
        assert_eq!(sent.replace("\r", "\n"), format!("\x1b[200~{gap}a\x1b[201~"));
        let (said, sent) = delivered(&view, ("", ready()), ("a", Put::Send), cx);
        assert_eq!((said, sent.as_str()), (Err(TAKES_NONE), ""), "it did not ask for pastes");
        let asks = reports(Agent::OpenCode, Status::Waiting, Key::Input);
        let (said, sent) = delivered(&view, (on, asks), ("1", Put::Insert), cx);
        assert_eq!((said, sent.as_str()), (Err(TAKES_NONE), ""), "it could answer a question");
    }

    /// A real shell that runs `line`, and nothing without one, for a minute at most.
    fn shell(line: Option<&str>) -> crate::pane::Shell {
        let (program, flag) = if cfg!(windows) {
            (std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()), "/c")
        } else {
            ("/bin/sh".into(), "-c")
        };
        let args = line.map_or(Vec::new(), |line| vec![flag.to_owned(), line.to_owned()]);
        let launch = crate::launch::Launch {
            spec: trunkr_term::SpawnSpec {
                program: program.into(),
                args,
                cwd: std::env::temp_dir(),
                env: Vec::new(),
            },
            lines: Vec::new(),
            account_error: None,
            ready: None,
            guards: None,
            ssh_label: None,
            held: None,
            keep: None,
            start: crate::pane_start::PaneStart::now(),
            after: None,
            far: None,
        };
        let palette =
            trunkr_core::theme_file::Palette::builtin(trunkr_core::palette::ThemeId::default());
        crate::pane::Shell::start(launch, palette).unwrap()
    }

    /// The shell's own processes decide: a killed Claude left its last word and its prompt on the
    /// screen over a shell; an agent that reports nothing runs while its process does.
    #[gpui::test]
    fn a_killed_agents_prompt_is_a_shell_and_a_silent_agent_runs(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let open = |pane, shell, line: Option<&str>, cx: &mut VisualTestContext| {
            let start_command = line.map(str::to_owned);
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let launch =
                        trunkr_core::shell::PaneLaunch { start_command, ..Default::default() };
                    ws.new_pane(pane, shell, launch, window, cx);
                })
            });
        };
        open(1, shell(None), None, cx);
        let ready = reports(Agent::Claude, Status::Idle, Key::Ready);
        let (said, _) = delivered(&view, (CLAUDE, ready), ("rm x", Put::Send), cx);
        assert_eq!(said, Err(NOT_RUNNING));

        let wait = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul" } else { "sleep 60; true" };
        open(2, shell(Some(wait)), Some("aider"), cx);
        // Its start takes the system a moment, and an answer is kept for two seconds.
        let runs = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            cx.update(|_, cx| view.read(cx).runs_agent(2, cx))
        });
        assert!(runs, "the agent of the start line was not seen");
        open(3, shell(None), Some("aider"), cx);
        cx.update(|_, cx| assert!(!view.read(cx).runs_agent(3, cx), "back at the shell"));
        for pane in [1, 2, 3] {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        }
        cx.run_until_parked();
    }

    /// #510: a hand-off's brief is typed only once the screen shows Claude's composer too: a shell
    /// that printed Pulse's "ready" gets nothing typed.
    #[gpui::test]
    fn a_brief_waits_for_claudes_composer(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let ready =
                    PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..Default::default() };
                ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(ready, cx));
                let (line, done) = ("fix it".to_owned(), Some("Sent".to_owned()));
                let name = "Fixer".to_owned();
                let since = mono_ms();
                ws.briefs.push(Brief { pane: 1, name, line, done, since, seen_ready: false });
            })
        });
        let look = |screen: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    let shown = format!("\x1b[2J\x1b[H{screen}");
                    ws.panes[&1].view.read(cx).feed_output(shown.as_bytes());
                    // Ready on two looks in a row: the brief goes.
                    ws.look_briefs(cx);
                    ws.look_briefs(cx);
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
        // Nor behind the user's own words: it goes once theirs went, after a turn of their own.
        let draft = |draft, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).set_draft(draft))
        };
        draft(true, cx);
        assert_eq!(look(&claude, cx), "", "typed behind the user's words");
        draft(false, cx);
        cx.update(|_, cx| {
            let done = reports(Agent::Claude, Status::Done, Key::Done);
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(done, cx));
        });
        assert_eq!(look(&claude, cx), "fix it\r");
        cx.update(|_, cx| assert!(view.read(cx).briefs.is_empty()));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }
}
