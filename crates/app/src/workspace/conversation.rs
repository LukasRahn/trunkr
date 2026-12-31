//! Which conversation a pane's agent is in: what the session snapshot records of it, and the next
//! start goes on with (`crate::resume`). Claude Code and OpenCode name theirs with each status.
//! Codex says only whether it works, so its conversation is looked up in its files as a turn begins
//! and, where they said nothing yet, as it ends (`trunkr_pulse::codex::thread_in`). Since 0.166 it
//! reports its status itself, as any program can, without a name: what kind of pane it is in says
//! that it is Codex ([`Workspace::codex_speaks`]).
//!
//! An agent that crashed or was ended by force says nothing: the pane's shell is asked whether a
//! program still runs in it ([`Workspace::watch_end`]). Its conversation then waits for the pane's
//! next start. It is forgotten only at the agent's own word that its session is over: one that the
//! user quit does not come back by itself.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, Context};
use trunkr_core::layout::PaneId;
use trunkr_pulse::agent_session::{Thread, next_agent_session, says_over};
use trunkr_pulse::codex::{Turn, Which, thread_in};
use trunkr_pulse::{Agent, Key, PulseInfo, Status};

use super::Workspace;
use crate::pane::{LIST_AGE, lately, runs_one, speaks};

/// How long after a turn began its first rows are looked for: they are on the disk by then.
const LOOK_AFTER: Duration = Duration::from_secs(4);
/// How often a pane is asked whether its agent still runs, or one whose question is up.
pub(super) const STILL_THERE: Duration = Duration::from_secs(2);
/// How long a start may take until its Codex runs: with none by then, there is none.
const START: Duration = Duration::from_secs(60);
/// How long a shell may run programs of its own as it starts (its profile's).
const SETTLED: Duration = Duration::from_secs(15);

/// A turn of the Codex in a pane.
#[derive(Clone, Copy)]
pub(super) struct CodexTurn {
    began: SystemTime,
    /// Its conversation was found.
    found: bool,
}

impl Workspace {
    /// Pane `pane`'s agent has the new status `info`: what the pane remembers follows it. Not once
    /// the quit is decided: the shells end then, and what each pane remembers now is what the last
    /// snapshot must record.
    pub(super) fn follow_conversation(
        &mut self,
        pane: PaneId,
        info: &PulseInfo,
        cx: &mut Context<Self>,
    ) {
        if self.quit.under_way {
            return;
        }
        let codex = self.codex_speaks(pane, info, cx);
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let ssh = p.launch.ssh.is_some();
        let next = next_agent_session(p.agent.remembered.as_ref(), Some(info), ssh);
        if info.status == Status::Exited || info.key == Some(Key::Idle) {
            // The next one in the pane loads what there is then.
            p.agent.had = None;
            p.agent.runs = super::programs::Runs::New;
        }
        if next.is_none() {
            let over = p.agent.remembered.as_ref().is_some_and(|thread| says_over(info, thread));
            p.agent.gone(over);
            // Its last word can come after its end was seen. A nameless one is Codex's, unless
            // another program came after it: the word is that one's then.
            let others = p.agent.others_spoke;
            p.agent.waits.take_if(|thread| {
                let named = info.sid.is_some() || thread.agent == Agent::Codex && !others;
                named && says_over(info, thread)
            });
            p.agent.others_spoke |= info.status != Status::Exited && info.key != Some(Key::Idle);
        }
        if next.is_none() && info.status == Status::Exited {
            // Its shell ended: the last screen stays, and the name it is known by.
            p.agent.remembered = None;
        } else {
            self.set_conversation(pane, next, info.cwd.as_deref(), cx);
        }
        self.tell_hook(pane);
        let Some(p) = self.panes.get_mut(&pane) else { return };
        // A question in the middle of a turn does not end it.
        let asks = info.status == Status::Waiting && p.agent.codex_turn.is_some();
        let works = codex && (info.status == Status::Working || asks) && !ssh;
        // Its rows are found by the time it began: when Codex said so, not when that was read.
        let began = p.view.read(cx).turn_began(info);
        // One that was over before anybody looked.
        let unseen = began.filter(|_| codex && !ssh && p.agent.codex_turn.is_none());
        let unseen = unseen.filter(|began| p.agent.codex_began.is_none_or(|last| *began > last));
        let unseen = unseen.map(|began| CodexTurn { began, found: false });
        match (works, p.agent.codex_turn.or(unseen.filter(|_| !works))) {
            (true, None) => {
                let began = began.unwrap_or_else(SystemTime::now);
                p.agent.codex_began = Some(began);
                p.agent.codex_turn = Some(CodexTurn { began, found: false });
                self.look_for_thread(pane, began, LOOK_AFTER, cx);
            }
            (false, Some(turn)) => {
                p.agent.codex_began = Some(turn.began);
                p.agent.codex_turn = None;
                if codex {
                    if !turn.found {
                        self.look_for_thread(pane, turn.began, Duration::ZERO, cx);
                    }
                    self.codex_turn_over(pane, turn.began, cx);
                    self.look_for_title(pane, cx);
                }
            }
            _ => {}
        }
    }

