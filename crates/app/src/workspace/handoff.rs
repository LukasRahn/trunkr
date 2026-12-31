//! The summary an agent writes for the one that goes on where it is ([`super::continue_with`]). In
//! the code that is a handoff and its brief. The rules are `trunkr_pulse::handoff`'s. The request is
//! typed at its prompt, or waits for its turn's end while the agent works (`send::send_line`); the
//! follow-up is typed once the new agent is ready. The old pane is never touched after the
//! request, and no brief is ever deleted.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AppContext as _, AsyncWindowContext, Context, WeakEntity, Window, WindowHandle};
use trunkr_core::layout::{self, PaneId};
use trunkr_pulse::handoff::{
    HANDOFFS_DIR, TICK_MS, Turn, Wait, brief_in_full, brief_request_line, brief_written,
    follow_up_line, look, next_turn,
};
use trunkr_pulse::queue;
use trunkr_pulse::send::{Route, agent_line};
use trunkr_pulse::state::AgentState;
use trunkr_ui::mono_ms;
use uuid::Uuid;

use super::continue_with::{Goes, NOT_IN_TAB, Told};
use super::send::{Sent, send_line};
use super::{Message, Workspace};

const GONE: &str = "the pane is gone";
const NO_SUMMARY: &str = "the agent wrote no summary";
const ENDED: &str = "the agent has ended";
const AT_LIMIT: &str = "the agent is at its limit";

/// A conversation that is on its way to another agent, until that one's pane is open.
pub(super) struct Handoff {
    /// Its brief, which tells it from a later one of the same pane.
    path: PathBuf,
    /// The request waits in the agent's queue under this name.
    queued: Option<String>,
    /// Who the summary is for.
    to: &'static str,
}

impl Workspace {
    /// What pane `pane`'s header says while its agent writes for the one that goes on.
    pub(super) fn handoff_hint(&self, pane: PaneId) -> Option<String> {
        let handoff = self.handoffs.get(&pane)?;
        let waits = handoff.queued.as_ref().is_some_and(|entry| self.has_queued(pane, entry));
        Some(match waits {
            true => "Waits for the agent".to_owned(),
            false => format!("Writes a summary for {}", handoff.to),
        })
    }

    /// Whether the conversation of pane `pane` is on its way to another agent.
    pub(super) fn goes_on_elsewhere(&self, pane: PaneId) -> bool {
        self.handoffs.contains_key(&pane)
    }

    /// A new file for a brief, whose name ends in `end`; `None`: there is no folder for it. Eight
    /// digits: the path is read in an agent's input, and a data folder keeps few briefs.
    pub(super) fn brief_file(&self, end: &str, cx: &Context<Self>) -> Option<PathBuf> {
        let dir = crate::config::data_dir(cx).map(|d| d.join(HANDOFFS_DIR));
        let dir = dir.filter(|dir| fs::create_dir_all(dir).is_ok())?;
        let id = Uuid::new_v4().simple().to_string();
        Some(dir.join(format!("{}{end}", &id[..8])))
    }

    /// Whether queued prompt `entry` of `pane` is the request for a brief: none of the user's.
    pub(super) fn is_request(&self, pane: PaneId, entry: &str) -> bool {
        self.handoffs.get(&pane).is_some_and(|h| h.queued.as_deref() == Some(entry))
    }

    /// Nobody goes on after all. An agent that writes already writes to its end.
    pub(super) fn stop_handoff(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if let Some(entry) = self.handoffs.remove(&pane).and_then(|handoff| handoff.queued) {
            self.withdraw(pane, &entry, cx);
        }
        self.redraw_header(pane, cx);
    }

