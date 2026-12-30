//! "Find folder…" on a project whose folder got another name or went elsewhere outside of the app: what
//! hangs on the old name comes along to the folder the user picked, as it does with a rename of the app's
//! own ([`super::rename_folder`]). Only where the old folder is not there any more: else it still is
//! somebody's, with all it has. Nothing in the picked folder is trusted for it, and git runs there only
//! once the user vouches for it: then its worktrees find it again.

use std::sync::Arc;

use gpui::{AppContext as _, Context, Window};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::folder_move::{Journal, Moves, Past};
use trunkr_core::home::same_path;
use trunkr_core::layout::{PaneId, Tab, panes};
use trunkr_core::path_links::{is_network_path, ws_link_key};
use trunkr_core::projects::Project;

use super::moved::new_names;
use super::{WINDOWS, is_linked};
use crate::config::{self, AppConfig};
use crate::folder_move::{Done, Rename, follow_in};
use crate::launch::NOT_HERE;
use crate::workspace::Workspace;
use crate::workspace::git::service;

impl Workspace {
    /// What is to come along as `project` is on `path` from now on, noted for the next start, if this one
    /// does not get to it. `None`: its old folder is there still, or never was here.
    pub(super) fn notes_found(
        &self,
        project: &Project,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<Rename> {
        let from = project.folder.as_str();
        let gone = self.saved.missing.contains(&ws_link_key(&project.id));
        let far = is_network_path(from) || is_network_path(path);
        if !gone || from.is_empty() || far || same_path(from, path, WINDOWS) {
            return None;
        }
        let moves = Moves::elsewhere(from, path, true, WINDOWS);
        moves.folders().next()?;
        let git = service(cx);
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let rename = Rename {
            git,
            data: config::data_dir(cx),
            kept: self.launcher.kept(config),
            past: Past::load(config, WINDOWS),
            known: self.folders_known(&moves, cx),
            journal: Journal {
                moves,
                renamed: true,
                picked: true,
                addresses: Vec::new(),
                at_ms: epoch_now_ms(),
            },
            undo: Vec::new(),
            sync: crate::sync::manager(cx),
        };
        if let Err(e) = rename.note() {
            log::warn!("a folder that was found is not noted: {e}");
        }
        Some(rename)
    }

    /// All that hangs on the old folder comes along, and what did not start as that was gone does now. The
    /// tabs of the saved `entries` that something still runs in may restart after that.
    pub(super) fn come_along(
        &mut self,
        rename: Rename,
        entries: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let work = cx.background_spawn(async move {
            let done = rename.come_along();
            if done.is_none() {
                rename.clear();
            }
            (rename, done)
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let (rename, done) = work.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| match done {
                    Some(done) => ws.came_along(rename, done, entries, window, cx),
                    None => ws.offer_restart(&entries, window, cx),
                })
            });
        })
        .detach();
    }

    fn came_along(
        &mut self,
        rename: Rename,
        done: Done,
        entries: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Done { moves, carried, .. } = done;
        let at_ms = rename.journal.at_ms;
        let saved = config::update_saved(cx, |config| {
            let mut config = config.clone();
            follow_in(&mut config, &moves);
            Past::note(&mut config, &moves, at_ms);
            config
        });
        let start = self.follow_idle(&moves, cx);
        let names = Arc::new(new_names(&moves, &carried.buckets));
        let texts = self.move_folders(&moves, &names, window, cx);
        let saved = matches!(saved, Ok(true)) || !cx.has_global::<AppConfig>();
        let (own, left) = (moves.clone(), carried.left);
        let work = cx.background_spawn(async move {
            if texts.are_saved() && saved {
                rename.settle(&own);
            }
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            work.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| {
                    let went = crate::sync::run(cx, move |sync| {
                        sync.memory_went(&|path| names.notes(path));
                    });
                    went.detach();
                    let new = moves.folders().next().map(|(_, new)| new).unwrap_or_default();
                    ws.look_anew(&new, cx);
                    for pane in start {
                        // Closed or started by the user meanwhile.
                        let waits = ws.panes.get(&pane).filter(|it| is_away(it));
                        if let Some(launch) = waits.map(|it| it.launch.clone()) {
                            ws.start_pane(pane, launch, window, cx);
                        }
                    }
                    if left > 0 {
                        ws.say_left(&new, left, moves, cx);
                    }
                    ws.offer_restart(&entries, window, cx);
                })
            });
        })
        .detach();
    }

    /// The open tabs follow, and what Alt+T brings back. Not one of a saved entry that something still
    /// runs in: it restarts in the new folder once the user says so ([`Workspace::offer_restart`]). The
    /// panes that did not start.
    fn follow_idle(&mut self, moves: &Moves, cx: &gpui::App) -> Vec<PaneId> {
        let empty = trunkr_config::repair::Config::new();
        let config = cx.try_global::<AppConfig>().map_or(&empty, |c| &c.0.config);
        let goes = |at: &usize| {
            let linked = self.tabs.tab(*at).is_some_and(|tab| is_linked(tab, config));
            !linked || !self.panes_in_tab(*at).into_iter().any(|pane| self.is_live(pane))
        };
        let going = (0..self.tabs.count()).filter(goes);
        let going: Vec<PaneId> = going.flat_map(|at| self.panes_in_tab(at)).collect();
        let goes = |tab: &Tab| panes(&tab.tree).iter().any(|pane| going.contains(pane));
        self.tabs.move_folders_of(moves, goes);
        self.move_panes_of(moves, |pane| going.contains(&pane));
        let waits = |pane: &PaneId| self.panes.get(pane).is_some_and(is_away);
        let there = |pane: &PaneId| {
            let cwd = self.panes.get(pane).and_then(|it| it.launch.cwd.as_deref());
            cwd.is_some_and(|cwd| moves.back().to(&cwd.to_string_lossy()).is_some())
        };
        going.into_iter().filter(waits).filter(there).collect()
    }
}