    /// Whether pane `pane`'s status `info` is that of a Codex in it: read off its title, or its own
    /// report.
    pub(super) fn codex_speaks(&self, pane: PaneId, info: &PulseInfo, cx: &App) -> bool {
        let codex = Agent::Codex.name();
        match info.agent {
            Agent::Codex => true,
            Agent::Program => {
                info.key != Some(Key::Idle)
                    && self.agent_of(pane, cx).is_some_and(|def| def.id == codex)
            }
            Agent::Claude | Agent::OpenCode => false,
        }
    }

    /// Looks, `after` from now and off the UI thread, for the conversation of pane `pane`'s Codex
    /// that a turn began in at `began`.
    fn look_for_thread(
        &self,
        pane: PaneId,
        began: SystemTime,
        after: Duration,
        cx: &mut Context<Self>,
    ) {
        let Some(started) = self.panes.get(&pane).map(|p| p.started) else { return };
        cx.spawn(async move |this, cx| {
            if !after.is_zero() {
                cx.background_executor().timer(after).await;
            }
            let look = this.update(cx, |ws, _| ws.codex_look(pane, started, began));
            let Ok(Some((home, turn))) = look else { return };
            let found = cx.background_executor().spawn(async move { thread_in(&home, &turn) });
            let found = found.await;
            let _ = this.update(cx, |ws, cx| ws.take_thread(pane, started, began, found, cx));
        })
        .detach();
    }

    /// Where that look goes and what it is for; `None` once the pane started again (`started`: when
    /// it had) or another agent is in it.
    pub(super) fn codex_look(
        &self,
        pane: PaneId,
        started: Instant,
        began: SystemTime,
    ) -> Option<(PathBuf, Turn)> {
        let p = self.panes.get(&pane).filter(|p| p.started == started)?;
        let known = match &p.agent.remembered {
            Some(Thread { agent: Agent::Codex, id }) => Some(id.clone()),
            Some(_) => return None,
            None => None,
        };
        // Without its account a pane runs as Codex's own.
        let account = p.launch.account.as_deref().filter(|_| p.account_error.is_none());
        let home = self.launcher.codex_home(account)?;
        let folders = std::iter::once(p.cwd.clone()).chain(p.git.reported().map(PathBuf::from));
        let taken = self.codex_threads_beside(pane).map(str::to_owned).collect();
        Some((home, Turn { began, folders: folders.collect(), known, taken }))
    }

    /// The Codex conversations the panes but `pane` are in.
    fn codex_threads_beside(&self, pane: PaneId) -> impl Iterator<Item = &str> {
        let others = self.panes.iter().filter(move |(id, _)| **id != pane);
        others.filter_map(|(_, p)| match &p.agent.remembered {
            Some(Thread { agent: Agent::Codex, id }) => Some(id.as_str()),
            _ => None,
        })
    }