    /// Pane `pane`'s agent writes a summary, and `goes` opens and reads it. One per pane until that
    /// is open: a second one would ask for a second brief. Where none comes, `goes` reads the end of
    /// the conversation instead.
    pub(super) fn start_handoff(
        &mut self,
        pane: PaneId,
        goes: Goes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main = self.main_window.downcast::<Workspace>();
        let Some((path, main)) = self.brief_file(".md", cx).zip(main) else {
            return self.continue_from_record(pane, goes, window, cx);
        };
        // Its header says so until the brief is there.
        let to = goes.def.name;
        self.handoffs.insert(pane, Handoff { path: path.clone(), queued: None, to });
        self.redraw_header(pane, cx);
        cx.spawn_in(window, async move |this, cx| {
            let written = await_brief(this.clone(), main, pane, &path, cx).await;
            let file = path.clone();
            let brief = cx.background_spawn(async move { fs::read_to_string(file).ok() }).await;
            let written = written.and_then(|()| brief.ok_or(NO_SUMMARY));
            // Whether it is still wanted: the user can stop it.
            let over = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                let own = ws.handoffs.get(&pane).is_some_and(|handoff| handoff.path == path);
                if own {
                    ws.handoffs.remove(&pane);
                    ws.redraw_header(pane, cx);
                }
                own
            };
            let told = this.update_in(cx, |ws, window, cx| {
                if !over(ws, cx) {
                    return;
                }
                let brief = match written {
                    Ok(brief) => brief,
                    Err(GONE) => return ws.not_continued(pane, GONE, goes, cx),
                    Err(why) => {
                        log::info!("no summary to continue with: {why}");
                        return ws.continue_from_record(pane, goes, window, cx);
                    }
                };
                let text = brief_in_full(&brief, "");
                let told = Some(Told { line: Some(follow_up_line(&path)), text });
                let done = Some(format!("{} goes on here", goes.def.name));
                let opened = ws.open_successor(pane, &goes, None, None, told, done, window, cx);
                if let Err(why) = opened {
                    ws.not_continued(pane, why, goes, cx);
                }
            });
            // Its window closed meanwhile: the header says no longer that a brief is written.
            if told.is_err() {
                let _ = this.update(cx, over);
            }
        })
        .detach();
    }

    /// Nobody goes on where the agent of `pane` is, and `why`; Try again asks once more.
    fn not_continued(&mut self, pane: PaneId, why: &str, goes: Goes, cx: &mut Context<Self>) {
        let name = self.pane_label(pane, cx).to_string();
        let said = Message::failed(name, format!("Not continued: {why}")).pane(pane);
        let said = match why {
            NOT_IN_TAB => said,
            _ => said.action("Try again", move |ws, window, cx| {
                ws.continue_with(pane, goes.clone(), window, cx)
            }),
        };
        self.say(said, cx);
    }

    /// No pane of `pane`'s tab stays maximized: that would hide the pane that just opened there.
    pub(super) fn unmaximize_tab_of(&mut self, pane: PaneId) {
        let Some(tab) = self.tabs.tab_of(pane).and_then(|i| self.tabs.tab(i)) else { return };
        let panes = layout::panes(&tab.tree);
        self.maximized.retain(|p| !panes.contains(p));
    }

    /// A given-up request takes its queue entry back: the agent would still get it at its next
    /// Stop, and spend a turn on a brief nobody reads. One already delivered is simply gone.
    pub(super) fn withdraw(&mut self, pane: PaneId, entry: &str, cx: &mut Context<Self>) {
        if let Some(root) = self.launcher.queue_root() {
            let _ = queue::remove(&root, &layout::leaf_id(pane), entry);
            self.refresh_queue(pane, cx);
        }
    }
}

