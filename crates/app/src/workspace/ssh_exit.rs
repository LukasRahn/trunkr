//! A pane whose shell or ssh ended: it stays and says so over its last screen. A local pane offers
//! Restart. An SSH pane says why and offers Reconnect; a keep-alive one reconnects by itself after
//! a backoff (`trunkr_core::ssh_reconnect`), and tmux makes that lossless.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, KeyDownEvent, StyleRefinement,
    Subscription, Task, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::Value;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::layout::PaneId;
use trunkr_core::projects::Place;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::ssh::SshRef;
use trunkr_core::ssh_guard::{last_visible_line, left_tmux, logged_in};
use trunkr_core::ssh_reconnect::{
    Decision, Evidence, Reconnect, STABLE_MS, Stopped, ended_message, exit_reason_from_log,
    is_before_login, why_not,
};
use trunkr_pulse::{Agent, PulseInfo, Status};
use trunkr_ui::{Button, ButtonVariant, ForcedState, Tip, focus_visible, hsla};

use super::pulse::PanePulse;
use super::{Message, Workspace};
use crate::launch::NOT_HERE;
use crate::pane::TerminalView;
use crate::servers;

/// An SSH pane's status once no reconnect follows.
const DISCONNECTED: &str = "Disconnected";
/// The same where no login ever succeeded in the pane.
const NEVER_CONNECTED: &str = "Not connected";
/// What a pane that never connected offers, and the message about it.
const TRY_AGAIN: &str = "Try again";
const EDIT_SERVER: &str = "Edit server\u{2026}";
/// How often a new connection is looked at for its first lines, and how long at most.
const LOOK_EVERY: Duration = Duration::from_millis(250);
const LOOKS: usize = 240;
/// How long after the end an Enter is still one meant for the program that ran there.
const LATE_KEYS: Duration = Duration::from_millis(500);

/// What an ended pane shows over its screen.
pub(super) struct Ended {
    /// The reason ssh left on the screen, or a shell's code, for the message's tooltip.
    detail: Option<String>,
    /// No login succeeded in the pane so far: nothing was lost.
    never: bool,
    /// It never connected to a saved server, whose entry may be wrong.
    edit: bool,
    state: EndedState,
    since: Instant,
    /// Which of the buttons Enter presses.
    at: usize,
}

impl Ended {
    fn new(detail: Option<String>, state: EndedState) -> Ended {
        Ended { detail, never: false, edit: false, state, since: Instant::now(), at: 0 }
    }

    /// It never started: why (a pane's [`refusal`](crate::pane::Shell::refusal)).
    fn refused(why: &str) -> Ended {
        let (message, detail) = match why.split_once('\n') {
            Some((message, detail)) => (message, Some(detail.to_owned())),
            None => (why, None),
        };
        Ended::new(detail, EndedState::Stopped { message: message.into(), retry: true })
    }

    /// The user ended it, or what it ran in.
    fn by_user() -> Ended {
        let state = EndedState::Stopped { message: "Connection ended".into(), retry: false };
        Ended::new(None, state)
    }
}

enum EndedState {
    /// A keep-alive pane, connecting again at `at` (`Reconnect now` / `Stop`).
    Waiting { at: Instant, _timer: Task<()> },
    /// `retry`: it never connected.
    Stopped { message: String, retry: bool },
    /// A local shell that exited (`Restart`).
    Exited,
}

/// A pane's end, and an SSH pane's reconnect ladder. Kept by pane id across restarts, since a
/// restart starts a fresh view.
#[derive(Default)]
pub(super) struct SshPaneState {
    ladder: Reconnect,
    pub(super) ended: Option<Ended>,
    /// A login succeeded in it.
    was_in: bool,
    /// Its shell on the server ended: nothing of it runs on there.
    pub(super) over: bool,
    /// Its Claude Code went with the connection, and a new one starts: said once it has.
    lost_talk: bool,
    /// What the user has seen and heard of its agent, whose session runs on on the server: the
    /// state it still has after the reconnect is no news.
    known: Option<PanePulse>,
    /// The pane's last screen from before the connection was lost: it lies over the attempts to
    /// connect again until one of them has painted its own.
    before: Option<Before>,
}

struct Before {
    view: Entity<TerminalView>,
    /// What gives the keyboard back to this screen (a closed dialog, the picker) means its pane.
    _keys: Subscription,
    /// Takes the screen away ([`Workspace::until_connected`]).
    gone: Task<()>,
}

impl Workspace {
    /// Pane `id`'s local shell exited: the pane stays and says so, with Restart. One that never
    /// started says why, with Try again, as an SSH pane that never connected does.
    pub(super) fn shell_exited(&mut self, id: PaneId, cx: &mut Context<Self>) {
        // No output is coming from it: a session of panes that ended must not wait out the boot
        // screen's watchdog.
        self.end_boot(cx);
        let Some(pane) = self.panes.get(&id) else { return };
        let (ended, label) = match pane.refusal.clone() {
            Some(why) => (Ended::refused(&why), "Not started"),
            None => (exited(pane.view.read(cx).exit_code()), "Ended"),
        };
        self.ssh_panes.entry(id).or_default().ended = Some(ended);
        self.mark_ended(id, label, cx);
        cx.notify();
    }

    /// Pane `id`'s status says its shell ended: what its agent said last no longer blinks, waits,
    /// takes a reply or keeps its session, and what it asked goes. No agent's: the badge is the
    /// app's own.
    fn mark_ended(&mut self, id: PaneId, label: &str, cx: &mut Context<Self>) {
        self.asker_gone(id, cx);
        let Some(view) = self.panes.get(&id).map(|p| p.view.clone()) else { return };
        let info = PulseInfo { status: Status::Exited, label: label.into(), ..Default::default() };
        view.update(cx, |view, cx| view.set_status(info, cx));
    }

    /// Pane `id`'s ssh ended: a keep-alive pane schedules the next attempt or says why it stopped,
    /// any other says the connection ended.
    pub(super) fn ssh_exited(&mut self, id: PaneId, cx: &mut Context<Self>) {
        // No output is coming from it: a session of panes that never connected must not wait
        // out the boot screen's watchdog.
        self.end_boot(cx);
        let Some(pane) = self.panes.get(&id) else { return };
        let view = pane.view.read(cx);
        let (code, tail) = (view.exit_code().map(i64::from), view.output_tail());
        self.ssh_ended_with(id, code, tail.unwrap_or_default(), cx);
    }