    /// What the look for the turn of `began` found.
    fn take_thread(
        &mut self,
        pane: PaneId,
        started: Instant,
        began: SystemTime,
        found: Which,
        cx: &mut Context<Self>,
    ) {
        if self.quit.under_way {
            return;
        }
        let thread = match found {
            Which::Nothing => return,
            // Its own is not known any more: it would be there too.
            Which::Several => None,
            // Another pane's look was faster.
            Which::One(id) if self.codex_threads_beside(pane).any(|other| other == id) => return,
            Which::One(id) => Thread::new(Agent::Codex, &id),
        };
        // Codex may have ended meanwhile, or another agent come.
        if !self.pulse_of(pane, cx).is_some_and(|info| self.codex_speaks(pane, &info, cx)) {
            return;
        }
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.started == started) else { return };
        if let Some(turn) = p.agent.codex_turn.as_mut().filter(|turn| turn.began == began) {
            turn.found = thread.is_some();
        }
        self.set_conversation(pane, thread, None, cx);
        self.watch_end(pane, cx);
    }

    /// As long as pane `pane` has an agent ([`Workspace::ends_unsaid`]): looks every
    /// [`STILL_THERE`] whether one runs in its shell. Once it has ended, nothing shows it any more
    /// ([`Workspace::agent_ended`]).
    pub(super) fn watch_end(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if !self.ends_unsaid(pane, cx) {
            return;
        }
        let Some(p) = self.panes.get_mut(&pane).filter(|p| !p.agent.end_watched) else { return };
        p.agent.end_watched = true;
        let started = p.started;
        cx.spawn(async move |this, cx| {
            // An agent spoke, or ran on while the app was closed; and the last look saw none.
            let (mut spoke, mut empty) = (false, false);
            loop {
                cx.background_executor().timer(STILL_THERE).await;
                let pid = this.update(cx, |ws, cx| {
                    let unsaid = ws.ends_unsaid(pane, cx);
                    let p = ws.panes.get_mut(&pane).filter(|p| p.started == started)?;
                    let view = p.view.read(cx);
                    let speaks = view.pulse().is_some_and(speaks);
                    let (pid, ran_on) = (view.pid().filter(|_| unsaid), view.ran_on());
                    p.agent.end_watched = pid.is_some();
                    Some((pid?, speaks, ran_on))
                });
                let Ok(Some((pid, speaks, ran_on))) = pid else { return };
                let since = lately(LIST_AGE);
                // One that started since that list is not in it.
                let runs = async move { runs_one(pid, since) || runs_one(pid, Instant::now()) };
                let runs = cx.background_executor().spawn(runs).await;
                spoke |= ran_on || runs && speaks;
                // What a shell runs as it starts is not the agent, unless one speaks by then. One that
                // ran while the app was closed may have ended before it was back.
                let sees = spoke || runs && started.elapsed() > SETTLED;
                let over = this.update(cx, |ws, cx| {
                    let p = ws.panes.get_mut(&pane).filter(|p| p.started == started)?;
                    p.view.update(cx, |view, cx| view.note_program(runs, cx));
                    p.agent.seen |= sees;
                    let ended = !runs && (p.agent.seen || started.elapsed() > START);
                    // Between two programs of a slow start none runs for a moment.
                    if ended && (spoke || empty) {
                        ws.agent_ended(pane, started, cx);
                        return None;
                    }
                    empty = ended;
                    Some(())
                });
                if !matches!(over, Ok(Some(()))) {
                    return;
                }
            }
        })
        .detach();
    }
}

