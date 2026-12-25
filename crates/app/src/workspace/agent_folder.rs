//! The project follows its agents (#398). A Claude pane whose agent moved to another repository
//! during its session asks, at the end of a turn, to switch the project there or open the folder in
//! a tab; one that moved into a worktree asks nothing (#823), and one that moved into another
//! project offers the tab alone. Once per pane and folder; nothing changes without a click, and No
//! is what Enter and Esc choose. A switch is the project's folder on this device (#1219); its
//! running panes stay where they run, since Claude keeps its sessions per folder, and nothing gets
//! trusted.

use std::collections::HashSet;
use std::path::Path;

use gpui::{App, Context, Window};
use trunkr_core::home::same_path;
use trunkr_core::layout::PaneId;
use trunkr_git::agent_folder::offer;
use trunkr_pulse::{PulseInfo, Status};
use trunkr_ui::{Choice, ChoiceKind, DialogOptions, open_dialog};

use super::{OpenFolder, Workspace};

#[derive(Clone, Copy)]
enum Answer {
    No,
    Tab,
    Switch,
}

fn same(a: &str, b: &str) -> bool {
    same_path(a, b, cfg!(windows))
}

/// Whether folder `cwd` was asked about already, in any spelling: `switch_workspace_folder` (#554)
/// marks the agent's own.
fn asked(folders: &HashSet<String>, cwd: &str) -> bool {
    folders.iter().any(|f| same(f, cwd))
}