    /// [`Self::ssh_exited`] with what pane `id`'s ssh left: its `code` (`None`: it ended without
    /// one) and its last output.
    fn ssh_ended_with(
        &mut self,
        id: PaneId,
        code: Option<i64>,
        tail: String,
        cx: &mut Context<Self>,
    ) {
        let lost_talk = code != Some(0) && self.loses_talk(id, cx);
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let connected_ms = pane.started.elapsed().as_millis() as u64;
        let reason = last_visible_line(&tail).filter(|_| code != Some(0));
        let was_in = pane.logged_in || logged_in(&tail);
        let edit = pane.server().is_some_and(|server| servers::name(&server, cx).is_some());
        let keep_alive = keeps_alive(&pane.launch, &crate::config::list(cx, "sshProfiles"));
        let known = keep_alive.then(|| std::mem::take(&mut pane.pulse));
        // ssh's own stderr when the relay captured it, else the screen. The screen's line stays
        // the overlay's detail either way: it is what the pane already shows.
        let evidence = match self.launcher.ssh_ended(id) {
            Some(reason) => Evidence::Log(reason),
            None => Evidence::Screen(reason.as_deref()),
        };
        let refusal = pane.refusal.clone();
        let entry = self.ssh_panes.entry(id).or_default();
        entry.known = known;
        entry.over = code == Some(0) && !left_tmux(&tail);
        entry.was_in |= was_in;
        entry.lost_talk |= lost_talk;
        // It never connected: it says why and waits for the button.
        if let Some(why) = refusal {
            let (never, label) = match entry.was_in {
                true => (false, DISCONNECTED),
                false => (true, NEVER_CONNECTED),
            };
            entry.ended = Some(Ended { never, edit, ..Ended::refused(&why) });
            self.mark_ended(id, label, cx);
            cx.notify();
            return;
        }
        // No code: its holder ended with it (End all, #805). The user ended it, so it neither
        // reconnects by itself nor shows a code.
        let Some(code) = code else {
            entry.ended = Some(Ended::by_user());
            self.mark_ended(id, DISCONNECTED, cx);
            cx.notify();
            return;
        };
        // A session may look like none, but not for long, and not with an end like these.
        let refused = match evidence {
            Evidence::Log(why) => why,
            Evidence::Screen(line) => line.and_then(exit_reason_from_log),
        };
        let early = connected_ms < STABLE_MS || refused.is_some_and(is_before_login);
        let never = !entry.was_in && code != 0 && early;
        let why = never.then(|| why_not(evidence, reason.as_deref())).flatten();
        let decision = if keep_alive {
            entry.ladder.on_exit(code, evidence, connected_ms)
        } else {
            Decision::Manual(Stopped::CleanExit)
        };
        let state = match decision {
            Decision::Retry { delay_s, state, .. } => {
                entry.ladder = state;
                Self::waiting(id, delay_s, cx)
            }
            Decision::Manual(stopped) => {
                // How often it was tried says more than the last reason.
                let tried = matches!(stopped, Stopped::GaveUp | Stopped::Flapping);
                let message = why.clone().filter(|_| !tried);
                let message = message.unwrap_or_else(|| ended_message(stopped, evidence));
                EndedState::Stopped { message, retry: never }
            }
        };
        // The labels: the countdown's, then the end's.
        let waiting = matches!(state, EndedState::Waiting { .. });
        entry.ended = Some(Ended { never, edit: edit && never, ..Ended::new(reason, state) });
        // One that connects again by itself is no news, nor is the end the user typed. A pane on
        // screen says it itself.
        let seen = self.in_sight(id) || self.looked_at(id, cx);
        if !waiting && code != 0 && !seen {
            match never {
                true => self.say_never_connected(id, why, edit, cx),
                false => self.say_disconnected(id, cx),
            }
        }
        let label = match (waiting, never) {
            (true, true) => "Connecting\u{2026}",
            (true, false) => "Reconnecting\u{2026}",
            (false, true) => NEVER_CONNECTED,
            (false, false) => DISCONNECTED,
        };
        self.mark_ended(id, label, cx);
        cx.notify();
    }

    /// The panes on screen whose session ended say so themselves: what was said of it goes.
    pub(super) fn ended_seen(&mut self, cx: &mut Context<Self>) {
        let ended = self.ssh_panes.iter().filter(|(_, state)| state.ended.is_some());
        let seen: Vec<PaneId> = ended.map(|(&id, _)| id).filter(|&id| self.in_sight(id)).collect();
        seen.into_iter().for_each(|id| self.messages_over(id, cx));
    }

