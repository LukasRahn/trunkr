//! Panes at rest: their programs end so that their folder can get another name, and start again once it
//! has it, or once it did not get one. Each pane keeps its place, name, size and queue, its agent goes on
//! with its conversation, one that was cut off at work by itself, and a shell is back in the folder it was
//! in. An agent that waited for the user's answer asks again: nobody answers for them.

use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, EntityId, Window};
use trunkr_askpass::peer;
use trunkr_core::layout::PaneId;
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::agent_session::{Say, Thread};
use trunkr_pulse::carry::Move;
use trunkr_pulse::come_back::Entry;
use trunkr_pulse::state::{AgentState, shown_state};

use super::{Check, Continue, Phase, Stays};
use crate::pane::Shell;
use crate::workspace::Workspace;

/// How long the programs get to end. What hangs on longer does not end with a pane, as an editor that was
/// started from one.
const ENDS_WITHIN: Duration = Duration::from_secs(4);
const LOOK_EVERY: Duration = Duration::from_millis(30);

/// A pane whose program ended for now.
pub(in crate::workspace) struct Rested {
    pane: PaneId,
    /// What holds its place.
    view: EntityId,
    /// The conversation its agent is in, and what tells where that goes on.
    thread: Option<Thread>,
    check: Option<Check>,
    say: Say,
    /// The conversation that waited for the pane's next start.
    waits: Option<Thread>,
    /// The limit it waited at.
    met: Option<Option<u64>>,
}

/// The programs that end with the panes.
pub(in crate::workspace) struct Ending {
    /// Since when: all panes share one list of the system's processes.
    since: Instant,
    programs: Vec<(u32, u64)>,
    chats: Vec<trunkr_process::Gone>,
    starts: Vec<JoinHandle<()>>,
}

impl Ending {
    pub(in crate::workspace) fn now() -> Ending {
        let (programs, chats, starts) = Default::default();
        Ending { since: Instant::now(), programs, chats, starts }
    }

    /// Waits until they are gone. Blocks.
    pub(in crate::workspace) fn wait(self) {
        let until = Instant::now() + ENDS_WITHIN;
        self.chats.iter().for_each(|chat| {
            chat.wait(until.saturating_duration_since(Instant::now()));
        });
        for start in self.starts {
            while !start.is_finished() && Instant::now() < until {
                thread::sleep(LOOK_EVERY);
            }
        }
        while self.programs.iter().any(|program| peer::runs(*program)) && Instant::now() < until {
            thread::sleep(LOOK_EVERY);
        }
    }
}

/// How a pane goes on: `None`, its shell starts as it did.
type GoesOn = Option<Result<Move, Stays>>;

impl Rested {
    /// Whether an agent goes on in it with a conversation.
    pub(in crate::workspace) fn has_conversation(&self) -> bool {
        self.thread.is_some()
    }

    /// Where its conversation goes on, after its folders got the names `now` gives them. Touches the disk.
    fn look(&mut self, now: &dyn Fn(&Path) -> PathBuf) -> GoesOn {
        let mut check = self.check.take()?;
        for folder in &mut check.folders {
            *folder = now(folder);
        }
        Some(check.run())
    }
}

