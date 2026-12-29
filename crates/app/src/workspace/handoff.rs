//! "Continue in a new chat" (#290): a pane's agent writes a summary, and a new pane beside it, under
//! any account, is told to read it. In the code that is a handoff and its brief. The rules are `trunkr_pulse::handoff`'s. The request is
//! typed at its prompt, or waits for its turn's end while the agent works (`send::send_line`); the follow-up is typed
//! once the new agent is ready, never on a command line. The old pane is never touched after the
//! request, and no brief is ever deleted.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AsyncWindowContext, Context, WeakEntity, Window, WindowHandle};
use trunkr_core::layout::{self, PaneId};
use trunkr_core::own_login::{OWN_LOGIN, inside};
use trunkr_core::shell::PaneLaunch;
use trunkr_pulse::handoff::{
    HANDOFFS_DIR, TICK_MS, Turn, Wait, brief_request_line, brief_written, follow_up_line, look,
    next_turn, pane_name,
};
use trunkr_pulse::queue;
use trunkr_pulse::send::{Route, agent_line};
use trunkr_ui::{MenuItem, flash_refused, mono_ms};
use uuid::Uuid;

use super::agent_place::Opened;
use super::send::{Sent, send_line};
use super::{Message, Workspace};
use crate::icons;

/// What the new pane runs: the plain agent, for this start only.
const AGENT_COMMAND: &str = "claude";
const GONE: &str = "the pane is gone";
const NOT_IN_TAB: &str = "the pane is not in a tab";
const NO_SUMMARY: &str = "the agent wrote no summary";
const ENDED: &str = "the agent has ended";

/// A chat that goes on in a new one, until that one is open ([`Workspace::continue_item`]).
pub(super) struct Handoff {
    /// Its brief, which tells it from a later one of the same pane.
    path: PathBuf,
    /// The request waits in the agent's queue under this name.
    queued: Option<String>,
}

/// What the new pane's leaf keeps, and what it starts with: beside `source` in its folder (or in
/// `cwd`, when that is there) and shell, under `account`. The agent command stays out of the
/// leaf, so a restored pane is a shell.
fn successor(
    source: &PaneLaunch,
    account: Option<String>,
    cwd: Option<std::path::PathBuf>,
) -> (PaneLaunch, PaneLaunch) {
    let mut leaf = PaneLaunch { account, ..source.split() };
    if let Some(dir) = cwd.filter(|d| crate::launch::is_there(d)) {
        leaf.cwd = Some(dir);
    }
    let start = PaneLaunch { start_command: Some(AGENT_COMMAND.into()), ..leaf.clone() };
    (leaf, start)
}

impl Workspace {
    /// "Continue in a new chat" in the pane menu: for a live local Claude agent in a tab, under the
    /// pane's own account or another one. Out in its own window a pane has nothing to open beside
    /// it.
    pub(super) fn continue_item(&self, pane: PaneId, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !crate::pulse::enabled(cx) {
            return None;
        }
        self.tabs.tab_of(pane)?;
        self.send_route(pane, cx)?;
        let mut choices = self.continue_choices(pane, cx)?;
        choices.extend([
            MenuItem::Separator,
            MenuItem::Note("The agent writes a summary for it".into()),
        ]);
        Some(MenuItem::submenu("Continue in a new chat", choices).icon(icons::FORWARD))
    }

    /// The accounts the new chat can run under: the pane's own first, then the others.
    pub(super) fn continue_choices(
        &self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Option<Vec<MenuItem>> {
        // A removed account's pane runs under this computer's own login (#608).
        let current = self.running_account(self.panes.get(&pane)?, "claude").map(str::to_owned);
        let this = cx.entity().downgrade();
        let accounts = std::iter::once((None, OWN_LOGIN.to_owned()))
            .chain(self.launcher.accounts("claude").into_iter().map(|(id, name)| (Some(id), name)));
        let (own, others): (Vec<_>, Vec<_>) = accounts.partition(|(id, _)| *id == current);
        let item = |id: Option<String>, with: Option<String>| {
            let this = this.clone();
            let label = with
                .as_ref()
                .map_or("Same account".into(), |name| format!("With {}", inside(name)));
            MenuItem::item(label, move |window: &mut Window, cx: &mut App| {
                let (id, with) = (id.clone(), with.clone());
                let _ = this.update(cx, |ws, cx| ws.start_handoff(pane, id, with, window, cx));
            })
            .lead(icons::agent_lead("claude", cx))
        };
        let own = own.into_iter().map(|(id, _)| item(id, None));
        Some(own.chain(others.into_iter().map(|(id, name)| item(id, Some(name)))).collect())
    }

    /// What pane `pane`'s header says while its chat is on the way to a new one.
    pub(super) fn handoff_hint(&self, pane: PaneId) -> Option<&'static str> {
        let handoff = self.handoffs.get(&pane)?;
        let waits = handoff.queued.as_ref().is_some_and(|entry| self.has_queued(pane, entry));
        Some(if waits { "Waits for the agent" } else { "Writing a summary for the new chat" })
    }