    /// Pane `id` connects again by itself in `delay_s`. Not tied to a window: the pane may dock back
    /// or be torn off meanwhile, and its own window close.
    fn waiting(id: PaneId, delay_s: u64, cx: &mut Context<Self>) -> EndedState {
        let timer = cx.spawn(async move |this, cx| {
            // A second at a time, so the countdown moves.
            for _ in 0..delay_s {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            let Ok(at) = this.update(cx, |ws, _| ws.window_of(id)) else { return };
            let _ = at.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| ws.restart_ended(id, true, window, cx))
            });
        });
        EndedState::Waiting { at: Instant::now() + Duration::from_secs(delay_s), _timer: timer }
    }

    /// Looks at the panes on their way to a server. One that got through the login shows that the
    /// server answers: Git and Files go along with it, and the panes that wait to connect there do so
    /// now.
    pub(crate) fn look_for_logins(&mut self, cx: &mut Context<Self>) {
        let mut through = Vec::new();
        let now = cx.background_executor().now();
        for (&id, pane) in &mut self.panes {
            let ended = self.ssh_panes.get(&id).is_some_and(|state| state.ended.is_some());
            if pane.launch.ssh.is_none() || pane.logged_in || ended {
                continue;
            }
            pane.logged_in = pane.view.read(cx).logged_in(now);
            if pane.logged_in {
                through.push((id, pane.server()));
            }
        }
        for (id, server) in through {
            self.came_in(id, cx);
            let Some(server) = server else { continue };
            self.server_answers(&server, cx);
            if self.servers_in_use().any(|open| open == server) {
                servers::follow(&server, cx);
            }
        }
    }

    /// Pane `id` got through the login.
    fn came_in(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let state = self.ssh_panes.entry(id).or_default();
        state.was_in = true;
        if std::mem::take(&mut state.lost_talk) {
            let line = "/resume brings the conversation back";
            self.say(Message::news("Claude Code started again", line).pane(id), cx);
        }
    }

    /// Whether what runs in pane `id` ends with its connection: its server has no tmux.
    pub(super) fn ends_with_connection(&self, id: PaneId, cx: &App) -> bool {
        let there = self.panes.get(&id).and_then(|pane| pane.launch.server_place());
        there.is_some_and(|at| servers::has_no_tmux(&at.profile, cx))
    }

    /// Whether a new connection of pane `id` starts Claude Code anew, instead of the one in it now.
    fn loses_talk(&self, id: PaneId, cx: &App) -> bool {
        let claude = Agent::Claude.name();
        let starts = self.panes.get(&id).and_then(|pane| pane.by_line);
        let runs = self
            .pulse_of(id, cx)
            .is_some_and(|info| info.agent == Agent::Claude && info.status != Status::Exited)
            && self.agent_of(id, cx).is_some();
        runs && starts.is_some_and(|def| def.id == claude) && self.ends_with_connection(id, cx)
    }

    /// The servers a terminal here is logged in to.
    pub(super) fn servers_logged_in(&self) -> HashSet<String> {
        let ended = |id| self.ssh_panes.get(id).is_some_and(|state| state.ended.is_some());
        let through = self.panes.iter().filter(|(id, pane)| pane.logged_in && !ended(id));
        through.filter_map(|(_, pane)| pane.server()).collect()
    }

    /// A connection to server `server` came up: the panes that wait for their next try there try now.
    pub(crate) fn server_answers(&mut self, server: &str, cx: &mut Context<Self>) {
        for (id, state) in &mut self.ssh_panes {
            let on_it = self.panes.get(id).and_then(|pane| pane.server());
            if let Some(ended) = state.ended.as_mut().filter(|_| on_it.as_deref() == Some(server))
                && matches!(ended.state, EndedState::Waiting { .. })
            {
                ended.state = Self::waiting(*id, 0, cx);
                cx.notify();
            }
        }
    }

    /// Names the server and its pane: the user may never have seen that one.
    fn say_disconnected(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let title = format!("Server {} disconnected", self.server_label(id));
        let line = self.pane_label(id, cx).to_string();
        self.say(Message::failed(title, line).pane(id).action("Reconnect", Self::again(id)), cx);
    }

    /// Pane `id` never got through a login, for the reason `why`: what is wrong may be the server's
    /// entry (`edit`: there is one).
    fn say_never_connected(
        &mut self,
        id: PaneId,
        why: Option<String>,
        edit: bool,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Could not connect to {}", self.server_label(id));
        let line = why.unwrap_or_else(|| self.pane_label(id, cx).to_string());
        let mut said = Message::failed(title, line).pane(id).action(TRY_AGAIN, Self::again(id));
        if edit {
            said = said
                .or(EDIT_SERVER, move |ws, window, cx| ws.press_ended(id, Press::Edit, window, cx));
        }
        self.say(said, cx);
    }

    fn server_label(&self, id: PaneId) -> String {
        let label = self.panes.get(&id).and_then(|p| p.ssh_label.clone());
        visible_name(&label.unwrap_or_default())
    }

    /// Pane `id`'s own button: Git and Files come back with it.
    fn again(id: PaneId) -> impl Fn(&mut Self, &mut Window, &mut Context<Self>) {
        move |ws, window, cx| ws.press_ended(id, Press::Again, window, cx)
    }

    /// Starts pane `id`'s shell or ssh again. `auto`: the ladder's own attempt; a click starts a
    /// fresh ladder. A target that no longer connects leaves the pane as it was, the message says
    /// why; a shell that does not start says why in its place, as at any other start.
    pub(super) fn restart_ended(
        &mut self,
        id: PaneId,
        auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&id) else { return };
        let (mut launch, last) = (pane.launch.clone(), pane.view.clone());
        // What it was to run for this once has not run yet: it still does, by the same yes.
        let once = pane.agent.place.runs_once.clone();
        let once = once.filter(|_| pane.refusal.is_some() && launch.ssh.is_none());
        let had_keys = last.read(cx).focus_handle().contains_focused(window, cx);
        // One that never connected has nothing to show.
        let last = (launch.ssh.is_some() && pane.refusal.is_none()).then_some(last);
        let entry = self.ssh_panes.entry(id).or_default();
        let last = entry.before.take().map(|before| before.view).or(last);
        entry.before = last.map(|view| Self::keep_screen(id, view, window, cx));
        if !auto {
            entry.ladder = Reconnect::default();
        }
        // Dropping the timer cancels a pending attempt.
        entry.ended = None;
        entry.over = false;
        let known = entry.known.take();
        // A click focuses the pane it brought back. The ladder's own attempt leaves the keyboard
        // where the user types: only the pane that has it keeps it.
        let focused = !auto || (self.active == id && had_keys);
        // A pane always starts, if only to say why it did not start or connect.
        if let Some(command) = once {
            launch.start_command = Some(command.clone());
            self.start_once(&[command], window, cx, |ws, window, cx| {
                ws.start_pane(id, launch, window, cx)
            });
            self.ran_once(id);
        } else {
            self.start_pane(id, launch, window, cx);
        }
        if let Some((known, pane)) = known.zip(self.panes.get_mut(&id)) {
            pane.pulse = known;
        }
        if focused {
            self.activate_unless_detached(id, window, cx);
        }
        cx.notify();
    }

    /// `view`, the last screen of pane `id`, for as long as a new connection is being made.
    fn keep_screen(
        id: PaneId,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Before {
        let keys = view.read(cx).focus_handle().clone();
        let _keys = cx.on_focus(&keys, window, move |ws, window, cx| {
            if let Some(pane) = ws.panes.get(&id) {
                window.focus(&pane.view.read(cx).focus_handle().clone(), cx);
            }
        });
        Before { view, _keys, gone: Self::until_connected(id, cx) }
    }

    /// Takes pane `id`'s old screen away once the connection being made has lines of its own that
    /// stay for a moment.
    fn until_connected(id: PaneId, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut lines = 0;
            for _ in 0..LOOKS {
                cx.background_executor().timer(LOOK_EVERY).await;
                let there = this.update(cx, |ws, cx| {
                    let ended = ws.ssh_panes.get(&id).is_none_or(|s| s.ended.is_some());
                    let tail = ws.panes.get(&id).and_then(|p| p.view.read(cx).output_tail());
                    (!ended).then_some(tail.is_some_and(|tail| connected(&tail)))
                });
                match there {
                    Ok(Some(true)) => lines += 1,
                    Ok(Some(false)) => {}
                    // It ended: the old screen stays, under what is said about that.
                    Ok(None) | Err(_) => return,
                }
                if lines > 1 {
                    break;
                }
            }
            let _ = this.update(cx, |ws, cx| {
                // Its task is this one, which is over.
                if let Some(before) = ws.ssh_panes.get_mut(&id).and_then(|s| s.before.take()) {
                    before.gone.detach();
                }
                cx.notify();
            });
        })
    }

    /// "Stop" on a pending attempt: the pane waits for the button, and has the keyboard, which the
    /// pressed one took with it.
    fn stop_reconnect(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ended) = self.ssh_panes.get_mut(&id).and_then(|s| s.ended.as_mut()) {
            let (label, message) = match ended.never {
                true => (NEVER_CONNECTED, NEVER_CONNECTED),
                false => (DISCONNECTED, "Connection ended"),
            };
            let state = EndedState::Stopped { message: message.into(), retry: ended.never };
            let detail = ended.detail.take();
            *ended = Ended { never: ended.never, edit: ended.edit, ..Ended::new(detail, state) };
            self.mark_ended(id, label, cx);
        }
        // `window` is the pane's own where it has one.
        match self.panes.get(&id).filter(|_| self.detached.panes.contains_key(&id)) {
            Some(pane) => window.focus(&pane.view.read(cx).focus_handle().clone(), cx),
            None => self.activate(id, window, cx),
        }
        cx.notify();
    }

    /// What the overlay over pane `id` shows, if its shell or ssh ended, or it is on its way to
    /// another account.
    pub(super) fn ssh_ended_look(&self, id: PaneId) -> Option<EndedLook> {
        if let Some(message) = self.cover_text(id) {
            return Some(EndedLook { message, ..EndedLook::default() });
        }
        let state = self.ssh_panes.get(&id)?;
        let before = state.before.as_ref().map(|before| before.view.clone());
        let look = match &state.ended {
            Some(ended) => self.follows_first(id, look_of(ended)),
            None => {
                before.as_ref()?;
                let to = self.panes.get(&id)?.ssh_label.clone();
                let to = to.map(|to| format!(" to {to}")).unwrap_or_default();
                let does = if state.was_in { "Reconnecting" } else { "Connecting" };
                EndedLook { message: format!("{does}{to}\u{2026}"), ..EndedLook::default() }
            }
        };
        Some(EndedLook { before, ..look })
    }

    /// The project pane `id` is in, if the pane did not start as its folder was not there.
    fn project_without_folder(&self, id: PaneId) -> Option<usize> {
        self.panes.get(&id).filter(|pane| pane.refusal.as_deref() == Some(NOT_HERE))?;
        Some(self.spot_of_tab(self.tab_index_of_pane(id)?)?.0)
    }

    /// `look` of pane `id`; or where its folder is now, if that is known, and the way there.
    fn follows_first(&self, id: PaneId, look: EndedLook) -> EndedLook {
        let Some(project) = self.project_without_folder(id) else { return look };
        let (message, buttons) = match self.went_says(project) {
            Some(says) => (says, vec![(Press::Follow, "Follow")]),
            None if self.is_on_its_way(project) => ("Starting\u{2026}".to_owned(), Vec::new()),
            None => return look,
        };
        EndedLook { message, buttons, ..look }
    }

    /// What starts pane `id` again while it has ended, as its overlay's first button says it.
    pub(super) fn starts_again(&self, id: PaneId) -> Option<&'static str> {
        Some(self.ssh_ended_look(id)?.buttons.first()?.1)
    }

    /// As a press on that button.
    pub(super) fn start_again(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let press = self.ssh_ended_look(id).and_then(|look| Some(look.buttons.first()?.0));
        if let Some(press) = press {
            self.press_ended(id, press, window, cx);
        }
    }

    /// A key in pane `id`, whose overlay has buttons: Enter presses the ringed one, Tab and the
    /// arrows go on to the next. The terminal keeps the keyboard, and gets every other key.
    fn ended_key(
        &mut self,
        id: PaneId,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.panes.get(&id).map(|pane| pane.view.read(cx).focus_handle());
        if !view.is_some_and(|focus| focus.is_focused(window)) {
            return;
        }
        let buttons = self.ssh_ended_look(id).map(|look| look.buttons).unwrap_or_default();
        if buttons.is_empty() {
            return;
        }
        let Some(ended) = self.ssh_panes.get_mut(&id).and_then(|s| s.ended.as_mut()) else {
            return;
        };
        let (count, k) = (buttons.len(), &e.keystroke);
        let press = match k.key.as_str() {
            "tab" if k.modifiers == gpui::Modifiers::shift() => {
                ended.at = (ended.at + count - 1) % count;
                None
            }
            _ if k.modifiers.modified() => return,
            "tab" | "right" | "down" => {
                ended.at = (ended.at + 1) % count;
                None
            }
            "left" | "up" => {
                ended.at = (ended.at + count - 1) % count;
                None
            }
            "enter" => {
                let late = trunkr_ui::key_held(cx) || ended.since.elapsed() < LATE_KEYS;
                buttons.get(ended.at).filter(|_| !late).map(|(press, _)| *press)
            }
            _ => return,
        };
        cx.stop_propagation();
        cx.notify();
        if let Some(press) = press {
            self.press_ended(id, press, window, cx);
        }
    }

    /// A button of pane `id`'s overlay, pressed in whichever window shows the pane.
    fn press_ended(
        &mut self,
        id: PaneId,
        press: Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Git and Files are cut off with it: they come back with the same button.
        let there = self.panes.get(&id).and_then(|pane| pane.launch.server_place());
        let connects = matches!(press, Press::Now | Press::Again);
        if let Some(at) = there.filter(|_| connects) {
            self.reach(&Place::here(&at.text(), &at.text()), cx);
        }
        match press {
            Press::Now => {
                self.restart_ended(id, true, window, cx);
                // The tries go on, but it was a click on this pane.
                self.activate_unless_detached(id, window, cx);
            }
            Press::Stop => self.stop_reconnect(id, window, cx),
            Press::Again => self.restart_ended(id, false, window, cx),
            Press::Edit => self.edit_server_of(id, cx),
            Press::Follow => {
                let project = self.project_without_folder(id);
                if let Some(project) = project.map(|at| self.projects.built[at].id.clone()) {
                    self.follow_project(&project, window, cx);
                }
            }
        }
    }

    /// The dialog of the server pane `id` is on, in the main window: only there its Test runs.
    fn edit_server_of(&self, id: PaneId, cx: &mut Context<Self>) {
        let Some(server) = self.panes.get(&id).and_then(|pane| pane.server()) else { return };
        let main = self.main_window;
        cx.defer(move |cx| {
            let entry = crate::config::list(cx, "sshProfiles").into_iter();
            let mut entry = entry.filter(|p| p.get("id").and_then(Value::as_str) == Some(&server));
            let Some(entry) = entry.next() else { return };
            let _ = main.update(cx, |_, window, cx| {
                window.activate_window();
                super::settings::ssh::open_profile(Some(entry), false, window, cx);
            });
        });
    }
}

