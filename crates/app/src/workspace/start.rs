//! A pane's program starts off the UI thread (#862). Opening a saved workspace, a split, a new
//! tab, a restart, `run_in_pane` and a hand-off start panes while the window runs, and each start
//! costs a pty and a process; with kept terminals also a holder's start (which may wait its full
//! 10 s), two seals and a registry write. So the pane is in its place at once, on a terminal that
//! runs nothing yet ([`Shell::pending`]), and its program takes that place when its start comes
//! back. Meanwhile the pane may close, start again or move, or the app quit: a start that comes
//! back to a pane that no longer shows the view it was made for ends with its program.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use gpui::{Context, EntityId, Window};
use trunkr_core::layout::PaneId;
use trunkr_core::theme_file::Palette;

use super::Workspace;
use crate::launch::Launch;
use crate::pane::Shell;

/// A start under way: its thread, whether the pane started again meanwhile, and what it brings.
struct Starting {
    replaced: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    result: async_channel::Receiver<Result<Shell, String>>,
}

/// The starts under way, by pane.
#[derive(Default)]
pub(super) struct Starts {
    under_way: HashMap<PaneId, Starting>,
    /// The app ends ([`Workspace::finish_starts`]): no pane starts any more.
    finished: bool,
    /// The window tests: with `None` a pane starts inline, as before #862, so a test reads its
    /// shell right after the start; else this runs on the start's thread in its place.
    #[cfg(test)]
    pub(super) on_thread: Option<StartFn>,
}

#[cfg(test)]
pub(super) type StartFn = Arc<
    dyn Fn(Result<Launch, String>, Option<String>, Palette) -> Result<Shell, String> + Send + Sync,
>;