    /// Whether queued prompt `entry` of `pane` is the request for a brief: none of the user's.
    pub(super) fn is_request(&self, pane: PaneId, entry: &str) -> bool {
        self.handoffs.get(&pane).is_some_and(|h| h.queued.as_deref() == Some(entry))
    }

    /// No new chat after all. An agent that writes already writes to its end.
    pub(super) fn stop_handoff(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        if let Some(entry) = self.handoffs.remove(&pane).and_then(|handoff| handoff.queued) {
            self.withdraw(pane, &entry, cx);
        }
        self.redraw_header(pane, cx);
    }

    /// One per pane until its new pane is open: a second one would ask for a second brief. `with`:
    /// another account than the pane's, by its name.
    fn start_handoff(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        with: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The request's Enter would send the user's words with it.
        let draft = self.panes.get(&pane).is_some_and(|p| p.view.read(cx).has_draft());
        if draft && self.send_route(pane, cx) == Some(Route::Type) {
            return flash_refused(window, cx, "Your own text waits in the prompt");
        }
        if self.handoffs.contains_key(&pane) {
            return flash_refused(window, cx, "A new chat is on its way");
        }
        let dir = crate::config::data_dir(cx).map(|d| d.join(HANDOFFS_DIR));
        let dir = dir.filter(|dir| fs::create_dir_all(dir).is_ok());
        let main = self.main_window.downcast::<Workspace>();
        let Some((dir, main)) = dir.zip(main) else {
            return self.no_new_chat(pane, "no folder for the summary", account, with, cx);
        };
        // Eight digits: the path is read in the agent's input, and a data folder keeps few briefs.
        let id = Uuid::new_v4().simple().to_string();
        let path = dir.join(format!("{}.md", &id[..8]));
        // Its header says so until the brief is there.
        self.handoffs.insert(pane, Handoff { path: path.clone(), queued: None });
        self.redraw_header(pane, cx);
        cx.spawn_in(window, async move |this, cx| {
            let written = await_brief(this.clone(), main, pane, &path, cx).await;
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
                let opened = written.and_then(|()| {
                    let follow = follow_up_line(&path);
                    let done = match &with {
                        Some(name) => format!("New chat started with {name}"),
                        None => "New chat started".to_owned(),
                    };
                    let account = account.clone();
                    ws.open_successor(pane, account, None, None, done, &follow, window, cx)
                        .map(|_| ())
                });
                if let Err(why) = opened {
                    ws.no_new_chat(pane, why, account, with, cx);
                }
            });
            // Its window closed meanwhile: the header says no longer that a brief is written.
            if told.is_err() {
                let _ = this.update(cx, over);
            }
        })
        .detach();
    }

    /// The chat of `pane` goes on in no new one, and `why`; Try again asks once more.
    fn no_new_chat(
        &mut self,
        pane: PaneId,
        why: &str,
        account: Option<String>,
        with: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let name = self.pane_label(pane, cx).to_string();
        let said = Message::failed(name, format!("No new chat: {why}")).pane(pane);
        let said = said.action("Try again", move |ws, window, cx| {
            ws.start_handoff(pane, account.clone(), with.clone(), window, cx)
        });
        self.say(said, cx);
    }

    /// The new pane beside `pane`, wherever that is now, or in a tab of its own
    /// ([`Workspace::open_for`]), in `cwd` (the agent's own folder, when it is known and there) or else
    /// `pane`'s, and `follow` for its agent once it is ready, when `done` is said. It is called after
    /// its `task`, or as what goes on from `pane`. It takes neither the tab on screen nor the
    /// keyboard: a handoff can end long after the click. Why it did not open, for the caller to say.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_successor(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        cwd: Option<std::path::PathBuf>,
        task: Option<&str>,
        done: String,
        follow: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, Opened), &'static str> {
        let Some(line) = agent_line(follow) else { return Err("the brief cannot be typed") };
        let source = self.panes.get(&pane).filter(|_| self.tabs.tab_of(pane).is_some());
        let Some(source) = source else { return Err(NOT_IN_TAB) };
        let (leaf, start) = successor(&source.launch, account, cwd);
        let name = task.map_or_else(|| pane_name(&self.pane_label(pane, cx)), str::to_owned);
        let id = self.tabs.next_pane_id();
        let opened = self.open_for(pane, id, &leaf, cx);
        // Trunkr's name for it, which its own session's title may replace (#553).
        self.tabs.rename_by(id, &name, "title", None);
        // Asked for here (#500).
        self.confirm_commands([AGENT_COMMAND], cx);
        self.start_pane(id, start, window, cx);
        // The agent was this start's: a later switch of account or shell restarts a plain shell.
        if let Some(new) = self.panes.get_mut(&id) {
            new.launch.start_command = None;
        }
        self.arm_brief(id, name, line, Some(done), cx);
        cx.notify();
        Ok((id, opened))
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
        let at_prompt = this.update(cx, |ws, cx| {
            let at_prompt = ws.send_route(pane, cx) == Some(Route::Type);
            ws.panes.contains_key(&pane).then(|| (at_prompt, ws.agent_of(pane, cx).is_some()))
        });
        let Ok(Some((at_prompt, runs))) = at_prompt else { return Err(GONE) };
        let wanted = |ws: &Workspace| ws.handoffs.get(&pane).is_some_and(|h| h.path == path);
        if !this.read_with(cx, |ws, _| wanted(ws)).unwrap_or(false) {
            return Err(NO_SUMMARY);
        }
        let now = mono_ms();
        turn = next_turn(turn, at_prompt, now);
        let written = brief_written(path);
        if !runs {
            // Nobody writes any more, nor reads what waits.
            if let Some(entry) = &queued {
                let _ = this.update(cx, |ws, cx| ws.withdraw(pane, entry, cx));
            }
            return if written { Ok(()) } else { Err(ENDED) };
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
    use std::path::PathBuf;
    use trunkr_core::layout::Tabs;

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

    /// WHEN the agent ends while a new chat waits for its summary THEN the header says so no more,
    /// the user hears that no new chat comes, and the request leaves its queue.
    #[gpui::test]
    fn an_agent_that_ended_writes_no_summary(cx: &mut TestAppContext) {
        use crate::workspace::send::tests::{reports, setup};
        use trunkr_pulse::{Agent, Key, Status};
        let folder = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx);
        cx.update(|window, cx| {
            cx.set_global(AppConfig(crate::config::load_isolated(folder.path())));
            view.update(cx, |ws, cx| {
                ws.launcher.set_queues(folder.path().join("home"), "key");
                let pane = ws.panes[&1].view.clone();
                let works = reports(Agent::Claude, Status::Working, Key::Thinking);
                pane.update(cx, |pane, cx| pane.set_status(works, cx));
                ws.start_handoff(1, None, None, window, cx);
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
        assert_eq!(look(cx), (Some("Waits for the agent"), 1));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.agent_over(1, cx)));
        look(cx);
        assert_eq!(look(cx), (None, 0));
        let said = cx.update(|_, cx| format!("{:?}", view.read(cx).messages()));
        assert!(said.contains(ENDED), "{said}");
    }

    /// The request is an Enter at Claude's prompt: it would send what the user typed there so far.
    #[gpui::test]
    fn no_handoff_begins_behind_the_users_own_words(cx: &mut TestAppContext) {
        use crate::workspace::send::tests::{CLAUDE, setup};
        use trunkr_pulse::{Key, PulseInfo, Status};
        let (view, cx) = setup(cx);
        let info =
            PulseInfo { status: Status::Idle, key: Some(Key::Ready), ..PulseInfo::default() };
        cx.update(|window, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| {
                pane.feed_output(CLAUDE.as_bytes());
                pane.set_status(info, cx);
                pane.set_draft(true);
                pane.take_sent();
            });
            view.update(cx, |ws, cx| ws.start_handoff(1, None, None, window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&1].view.read(cx).take_sent(), "");
            assert!(ws.handoffs.is_empty() && ws.messages().is_empty());
            let said = ws.overlay.read(cx).last_flash();
            assert_eq!(said.as_deref(), Some("Your own text waits in the prompt"));
        });
    }

    #[test]
    fn the_new_pane_keeps_folder_and_shell_and_runs_the_agent_once() {
        let source = PaneLaunch {
            shell: Some("pwsh".into()),
            cwd: Some(PathBuf::from("/repo")),
            account: Some("old".into()),
            start_command: Some("npm run dev".into()),
            ..PaneLaunch::default()
        };
        let (leaf, start) = successor(&source, Some("new".into()), None);
        assert_eq!(leaf.account.as_deref(), Some("new"));
        assert_eq!(leaf.cwd, source.cwd);
        assert_eq!(leaf.shell, source.shell);
        assert_eq!(leaf.start_command, None, "a restored pane must not start an agent");
        assert_eq!(start, PaneLaunch { start_command: Some("claude".into()), ..leaf.clone() });
        let (system, _) = successor(&source, None, None);
        assert_eq!(system.account, None, "System is a pick, not the old pane's account");
        // #443: where the asking agent works, a worktree perhaps; not a folder that is gone.
        let here = tempfile::tempdir().unwrap();
        let (leaf, start) = successor(&source, None, Some(here.path().to_path_buf()));
        assert_eq!(
            (leaf.cwd.as_deref(), start.cwd.as_deref()),
            (Some(here.path()), Some(here.path()))
        );
        let (leaf, _) = successor(&source, None, Some(here.path().join("gone")));
        assert_eq!(leaf.cwd, source.cwd);
    }
}