/// Whether a pane's output is that of a connection: ssh saying why there is none is not.
fn connected(tail: &str) -> bool {
    last_visible_line(tail).is_some_and(|line| exit_reason_from_log(&line).is_none())
}

/// A local shell's end. Its code is for the tooltip, and only one that says something went wrong:
/// one whose holder ended has none (End all, #805).
fn exited(code: Option<u32>) -> Ended {
    let code = code.filter(|code| *code != 0);
    Ended::new(code.map(|code| format!("Ended with code {code}")), EndedState::Exited)
}

/// What the overlay over a pane that `ended` says and offers.
fn look_of(ended: &Ended) -> EndedLook {
    let (message, buttons) = match &ended.state {
        EndedState::Waiting { at, .. } => {
            let left = at.saturating_duration_since(Instant::now()).as_secs_f32().ceil();
            let (message, now) = match ended.never {
                true => (format!("Could not connect. Next try in {left} s"), "Try now"),
                false => (format!("Connection lost. Reconnecting in {left} s"), "Reconnect now"),
            };
            (message, vec![(Press::Now, now), (Press::Stop, "Stop")])
        }
        EndedState::Stopped { message, retry } => {
            let label = if *retry { TRY_AGAIN } else { "Reconnect" };
            let edit = ended.edit.then_some((Press::Edit, EDIT_SERVER));
            (message.clone(), std::iter::once((Press::Again, label)).chain(edit).collect())
        }
        EndedState::Exited => ("Ended".into(), vec![(Press::Again, "Restart")]),
    };
    EndedLook { message, detail: ended.detail.clone(), buttons, at: ended.at, before: None }
}

/// What the overlay over an ended pane says and offers. A value, so the pane's own window
/// (`tearoff`) can keep it: that one cannot read the workspace while it draws.
#[derive(Clone, Default, PartialEq)]
pub(super) struct EndedLook {
    message: String,
    detail: Option<String>,
    buttons: Vec<(Press, &'static str)>,
    /// Which of them Enter presses.
    at: usize,
    /// The screen it lies over instead of the pane's own, which is new and still empty.
    before: Option<Entity<TerminalView>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Press {
    /// "Reconnect now", on a pending attempt.
    Now,
    Stop,
    /// "Reconnect", "Try again" or "Restart".
    Again,
    /// "Edit server…", where it never connected.
    Edit,
    /// "Follow", where the project's folder is elsewhere now.
    Follow,
}

/// The buttons of the overlay over pane `id`. The terminal under them has the keyboard, so that the
/// chords of a pane go on: while it has, the button Enter presses is ringed as one with the focus.
#[derive(IntoElement)]
struct EndedButtons {
    id: PaneId,
    buttons: Vec<(Press, &'static str)>,
    at: usize,
    terminal: FocusHandle,
    workspace: WeakEntity<Workspace>,
}

impl RenderOnce for EndedButtons {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let (id, ringed) = (self.id, focus_visible(&self.terminal, window));
        let buttons = self.buttons.into_iter().enumerate().map(|(i, (press, label))| {
            let key = match press {
                Press::Now => "ssh-now",
                Press::Stop => "ssh-stop",
                Press::Again => "ssh-again",
                Press::Edit => "ssh-edit",
                Press::Follow => "ended-follow",
            };
            let workspace = self.workspace.clone();
            // The quiet one of the two.
            let quiet = matches!(press, Press::Stop | Press::Edit);
            let ringed = ringed && i == self.at;
            Button::new((key, id), label)
                .variant(if quiet { ButtonVariant::Ghost } else { ButtonVariant::Standard })
                .force(if ringed { ForcedState::Focus } else { ForcedState::None })
                .on_press(move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.press_ended(id, press, window, cx));
                })
        });
        div().flex().flex_wrap().justify_center().gap(px(tokens::SPACE_SM)).children(buttons)
    }
}