impl Workspace {
    /// Pane `id`, on its pending shell, gets the shell `launched` starts, on a thread of its own.
    /// A start of the same pane still under way is not used: it ends on its thread before this
    /// one starts, so a pane's starts run in the order asked and a kept terminal's registry
    /// names the last.
    pub(super) fn start_shell(
        &mut self,
        id: PaneId,
        launched: Result<Launch, String>,
        label: Option<String>,
        palette: Palette,
        #[cfg_attr(not(test), allow(unused_variables))] window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.starts.finished {
            return;
        }
        let Some(view) = self.panes.get(&id).map(|pane| pane.view.entity_id()) else { return };
        #[cfg(test)]
        let start = match self.starts.on_thread.clone() {
            Some(start) => start,
            None => {
                let started = Shell::start_pane(launched, label, palette);
                return self.shell_started(id, view, None, Some(started), window, cx);
            }
        };
        #[cfg(not(test))]
        let start = Shell::start_pane;
        let before = self.starts.under_way.remove(&id).map(|before| {
            before.replaced.store(true, Ordering::SeqCst);
            before.thread
        });
        let replaced = Arc::new(AtomicBool::new(false));
        let unused = replaced.clone();
        let (send, result) = async_channel::bounded(1);
        let thread = std::thread::Builder::new().name("pane-start".into()).spawn(move || {
            if let Some(before) = before {
                let _ = before.join();
            }
            // Started again (or the app ended) while it waited: it starts nothing.
            if unused.load(Ordering::SeqCst) {
                return;
            }
            let started = start(launched, label, palette);
            // Started again meanwhile: dropped here, its holder ended before the next start.
            if !unused.load(Ordering::SeqCst) {
                let _ = send.try_send(started);
            }
        });
        match thread {
            Ok(thread) => {
                let starting =
                    Starting { replaced: replaced.clone(), thread, result: result.clone() };
                self.starts.under_way.insert(id, starting);
            }
            Err(e) => log::error!("pane {id}: no thread to start it on: {e}"),
        }
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let started = result.recv().await.ok();
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    ws.shell_started(id, view, Some(&replaced), started, window, cx)
                })
            });
        })
        .detach();
    }

    /// The start of pane `id` came back (`None`: its thread ended without a word, a panic): its
    /// shell goes into the pane if that still shows `view`, else it ends here with its program,
    /// its holder too unless the app quits. One that could not even say why stays with Retry: closed,
    /// what runs on for it on a server could not be reached any more.
    fn shell_started(
        &mut self,
        id: PaneId,
        view: EntityId,
        replaced: Option<&Arc<AtomicBool>>,
        started: Option<Result<Shell, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.starts.finished {
            return;
        }
        let own = |s: &Starting| replaced.is_some_and(|r| Arc::ptr_eq(&s.replaced, r));
        if self.starts.under_way.get(&id).is_some_and(own) {
            self.starts.under_way.remove(&id);
        }
        if !self.panes.get(&id).is_some_and(|pane| pane.view.entity_id() == view) {
            return;
        }
        let shell = match started.unwrap_or_else(|| Err("its start ended without a word".into())) {
            Ok(shell) => shell,
            Err(e) => {
                log::error!("pane {id} did not start: {e}");
                let Some(pane) = self.panes.get_mut(&id) else { return };
                pane.refusal = Some("Could not start".into());
                pane.agent.not_started();
                return match pane.launch.ssh {
                    Some(_) => self.ssh_exited(id, cx),
                    None => self.shell_exited(id, cx),
                };
            }
        };
        if let Some(pid) = shell.pid() {
            self.launcher.bind_pane(id, pid);
        }
        if let Some(reason) = &shell.refusal {
            log::error!("pane {id} did not connect: {reason}");
            self.launcher.ssh_ended(id);
        }
        let Some(pane) = self.panes.get_mut(&id) else { return };
        let shell = shell.named(&pane.launch);
        pane.cwd = shell.cwd.clone();
        pane.account_error = shell.account_error.clone();
        pane.refusal = shell.refusal.clone();
        if pane.refusal.is_some() || pane.account_error.is_some() {
            pane.agent.not_started();
        }
        pane.view.update(cx, |terminal, cx| terminal.started(shell, window, cx));
        cx.notify();
    }

    /// The app ends: every start under way ends first, unused, before the quit keeps or ends
    /// the holders. Kept, its terminal would run without its run-on-open lines (typed only into
    /// its pane), and one of a pane closed meanwhile would run on that no tab shows. At most a
    /// holder's start wait each; the pane starts again at the next start, as it was saved.
    pub(super) fn finish_starts(&mut self) {
        self.starts.finished = true;
        for (_, starting) in self.starts.under_way.drain() {
            starting.replaced.store(true, Ordering::SeqCst);
            let _ = starting.thread.join();
            // Back already, but not in its pane yet: it ends here too.
            let _ = starting.result.try_recv();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use gpui::{Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window, px};
    use serde_json::{Value, json};
    use trunkr_core::layout::{self, PaneId};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_core::theme_file::Palette;

    use super::StartFn;
    use crate::config::AppConfig;
    use crate::launch::Launch;
    use crate::pane::Shell;
    use crate::workspace::Workspace;

    /// The starts a test holds: one in a folder whose name is held waits until the test lets it
    /// go (20 s at most), and each comes back as a program that says where it runs.
    #[derive(Default)]
    struct Held {
        folders: Mutex<HashSet<String>>,
        let_go: Condvar,
        /// "start <folder>" and "end <folder>", as they happened.
        log: Mutex<Vec<String>>,
        /// Each program's folder and its end, seen once its shell is dropped.
        programs: Mutex<Vec<(String, async_channel::Sender<()>)>>,
        /// The folders whose start began once every program before had ended.
        alone: Mutex<Vec<String>>,
    }

    impl Held {
        fn hold(&self, folder: &str) {
            self.folders.lock().unwrap().insert(folder.into());
        }

        fn let_go(&self, folder: &str) {
            self.folders.lock().unwrap().remove(folder);
            self.let_go.notify_all();
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        /// Whether the program started in `folder` has ended.
        fn ended(&self, folder: &str) -> bool {
            let programs = self.programs.lock().unwrap();
            programs.iter().any(|(f, end)| f == folder && end.is_closed())
        }

        /// What the workspace's start threads run instead of a pane's real start.
        fn starter(self: &Arc<Self>) -> StartFn {
            let held = self.clone();
            let ui = std::thread::current().id();
            Arc::new(
                move |launched: Result<Launch, String>, label: Option<String>, palette: Palette| {
                    assert_ne!(
                        std::thread::current().id(),
                        ui,
                        "a pane's start ran on the UI thread"
                    );
                    // One that cannot start says why in its pane, as the real start does.
                    let launch = match launched {
                        Ok(launch) => launch,
                        Err(why) => return Shell::start_pane(Err(why), label, palette),
                    };
                    let cwd = launch.spec.cwd;
                    let folder = cwd.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    held.log.lock().unwrap().push(format!("start {folder}"));
                    if held.programs.lock().unwrap().iter().all(|(_, end)| end.is_closed()) {
                        held.alone.lock().unwrap().push(folder.clone());
                    }
                    let deadline = Instant::now() + Duration::from_secs(20);
                    let mut folders = held.folders.lock().unwrap();
                    while folders.contains(&folder) {
                        let left = deadline.checked_duration_since(Instant::now());
                        let left = left.expect("the test never let the start go");
                        folders = held.let_go.wait_timeout(folders, left).unwrap().0;
                    }
                    drop(folders);
                    held.log.lock().unwrap().push(format!("end {folder}"));
                    let (shell, end) = Shell::silent(&format!("runs in {folder}"));
                    held.programs.lock().unwrap().push((folder, end));
                    Ok(shell)
                },
            )
        }
    }

    /// A window with the saved workspace "b" in a temporary folder that holds the folders `1` to
    /// `3`: `leaves` panes side by side in those, or without a number a grid of 3 by 4 in the
    /// workspace's folder. Its panes start on the workspace's threads, through the test's
    /// [`Held`].
    fn setup(
        cx: &mut TestAppContext,
        leaves: Option<usize>,
    ) -> (Entity<Workspace>, &mut VisualTestContext, tempfile::TempDir, Arc<Held>) {
        let (view, cx) = super::super::saved::tests::setup(cx, false);
        // The panes are woken from the start threads.
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=3 {
            std::fs::create_dir(dir.path().join(n.to_string())).unwrap();
        }
        let root = dir.path().to_string_lossy().into_owned();
        let held = Arc::new(Held::default());
        cx.update(|_, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(ThemeId::default()));
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["rootCwd"] = json!(root);
            match leaves {
                Some(count) => beta["tree"] = side_by_side(dir.path(), count),
                None => beta["grid"] = json!({"rows": 3, "cols": 4}),
            }
            view.update(cx, |ws, cx| {
                ws.starts.on_thread = Some(held.starter());
                ws.refresh_missing(cx);
            });
        });
        cx.run_until_parked();
        (view, cx, dir, held)
    }

    /// Panes side by side, in the folders `1` to `count` under `root`.
    fn side_by_side(root: &Path, count: usize) -> Value {
        let leaf = |n: usize| {
            let cwd = root.join(n.to_string()).to_string_lossy().into_owned();
            json!({"type": "leaf", "id": format!("pane-{n}"), "cwd": cwd})
        };
        let children: Vec<Value> = (1..=count).map(leaf).collect();
        let sizes = vec![1.0 / count as f64; count];
        json!({"type": "split", "id": "split-1", "direction": "row", "sizes": sizes,
            "children": children})
    }

    /// Opens workspace "b": its panes.
    fn open(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PaneId> {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("b", window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tabs.tab_of_workspace("b").expect("not opened");
            layout::panes(&ws.tabs.tab(index).unwrap().tree)
        })
    }

    /// Starts pane `pane` again, in folder `n` under `root`.
    fn restart(
        view: &Entity<Workspace>,
        pane: PaneId,
        root: &Path,
        n: usize,
        cx: &mut VisualTestContext,
    ) {
        let launch = PaneLaunch { cwd: Some(root.join(n.to_string())), ..PaneLaunch::default() };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.start_pane(pane, launch, window, cx)));
        cx.run_until_parked();
    }

    fn screen(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).screen_text())
    }

    fn sent(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).take_sent())
    }

    /// Runs the window until `done` holds; the starts come back from threads of their own. Gives
    /// up after 10 s with a clear panic.
    fn until(
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(cx) {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
    }

    /// #862: WHEN the user opens a saved workspace with 12 panes THEN the window keeps redrawing
    /// and takes clicks and keys while the panes start.
    #[gpui::test]
    fn a_workspace_of_twelve_panes_draws_and_takes_input_while_they_start(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, None);
        let root = dir.path().file_name().unwrap().to_string_lossy().into_owned();
        held.hold(&root);
        let panes = open(&view, cx);
        assert_eq!(panes.len(), 12);
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let drawn = cx.update(|_, cx| {
            let ws = view.read(cx);
            let drawn = |p: &&PaneId| {
                ws.drags.pane_bounds.get(*p).is_some_and(|s| s.bounds.get().size.width > px(0.0))
            };
            panes.iter().filter(drawn).count()
        });
        assert_eq!(drawn, 12, "every pane is in its place while it starts");
        let second = panes[1];
        let at = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&second].bounds.get());
        cx.simulate_click(at.center(), Modifiers::none());
        cx.simulate_input("ls");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| view.read(cx).active), second, "the click picked it");
        assert!(!held.log().iter().any(|l| l.starts_with("end")), "no start came back yet");
        held.let_go(&root);
        until(cx, "every pane runs", |cx| {
            panes.iter().all(|&p| screen(&view, p, cx).contains("runs in"))
        });
        assert_eq!(sent(&view, second, cx), "ls\r", "what was typed meanwhile reaches its program");
    }

    /// WHEN the folder of a pane is gone as it starts THEN the pane says so and names that folder,
    /// nothing runs, and the conversation it was in is still saved for it.
    #[gpui::test]
    fn a_pane_without_its_folder_keeps_its_conversation(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, Some(1));
        let pane = open(&view, cx)[0];
        until(cx, "it runs", |cx| screen(&view, pane, cx).contains("runs in 1"));
        let id = "019b5a00-0001-7222-8333-444455556666";
        let thread = trunkr_pulse::agent_session::Thread::new(trunkr_pulse::Agent::Codex, id);
        std::fs::remove_dir(dir.path().join("1")).unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.panes.get_mut(&pane).unwrap().agent.waits = thread)
        });
        for _ in 0..2 {
            restart(&view, pane, dir.path(), 1, cx);
        }
        assert_eq!(held.log(), ["start 1", "end 1"], "nothing started without its folder");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&pane].refusal.as_deref(), Some(crate::launch::NOT_HERE));
            assert_eq!(ws.panes[&pane].cwd, dir.path().join("1"), "not the home folder");
            assert_eq!(ws.panes[&pane].agent.remembered, None, "it is in none now");
            assert!(ws.session_state().0.to_string().contains(id), "forgotten");
        });
    }

    /// WHEN a tab was closed THEN the conversation of an agent in it and the prompts queued there come
    /// back with that tab alone, by Undo as from the sidebar: never in another one whose saved pane
    /// has the same id.
    #[gpui::test]
    fn a_closed_tab_keeps_what_its_agents_had(cx: &mut TestAppContext) {
        let (view, cx, dir, _held) = setup(cx, Some(2));
        let pane = open(&view, cx)[1];
        let id = "019b5a00-0002-7222-8333-444455556666";
        let thread = trunkr_pulse::agent_session::Thread::new(trunkr_pulse::Agent::Codex, id);
        // Nothing starts without its folder, so what comes back stays to be seen.
        std::fs::remove_dir(dir.path().join("2")).unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.launcher.set_queues(dir.path().into(), "key");
                ws.panes.get_mut(&pane).unwrap().agent.waits = thread.clone();
                ws.queue_again(pane, &["first".into(), "second".into()]);
            });
            // Another saved tab, of a run in which that id was its pane's.
            let alpha = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][0];
            alpha["rootCwd"] = json!(dir.path());
            alpha["tree"] = json!({"type": "leaf", "id": layout::leaf_id(pane),
                "cwd": dir.path().join("2")});
            view.update(cx, |ws, cx| ws.refresh_missing(cx));
        });
        cx.run_until_parked();
        let had = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.panes[&pane].agent.waits.clone(), ws.queued_texts(pane))
            })
        };
        let all = (thread, vec!["first".to_owned(), "second".to_owned()]);
        let close = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    let index = ws.tabs.tab_of_workspace("b").unwrap();
                    ws.close_tab_at(index, window, cx);
                })
            });
        };
        close(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("a", window, cx)));
        cx.run_until_parked();
        assert_eq!(had(pane, cx), (None, vec![]), "another tab goes on with it");
        let reopen = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
            ws.reopen_tab(&crate::workspace::ReopenTab, window, cx)
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| reopen(ws, window, cx)));
        cx.run_until_parked();
        let back = open(&view, cx)[1];
        assert_ne!(back, pane, "its id is in use by now");
        assert_eq!(had(back, cx), all, "Undo lost it");
        close(cx);
        let back = open(&view, cx)[1];
        assert_eq!(had(back, cx), all, "opened from the sidebar it is lost");
    }

    /// WHEN a saved tab whose folder is not on this device is opened THEN its place says so, and
    /// no pane starts.
    #[gpui::test]
    fn a_saved_tab_without_its_folder_opens_its_empty_place(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, Some(1));
        dir.close().unwrap();
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.refresh_missing(cx)));
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("b", window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.tab_of_workspace("b"), None);
            assert!(ws.projects.chosen.is_some(), "its place is in front");
        });
        assert!(held.log().is_empty());
    }

    /// #862: WHEN one pane's holder does not answer at its start THEN only that pane waits, and
    /// the window and the other panes go on.
    #[gpui::test]
    fn a_start_that_does_not_come_back_holds_only_its_own_pane(cx: &mut TestAppContext) {
        let (view, cx, _dir, held) = setup(cx, Some(3));
        held.hold("2");
        let panes = open(&view, cx);
        assert_eq!(panes.len(), 3);
        let (first, hung, third) = (panes[0], panes[1], panes[2]);
        until(cx, "the other panes run", |cx| {
            screen(&view, first, cx).contains("runs in 1")
                && screen(&view, third, cx).contains("runs in 3")
        });
        assert!(!screen(&view, hung, cx).contains("runs in"), "its pane waits");
        // The window goes on: the active pane's program takes keys.
        assert_eq!(cx.update(|_, cx| view.read(cx).active), first);
        cx.simulate_input("pwd");
        cx.run_until_parked();
        assert_eq!(sent(&view, first, cx), "pwd");
        held.let_go("2");
        until(cx, "the held pane runs", |cx| screen(&view, hung, cx).contains("runs in 2"));
    }

    /// A pane started again while its start is under way shows the later start's program. The
    /// earlier one ends unused, before the later one begins: a kept terminal's registry names
    /// the last.
    #[gpui::test]
    fn a_pane_started_again_meanwhile_shows_the_later_start(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, None);
        held.hold("1");
        restart(&view, 1, dir.path(), 1, cx);
        until(cx, "the first start", |_| held.log().contains(&"start 1".to_owned()));
        restart(&view, 1, dir.path(), 2, cx);
        held.let_go("1");
        until(cx, "the pane runs", |cx| screen(&view, 1, cx).contains("runs in 2"));
        assert_eq!(held.log(), ["start 1", "end 1", "start 2", "end 2"]);
        assert!(
            held.alone.lock().unwrap().contains(&"2".into()),
            "the first ran on into the second"
        );
        until(cx, "the unused program's end", |_| held.ended("1"));
        assert!(!held.ended("2"), "the pane's program runs");
    }

    /// A pane closed while it starts stays closed, and its program ends once its start is back.
    #[gpui::test]
    fn a_pane_closed_while_it_starts_ends_its_program(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, None);
        held.hold("1");
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                assert!(ws.tabs.split(1, layout::Dir::Row, 2, &PaneLaunch::default()));
            })
        });
        restart(&view, 2, dir.path(), 1, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(2, window, cx)));
        held.let_go("1");
        until(cx, "the program's end", |_| held.ended("1"));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(!ws.panes.contains_key(&2) && ws.tabs.tab_of(2).is_none(), "it stays closed");
        });
    }

    /// #726, the start on its thread: a pane whose SSH target is gone is no running session from
    /// the start, before its start is back.
    #[gpui::test]
    fn a_pane_whose_target_is_gone_is_not_live_while_it_starts(cx: &mut TestAppContext) {
        let (view, cx, _dir, _held) = setup(cx, None);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let gone = json!({"kind": "profile", "id": "gone"});
                ws.start_pane(
                    1,
                    PaneLaunch { ssh: Some(gone), ..PaneLaunch::default() },
                    window,
                    cx,
                );
                assert!(ws.panes[&1].refusal.is_some(), "it did not say why");
                assert!(!ws.is_live(1), "counted as a running session");
            })
        });
        until(cx, "its start is back", |cx| {
            cx.update(|_, cx| view.read(cx).starts.under_way.is_empty())
        });
        assert!(cx.update(|_, cx| !view.read(cx).is_live(1)), "running once its start is back");
    }

    /// Not even a terminal to be had here: the pane stays and says so, with Retry. Closed, it would
    /// take the agent along that runs on for it on a server.
    #[gpui::test]
    fn a_pane_that_cannot_start_at_all_stays(cx: &mut TestAppContext) {
        let (view, cx, _dir, _held) = setup(cx, None);
        let there = trunkr_core::server_place::ServerPlace::new("a", "/srv/api").unwrap();
        let there =
            PaneLaunch { ssh_session: Some("abcd1234".into()), ..PaneLaunch::on_server(&there) };
        cx.update(|_, cx| {
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            let profile = json!([{"id": "a", "name": "Box", "host": "box.example"}]);
            config.insert("sshProfiles".into(), profile);
            view.update(cx, |ws, _| {
                ws.starts.on_thread = Some(Arc::new(|_, _, _| Err("no pty".into())))
            });
        });
        for launch in [there, PaneLaunch::default()] {
            let session = launch.ssh_session.clone();
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.start_pane(1, launch, window, cx));
            });
            until(cx, "its start is back", |cx| {
                cx.update(|_, cx| view.read(cx).starts.under_way.is_empty())
            });
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert_eq!(ws.panes[&1].launch.ssh_session, session);
                assert!(!ws.is_live(1));
                assert_eq!(ws.panes[&1].refusal.as_deref(), Some("Could not start"));
                assert!(ws.ssh_ended_look(1).is_some(), "there is no Retry");
            });
        }
    }

    /// Waits, without running the window, until `entry` is in the log: what a start's thread
    /// brings stays out of its pane meanwhile.
    fn logged(held: &Held, entry: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !held.log().iter().any(|l| l == entry) {
            assert!(Instant::now() < deadline, "never logged: {entry}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The quit waits for the starts under way and ends them unused, one back already but not in
    /// its pane yet too: kept, its terminal would run without its run-on-open lines. The panes
    /// stay in their tab, to start again at the next start.
    #[gpui::test]
    fn the_quit_ends_the_starts_under_way_first(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, None);
        held.hold("1");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                assert!(ws.tabs.split(1, layout::Dir::Row, 2, &PaneLaunch::default()));
                for pane in [1, 2] {
                    let cwd = dir.path().join(pane.to_string());
                    ws.start_pane(
                        pane,
                        PaneLaunch { cwd: Some(cwd), ..PaneLaunch::default() },
                        window,
                        cx,
                    );
                }
            })
        });
        logged(&held, "start 1");
        logged(&held, "end 2");
        let later = held.clone();
        let letting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            later.let_go("1");
        });
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.quit_now(false, cx)));
        assert!(held.log().contains(&"end 1".into()), "the quit went on before the start ended");
        assert!(held.ended("1") && held.ended("2"), "a start under way outlived the quit");
        letting.join().unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tabs = &view.read(cx).tabs;
            assert!(tabs.tab_of(1).is_some() && tabs.tab_of(2).is_some(), "a pane left its tab");
        });
    }
}