/// Whether pane `p` remembers a conversation of Codex's.
pub(super) fn in_codex(p: &super::Pane) -> bool {
    p.agent.remembered.as_ref().is_some_and(|thread| thread.agent == Agent::Codex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::path::Path;

    /// Conversation `n` of this run: Codex's home is one for all runs of the tests, so another
    /// run's file must never be taken for it.
    fn id(n: u16) -> String {
        format!("019b5a00-{n:04}-7222-8333-{:012x}", std::process::id())
    }

    /// A conversation's file, there as long as the test wants it, a failed one too.
    struct Begun(PathBuf);

    impl Drop for Begun {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A window whose pane 1 works in the folder, and Codex's own home there.
    fn pane_in<'a>(
        folder: &Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (gpui::Entity<Workspace>, PathBuf, &'a mut gpui::VisualTestContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        let home = view.read_with(cx, |ws, _| ws.launcher.codex_home(None)).unwrap();
        let test_home = trunkr_config::paths::replaced_home().expect("a test's own home");
        assert!(home.starts_with(test_home), "never the user's: {}", home.display());
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let launch = trunkr_core::shell::PaneLaunch::default();
                // One that ended would end its agent's session at any moment.
                let (shell, runs) = crate::pane::Shell::silent("");
                std::mem::forget(runs);
                ws.new_pane(1, shell, launch, window, cx);
                ws.panes.get_mut(&1).unwrap().cwd = folder.to_path_buf();
            })
        });
        (view, home, cx)
    }

    /// Conversation `id` begins its turn now, in `folder`: its file.
    fn begin(home: &Path, folder: &Path, id: &str) -> Begun {
        let day = home.join("sessions").join("2026").join("12").join("25");
        std::fs::create_dir_all(&day).unwrap();
        let file = day.join(format!("rollout-2026-12-25T01-00-00-{id}.jsonl"));
        let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let meta = serde_json::json!({"id": id, "cwd": folder, "source": "cli"});
        let message = serde_json::json!({"type": "user_message", "message": "go"});
        let mut rows = std::fs::File::create(&file).unwrap();
        for (kind, payload) in [("session_meta", meta), ("event_msg", message)] {
            let row = serde_json::json!({"timestamp": at, "type": kind, "payload": payload});
            writeln!(rows, "{row}").unwrap();
        }
        Begun(file)
    }

    /// Codex as it is since 0.166, typed by hand: its own report has no name, the title has. A
    /// turn that failed ends no conversation, the report's `clear` does.
    #[gpui::test]
    fn a_codex_that_reports_its_own_status_keeps_its_conversation(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, home, cx) = pane_in(folder.path(), cx);
        let pulse = serde_json::json!({"settings": {"pulse": {"enabled": true}}});
        let config = serde_json::from_value(pulse).unwrap();
        cx.update(|_, cx| cx.set_global(crate::pulse::PulseSettings::from_config(&config)));
        let hears = |report: &str, title: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.hear(report, title, cx));
            });
            cx.executor().advance_clock(LOOK_AFTER + Duration::from_millis(100));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let thread = ws.panes[&1].agent.remembered.clone();
                (ws.agent_of(1, cx).map(|def| def.id), thread.map(|t| t.id))
            })
        };
        let found = (Some("codex"), Some(id(3)));
        assert_eq!(hears("state=idle", "shop", cx), (None, None));
        let _file = begin(&home, folder.path(), &id(3));
        assert_eq!(hears("state=working", "shop", cx), (None, None), "it may be any program");
        assert_eq!(hears("", "\u{2819} shop", cx), found);
        assert_eq!(hears("state=error", "shop", cx), found);
        assert_eq!(hears("state=done", "shop", cx), found);
        assert_eq!(hears("state=clear", "shop", cx), (None, None));
    }

    /// The snapshot records the conversation a pane's Codex began its turn in, follows it into a
    /// new one, and keeps that when Codex ends without a word; Claude Code's status puts its own there.
    #[gpui::test]
    fn the_snapshot_records_the_conversation_of_a_panes_codex(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, home, cx) = pane_in(folder.path(), cx);
        let begin = |id: &str| begin(&home, folder.path(), id);
        let says = |agent, status, sid: Option<&str>, cx: &mut gpui::VisualTestContext| {
            let info =
                PulseInfo { agent, status, sid: sid.map(str::to_owned), ..PulseInfo::default() };
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
            cx.executor().advance_clock(LOOK_AFTER + Duration::from_millis(100));
            cx.run_until_parked();
        };
        let leaf = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| view.read(cx).session_state().0).to_string()
        };
        let thread = |id: &str| format!(r#""agentThread":{{"agent":"codex","id":"{id}"}}"#);

        let (first, second) = (id(1), id(2));
        let file = begin(&first);
        says(Agent::Codex, Status::Working, None, cx);
        assert!(leaf(cx).contains(&thread(&first)), "{}", leaf(cx));
        says(Agent::Codex, Status::Done, None, cx);
        assert!(leaf(cx).contains(&thread(&first)), "its end keeps it");
        // `/new`: the first one's file goes, as its turn would be old by then.
        drop(file);
        let _file = begin(&second);
        says(Agent::Codex, Status::Working, None, cx);
        assert!(leaf(cx).contains(&thread(&second)), "{}", leaf(cx));

        view.update(cx, |ws, cx| ws.agent_over(1, cx));
        assert!(
            leaf(cx).contains(&thread(&second)),
            "ended by force, it goes on at the next start"
        );
        // Another program in its shell ends: that word is no late one of Codex's.
        let clear = |cx: &mut gpui::VisualTestContext| {
            let pane = cx.update(|_, cx| view.read(cx).panes[&1].view.clone());
            let clear = trunkr_pulse::program::cleared();
            cx.update(|_, cx| pane.update(cx, |pane, cx| pane.set_status(clear, cx)));
            cx.run_until_parked();
        };
        says(Agent::Program, Status::Working, None, cx);
        clear(cx);
        assert!(leaf(cx).contains(&thread(&second)), "{}", leaf(cx));
        // Its own comes with nothing in between.
        view.update(cx, |ws, cx| {
            ws.set_conversation(1, Thread::new(Agent::Codex, &second), None, cx);
            ws.agent_over(1, cx);
        });
        assert!(leaf(cx).contains(&thread(&second)), "{}", leaf(cx));
        clear(cx);
        assert!(!leaf(cx).contains(&second), "it was quit: {}", leaf(cx));
        says(Agent::Claude, Status::Done, Some("claudes-own"), cx);
        assert!(leaf(cx).contains(r#""agentSession":"claudes-own""#), "{}", leaf(cx));
    }

    /// Only the session a pane is in takes the prompts queued for it: the hook is told which one
    /// that is, also after a `/clear`, and none once it ended. That it spoke at all says that it
    /// runs here.
    #[gpui::test]
    fn the_hook_hears_which_session_a_pane_is_in(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, _, cx) = pane_in(folder.path(), cx);
        let file = view.update(cx, |ws, _| {
            assert!(!ws.claude_spoke());
            ws.launcher.set_queues(folder.path().into(), "key");
            // As the hook reads it.
            ws.launcher.queue_root().unwrap().join("pane-1").join("session-id")
        });
        let says = |key: Key, sid: &str, cx: &mut gpui::VisualTestContext| {
            let (status, sid) = (key.status(), Some(sid.to_owned()));
            let info = PulseInfo { status, key: Some(key), sid, ..PulseInfo::default() };
            cx.update(|_, cx| {
                let pane = view.read(cx).panes[&1].view.clone();
                pane.update(cx, |pane, cx| pane.set_status(info, cx));
            });
            cx.run_until_parked();
            std::fs::read_to_string(&file).ok()
        };
        assert_eq!(says(Key::Ready, "one", cx).as_deref(), Some("one"));
        assert_eq!(says(Key::Thinking, "two", cx).as_deref(), Some("two"));
        assert_eq!(says(Key::Idle, "two", cx), None);
        view.read_with(cx, |ws, _| assert!(ws.claude_spoke()));
    }

    /// An agent started for another one goes on with its account if it is the same agent, System
    /// too, else with the default of its own. A pane counts for its account before its agent says a
    /// word.
    #[gpui::test]
    fn an_agent_beside_another_has_an_account_of_its_own(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (view, _, cx) = pane_in(folder.path(), cx);
        let config = serde_json::from_value(serde_json::json!({
            "claudeAccounts": [
                {"id": "w", "name": "Work", "kind": "login"},
                {"id": "h", "name": "Home", "kind": "login"}
            ],
            "agentAccounts": [{"id": "t", "agent": "codex", "name": "Team", "kind": "login"}],
            "settings": {"defaultClaudeAccountId": "w"}
        }));
        let config = config.unwrap();
        view.update(cx, |ws, _| ws.launcher.reload(&config));
        let on = |ws: &Workspace| ["w", "h"].map(|id| ws.open_on("claude", id));
        view.update(cx, |ws, _| {
            ws.panes.get_mut(&1).unwrap().launch.account = Some("w".into());
            assert_eq!(on(ws), [true, false]);
        });
        // Pane 1 runs `agent` on `account`: the account of a pane it starts `line` in.
        let beside =
            |agent, account: Option<&str>, line: &str, cx: &mut gpui::VisualTestContext| {
                let sid = Some("its-own".to_owned());
                let info = PulseInfo { agent, status: Status::Done, sid, ..PulseInfo::default() };
                view.update(cx, |ws, _| {
                    ws.panes.get_mut(&1).unwrap().launch.account = account.map(str::to_owned);
                });
                cx.update(|_, cx| {
                    let pane = view.read(cx).panes[&1].view.clone();
                    pane.update(cx, |pane, cx| pane.set_status(info, cx));
                });
                cx.run_until_parked();
                view.read_with(cx, |ws, cx| ws.account_beside(1, line, cx))
            };
        assert_eq!(beside(Agent::Codex, Some("t"), "claude", cx).as_deref(), Some("w"));
        assert_eq!(beside(Agent::Codex, None, "claude", cx).as_deref(), Some("w"));
        assert_eq!(beside(Agent::Codex, Some("t"), "npm run dev", cx).as_deref(), Some("t"));
        assert_eq!(beside(Agent::Claude, None, "claude", cx), None, "System, as picked");
        assert_eq!(beside(Agent::Claude, None, "codex", cx), None);
        assert_eq!(beside(Agent::Claude, Some("h"), "claude", cx).as_deref(), Some("h"));
        view.read_with(cx, |ws, _| assert_eq!(on(ws), [false, true]));
    }
}
