//! Which conversation a pane's agent is in: what the session snapshot records of it, and the next
//! start goes on with (`crate::resume`). Claude Code and OpenCode name theirs with each status.
//! Codex says only whether it works, so its conversation is looked up in its files as a turn begins
//! and, where they said nothing yet, as it ends (`trunkr_pulse::codex::thread_in`); and since
//! nothing tells that Codex ended, the pane's shell is asked whether a program still runs in it.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use gpui::Context;
use trunkr_core::layout::PaneId;
use trunkr_pulse::agent_session::{Thread, next_agent_session};
use trunkr_pulse::codex::{Turn, Which, thread_in};
use trunkr_pulse::{Agent, PulseInfo, Status};

use super::Workspace;

/// How long after a turn began its first rows are looked for: they are on the disk by then.
const LOOK_AFTER: Duration = Duration::from_secs(4);
/// How often a pane whose Codex conversation is known is asked whether Codex still runs.
const STILL_THERE: Duration = Duration::from_secs(2);
/// How long a start may take until its Codex runs: with none by then, there is none.
const START: Duration = Duration::from_secs(60);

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
        let Some(p) = self.panes.get_mut(&pane) else { return };
        let ssh = p.launch.ssh.is_some();
        p.agent.remembered = next_agent_session(p.agent.remembered.as_ref(), Some(info), ssh);
        let works = info.agent == Agent::Codex && info.status == Status::Working && !ssh;
        match (works, p.agent.codex_turn) {
            (true, None) => {
                let began = SystemTime::now();
                p.agent.codex_turn = Some(CodexTurn { began, found: false });
                self.look_for_thread(pane, began, LOOK_AFTER, cx);
            }
            (false, Some(turn)) => {
                p.agent.codex_turn = None;
                if !turn.found && info.agent == Agent::Codex {
                    self.look_for_thread(pane, turn.began, Duration::ZERO, cx);
                }
            }
            _ => {}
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
    fn codex_look(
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
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.started == started) else { return };
        // Codex may have ended meanwhile, or another agent come.
        if p.view.read(cx).pulse().is_none_or(|info| info.agent != Agent::Codex) {
            return;
        }
        if let Some(turn) = p.agent.codex_turn.as_mut().filter(|turn| turn.began == began) {
            turn.found = thread.is_some();
        }
        p.agent.remembered = thread;
        self.watch_codex(pane, true, cx);
    }

    /// As long as pane `pane` remembers a conversation of Codex's: looks every [`STILL_THERE`]
    /// whether the pane's shell has a program running, and forgets it once Codex has ended, as
    /// Claude Code's is forgotten at its session's end. `ran`: it is known to have run.
    pub(super) fn watch_codex(&mut self, pane: PaneId, ran: bool, cx: &mut Context<Self>) {
        let Some(p) = self.panes.get_mut(&pane).filter(|p| in_codex(p) && !p.agent.codex_watched)
        else {
            return;
        };
        p.agent.codex_watched = true;
        let started = p.started;
        cx.spawn(async move |this, cx| {
            let mut ran = ran;
            loop {
                cx.background_executor().timer(STILL_THERE).await;
                let pid = this.update(cx, |ws, cx| {
                    let p = ws.panes.get_mut(&pane).filter(|p| p.started == started)?;
                    let pid = p.view.read(cx).pid().filter(|_| in_codex(p));
                    p.agent.codex_watched = pid.is_some();
                    pid
                });
                let Ok(Some(pid)) = pid else { return };
                let runs = async move { trunkr_askpass::peer::has_children(pid) };
                let runs = cx.background_executor().spawn(runs).await;
                ran |= runs;
                if !runs && (ran || started.elapsed() > START) {
                    let _ = this.update(cx, |ws, _| ws.codex_ended(pane, started));
                    return;
                }
            }
        })
        .detach();
    }

    fn codex_ended(&mut self, pane: PaneId, started: Instant) {
        let quits = self.quit.under_way;
        let Some(p) = self.panes.get_mut(&pane).filter(|p| p.started == started) else { return };
        p.agent.codex_watched = false;
        if in_codex(p) && !quits {
            p.agent.remembered = None;
        }
    }
}

/// Whether pane `p` remembers a conversation of Codex's.
fn in_codex(p: &super::Pane) -> bool {
    p.agent.remembered.as_ref().is_some_and(|thread| thread.agent == Agent::Codex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const FIRST: &str = "019b5a00-1111-7222-8333-94445555aaaa";
    const SECOND: &str = "019b5a00-2222-7222-8333-94445555aaaa";

    /// The snapshot records the conversation a pane's Codex began its turn in, follows it into a
    /// new one, and has none once Codex ended; Claude Code's status puts its own there.
    #[gpui::test]
    fn the_snapshot_records_the_conversation_of_a_panes_codex(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let home = view.read_with(cx, |ws, _| ws.launcher.codex_home(None)).unwrap();
        let test_home = trunkr_config::paths::replaced_home().expect("a test's own home");
        assert!(home.starts_with(test_home), "never the user's: {}", home.display());
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let launch = trunkr_core::shell::PaneLaunch::default();
                ws.new_pane(1, crate::pane::Shell::idle(), launch, window, cx);
                ws.panes.get_mut(&1).unwrap().cwd = folder.path().to_path_buf();
            })
        });

        let day = home.join("sessions").join("2026").join("12").join("25");
        let begin = |id: &str| {
            std::fs::create_dir_all(&day).unwrap();
            let file = day.join(format!("rollout-2026-12-25T01-00-00-{id}.jsonl"));
            let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
            let meta = serde_json::json!({"id": id, "cwd": folder.path(), "source": "cli"});
            let message = serde_json::json!({"type": "user_message", "message": "go"});
            let mut rows = std::fs::File::create(&file).unwrap();
            for (kind, payload) in [("session_meta", meta), ("event_msg", message)] {
                let row = serde_json::json!({"timestamp": at, "type": kind, "payload": payload});
                writeln!(rows, "{row}").unwrap();
            }
            file
        };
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

        let mut files = vec![begin(FIRST)];
        says(Agent::Codex, Status::Working, None, cx);
        assert!(leaf(cx).contains(&thread(FIRST)), "{}", leaf(cx));
        says(Agent::Codex, Status::Done, None, cx);
        assert!(leaf(cx).contains(&thread(FIRST)), "its end keeps it");
        // `/new`: the first one's file goes, as its turn would be old by then.
        std::fs::remove_file(files.remove(0)).unwrap();
        files.push(begin(SECOND));
        says(Agent::Codex, Status::Working, None, cx);
        assert!(leaf(cx).contains(&thread(SECOND)), "{}", leaf(cx));

        view.update(cx, |ws, _| ws.codex_ended(1, ws.panes[&1].started));
        assert!(!leaf(cx).contains("agentThread"), "Codex ended");
        says(Agent::Claude, Status::Done, Some("claudes-own"), cx);
        assert!(leaf(cx).contains(r#""agentSession":"claudes-own""#), "{}", leaf(cx));
        std::fs::remove_file(files.remove(0)).unwrap();
    }
}