/// Asks `pane`'s agent for the brief and waits for it, one look a tick. `Err` says why not.
async fn await_brief(
    this: WeakEntity<Workspace>,
    main: WindowHandle<Workspace>,
    pane: PaneId,
    path: &Path,
    cx: &mut AsyncWindowContext,
) -> Result<(), &'static str> {
    let line = agent_line(&brief_request_line(path)).ok_or(GONE)?;
    let asked = mono_ms() as i64;
    let queued = match send_line(main, pane, &line, false, cx).await {
        Sent::Typed => None,
        Sent::Queued(entry) => Some(entry),
        Sent::NoAgent => return Err(ENDED),
        Sent::NoPrompt => return Err("the agent's prompt is not on screen"),
        Sent::NotQueued => return Err("too much waits for the agent already"),
        Sent::NotSubmitted => return Err("the request is still in its prompt"),
    };
    if let Some(entry) = queued.clone() {
        let _ = this.update(cx, |ws, cx| match ws.handoffs.get_mut(&pane) {
            Some(handoff) if handoff.path == path => {
                handoff.queued = Some(entry);
                ws.refresh_queue(pane, cx);
            }
            // Stopped meanwhile.
            _ => ws.withdraw(pane, &entry, cx),
        });
    }
    let since = mono_ms();
    let mut turn = Turn::default();
    let mut before = false;
    loop {
        cx.background_executor().timer(Duration::from_millis(TICK_MS)).await;
        let looked = this.update(cx, |ws, cx| {
            let at_prompt = ws.send_route(pane, cx) == Some(Route::Type);
            let p = ws.panes.get(&pane)?;
            let since = p.pulse.since.filter(|(state, _)| *state != AgentState::Working);
            let rested = since.is_some_and(|(_, since)| since > asked);
            let writes = match p.limit.is_met() {
                true => Err(AT_LIMIT),
                false => ws.agent_of(pane, cx).map(|_| ()).ok_or(ENDED),
            };
            Some((at_prompt, rested, writes))
        });
        let Ok(Some((at_prompt, rested, writes))) = looked else { return Err(GONE) };
        let wanted = |ws: &Workspace| ws.handoffs.get(&pane).is_some_and(|h| h.path == path);
        if !this.read_with(cx, |ws, _| wanted(ws)).unwrap_or(false) {
            return Err(NO_SUMMARY);
        }
        let now = mono_ms();
        turn = next_turn(turn, at_prompt, rested, now);
        let written = brief_written(path);
        if let Err(why) = writes {
            // Nobody writes any more, nor reads what waits.
            if let Some(entry) = &queued {
                let _ = this.update(cx, |ws, cx| ws.withdraw(pane, entry, cx));
            }
            return if written { Ok(()) } else { Err(why) };
        }
        // A queued request's turn cannot be told from the ones before it.
        let back_for = turn.back_at.filter(|_| queued.is_none()).map(|at| now.saturating_sub(at));
        match look(now.saturating_sub(since), written, at_prompt, before, back_for) {
            Wait::Go => return Ok(()),
            Wait::Wait => before = written && at_prompt,
            Wait::Timeout => {
                if let Some(entry) = &queued {
                    let _ = this.update(cx, |ws, cx| ws.withdraw(pane, entry, cx));
                }
                return Err(NO_SUMMARY);
            }
            Wait::Stopped => return Err(NO_SUMMARY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::TestAppContext;
    use trunkr_core::agents::find;
    use trunkr_core::layout::Tabs;
    use trunkr_core::shell::PaneLaunch;

    fn to(id: &str) -> Goes {
        Goes { def: find(id).unwrap(), account: None, choice: None, chat: false }
    }

    /// A pane maximized in the tab would hide the new one, whichever pane of the tab it is, and
    /// another tab's stays as it is.
    #[gpui::test]
    fn the_new_panes_tab_comes_out_of_maximized(cx: &mut TestAppContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let plain = |id| (id, PaneLaunch::default());
            let mut tabs = Tabs::new(&[plain(1), plain(2)]);
            tabs.open_tab(3, &PaneLaunch::default());
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.maximized.extend([2, 3]);
                ws.unmaximize_tab_of(1);
                assert!(!ws.maximized.contains(&2));
                assert!(ws.maximized.contains(&3));
            })
        });
    }

    /// WHEN the agent ends while another one waits for its summary THEN the header says so no more,
    /// the request leaves its queue, and the other one opens all the same: it reads what is there.
    #[gpui::test]
    fn an_agent_that_ended_writes_no_summary(cx: &mut TestAppContext) {
        opens_all_the_same(cx, |ws, cx| ws.agent_over(1, cx));
    }

    /// The same where it meets its limit meanwhile: it would write once that is over.
    #[gpui::test]
    fn an_agent_at_its_limit_writes_no_summary(cx: &mut TestAppContext) {
        opens_all_the_same(cx, |ws, _| {
            ws.panes.get_mut(&1).unwrap().limit.wait_at(Some(None));
        });
    }

    fn opens_all_the_same(
        cx: &mut TestAppContext,
        stops: impl FnOnce(&mut Workspace, &mut Context<Workspace>),
    ) {
        use crate::workspace::send::tests::{reports, setup};
        use trunkr_pulse::{Agent, Key, Status};
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            cx.set_global(AppConfig(crate::config::load_isolated(folder.path())));
            let on = serde_json::json!({"enabled": true});
            cx.set_global(crate::pulse::PulseSettings(on));
            view.update(cx, |ws, cx| {
                ws.launcher.set_queues(folder.path().join("home"), "key");
                let pane = ws.panes[&1].view.clone();
                let works = reports(Agent::Claude, Status::Working, Key::Thinking);
                pane.update(cx, |pane, cx| pane.set_status(works, cx));
                ws.continue_with(1, to("claude"), window, cx);
            });
        });
        let look = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(TICK_MS));
            cx.run_until_parked();
            let root = cx.update(|_, cx| view.read(cx).launcher.queue_root()).unwrap();
            let waits = trunkr_pulse::queue::list(&root, &trunkr_core::layout::leaf_id(1)).len();
            (cx.update(|_, cx| view.read(cx).handoff_hint(1)), waits)
        };
        cx.run_until_parked();
        let before = cx.update(|_, cx| view.read(cx).panes.len());
        assert_eq!(look(cx), (Some("Waits for the agent".to_owned()), 1));
        cx.update(|_, cx| view.update(cx, stops));
        look(cx);
        assert_eq!(look(cx), (None, 0));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.messages().is_empty(), "{:?}", ws.messages());
            assert_eq!(ws.panes.len(), before + 1);
        });
    }

    /// The request is an Enter at Claude's prompt: it would send what the user typed there so far.
    /// So no summary is asked for, and the other agent reads the end of the conversation.
    #[gpui::test]
    fn no_request_goes_behind_the_users_own_words(cx: &mut TestAppContext) {
        use crate::workspace::send::tests::{CLAUDE, setup};
        use trunkr_pulse::{Key, PulseInfo, Status};
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx);
        let info =
            PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..PulseInfo::default() };
        let before = cx.update(|window, cx| {
            cx.set_global(AppConfig(crate::config::load_isolated(folder.path())));
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| {
                pane.feed_output(CLAUDE.as_bytes());
                pane.set_status(info, cx);
                pane.set_draft(true);
                pane.take_sent();
            });
            view.update(cx, |ws, cx| ws.continue_with(1, to("claude"), window, cx));
            view.read(cx).panes.len()
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&1].view.read(cx).take_sent(), "");
            assert!(ws.handoffs.is_empty() && ws.messages().is_empty());
            assert_eq!(ws.panes.len(), before + 1);
            // It is told in one line, in its prompt, where the end of that conversation is.
            let line = &ws.briefs[0].line;
            assert!(line.starts_with("You take over from Claude Code"), "{line}");
        });
    }
}