/// `el`, which holds pane `id`'s terminal, with the keys of its overlay, where that has buttons.
pub(super) fn with_ended_keys(
    el: Div,
    look: Option<&EndedLook>,
    id: PaneId,
    workspace: WeakEntity<Workspace>,
) -> Div {
    if look.is_none_or(|look| look.buttons.is_empty()) {
        return el;
    }
    el.capture_key_down(move |e, window, cx| {
        let _ = workspace.update(cx, |ws, cx| ws.ended_key(id, e, window, cx));
    })
}

/// The overlay over an ended pane's screen; its buttons act on `workspace`. It fades in once when
/// it comes; a countdown that changes its text does not fade it again.
pub(super) fn render_ssh_ended(
    look: EndedLook,
    id: PaneId,
    terminal: FocusHandle,
    workspace: WeakEntity<Workspace>,
    t: &ChromeTheme,
    cx: &App,
) -> AnyElement {
    let any = !look.buttons.is_empty();
    let screen = any || look.before.is_some();
    let (buttons, at) = (look.buttons, look.at);
    let buttons = any.then(|| EndedButtons { id, buttons, at, terminal, workspace });
    let message =
        div().font_weight(FontWeight::SEMIBOLD).text_color(hsla(t.text)).child(look.message);
    let said = div().max_w(px(480.0)).text_center().child(match look.detail {
        Some(detail) => Tip::new(("ssh-why", id), detail, message).above().into_any_element(),
        None => message.into_any_element(),
    });
    let overlay = div()
        .id(("ssh-ended", id))
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        // What the pane showed last stays readable round a question, an empty one's cursor not.
        .bg(hsla(if screen { t.bg.with_alpha(0.4) } else { t.bg }))
        .text_size(px(tokens::UI_FONT_MD))
        // The screen under it takes no clicks while it shows.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(tokens::SPACE_LG))
                .p(px(tokens::SPACE_XL))
                // In a narrow pane the words wrap; they are not cut at both sides.
                .min_w(px(0.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                .bg(hsla(t.bg))
                .debug_selector(|| "ended-card".into())
                .child(said)
                .children(buttons),
        );
    let overlay = trunkr_ui::motion::fade_in(overlay, ("ssh-ended-in", id as usize), cx);
    let Some(before) = look.before else { return overlay.into_any_element() };
    let before = before.cached(StyleRefinement::default().size_full());
    let screen = div().absolute().inset_0().bg(hsla(t.bg)).child(before);
    div().absolute().inset_0().child(screen).child(overlay).into_any_element()
}

/// For the window tests: a pane whose shell never started ends from a thread of its own
/// (`Terminal::not_started`), soon but in its own time, and that end sets its status (#419). Waits
/// until every pane has ended, so it cannot overwrite a status the test sets after.
#[cfg(test)]
pub(super) fn wait_until_ended(view: &gpui::Entity<Workspace>, cx: &mut gpui::VisualTestContext) {
    for _ in 0..500 {
        cx.run_until_parked();
        let ended = cx.update(|_, cx| {
            let ws = view.read(cx);
            ws.panes.keys().all(|id| ws.ssh_panes.get(id).is_some_and(|p| p.ended.is_some()))
        });
        if ended {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("a pane whose shell never started did not end within 5 s");
}

/// Whether the pane that started as `launch` reconnects by itself: one in a folder of a server, or
/// on a profile that keeps the session alive, read at the exit, so an edit since the spawn counts.
/// Truthy as the spawn reads it. A close through an agent's tool asks the same (#627): such a
/// session may go on on the server.
pub(super) fn keeps_alive(launch: &PaneLaunch, profiles: &[Value]) -> bool {
    let reference = launch.ssh.as_ref().and_then(SshRef::from_json);
    let Some(SshRef::Profile { id }) = reference else { return false };
    let profile = profiles.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(&id));
    let keeps = |p| launch.ssh_folder.is_some() || trunkr_core::ssh_tmux::keep_alive(p);
    profile.is_some_and(keeps)
}

#[cfg(test)]
mod tests {
    use super::{PaneLaunch, keeps_alive};
    use serde_json::json;

    /// #805: a shell that ended says so, with Restart. Its code is in the tooltip, and only one that
    /// says something went wrong: not "code -1" of one whose holder ended.
    #[test]
    fn a_local_shell_that_ended_says_so_and_offers_restart() {
        for (code, detail) in [(None, None), (Some(0), None), (Some(130), Some("code 130"))] {
            let look = super::look_of(&super::exited(code));
            assert_eq!(look.message, "Ended");
            assert_eq!(look.buttons.iter().map(|(_, l)| *l).collect::<Vec<_>>(), ["Restart"]);
            let said = look.detail.as_deref();
            assert_eq!(said.is_some(), detail.is_some(), "{code:?}: {said:?}");
            assert!(detail.is_none_or(|detail| said.unwrap().ends_with(detail)), "{said:?}");
        }
    }

    /// The overlay's buttons work with the keyboard the terminal has: Tab goes on to the next one,
    /// Enter presses it. Not the Enter that was still meant for the program.
    #[gpui::test]
    fn an_ended_pane_starts_again_by_key(cx: &mut gpui::TestAppContext) {
        use super::{Ended, EndedState, LATE_KEYS, SshPaneState, Workspace};
        use std::time::Instant;
        let (view, cx) = setup(cx);
        let ends = |state: EndedState, long_ago: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws: &mut Workspace, cx| {
                    let since =
                        Instant::now() - if long_ago { LATE_KEYS } else { Default::default() };
                    let ended = Some(Ended { since, ..Ended::new(None, state) });
                    ws.ssh_panes.insert(1, SshPaneState { ended, ..SshPaneState::default() });
                    ws.panes.get_mut(&1).unwrap().launch.shell = Some(TEST_SHELL.into());
                    ws.activate(1, window, cx);
                });
                window.refresh();
                window.draw(cx).clear(cx);
            })
        };
        let message = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).ssh_ended_look(1).map(|look| look.message))
        };
        ends(EndedState::Exited, false, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(message(cx).as_deref(), Some("Ended"), "a late Enter started it again");
        let waiting = || {
            let at = Instant::now() + std::time::Duration::from_secs(9);
            EndedState::Waiting { at, _timer: gpui::Task::ready(()) }
        };
        ends(waiting(), true, cx);
        cx.simulate_keystrokes("tab enter");
        assert_eq!(message(cx).as_deref(), Some("Connection ended"), "Tab did not reach Stop");
        ends(waiting(), true, cx);
        cx.simulate_keystrokes("tab shift-tab right left enter");
        assert_eq!(message(cx), None, "Reconnect now was not pressed");
        ends(EndedState::Exited, true, cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(message(cx), None, "Enter did not start it again");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    /// #805: an SSH pane whose program ended without a code (End all ended its holder) says the
    /// connection ended, with no code, and a keep-alive one does not reconnect by itself.
    #[gpui::test]
    fn an_ssh_pane_that_ended_without_a_code_does_not_reconnect(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("sshProfiles".into(), json!([{"id": "a", "keepAlive": true}]));
                c
            });
            view.update(cx, |ws, cx| {
                let pane = ws.panes.get_mut(&1).unwrap();
                pane.refusal = None;
                pane.launch.ssh = Some(json!({"kind": "profile", "id": "a"}));
                pane.logged_in = true;
                // With a code, it is a keep-alive pane that reconnects by itself.
                ws.ssh_ended_with(1, Some(255), String::new(), cx);
            });
        });
        cx.run_until_parked();
        let label = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).pulse_of(1, cx).unwrap().label)
        };
        assert_eq!(label(cx), "Reconnecting\u{2026}", "not a keep-alive pane");
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.ssh_panes.get_mut(&1).unwrap().ladder = Default::default();
                ws.ssh_ended_with(1, None, String::new(), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let look = view.read(cx).ssh_ended_look(1).expect("it says it ended");
            assert_eq!(look.message, "Connection ended", "a code, or a reconnect");
            assert_eq!(look.buttons.iter().map(|(_, l)| *l).collect::<Vec<_>>(), ["Reconnect"]);
        });
        assert_eq!(label(cx), "Disconnected");
    }

    /// A connection that broke is told while the user looks elsewhere: not one that connects again
    /// by itself, nor one the user ended.
    #[gpui::test]
    fn a_lost_connection_is_told_unless_it_comes_back_by_itself(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        let ends = |keep_alive: bool, code: i64, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                crate::config::update(cx, |c| {
                    let mut c = c.clone();
                    let profile = json!([{"id": "a", "keepAlive": keep_alive}]);
                    c.insert("sshProfiles".into(), profile);
                    c
                });
                view.update(cx, |ws, cx| {
                    let pane = ws.panes.get_mut(&1).unwrap();
                    pane.refusal = None;
                    pane.launch.ssh = Some(json!({"kind": "profile", "id": "a"}));
                    pane.ssh_label = Some("build".into());
                    let state = ws.ssh_panes.get_mut(&1).unwrap();
                    (state.ladder, state.was_in) = (Default::default(), true);
                    ws.ssh_ended_with(1, Some(code), String::new(), cx);
                    let said: Vec<_> = ws.messages().into_iter().map(|(title, _)| title).collect();
                    ws.messages = Default::default();
                    said
                })
            })
        };
        let none: Vec<String> = Vec::new();
        assert_eq!(ends(false, 255, cx), none, "the pane is on screen and says it");
        // Home lies over it.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        assert_eq!(ends(true, 255, cx), none, "it reconnects");
        assert_eq!(ends(false, 0, cx), none, "the user logged out");
        assert_eq!(ends(false, 255, cx), ["Server build disconnected"], "which one is not said");
    }

    /// A pane on the server of profile "a", which ended with `tail` on its screen.
    fn ended_with(
        view: &gpui::Entity<super::Workspace>,
        keep_alive: bool,
        logged_in: bool,
        tail: &str,
        cx: &mut gpui::VisualTestContext,
    ) -> super::EndedLook {
        let look = cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let of = |id| json!({"id": id, "name": id, "host": "-x", "keepAlive": keep_alive});
                c.insert("sshProfiles".into(), json!([of("a"), of("b")]));
                c
            });
            view.update(cx, |ws, cx| {
                let pane = ws.panes.get_mut(&1).unwrap();
                (pane.refusal, pane.logged_in) = (None, logged_in);
                pane.launch.ssh = Some(json!({"kind": "profile", "id": "a"}));
                pane.ssh_label = Some("build".into());
                *ws.ssh_panes.entry(1).or_default() = Default::default();
                ws.messages = Default::default();
                ws.ssh_ended_with(1, Some(255), tail.into(), cx);
                ws.ssh_ended_look(1).expect("it says that it ended")
            })
        });
        cx.run_until_parked();
        look
    }

    /// A wrong address or port read as a line that dropped: nothing was ever connected.
    #[gpui::test]
    fn a_server_that_never_let_one_in_is_not_called_disconnected(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        // Home lies over the pane, which says it itself otherwise.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        let said = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| view.read(cx).messages());
        let labels = |look: &super::EndedLook| {
            look.buttons.iter().map(|(_, label)| *label).collect::<Vec<_>>()
        };
        let refused = "ssh: connect to host build.example port 22: Connection refused\r\n";
        let look = ended_with(&view, false, false, refused, cx);
        let why = "It refused the connection on port 22";
        assert_eq!(said(cx), [("Could not connect to build".to_owned(), why.to_owned())]);
        assert_eq!(
            (look.message.as_str(), labels(&look)),
            (why, vec!["Try again", "Edit server\u{2026}"])
        );
        // One that tries on by itself.
        let look = ended_with(&view, true, false, refused, cx);
        assert_eq!(look.message, "Could not connect. Next try in 2 s");
        // After a login it is what it was: a line that dropped.
        let look = ended_with(&view, false, true, refused, cx);
        assert_eq!(said(cx)[0].0, "Server build disconnected");
        assert_eq!(labels(&look), ["Reconnect"]);
        // Its prompt is the only sign of the login.
        ended_with(&view, false, false, "me@build:~$ ", cx);
        assert_eq!(said(cx)[0].0, "Server build disconnected");
    }

    /// The server was back, Files worked again, and the terminal beside them still counted down.
    #[gpui::test]
    fn a_pane_that_waits_tries_at_once_when_its_server_answers(cx: &mut gpui::TestAppContext) {
        use crate::servers::{Link, Servers};
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            Servers::install(window.window_handle().downcast::<super::Workspace>().unwrap(), cx)
        });
        let waits = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let look = view.read(cx).ssh_ended_look(1);
                look.is_some_and(|look| {
                    look.message.starts_with("Connection lost. Reconnecting in")
                })
            })
        };
        let answers = |id: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| Servers::fake(id, Link::On, None, cx));
            cx.run_until_parked();
        };
        ended_with(&view, true, true, "", cx);
        answers("b", cx);
        assert!(waits(cx), "that is another server");
        answers("a", cx);
        assert!(!waits(cx), "it still counts down");
        // A terminal that got through says the same as the lasting connection.
        ended_with(&view, true, true, "", cx);
        assert!(waits(cx));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.server_answers("a", cx)));
        cx.run_until_parked();
        assert!(!waits(cx));
    }

    #[test]
    fn only_a_keep_alive_profile_reconnects_by_itself() {
        let profiles = [
            json!({"id": "a", "keepAlive": true}),
            json!({"id": "b"}),
            json!({"id": "c", "keepAlive": 1}),
            json!({"id": "d", "keepAlive": ""}),
        ];
        let of = |v| PaneLaunch { ssh: Some(v), ..PaneLaunch::default() };
        let on = |v| keeps_alive(&of(v), &profiles);
        assert!(on(json!({"kind": "profile", "id": "a"})));
        assert!(!on(json!({"kind": "profile", "id": "b"})));
        // A hand-edited `1` spawns tmux, so it reconnects too.
        assert!(on(json!({"kind": "profile", "id": "c"})));
        assert!(!on(json!({"kind": "profile", "id": "d"})));
        assert!(!on(json!({"kind": "profile", "id": "gone"})));
        assert!(!on(json!({"kind": "config-host", "host": "a"})));
        assert!(!keeps_alive(&PaneLaunch::default(), &profiles));
        // A pane in a folder of the server is in tmux on any profile there still is.
        let there = |id| keeps_alive(&PaneLaunch::on_server(&place(id)), &profiles);
        assert!(there("b") && !there("gone"));
    }

    fn place(profile: &str) -> trunkr_core::server_place::ServerPlace {
        trunkr_core::server_place::ServerPlace::new(profile, "/srv/api").unwrap()
    }

    /// The agent of a pane in a server's folder goes on there while the connection is gone: the
    /// state it has after the reconnect is its last one, which the user saw and was told of.
    #[gpui::test]
    fn a_reconnect_brings_back_the_state_without_telling_it_again(cx: &mut gpui::TestAppContext) {
        use trunkr_pulse::state::AgentState;
        let (view, cx) = setup(cx);
        // The profile refuses, so no ssh runs in this test.
        let profile = json!([{"id": "a", "name": "Box", "host": "-x"}]);
        cx.update(|_, cx| {
            cx.set_global(crate::pulse::PulseSettings(json!({"enabled": true})));
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("sshProfiles".into(), profile);
                c
            });
            view.update(cx, |ws, _| {
                let pane = ws.panes.get_mut(&1).unwrap();
                pane.refusal = None;
                pane.launch = PaneLaunch {
                    start_command: Some("claude".into()),
                    ssh_session: Some("abcd1234".into()),
                    ..PaneLaunch::on_server(&place("a"))
                };
            });
        });
        // Its connection goes and comes back, then its agent's line is `line`: its state, whether the
        // pane is still an agent's, and how often the user was told so far. Then the user looks.
        let reports = |line: &str, looks: bool, cx: &mut gpui::VisualTestContext| {
            let info = trunkr_pulse::parse_pulse_osc(&format!("trunkr;{line}")).unwrap();
            let shows = cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    if ws.ssh_panes[&1].known.is_none() {
                        ws.panes.get_mut(&1).unwrap().refusal = None;
                        ws.ssh_ended_with(1, Some(255), String::new(), cx);
                    }
                    ws.restart_ended(1, true, window, cx);
                    let pane = ws.panes[&1].view.clone();
                    pane.update(cx, |pane, cx| pane.set_status(info.clone(), cx));
                    ws.on_pane_status(1, &info, window, cx);
                    let agent = ws.agent_of(1, cx).is_some();
                    let shows = (ws.pane_state(1, cx), agent, ws.bell_rings);
                    if looks {
                        ws.pulse_seen(1, cx);
                    }
                    shows
                })
            });
            super::wait_until_ended(&view, cx);
            cx.update(|_, cx| {
                view.update(cx, |ws, _| {
                    ws.ssh_panes.get_mut(&1).unwrap().ladder = Default::default()
                })
            });
            shows
        };
        let asks = r#"{"k":"input","label":"Needs input","needsApproval":true}"#;
        let needs = Some(AgentState::NeedsYou);
        assert_eq!(reports(asks, false, cx), (needs, true, 1));
        assert_eq!(reports(asks, false, cx), (needs, true, 1), "told already");
        let done = r#"{"k":"done","label":"Done"}"#;
        assert_eq!(reports(done, true, cx), (Some(AgentState::Done), true, 1), "news");
        assert_eq!(reports(done, false, cx), (None, true, 1), "looked at already");
        // It ended while nobody was connected.
        let ended = r#"{"k":"idle","label":"Idle"}"#;
        assert_eq!(reports(ended, false, cx), (None, false, 1));
    }

    /// A server without tmux ends the agent with the connection. A new, empty one took its place, and
    /// nothing said where the conversation was.
    #[gpui::test]
    fn a_claude_that_starts_again_with_its_connection_says_how_to_go_on(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::servers::Servers;
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            Servers::install(window.window_handle().downcast::<super::Workspace>().unwrap(), cx);
        });
        let comes_back = |line: &str, tmux: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                crate::config::update(cx, |c| {
                    let mut c = c.clone();
                    let of = json!([{"id": "a", "name": "Box", "host": "-x", "keepAlive": true}]);
                    c.insert("sshProfiles".into(), of);
                    c
                });
                Servers::fake_tmux("a", tmux, cx);
                view.update(cx, |ws, cx| {
                    ws.panes.get_mut(&1).unwrap().refusal = None;
                    ws.panes.get_mut(&1).unwrap().launch = PaneLaunch {
                        start_command: Some("claude".into()),
                        ssh_session: Some("abcd1234".into()),
                        ..PaneLaunch::on_server(&place("a"))
                    };
                    ws.started_with(1, trunkr_core::agents::find("claude"), cx);
                    let info = trunkr_pulse::parse_pulse_osc(&format!("trunkr;{line}")).unwrap();
                    ws.panes[&1].view.update(cx, |pane, cx| pane.set_status(info, cx));
                    ws.messages = Default::default();
                    ws.ssh_ended_with(1, Some(255), String::new(), cx);
                    // The first try finds no way, the next one does.
                    ws.ssh_ended_with(1, Some(255), String::new(), cx);
                    ws.came_in(1, cx);
                    ws.came_in(1, cx);
                    ws.messages().into_iter().map(|(title, _)| title).collect::<Vec<_>>()
                })
            })
        };
        let done = r#"{"k":"done","label":"Done"}"#;
        assert_eq!(comes_back(done, false, cx), ["Claude Code started again"]);
        assert_eq!(comes_back(done, true, cx), [""; 0], "tmux kept it");
        let left = r#"{"k":"idle","label":"Idle"}"#;
        assert_eq!(comes_back(left, false, cx), [""; 0], "it had ended before");
    }

    /// Pane 1 in a window, its shell one that never started (the test runs it again itself).
    fn setup(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<super::Workspace>, &mut gpui::VisualTestContext) {
        use crate::config::AppConfig;
        use crate::pane::Shell;
        use trunkr_core::layout::Tabs;
        use trunkr_core::palette::ThemeId;
        use trunkr_core::shell::PaneLaunch;
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
            crate::theme::activate(
                trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
                None,
                cx,
            );
        });
        // A real shell starts below, whose pty threads wake its tasks from outside the test's.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let tabs = Tabs::new(&[(1, PaneLaunch::default())]);
            let none = || "none".to_owned();
            let shell = Shell::start_pane(
                Err(none()),
                Some(none()),
                trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
            )
            .unwrap();
            let mut ws = super::Workspace::new(
                tabs,
                vec![(1, PaneLaunch::default(), shell)],
                launcher,
                false,
                window,
                cx,
            );
            ws.boot = super::super::Boot::Gone;
            ws
        });
        super::wait_until_ended(&view, cx);
        (view, cx)
    }

    const TEST_SHELL: &str = if cfg!(windows) { "cmd" } else { "sh" };

    /// #419: an agent at a permission prompt when its shell died no longer blinks, waits or takes
    /// a reply.
    #[gpui::test]
    fn a_shell_that_exits_ends_its_agents_status(cx: &mut gpui::TestAppContext) {
        use trunkr_pulse::{PulseInfo, Status};
        let (view, cx) = setup(cx);
        let asking =
            PulseInfo { status: Status::Waiting, needs_approval: true, ..PulseInfo::default() };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(asking, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.blink_color_of(1, cx).is_some() && ws.send_route(1, cx).is_some());
        });
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.shell_exited(1, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let info = ws.pulse_of(1, cx).unwrap();
            assert_eq!(info.status, Status::Exited);
            assert!(info.label == "Not started" && !info.needs_approval, "{info:?}");
            assert!(ws.blink_color_of(1, cx).is_none(), "a dead pane does not blink");
            assert!(ws.send_route(1, cx).is_none(), "nobody reads a reply");
        });
    }

    /// The button that was pressed leaves with its overlay: what is typed next goes to the pane.
    #[gpui::test]
    fn stop_on_a_lost_connection_hands_the_pane_the_keyboard(cx: &mut gpui::TestAppContext) {
        use super::{Ended, EndedState, Press, SshPaneState};
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            window.blur(cx);
            view.update(cx, |ws, cx| {
                let at = std::time::Instant::now();
                let _timer = gpui::Task::ready(());
                let state = EndedState::Waiting { at, _timer };
                let ended = Some(Ended::new(None, state));
                ws.ssh_panes.insert(1, SshPaneState { ended, ..SshPaneState::default() });
                ws.press_ended(1, Press::Stop, window, cx);
                assert!(ws.panes[&1].view.read(cx).focus_handle().is_focused(window));
            })
        });
        cx.update(|_, cx| {
            let look = view.read(cx).ssh_ended_look(1).expect("no overlay");
            assert_eq!(look.message, "Connection ended");
        });
    }

    /// A connection that comes back by itself leaves the keyboard where the user types: a commit
    /// message, Settings or an open file went on in the agent's prompt.
    #[gpui::test]
    fn a_pane_that_reconnects_by_itself_never_takes_the_keyboard(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        let typed_in_pane = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let pane = view.read(cx).panes[&1].view.read(cx);
                pane.focus_handle().is_focused(window)
            })
        };
        let reconnects = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let pane = ws.panes.get_mut(&1).unwrap();
                    pane.refusal = None;
                    pane.launch.ssh = Some(json!({"kind": "profile", "id": "a"}));
                    ws.ssh_ended_with(1, Some(255), String::new(), cx);
                    ws.restart_ended(1, true, window, cx);
                })
            });
            cx.run_until_parked();
        };
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |ws, cx| ws.activate(1, window, cx));
        });
        cx.run_until_parked();
        // The picker gives the keyboard back to the screen it came from: that one still shows while
        // the first try connects, and is gone at the next one.
        for lost in ["the old screen", "a try that failed"] {
            cx.dispatch_action(crate::workspace::OpenPicker::default());
            cx.run_until_parked();
            assert!(!typed_in_pane(cx));
            reconnects(cx);
            cx.update(|window, cx| {
                let ws = view.read(cx);
                assert_eq!(ws.active, 1);
                let (picker, _) = ws.open.picker.as_ref().expect("it stays open");
                assert!(picker.read(cx).has_focus(window, cx), "the pane took the keyboard");
                assert!(ws.ssh_panes[&1].before.is_some());
            });
            cx.dispatch_action(crate::picker::Dismiss);
            cx.run_until_parked();
            assert!(typed_in_pane(cx), "what is typed goes to {lost}");
        }
        reconnects(cx);
        assert!(typed_in_pane(cx), "the pane that had the keyboard keeps it");

        // A page or an open file in front stays there.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        cx.run_until_parked();
        reconnects(cx);
        assert!(cx.update(|_, cx| view.read(cx).on_home()) && !typed_in_pane(cx));
    }

    /// What the pane showed before stays over the new, empty one while it connects, for a minute
    /// at most.
    #[gpui::test]
    fn the_old_screen_stays_while_a_pane_connects_again(cx: &mut gpui::TestAppContext) {
        use super::{LOOK_EVERY, LOOKS, SshPaneState, Workspace};
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let old = ws.panes[&1].view.clone();
                let before = Some(Workspace::keep_screen(1, old, window, cx));
                let was_in = true;
                ws.ssh_panes.insert(1, SshPaneState { before, was_in, ..SshPaneState::default() });
            })
        });
        cx.update(|_, cx| {
            let look = view.read(cx).ssh_ended_look(1).expect("the old screen is gone");
            assert!(look.message.starts_with("Reconnecting"), "{}", look.message);
            assert!(look.before.is_some() && look.buttons.is_empty());
        });
        for _ in 0..=LOOKS {
            cx.executor().advance_clock(LOOK_EVERY);
            cx.run_until_parked();
        }
        cx.update(|_, cx| assert!(view.read(cx).ssh_ended_look(1).is_none(), "it stays for good"));
    }

    /// An attempt that fails leaves the old screen where it is, however long its ssh takes to end.
    #[test]
    fn an_ssh_that_says_why_it_failed_is_no_connection() {
        use super::connected;
        assert!(!connected("\u{1b}[?25h\r\n"));
        assert!(!connected("ssh: connect to host build.example port 22: Connection refused\r\n"));
        assert!(!connected(
            "ssh: Could not resolve hostname build.example: No such host is known."
        ));
        assert!(connected("Welcome to Ubuntu\r\n"));
        assert!(connected("me@build.example's password: "));
    }

    /// #424: a local pane (its launch has no target) whose shell never started says why, with
    /// Retry, not "Exited".
    #[gpui::test]
    fn a_local_pane_that_never_started_says_why(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.shell_exited(1, cx)));
        cx.update(|_, cx| {
            let look = view.read(cx).ssh_ended_look(1).expect("no overlay");
            assert_eq!(look.message, "none");
            assert_eq!(look.buttons.iter().map(|(_, l)| *l).collect::<Vec<_>>(), ["Try again"]);
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    /// Why a shell did not start: a short line on the pane, what the system said in its tooltip.
    /// In a narrow pane the line stays in it.
    #[gpui::test]
    fn why_a_shell_did_not_start_is_one_short_line_that_fits_its_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let why = "This folder's path is too long for a terminal, and more\nos error 267";
                ws.panes.get_mut(&1).unwrap().refusal = Some(why.into());
                ws.shell_exited(1, cx);
                let look = ws.ssh_ended_look(1).expect("no overlay");
                assert_eq!(look.message, "This folder's path is too long for a terminal, and more");
                assert_eq!(look.detail.as_deref(), Some("os error 267"));
                cx.notify();
            })
        });
        for width in [1000.0, 560.0] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(500.0)));
            cx.run_until_parked();
            let card = cx.debug_bounds("ended-card").expect("no card");
            let pane = cx.debug_bounds("pane-terminal-1").expect("no pane");
            assert!(
                card.left() >= pane.left() && card.right() <= pane.right(),
                "{card:?} {pane:?}"
            );
        }
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    /// #726: Retry on a pane that never started, once its shell is there: it counts again.
    #[gpui::test]
    fn retry_on_a_pane_that_never_started_is_live_once_it_starts(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                assert!(!ws.is_live(1));
                ws.panes.get_mut(&1).unwrap().launch.shell = Some(TEST_SHELL.into());
                ws.restart_ended(1, false, window, cx);
                assert!(ws.is_live(1), "the started shell does not count as running");
                ws.close_pane(1, window, cx);
            })
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_new_shell_or_account_on_an_ended_pane_is_live(cx: &mut gpui::TestAppContext) {
        let (view, cx) = setup(cx);
        // A shell, then an account.
        for account in [false, true] {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.shell_exited(1, cx)));
            cx.update(|_, cx| assert!(!view.read(cx).is_live(1)));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| match account {
                    // One that is there wherever the tests run ($SHELL may be unset).
                    false => ws.switch_shell(1, Some(TEST_SHELL.into()), window, cx),
                    true => ws.switch_account(1, Some("nobody".into()), window, cx),
                })
            });
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert!(ws.is_live(1), "the fresh shell counts as running");
                assert!(ws.ssh_ended_look(1).is_none(), "no overlay over it");
            });
        }
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }
}
