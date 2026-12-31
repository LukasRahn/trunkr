//! The summary an agent writes for the one that goes on where it is ([`super::continue_with`]). In
//! the code that is a handoff and its brief. The rules are `trunkr_pulse::handoff`'s. The request is
//! typed at its prompt, or waits for its turn's end while the agent works (`send::send_line`); the
//! follow-up is typed once the new agent is ready. The old pane is never touched after the
//! request, and no brief is ever deleted.
//!
//! One that waits as the app ends goes on in the next run ([`Workspace::resume_handoffs`]): with the
//! summary, else with the end of the conversation. Where agents rest after a restart a message offers
//! that. It is struck off the list before anybody starts, so nobody starts twice.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui::{App, AppContext as _, AsyncWindowContext, Context, WeakEntity, Window, WindowHandle};
use trunkr_core::agents::find;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::{self, PaneId};
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::come_back::GoOn;
use trunkr_pulse::handoff::{
    HANDOFFS_DIR, HandOver, TICK_MS, Turn, Wait, brief_at_rest, brief_in_full, brief_request_line,
    brief_written, follow_up_line, look, next_turn,
};
use trunkr_pulse::queue;
use trunkr_pulse::send::{Route, agent_line};
use trunkr_pulse::state::AgentState;
use trunkr_ui::{flash_refused, mono_ms};
use uuid::Uuid;

use super::continue_with::{Goes, NO_TALK, NOT_IN_TAB, Told};
use super::send::{Sent, send_line};
use super::{Message, Workspace};
use crate::{agents, icons};

const GONE: &str = "the pane is gone";
const NO_SUMMARY: &str = "the agent wrote no summary";
const ENDED: &str = "the agent has ended";
const AT_LIMIT: &str = "the agent is at its limit";

/// The message that offers what the last run did not get done with.
const OFFERS: &str = "hand-over";
/// How many looks an agent has to come up after a restart of the app.
const COMES_UP: u64 = 30;

/// A conversation that is on its way to another agent, until that one's pane is open.
pub(super) struct Handoff {
    /// Its brief, which tells it from a later one of the same pane.
    path: PathBuf,
    /// The request waits in the agent's queue under this name.
    queued: Option<String>,
    /// Who the summary is for.
    to: &'static str,
    /// The conversation: the next run finds it by that ([`agents::hand_over`]).
    thread: Option<Thread>,
}