impl Workspace {
    /// The program of pane `pane` ends for now ([`Self::wake_panes`]); what ends with it is added to
    /// `ending`. `None` for a pane without one.
    pub(in crate::workspace) fn rest_pane(
        &mut self,
        pane: PaneId,
        ending: &mut Ending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Rested> {
        let work = self.work_of(pane, cx).map(|work| Entry { kept: false, ..work });
        let p = self.panes.get(&pane)?;
        let view = p.view.read(cx);
        let info = view.pulse().filter(|_| self.agent_of(pane, cx).is_some());
        // One that waited for an answer gets none by this: it asks again.
        let state = shown_state(info, true);
        let works = matches!(state, Some(AgentState::Working | AgentState::NeedsYou));
        // One that is on its way to another account goes on under the one it has.
        let going_on = match self.failover.get(&pane) {
            Some(Phase::Moving { say, .. }) => *say == Say::Continue,
            _ => self.is_to_go_on(pane),
        };
        let say = if works || going_on { Say::Continue } else { Say::Nothing };
        let programs: Vec<_> = view.pid().and_then(peer::root).into_iter().collect();
        let account = p.launch.account.clone();
        let thread = p.agent.remembered.clone();
        // Where its conversation cannot be told it waits for the pane's next start.
        let check = thread.as_ref().and_then(|_| self.check_move(pane, account.as_deref(), cx));
        let check = check.and_then(Result::ok);
        let typing = self.has_keys(pane, window, cx);
        ending.programs.extend(peer::trees(&programs, ending.since));
        ending.starts.extend(self.stop_start(pane));
        // What was promised to it holds: its start takes that up again from where it is kept.
        if let Some(p) = self.panes.get_mut(&pane) {
            p.limit.goes_on = None;
        }
        self.leave_switch(pane, cx);
        self.rest_chat(pane, cx);
        ending.chats.extend(self.leaves_chat(pane, cx));
        // Its subscription goes with it, so the old shell's end closes nothing.
        let old = self.panes.remove(&pane)?;
        let (launch, cwd) = (old.launch.clone(), old.cwd.clone());
        let folder = old.git.goes_back_to().filter(|_| thread.is_none()).map(Path::to_path_buf);
        let (place, waits, met) = (old.agent.place, old.agent.waits, old.limit.met());
        drop(old.view);
        self.launcher.ssh_ended(pane);
        self.show_resting(pane, cwd, launch, thread.clone(), window, cx);
        let p = self.panes.get_mut(&pane)?;
        p.agent.place = place;
        p.agent.waits.clone_from(&waits);
        let view = p.view.entity_id();
        self.failover.insert(pane, Phase::Resting { folder, work });
        self.keep_keys(pane, typing, window, cx);
        Some(Rested { pane, view, thread, check, say, waits, met })
    }

    /// A new pane, or one that was to start again, in a folder that is getting another name: it starts with
    /// the others ([`Self::wake_panes`]).
    pub(in crate::workspace) fn rest_start(
        &mut self,
        pane: PaneId,
        launch: PaneLaunch,
        on: Option<Continue>,
        waits: Option<Thread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Rested> {
        let (say, thread) = match on {
            Some(on) => (on.say, on.waits()),
            None => (Say::Nothing, None),
        };
        let cwd = launch.cwd.clone().unwrap_or_default();
        self.show_resting(pane, cwd, launch, thread.clone(), window, cx);
        let account = self.panes.get(&pane)?.launch.account.clone();
        let check = thread.as_ref().and_then(|_| self.check_move(pane, account.as_deref(), cx));
        let check = check.and_then(Result::ok);
        let p = self.panes.get_mut(&pane)?;
        p.agent.waits.clone_from(&waits);
        let view = p.view.entity_id();
        self.failover.insert(pane, Phase::Resting { folder: None, work: None });
        Some(Rested { pane, view, thread, check, say, waits, met: None })
    }

    /// Pane `pane` runs nothing for now, and remembers `thread` meanwhile.
    fn show_resting(
        &mut self,
        pane: PaneId,
        cwd: PathBuf,
        launch: PaneLaunch,
        thread: Option<Thread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ssh_panes.remove(&pane);
        let palette = crate::theme::palette(cx);
        let shell = Shell::resting(cwd, palette).resumed(thread);
        self.new_pane(pane, shell, launch, window, cx);
    }

    /// Whether pane `pane` rests, and the folder its shell comes back in where it did not start there.
    pub(in crate::workspace) fn rest_over(&self, pane: PaneId) -> Option<Option<PathBuf>> {
        match self.failover.get(&pane)? {
            Phase::Resting { folder, .. } => Some(folder.clone()),
            _ => None,
        }
    }

    /// What the agent of pane `pane` was at that rests.
    pub(in crate::workspace) fn rested_from(&self, pane: PaneId) -> Option<&Entry> {
        match self.failover.get(&pane)? {
            Phase::Resting { work, .. } => work.as_ref(),
            _ => None,
        }
    }

    /// The folders the panes at rest come back in have the names `now` gives them.
    pub(in crate::workspace) fn move_rested(&mut self, now: &dyn Fn(&Path) -> PathBuf) {
        for phase in self.failover.values_mut() {
            if let Phase::Resting { folder: Some(folder), .. } = phase {
                *folder = now(folder);
            }
        }
    }

    /// The programs of the panes `rested` start again, each as it goes on, in folders that got the names
    /// `now` gives them. `then` once they do.
    pub(in crate::workspace) fn wake_panes(
        &mut self,
        mut rested: Vec<Rested>,
        now: impl Fn(&Path) -> PathBuf + Send + 'static,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let main = self.main_window;
        let looks = cx.background_spawn(async move {
            let goes: Vec<GoesOn> = rested.iter_mut().map(|it| it.look(&now)).collect();
            rested.into_iter().zip(goes).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let all = looks.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    for (rested, goes) in all {
                        ws.wake_pane(rested, goes, window, cx);
                    }
                    then(ws, window, cx);
                })
            });
        })
        .detach();
    }

    fn wake_pane(
        &mut self,
        rested: Rested,
        goes: GoesOn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Rested { pane, view, thread, say, waits, met, .. } = rested;
        // Closed, or started again meanwhile.
        let same = self.panes.get(&pane).filter(|p| p.view.entity_id() == view);
        let Some(p) = same.filter(|_| !self.quit.under_way) else { return };
        let (launch, cwd) = (p.launch.clone(), p.cwd.clone());
        let goes_on = |thread: Thread, folder: Option<PathBuf>, fresh: bool| Continue {
            thread,
            say,
            here: folder.is_none() && !fresh,
            folder: folder.or(Some(cwd)),
            by_itself: true,
            fresh,
        };
        let on = match (goes, thread.clone()) {
            (Some(Ok(it)), _) => Some(goes_on(it.thread().clone(), it.folder.clone(), false)),
            // Nobody said a word there: the agent starts as it began.
            (Some(Err(Stays::NoConversation)), Some(thread)) => Some(goes_on(thread, None, true)),
            _ => None,
        };
        let waits = if on.is_none() { thread.or(waits) } else { None };
        let typing = self.has_keys(pane, window, cx);
        self.start_pane_on(pane, launch, on, waits, window, cx);
        self.keep_keys(pane, typing, window, cx);
        if let Some(p) = self.panes.get_mut(&pane).filter(|_| met.is_some()) {
            p.limit.wait_at(met);
            self.watch_limit(pane, cx);
        }
        cx.notify();
    }
}