impl Workspace {
    /// Pane `id` reported `info`. At the end of a turn of an agent that moved, its folder is
    /// weighed against its tab's off the UI thread: a stat or two of a folder the agent named.
    pub(super) fn follow_agent(
        &mut self,
        id: PaneId,
        info: &PulseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get_mut(&id) else { return };
        // Every line, so the session's first one sets where it started.
        let Some(cwd) = pane.pulse.session_folder.moved(info).map(str::to_owned) else { return };
        // An SSH pane's agent works on another machine.
        if info.status != Status::Done
            || pane.launch.ssh.is_some()
            || asked(&pane.pulse.asked_folders, &cwd)
        {
            return;
        }
        let home = trunkr_config::paths::home_dir()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A pane started there already: a tab opened from here before, say.
        let started_there = |p: &super::Pane| {
            p.launch.cwd.as_ref().is_some_and(|c| same(&c.to_string_lossy(), &cwd))
        };
        if same(&cwd, &home) || self.panes.values().any(started_there) {
            return;
        }
        let Some(pane) = self.panes.get(&id) else { return };
        let index = self.tab_index_of_pane(id);
        let tab = index.and_then(|i| self.tabs.tab(i));
        let workspace = tab.and_then(|t| t.workspace_id.clone());
        let root = match &workspace {
            Some(ws) => self.workspace_root(ws, cx),
            None => pane.launch.cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
        };
        // A tab in the home folder is in no folder of its own.
        let root = root.filter(|r| !same(r, &home));
        // Switched to another project's folder, the two would become one; and from a worktree it
        // would be the whole project that moves.
        let own = index.and_then(|i| self.spot_of_tab(i)).is_some_and(|spot| spot.1 == 0);
        let project = workspace.filter(|_| own && self.project_with(&cwd).is_none());
        let folder = cwd.clone();
        let check = cx.background_executor().spawn(async move { offer(&folder, root.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            if !check.await {
                return;
            }
            let _ =
                this.update_in(cx, |ws, window, cx| ws.ask_folder(id, cwd, project, window, cx));
        })
        .detach();
    }

    /// Whether `cwd` opens in a tab, or with `project` (an entry of it) that switches there.
    pub(super) fn ask_folder(
        &mut self,
        id: PaneId,
        cwd: String,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Its pane went meanwhile, or the end of another turn asked first. One question at a
        // time: a program printing forged lines cannot stack them up.
        let Some(pane) = self.panes.get_mut(&id) else { return };
        if pane.pulse.asking || asked(&pane.pulse.asked_folders, &cwd) {
            return;
        }
        pane.pulse.asked_folders.insert(cwd.clone());
        pane.pulse.asking = true;
        let name = Path::new(&cwd)
            .file_name()
            .map_or_else(|| cwd.clone(), |n| n.to_string_lossy().into_owned());
        let no = Choice::new("No", ChoiceKind::Normal, Answer::No);
        let mut opts = match &project {
            Some(_) => DialogOptions::new(
                format!("Switch project to {name}?"),
                vec![
                    no,
                    Choice::new("New tab", ChoiceKind::Normal, Answer::Tab),
                    Choice::new("Switch", ChoiceKind::Primary, Answer::Switch),
                ],
            ),
            None => DialogOptions::new(
                format!("Open {name} in a new tab?"),
                vec![no, Choice::new("Open", ChoiceKind::Primary, Answer::Tab)],
            ),
        };
        opts.body = Some(cwd.clone().into());
        // #815: an agent's question for a yes keeps the base theme's colours.
        opts.chrome = Some(crate::theme::asking_chrome(cx));
        // #926: unbidden, it takes no click that brings the window forward.
        opts.guarded = true;
        let this = cx.weak_entity();
        open_dialog(window, cx, opts, move |answer, window, cx| {
            let _ = this.update(cx, |ws, cx| {
                if let Some(pane) = ws.panes.get_mut(&id) {
                    pane.pulse.asking = false;
                }
                match (answer, project) {
                    (Answer::Tab, _) => ws.open_folder_tab(cwd, &name, window, cx),
                    (Answer::Switch, Some(project)) => ws.switch_folder(&project, &cwd, cx),
                    _ => {}
                }
            });
        });
    }

    /// A new tab with a shell in `path`, named `name` after the folder.
    fn open_folder_tab(
        &mut self,
        path: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.tabs.count();
        self.open_folder(&OpenFolder { path }, window, cx);
        // No new tab when not even a pane that says why could be made (no pty).
        if self.tabs.count() > before {
            self.tabs.rename_tab(self.tabs.active_index(), name);
        }
    }

    /// Where a split of pane `id` starts instead of `cwd`: its project's folder now, when `cwd` is
    /// the folder its saved tab opened in and the project has moved since (a switch).
    pub(super) fn moved_root(&self, id: PaneId, cwd: Option<&Path>, cx: &App) -> Option<String> {
        let tab = self.tab_index_of_pane(id).and_then(|i| self.tabs.tab(i))?;
        let opened = tab.open_root.as_deref()?;
        let root = self.workspace_root(tab.workspace_id.as_deref()?, cx)?;
        let cwd = cwd?.to_string_lossy();
        (same(&cwd, opened) && !same(&root, opened)).then_some(root)
    }

    /// The project of saved entry `id` is in `folder` on this device: a re-link, so the synced folder
    /// stays. Its open panes go on where they run; a split of one started in the old folder and
    /// the next open start in the new one.
    pub(super) fn switch_folder(&mut self, id: &str, folder: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.project_of_entry(id).cloned() {
            self.put_project_on(&project, folder, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::AppConfig;
    use crate::workspace::projects::tests::{change, folders, tab, window};
    use gpui::TestAppContext;
    use serde_json::json;
    use trunkr_core::path_links::{effective_path, ws_link_key};

    /// A switch moves the whole project on this device, its other saved tabs too, and leaves the
    /// folder the other devices know. Its open tabs stay in it.
    #[gpui::test]
    fn a_switch_moves_the_whole_project_on_this_device(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [app, new] = &folders(&root, ["app", "new"]);
        let entry = |id: &str| json!({"id": id, "name": id, "rootCwd": app, "grid": {"rows": 1, "cols": 1}});
        let entries = json!([entry("lead"), entry("server")]);
        let tabs = vec![tab(1, "server", app, Some("server")), tab(2, "2", app, None)];
        let (view, cx) = window(entries, tabs, cx);
        change(&view, cx, |ws, _, cx| ws.switch_folder("server", new, cx));
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            for id in ["lead", "server"] {
                assert_eq!(effective_path(config, app, &ws_link_key(id)), new, "{id}");
            }
            assert_eq!(config["workspaces"][1]["rootCwd"], json!(app), "the synced folder");
            let ws = view.read(cx);
            assert_eq!(ws.projects.built.len(), 1);
            assert_eq!(ws.projects.built[0].folder, *new);
            assert_eq!([0, 1].map(|i| ws.spot_of_tab(i)), [Some((0, 0)); 2]);
        });
        // Back on the synced folder: no link is left behind.
        change(&view, cx, |ws, _, cx| ws.switch_folder("lead", app, cx));
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            assert_eq!(config["pathLinks"]["links"], json!({}));
        });
    }
}
