//! A pane's program starts off the UI thread (#862). Opening a saved workspace, a split, a new
//! tab, a restart, `run_in_pane` and a hand-off start panes while the window runs, and each start
//! costs a pty and a process; with kept terminals also a holder's start (which may wait its full
//! 10 s), two seals and a registry write. So the pane is in its place at once, on a terminal that
//! runs nothing yet ([`Shell::pending`]), and its program takes that place when its start comes
//! back. That start waits for the pane's size ([`PaneStart`]): the first frame that draws it
//! measures it, and one behind another tab gets the size it will have, as the app's first panes do
//! before there is a window ([`first_sizes`]). Meanwhile the pane may close, start again or move, or
//! the app quit: a start that comes back to a pane that no longer shows the view it was made for ends
//! with its program.

use std::collections::HashMap;
use std::thread::JoinHandle;

use gpui::{App, Context, EntityId, Pixels, Size, TextSystem, Window};
use serde_json::Value;
use trunkr_config::repair::Config;
use trunkr_core::frame_size::FrameMetrics;
use trunkr_core::layout::{self, PaneId, Tabs};
use trunkr_core::sidebar::{
    chosen_panel_width, chosen_sidebar_width, panel_width_in, room_beside, sidebar_width_in,
};
use trunkr_core::theme_file::Palette;
use trunkr_core::tree::{self, Node};
use trunkr_core::zoom::{DEFAULT_FONT_SIZE, clamp_to_range};
use trunkr_pulse::come_back::Why;
use trunkr_term::WindowSize;

use super::sidebar::NARROW_WINDOW;
use super::{GUTTER, Workspace, tab_strip};
use crate::launch::Launch;
use crate::pane::{Shell, cell_size, window_size};
use crate::pane_start::{DRAWN_WITHIN, GUESS, PaneStart};
use crate::window_chrome::TITLE_BAR_HEIGHT;

/// What the panes' sizes come from, but for the tab they are in.
struct Room {
    window: (f32, f32),
    /// The columns beside the panes, as wide as they are to be; `None`: not shown.
    sidebar: Option<f32>,
    panel: Option<f32>,
    /// The width of a card's line.
    line: f32,
    frame: FrameMetrics,
}

impl Room {
    /// The size the program of pane `id` has in the tab `tree`, `cell` being one cell of its font.
    fn size(&self, tree: &Node, id: PaneId, cell: Size<Pixels>) -> Option<WindowSize> {
        let row = self.window.0 - 2.0 * GUTTER;
        let wide = room_beside(row, self.sidebar, self.panel, GUTTER, layout::across(tree));
        let high = self.window.1 - TITLE_BAR_HEIGHT - tab_strip::HEIGHT - GUTTER;
        let (width, height) = layout::room_of(tree, id, (wide, high), GUTTER)?;
        let edge = 2.0 * (self.line + self.frame.pad);
        let (width, height) = (width - edge, height - edge - self.frame.header_h);
        let (cell_w, cell_h) = (f32::from(cell.width), f32::from(cell.height));
        Some(window_size(trunkr_core::grid_size(width, height, cell_w, cell_h), cell))
    }
}