/// Whether nothing runs in `pane` as its folder was not there.
fn is_away(pane: &crate::workspace::Pane) -> bool {
    pane.refusal.as_deref() == Some(NOT_HERE)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::layout::PaneId;
    use trunkr_pulse::Agent;
    use trunkr_pulse::memory::mangle_project_dir;

    use super::super::clone::tests::{title, until};
    use super::super::tests::{change, folders, tab, window_in};
    use crate::launch::NOT_HERE;
    use crate::workspace::Workspace;
    use crate::workspace::failover::tests::{Start, noted_starts, write};

    /// A project "shop" whose folder went to "store" while the app was closed, with a saved tab, a loose
    /// one and one elsewhere, a conversation and a memory note.
    struct Gone {
        dir: tempfile::TempDir,
        old: String,
        new: String,
        claude: PathBuf,
        starts: std::sync::Arc<Mutex<Vec<Start>>>,
    }

    impl Gone {
        fn of(&self, folder: &str) -> PathBuf {
            self.claude.join(mangle_project_dir(folder))
        }

        fn started(&self) -> Vec<PathBuf> {
            let mut all: Vec<_> = self.starts.lock().unwrap().drain(..).map(|it| it.cwd).collect();
            all.sort();
            all
        }
    }

    fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext, Gone) {
        let dir = tempfile::tempdir().unwrap();
        let [code, data, home, other] = folders(&dir, ["code", "data", "home", "other"]);
        let at = |name: &str| PathBuf::from(&code).join(name).to_string_lossy().into_owned();
        let (old, new) = (at("shop"), at("store"));
        std::fs::create_dir_all(PathBuf::from(&new).join("src")).unwrap();
        let entries = json!([
            {"id": "shop", "name": "Shop", "rootCwd": old, "grid": {"rows": 1, "cols": 1}},
            {"id": "other", "name": "Other", "rootCwd": other, "grid": {"rows": 1, "cols": 1}},
        ]);
        let src = PathBuf::from(&old).join("src").to_string_lossy().into_owned();
        let tabs = vec![
            tab(1, "1", &old, Some("shop")),
            tab(2, "2", &src, None),
            tab(3, "3", &other, Some("other")),
        ];
        let (view, cx) = window_in(std::path::Path::new(&data), entries, tabs, cx);
        let mut gone = Gone { dir, old, new, claude: PathBuf::new(), starts: Default::default() };
        gone.starts = noted_starts(&view, cx);
        change(&view, cx, |ws, window, cx| {
            ws.launcher.set_home(home.into());
            let side = ws.launcher.side(Agent::Claude, None).unwrap();
            gone.claude = side.folder.join("projects");
            let launch = ws.panes[&3].launch.clone();
            ws.start_pane(3, launch, window, cx);
            // As a start whose folder is not there leaves them.
            for pane in [1, 2] {
                ws.panes.get_mut(&pane).unwrap().refusal = Some(NOT_HERE.into());
            }
        });
        let log = gone.of(&gone.old).join("one.jsonl");
        write(&log, &format!("{}\n", json!({"type": "user", "cwd": gone.old})));
        write(&gone.of(&gone.old).join("memory").join("MEMORY.md"), "- [Tax](tax.md)\n");
        until(&view, cx, |ws| ws.is_live(3) && !ws.saved.missing.is_empty());
        gone.started();
        (view, cx, gone)
    }

    fn folder(ws: &Workspace, pane: PaneId) -> Option<String> {
        ws.panes[&pane].launch.cwd.as_ref().map(|cwd| cwd.to_string_lossy().into_owned())
    }

    /// The conversation and the notes are there under the new name, and the panes that could not start go
    /// on by themselves; the other project's does as before. The project keeps its name.
    #[gpui::test]
    fn what_hung_on_a_folder_that_went_elsewhere_comes_along(cx: &mut TestAppContext) {
        let (view, cx, gone) = open(cx);
        change(&view, cx, |ws, window, cx| ws.move_project_folder("shop", &gone.new, window, cx));
        until(&view, cx, |ws| ws.is_live(1) && ws.is_live(2));
        let src = PathBuf::from(&gone.new).join("src");
        assert_eq!(gone.started(), [PathBuf::from(&gone.new), src]);
        assert!(gone.of(&gone.new).join("one.jsonl").is_file());
        assert!(gone.of(&gone.new).join("memory").join("MEMORY.md").is_file());
        assert!(!gone.of(&gone.old).exists());
        assert_eq!(title(&view, cx), None, "nothing runs in them, so nothing is asked");
        change(&view, cx, |ws, _, _| {
            let project = &ws.projects.built[0];
            assert_eq!((&*project.name, &project.folder), ("Shop", &gone.new));
            assert_eq!(folder(ws, 1), Some(gone.new.clone()));
            assert_eq!(ws.place_of_tab(1).map(|place| place.project), Some(gone.new.clone()));
        });
        let data = gone.dir.path().join("data");
        let left = trunkr_config::folder_move::read(&data, cfg!(windows));
        assert_eq!(left, [], "nothing is left for the next start");
    }

    /// The old folder is there still, so what hangs on it does too.
    #[gpui::test]
    fn a_folder_that_is_there_keeps_what_is_its_own(cx: &mut TestAppContext) {
        let (view, cx, gone) = open(cx);
        std::fs::create_dir(&gone.old).unwrap();
        change(&view, cx, |ws, _, cx| ws.refresh_missing(cx));
        until(&view, cx, |ws| ws.saved.missing.is_empty());
        change(&view, cx, |ws, window, cx| ws.move_project_folder("shop", &gone.new, window, cx));
        assert!(title(&view, cx).is_some(), "it asks about the open tab, as before");
        assert!(gone.of(&gone.old).join("one.jsonl").is_file() && !gone.of(&gone.new).exists());
        assert_eq!(gone.started(), Vec::<PathBuf>::new());
    }

    /// Something still runs in the saved tab, as only a pane that left its folder can: that is asked about,
    /// and nothing ends before.
    #[gpui::test]
    fn what_still_runs_is_asked_about(cx: &mut TestAppContext) {
        let (view, cx, gone) = open(cx);
        change(&view, cx, |ws, _, _| ws.panes.get_mut(&1).unwrap().refusal = None);
        change(&view, cx, |ws, window, cx| ws.move_project_folder("shop", &gone.new, window, cx));
        until(&view, cx, |ws| ws.is_live(2));
        let asked = title(&view, cx);
        assert_eq!(asked.as_deref(), Some("Restart panes in the new folder?"));
        assert_eq!(gone.started(), [PathBuf::from(&gone.new).join("src")]);
        change(&view, cx, |ws, _, _| assert_eq!(folder(ws, 1), Some(gone.old.clone())));
    }
}