/// One of the last run that waits for the user's word.
pub(super) struct Offer {
    pane: PaneId,
    left: HandOver,
    goes: Goes,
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
        let under_way = self.handoffs.get(&pane).and_then(|h| h.queued.as_deref());
        let offered = self.handoff_offers.iter().filter(|offer| offer.pane == pane);
        let mut all = offered.filter_map(|offer| offer.left.queued.as_deref()).chain(under_way);
        all.any(|its| its == entry)
    }

    /// Pane `pane`'s hand over is over: its agent is asked for nothing any more. One that writes
    /// already writes to its end.
    pub(super) fn stop_handoff(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if let Some(handoff) = self.handoffs.remove(&pane) {
            self.settle_handoff(pane, handoff.thread.as_ref(), handoff.queued.as_deref(), cx);
        }
        self.redraw_header(pane, cx);
    }

    /// The conversation `thread` of pane `pane` is on its way to nobody any more, in the next run
    /// neither, and its request `queued` waits for nobody.
    fn settle_handoff(
        &mut self,
        pane: PaneId,
        thread: Option<&Thread>,
        queued: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = thread {
            agents::handed_over(thread, cx);
        }
        if let Some(entry) = queued {
            self.withdraw(pane, entry, cx);
        }
    }

    /// Pane `pane` closes: nobody goes on where it was.
    pub(super) fn forget_handoff(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if self.quit.under_way {
            return;
        }
        if let Some(thread) = self.handoffs.remove(&pane).and_then(|handoff| handoff.thread) {
            agents::handed_over(&thread, cx);
        }
        self.drop_offers(pane, cx);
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
        let Some(path) = self.brief_file(".md", cx) else {
            return self.continue_from_record(pane, None, goes, None, window, cx);
        };
        let thread = self.panes.get(&pane).and_then(|p| p.agent.remembered.clone());
        let handoff = Handoff { path, queued: None, to: goes.def.name, thread };
        self.await_summary(pane, handoff, goes, false, window, cx);
    }

    /// The summary of `handoff` is waited for, and `goes` goes on with it, or without if none comes.
    /// `again`: since a restart of the app, and nobody asks for it once more.
    fn await_summary(
        &mut self,
        pane: PaneId,
        handoff: Handoff,
        goes: Goes,
        again: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(main) = self.main_window.downcast::<Workspace>() else {
            return self.continue_from_record(pane, handoff.thread, goes, None, window, cx);
        };
        let (path, thread) = (handoff.path.clone(), handoff.thread.clone());
        // Its header says so until the brief is there.
        self.handoffs.insert(pane, handoff);
        if !again {
            self.keep_handoff(pane, &goes, cx);
        }
        self.redraw_header(pane, cx);
        cx.spawn_in(window, async move |this, cx| {
            let written = await_brief(this.clone(), main, pane, &path, again, cx).await;
            let file = path.clone();
            let brief = cx.background_spawn(async move { fs::read_to_string(file).ok() }).await;
            let written = written.and_then(|()| brief.ok_or(NO_SUMMARY));
            let _ = this.update_in(cx, |ws, window, cx| {
                // Whether it is still wanted: the user can stop it. As the app ends it is the next
                // run's.
                let own = ws.handoffs.get(&pane).is_some_and(|handoff| handoff.path == path);
                if !own || ws.quit.under_way {
                    return;
                }
                ws.stop_handoff(pane, cx);
                let done = format!("{} goes on here", goes.def.name);
                let brief = match written {
                    Ok(brief) => brief,
                    Err(GONE) => return ws.not_continued(pane, GONE, goes, cx),
                    Err(why) => {
                        log::info!("no summary to continue with: {why}");
                        // After a restart the user is at something else by now.
                        let done = again.then_some(done);
                        return ws.continue_from_record(pane, thread, goes, done, window, cx);
                    }
                };
                let text = brief_in_full(&brief, "");
                let told = Some(Told { line: Some(follow_up_line(&path)), text });
                let done = Some(done);
                let opened = ws.open_successor(pane, &goes, None, None, told, done, window, cx);
                if let Err(why) = opened {
                    ws.not_continued(pane, why, goes, cx);
                }
            });
        })
        .detach();
    }

    /// The next run knows of pane `pane`'s hand over to `goes` as it stands now. Not of one whose
    /// conversation nobody could find again.
    fn keep_handoff(&self, pane: PaneId, goes: &Goes, cx: &mut Context<Self>) {
        let Some(handoff) = self.handoffs.get(&pane) else { return };
        let brief = handoff.path.file_name().map(|name| name.to_string_lossy().into_owned());
        let Some((thread, brief)) = handoff.thread.clone().zip(brief) else { return };
        let (to, account) = (goes.def.id.to_owned(), goes.account.clone());
        let (queued, at) = (handoff.queued.clone(), epoch_now_ms());
        agents::hand_over(HandOver { thread, brief, queued, to, account, at }, cx);
    }

    /// The panes of the last run are back: what was on its way to another agent then goes on, or is
    /// offered where agents rest after a restart, and a day later. Not where the conversation is in
    /// no pane any more.
    pub(super) fn resume_handoffs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let itself = GoOn::of(crate::config::settings(cx)) == GoOn::Itself;
        for left in agents::hand_overs(cx).to_vec() {
            let pane = self.panes.keys().copied().find(|&pane| self.is_in(pane, &left.thread));
            let Some((pane, def)) = pane.zip(find(&left.to)) else {
                agents::handed_over(&left.thread, cx);
                continue;
            };
            let goes = Goes { def, account: left.account.clone(), choice: None, chat: false };
            match itself && left.is_new(epoch_now_ms()) {
                true => self.hand_over_again(pane, left, goes, window, cx),
                false => self.handoff_offers.push(Offer { pane, left, goes }),
            }
        }
        self.tell_offers(cx);
    }

    /// Whether pane `pane` is in the conversation `thread`, or comes back with it.
    fn is_in(&self, pane: PaneId, thread: &Thread) -> bool {
        self.thread_in(pane) == Some(thread)
    }

    /// The conversation pane `pane` is in, or comes back with.
    pub(super) fn thread_in(&self, pane: PaneId) -> Option<&Thread> {
        let agent = &self.panes.get(&pane)?.agent;
        agent.remembered.as_ref().or(agent.waits.as_ref())
    }

    fn hand_over_again(
        &mut self,
        pane: PaneId,
        left: HandOver,
        goes: Goes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = crate::config::data_dir(cx) else { return };
        let path = dir.join(HANDOFFS_DIR).join(&left.brief);
        let (queued, thread) = (left.queued, Some(left.thread));
        let handoff = Handoff { path, queued, to: goes.def.name, thread };
        self.await_summary(pane, handoff, goes, true, window, cx);
    }

    /// One message for all that wait for the user's word: it is about the first of them.
    fn tell_offers(&mut self, cx: &mut Context<Self>) {
        let Some(Offer { pane, goes, .. }) = self.handoff_offers.first() else {
            return self.unsay(OFFERS, cx);
        };
        let title = self.pane_label(*pane, cx).to_string();
        let said = Message::news(title, format!("{} has not taken over yet", goes.def.name));
        let said = said.pane(*pane).sign(icons::HAND_OVER).asks(OFFERS);
        let said = said.why("Trunkr ended before the summary was there");
        self.say(said.action("Continue", Self::take_offer), cx);
    }

    /// The offer's "Continue".
    fn take_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.handoff_offers.is_empty() {
            return;
        }
        let Offer { pane, left, goes } = self.handoff_offers.remove(0);
        if self.is_in(pane, &left.thread) {
            self.hand_over_again(pane, left, goes, window, cx);
        } else {
            self.settle_handoff(pane, Some(&left.thread), left.queued.as_deref(), cx);
            flash_refused(window, cx, format!("Not continued: {NO_TALK}"));
        }
        self.tell_offers(cx);
    }

    /// The user closed the message `key`: if it was an offer, it does not come back.
    pub(super) fn offer_put_away(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == OFFERS && !self.handoff_offers.is_empty() {
            let Offer { pane, left, .. } = self.handoff_offers.remove(0);
            self.settle_handoff(pane, Some(&left.thread), left.queued.as_deref(), cx);
            self.tell_offers(cx);
        }
    }

    /// Pane `pane` closes, or goes on elsewhere anew: what was offered there is off.
    pub(super) fn drop_offers(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let its = |offer: &mut Offer| offer.pane == pane;
        let off: Vec<Offer> = self.handoff_offers.extract_if(.., its).collect();
        for Offer { left, .. } in &off {
            self.settle_handoff(pane, Some(&left.thread), left.queued.as_deref(), cx);
        }
        if !off.is_empty() {
            self.tell_offers(cx);
        }
    }

    /// Nobody goes on where the agent of `pane` is, and `why`; Try again asks once more, where that can
    /// come to something else.
    pub(super) fn not_continued(
        &mut self,
        pane: PaneId,
        why: &str,
        goes: Goes,
        cx: &mut Context<Self>,
    ) {
        let name = self.pane_label(pane, cx).to_string();
        let said = Message::failed(name, format!("Not continued: {why}")).pane(pane);
        let said = match why {
            NOT_IN_TAB | NO_TALK => said,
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

/// Asks `pane`'s agent for the brief. `Err` says why it was not asked.
async fn ask_for_brief(
    this: &WeakEntity<Workspace>,
    main: WindowHandle<Workspace>,
    pane: PaneId,
    path: &Path,
    cx: &mut AsyncWindowContext,
) -> Result<(), &'static str> {
    let line = agent_line(&brief_request_line(path)).ok_or(GONE)?;
    let entry = match send_line(main, pane, &line, false, cx).await {
        Sent::Typed => return Ok(()),
        Sent::Queued(entry) => entry,
        Sent::NoAgent => return Err(ENDED),
        Sent::NoPrompt => return Err("the agent's prompt is not on screen"),
        Sent::NotQueued => return Err("too much waits for the agent already"),
        Sent::NotSubmitted => return Err("the request is still in its prompt"),
    };
    let _ = this.update(cx, |ws, cx| match ws.handoffs.get_mut(&pane) {
        Some(handoff) if handoff.path == path => {
            handoff.queued = Some(entry.clone());
            let thread = handoff.thread.as_ref();
            let kept = agents::hand_overs(cx).iter().find(|it| Some(&it.thread) == thread);
            if let Some(kept) = kept.cloned() {
                agents::hand_over(HandOver { queued: Some(entry.clone()), ..kept }, cx);
            }
            ws.refresh_queue(pane, cx);
        }
        // Stopped meanwhile.
        _ => ws.withdraw(pane, &entry, cx),
    });
    Ok(())
}

/// Asks `pane`'s agent for the brief and waits for it, one look a tick. `Err` says why not. `again`:
/// it was asked before the app started, and may have ended with its turn since: it has some time to come
/// up, and what lies there untouched is whole. One that rests since the start, or did not come up,
/// writes nothing.
async fn await_brief(
    this: WeakEntity<Workspace>,
    main: WindowHandle<Workspace>,
    pane: PaneId,
    path: &Path,
    again: bool,
    cx: &mut AsyncWindowContext,
) -> Result<(), &'static str> {
    let asked = mono_ms() as i64;
    if !again {
        ask_for_brief(&this, main, pane, path, cx).await?;
    }
    let its = |ws: &Workspace, _: &App| ws.handoffs.get(&pane).is_some_and(|h| h.queued.is_some());
    let queued = this.read_with(cx, its).unwrap_or(false);
    let mut since = mono_ms();
    let mut turn = Turn::default();
    let mut before = false;
    let mut looks = 0;
    loop {
        cx.background_executor().timer(Duration::from_millis(TICK_MS)).await;
        looks += 1;
        let looked = this.update(cx, |ws, cx| {
            let route = ws.send_route(pane, cx);
            let p = ws.panes.get(&pane)?;
            let comes_back = ws.comes_back_soon(pane);
            let rests = again && !comes_back && ws.rests_for_now(pane);
            // Its start line names it before it is there. A terminal that ran on is just quiet.
            let up = !again || ws.pulse_of(pane, cx).is_some() || p.view.read(cx).ran_on();
            let named = ws.agent_of(pane, cx).is_some();
            let there = named && !rests && (up || looks < COMES_UP);
            let soon = || comes_back || !named && !rests && looks < COMES_UP;
            let comes = ws.quit.under_way || again && soon();
            let since = p.pulse.since.filter(|(state, _)| *state != AgentState::Working);
            let rested = since.is_some_and(|(_, since)| since > asked);
            let writes = match p.limit.is_met() {
                true => Err(AT_LIMIT),
                false => there.then_some(()).ok_or(ENDED),
            };
            Some((route, rested || again, writes, comes))
        });
        let Ok(Some((route, rested, writes, comes))) = looked else { return Err(GONE) };
        let at_prompt = route == Some(Route::Type);
        let wanted = |ws: &Workspace| ws.handoffs.get(&pane).is_some_and(|h| h.path == path);
        if !this.read_with(cx, |ws, _| wanted(ws)).unwrap_or(false) {
            return Err(NO_SUMMARY);
        }
        let works = route == Some(Route::Queue);
        if again && !works && brief_at_rest(path, SystemTime::now()) {
            return Ok(());
        }
        let now = mono_ms();
        if comes {
            since = now;
            continue;
        }
        turn = next_turn(turn, at_prompt, rested, now);
        let written = brief_written(path);
        if let Err(why) = writes {
            // Nobody writes any more, nor reads what waits.
            return if written { Ok(()) } else { Err(why) };
        }
        // A queued request's turn cannot be told from the ones before it.
        let followed = |_: &u64| !queued || again;
        let back_for = turn.back_at.filter(followed).map(|at| now.saturating_sub(at));
        match look(now.saturating_sub(since), written, at_prompt, before, back_for) {
            Wait::Go => return Ok(()),
            Wait::Wait => before = written && at_prompt,
            Wait::Timeout | Wait::Stopped => return Err(NO_SUMMARY),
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