/// The size of each pane of `tabs` in the first window, `window` in size, by what `config` keeps of
/// its columns, worked out before there is one: setting that up is most of the start, and a shell that
/// waited for it would show its prompt well after it.
pub(crate) fn first_sizes(
    tabs: &Tabs,
    config: &Config,
    window: (f32, f32),
    line: f32,
    text: &TextSystem,
) -> HashMap<PaneId, WindowSize> {
    let get = |area: &str, key: &str| config.get(area).and_then(|area| area.get(key));
    let shown = |key: &str| get("ui", key).and_then(Value::as_bool);
    let number = |area: &str, key: &str| get(area, key).and_then(Value::as_f64);
    let wide = window.0 >= NARROW_WINDOW;
    let sidebar = chosen_sidebar_width(number("ui", "sidebarWidth"));
    let panel = chosen_panel_width(number("ui", "knowledgePanelWidth"));
    let room = Room {
        window,
        sidebar: (wide && shown("sidebarVisible").unwrap_or(true))
            .then(|| sidebar.unwrap_or(sidebar_width_in(window.0))),
        panel: (wide && shown("knowledgePanelVisible").unwrap_or(false))
            .then(|| panel.unwrap_or(panel_width_in(window.0))),
        line,
        frame: crate::theme::frame_from_config(config).metrics(),
    };
    let font_size = number("settings", "fontSize").map_or(DEFAULT_FONT_SIZE, clamp_to_range);
    let of_tab = |tab| {
        let room = &room;
        layout::panes(tab).into_iter().filter_map(move |id| {
            let own = tabs.leaf(id).and_then(|leaf| leaf.get("fontSize")?.as_f64());
            let cell = cell_size(own.map_or(font_size, clamp_to_range) as f32, text);
            Some((id, room.size(tab, id, cell)?))
        })
    };
    tabs.iter().flat_map(of_tab).collect()
}

/// A start under way: its thread, what that waits for, and what it brings.
pub(crate) struct Starting {
    start: PaneStart,
    thread: Option<JoinHandle<()>>,
    result: async_channel::Receiver<Result<Shell, String>>,
}

impl Starting {
    /// Its pane has `size`, or will have.
    pub(crate) fn sized(&self, size: WindowSize) {
        self.start.sized(size);
    }

    /// Starts what `launched` says as `run` does ([`Shell::start_pane`]), on a thread of its own,
    /// once the pane's start before it ended. The app's first panes start so before there is a
    /// window: all but the program itself comes up meanwhile.
    pub(crate) fn begin(
        id: PaneId,
        launched: Result<Launch, String>,
        label: Option<String>,
        palette: Palette,
        before: Option<JoinHandle<()>>,
        run: impl FnOnce(Result<Launch, String>, Option<String>, Palette) -> Result<Shell, String>
        + Send
        + 'static,
    ) -> Starting {
        let start = launched.as_ref().map(|l| l.start.clone()).unwrap_or_default();
        let own = start.clone();
        let (send, result) = async_channel::bounded(1);
        let thread = std::thread::Builder::new().name("pane-start".into()).spawn(move || {
            if let Some(before) = before {
                let _ = before.join();
            }
            // Started again (or the app ended) while it waited: it starts nothing.
            if own.is_unwanted() {
                return;
            }
            let started = run(launched, label, palette);
            // Started again meanwhile: dropped here, its holder ended before the next start.
            if !own.is_unwanted() {
                let _ = send.try_send(started);
            }
        });
        let thread =
            thread.inspect_err(|e| log::error!("pane {id}: no thread to start it on: {e}"));
        Starting { start, thread: thread.ok(), result }
    }

    /// What it brought, in the size a pane is taken to have, for the tests.
    #[cfg(test)]
    pub(crate) fn wait(self) -> Result<Shell, String> {
        self.start.sized(GUESS);
        self.result.recv_blocking().expect("its start ended without a word")
    }
}

/// The starts under way, by pane.
#[derive(Default)]
pub(super) struct Starts {
    pub(super) under_way: HashMap<PaneId, Starting>,
    /// The app ends ([`Workspace::finish_starts`]): no pane starts any more.
    finished: bool,
    /// The window tests: with `None` a pane starts inline, as before #862, so a test reads its
    /// shell right after the start; else this runs on the start's thread in its place.
    #[cfg(test)]
    pub(super) on_thread: Option<StartFn>,
}

#[cfg(test)]
pub(super) type StartFn = std::sync::Arc<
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
        #[cfg(test)]
        let start = match self.starts.on_thread.clone() {
            Some(start) => start,
            None => {
                let Some(view) = self.panes.get(&id).map(|pane| pane.view.entity_id()) else {
                    return;
                };
                if let Ok(launch) = &launched {
                    launch.start.sized(GUESS);
                }
                let started = Shell::start_pane(launched, label, palette);
                return self.shell_started(id, view, None, Some(started), window, cx);
            }
        };
        #[cfg(test)]
        let start = move |launched, label, palette| start(launched, label, palette);
        #[cfg(not(test))]
        let start = Shell::start_pane;
        let before = self.starts.under_way.remove(&id).and_then(|before| {
            before.start.unwanted();
            before.thread
        });
        let starting = Starting::begin(id, launched, label, palette, before, start);
        self.follow_start(id, starting, cx);
    }

    /// Pane `id`, on its pending shell, gets the shell `starting` brings, and that the pane's size
    /// where no frame that draws the pane tells it.
    pub(crate) fn follow_start(&mut self, id: PaneId, starting: Starting, cx: &mut Context<Self>) {
        let (start, result) = (starting.start.clone(), starting.result.clone());
        let Some(view) = self.panes.get(&id).map(|pane| pane.view.entity_id()) else {
            return start.unwanted();
        };
        self.starts.under_way.insert(id, starting);
        if !self.panes_in_view().contains(&id)
            && let Some(size) = self.size_behind(id, cx)
        {
            start.sized(size);
        }
        let late = start.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DRAWN_WITHIN).await;
            let _ = this.update(cx, |ws, cx| late.sized(ws.size_behind(id, cx).unwrap_or(GUESS)));
        })
        .detach();
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let started = result.recv().await.ok();
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    ws.shell_started(id, view, Some(&start), started, window, cx)
                })
            });
        })
        .detach();
    }

    /// A start of pane `id` that is still on its way brings nothing any more. Its thread, to wait for:
    /// a program it has started by then ends with it.
    pub(super) fn stop_start(&mut self, id: PaneId) -> Option<JoinHandle<()>> {
        let starting = self.starts.under_way.remove(&id)?;
        starting.start.unwanted();
        starting.thread
    }

    /// The size pane `id` will have once its tab shows; `None`: it is in no tab, or the window has
    /// not been drawn yet.
    fn size_behind(&self, id: PaneId, cx: &App) -> Option<WindowSize> {
        if self.window_size == (0.0, 0.0) {
            return None;
        }
        let room = Room {
            window: self.window_size,
            sidebar: self.sidebar.visible.then(|| self.sidebar.width()),
            panel: self.side.wanted_width(),
            line: trunkr_ui::line().into(),
            frame: crate::theme::frame(cx),
        };
        let tab = &self.tabs.tab(self.tabs.tab_of(id)?)?.tree;
        let alone = tree::create_leaf(&layout::leaf_id(id), None);
        let tree = if self.maximized.contains(&id) { &alone } else { tab };
        room.size(tree, id, self.panes.get(&id)?.view.read(cx).cell())
    }

    /// The start of pane `id` came back (`None`: its thread ended without a word, a panic): its
    /// shell goes into the pane if that still shows `view`, else it ends here with its program,
    /// its holder too unless the app quits. One that could not even say why stays with Retry: closed,
    /// what runs on for it on a server could not be reached any more.
    fn shell_started(
        &mut self,
        id: PaneId,
        view: EntityId,
        start: Option<&PaneStart>,
        started: Option<Result<Shell, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.starts.finished {
            return;
        }
        let own = |s: &Starting| start.is_some_and(|start| s.start.is(start));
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
                self.cannot_go_on(id, Why::Start, window, cx);
                let Some(pane) = self.panes.get(&id) else { return };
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
        let goes_back = shell.goes_back;
        pane.view.update(cx, |terminal, cx| terminal.started(shell, window, cx));
        self.came_up(id, window, cx);
        cx.notify();
        if goes_back {
            self.start_back(id, window, cx);
        }
    }

    /// The app ends: every start under way ends first, unused, before the quit keeps or ends
    /// the holders. Kept, its terminal would run without its run-on-open lines (typed only into
    /// its pane), and one of a pane closed meanwhile would run on that no tab shows. At most a
    /// holder's start wait each; the pane starts again at the next start, as it was saved.
    pub(super) fn finish_starts(&mut self) {
        self.starts.finished = true;
        for (_, starting) in self.starts.under_way.drain() {
            starting.start.unwanted();
            let _ = starting.thread.map(JoinHandle::join);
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

    use gpui::{
        AppContext, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window, px,
    };
    use serde_json::{Value, json};
    use trunkr_core::layout::{self, PaneId, Tabs};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::projects::Place;
    use trunkr_core::shell::PaneLaunch;
    use trunkr_core::theme_file::Palette;

    use super::StartFn;
    use crate::config::AppConfig;
    use crate::launch::Launch;
    use crate::pane::Shell;
    use crate::workspace::{Boot, Workspace};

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

    /// WHEN a pane starts THEN its program starts in the columns and rows the pane is drawn with,
    /// so its prompt is not drawn for another width: beside another pane, and behind another tab,
    /// where it has the size it shows with later.
    #[gpui::test]
    fn a_program_starts_in_the_size_of_its_pane(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, Some(2));
        let sizes = Arc::new(Mutex::new(Vec::new()));
        let starter = {
            let (sizes, start) = (sizes.clone(), held.starter());
            move |launched: Result<Launch, String>, label: Option<String>, palette: Palette| {
                let size = launched.as_ref().unwrap().start.size().unwrap();
                sizes.lock().unwrap().push((size.num_cols, size.num_lines));
                start(launched, label, palette)
            }
        };
        cx.update(|_, cx| {
            view.update(cx, |ws, _| ws.starts.on_thread = Some(Arc::new(starter)));
        });
        let drawn = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).drawn_size())
        };
        let started = |cx: &mut VisualTestContext| {
            until(cx, "it starts", |_| !sizes.lock().unwrap().is_empty());
            let size = sizes.lock().unwrap().remove(0);
            until(cx, "it runs", |cx| cx.update(|_, cx| view.read(cx).starts.under_way.is_empty()));
            size
        };
        // One of two panes on top of each other, in the tab that is behind soon.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                assert!(ws.tabs.split(1, layout::Dir::Column, 9, &PaneLaunch::default()));
            })
        });
        let panes = open(&view, cx);
        let mut side_by_side = [started(cx), sizes.lock().unwrap().remove(0)];
        side_by_side.sort();
        let mut both = [drawn(panes[0], cx), drawn(panes[1], cx)];
        both.sort();
        assert_eq!(side_by_side, both);
        restart(&view, 9, dir.path(), 1, cx);
        let size = started(cx);

        assert_eq!(drawn(9, cx), (0, 0), "it never showed");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.select_tab_of(9, window, cx));
            window.draw(cx).clear(cx);
        });
        assert_eq!(size, drawn(9, cx));
        assert!(size.1 > 0 && size.1 < drawn(panes[0], cx).1);
    }

    /// What the app's start works out from the config before there is a window is the size each pane
    /// is drawn with: beside the sidebar and the right panel, and where they lose their room.
    #[gpui::test]
    fn the_first_sizes_are_those_the_window_draws(cx: &mut TestAppContext) {
        let (view, cx, _dir, _held) = setup(cx, Some(2));
        let mut panes = open(&view, cx);
        panes.sort();
        for (width, height, panel) in [
            (1280.0, 800.0, false),
            (1280.0, 800.0, true),
            (1700.0, 900.0, true),
            (1000.0, 700.0, true),
            (760.0, 600.0, true),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|_, cx| {
                cx.global_mut::<AppConfig>().0.config["ui"] =
                    json!({ "knowledgePanelVisible": panel });
                view.update(cx, |ws, cx| {
                    ws.side = crate::workspace::side_panel::SidePanel::load(cx);
                    cx.notify();
                });
            });
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.executor().advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
            }
            cx.update(|_, cx| {
                let (ws, config) = (view.read(cx), &cx.global::<AppConfig>().0.config);
                let sizes =
                    super::first_sizes(&ws.tabs, config, (width, height), 1.0, cx.text_system());
                for pane in &panes {
                    let first = (sizes[pane].num_cols, sizes[pane].num_lines);
                    let drawn = ws.panes[pane].view.read(cx).drawn_size();
                    assert_eq!(first, drawn, "{pane} of {width}x{height}, panel {panel}");
                }
            });
        }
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

    /// WHEN the folder of a pane is on a server THEN the pane is there at once, and its start says
    /// that the folder is not, as of any other: the conversation waits in it.
    #[gpui::test]
    fn a_pane_on_a_server_says_from_its_start_that_its_folder_is_gone(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, Some(1));
        let pane = open(&view, cx)[0];
        until(cx, "it runs", |cx| screen(&view, pane, cx).contains("runs in 1"));
        let id = "019b5a00-0001-7222-8333-444455556666";
        let thread = trunkr_pulse::agent_session::Thread::new(trunkr_pulse::Agent::OpenCode, id);
        // A name of this computer's folder that reads as a server's.
        let mark = if cfg!(windows) { r"\\?\" } else { "/" };
        let gone = format!("{mark}{}", dir.path().join("gone").display());
        let gone = std::path::PathBuf::from(gone);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.panes.get_mut(&pane).unwrap().agent.waits = thread;
                ws.starts.on_thread =
                    Some(Arc::new(|launched: Result<Launch, String>, _, palette| {
                        assert!(
                            launched.as_ref().is_ok_and(|launch| launch.far.is_some()),
                            "looked for before"
                        );
                        Shell::start_pane(launched, None, palette)
                    }));
            })
        });
        let launch = PaneLaunch { cwd: Some(gone.clone()), ..PaneLaunch::default() };
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.start_pane(pane, launch, window, cx);
                assert_eq!((&ws.panes[&pane].cwd, &ws.panes[&pane].refusal), (&gone, &None));
            })
        });
        until(cx, "it says why", |cx| {
            cx.update(|_, cx| view.read(cx).panes[&pane].refusal.is_some())
        });
        assert_eq!(held.log(), ["start 1", "end 1"], "nothing started without its folder");
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.panes[&pane].refusal.as_deref(), Some(crate::launch::NOT_HERE));
            assert_eq!(ws.panes[&pane].cwd, gone, "not the home folder");
            assert_eq!(ws.panes[&pane].agent.remembered, None, "it is in none now");
            assert!(ws.session_state().0.to_string().contains(id), "forgotten");
        });
    }

    /// WHEN the worktree a tab went into with its agent is gone on a server THEN the tab goes back
    /// with all its panes, and the conversation goes on there, as with one on this computer.
    #[gpui::test]
    fn a_tab_leaves_a_worktree_that_is_gone_on_a_server(cx: &mut TestAppContext) {
        let (view, cx, dir, held) = setup(cx, Some(2));
        let panes = open(&view, cx);
        for (pane, n) in panes.iter().zip(1..) {
            let runs = format!("runs in {n}");
            until(cx, "it runs", |cx| screen(&view, *pane, cx).contains(&runs));
        }
        let id = "019b5a00-0001-7222-8333-444455556666";
        let thread = trunkr_pulse::agent_session::Thread::new(trunkr_pulse::Agent::OpenCode, id);
        // A name of this computer's folder that reads as a server's.
        let mark = if cfg!(windows) { r"\\?\" } else { "/" };
        let gone = format!("{mark}{}", dir.path().join("gone").display());
        let within = Path::new(&gone).join("src").to_string_lossy().into_owned();
        let from = dir.path().join("3").to_string_lossy().into_owned();
        // The real start of a pane as far as its folder: no program runs.
        let starter = held.starter();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.starts.on_thread =
                    Some(Arc::new(move |launched: Result<Launch, String>, label, palette| {
                        match launched {
                            Ok(launch) if launch.far.is_some() => {
                                Shell::start_pane(Ok(launch), label, palette)
                            }
                            here => starter(here, label, palette),
                        }
                    }));
                let index = ws.tab_index_of_pane(panes[0]).unwrap();
                let place = Place { from: Some(from.clone()), ..Place::here(&from, &gone) };
                ws.tabs.set_place(index, Some(place));
                ws.panes.get_mut(&panes[0]).unwrap().agent.waits = thread;
                for (pane, cwd) in panes.iter().zip([gone.clone(), within.clone()]) {
                    ws.edit_leaf(*pane, |tabs| tabs.set_folder(*pane, &cwd));
                    let launch = PaneLaunch { cwd: Some(cwd.into()), ..PaneLaunch::default() };
                    ws.start_pane(*pane, launch, window, cx);
                }
            })
        });
        for pane in &panes {
            until(cx, "it is back", |cx| screen(&view, *pane, cx).contains("runs in 3"));
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tab_index_of_pane(panes[0]).unwrap();
            let place = ws.tabs.place(index).unwrap();
            assert_eq!((&place.folder, &place.from), (&from, &None));
            for pane in &panes {
                assert_eq!(ws.leaf(*pane).unwrap()["cwd"], json!(from));
                assert_eq!(ws.panes[pane].launch.cwd.as_deref(), Some(Path::new(&from)));
                assert_eq!(ws.panes[pane].refusal, None);
            }
            let goes_on = ws.panes[&panes[0]].agent.remembered.as_ref().map(|t| t.id.as_str());
            assert_eq!(goes_on, Some(id), "its conversation goes on");
        });
    }

    /// WHEN all the folders a session comes back to are on servers THEN the start screen does not
    /// wait for their panes: one may take long to say that its folder is not there.
    #[gpui::test]
    fn the_start_screen_waits_for_no_server(cx: &mut TestAppContext) {
        let (_, cx, dir, _held) = setup(cx, None);
        let here = dir.path().to_path_buf();
        let there = std::path::PathBuf::from(r"\\server.example\share");
        let ssh = json!({"host": "server.example"});
        for (folders, waits) in [
            (vec![(&here, None)], true),
            (vec![(&there, None)], false),
            (vec![(&there, None), (&here, None)], true),
            (vec![(&there, None), (&there, None)], false),
            (vec![(&there, Some(ssh))], true),
        ] {
            let said = format!("{folders:?}");
            let panes: Vec<(PaneId, PaneLaunch)> = (1..)
                .zip(folders)
                .map(|(id, (cwd, ssh))| {
                    (id, PaneLaunch { cwd: Some(cwd.clone()), ssh, ..PaneLaunch::default() })
                })
                .collect();
            let shells = panes.iter().map(|(id, pane)| (*id, pane.clone(), Shell::silent("").0));
            let shells: Vec<_> = shells.collect();
            let tabs = panes.iter().map(|(id, _)| trunkr_core::session::Tab {
                title: "One".into(),
                tree: json!({"type": "leaf", "id": format!("pane-{id}")}),
                workspace_id: None,
                open_root: None,
                place: None,
            });
            let tabs = Tabs::from_session(tabs.collect(), 0).unwrap();
            let shows = cx.update(|window, cx| {
                let config = &cx.global::<AppConfig>().0.config;
                let launcher = crate::launch::Launcher::without_shells(config);
                let ws = cx.new(|cx| Workspace::new(tabs, shells, launcher, false, window, cx));
                ws.read(cx).boot == Boot::Showing
            });
            assert_eq!(shows, waits, "{said}");
        }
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
