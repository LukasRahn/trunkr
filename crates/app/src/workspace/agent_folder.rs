//! The workspace follows its agents (#398). A Claude pane whose agent moved
//! to another repository during its session asks, at the end of a turn, to switch the workspace
//! there or open it in a tab; one that moved into a worktree asks nothing (#823). Once per pane
//! and folder; nothing changes without a click, and No is what Enter and Esc choose. A switch is
//! this device's folder for the saved workspace, as the wizard's folder change makes it (#1219);
//! its running panes stay where they run, since Claude keeps its sessions per folder, and nothing
//! gets trusted.

use std::collections::HashSet;
use std::path::Path;

use gpui::{App, Context, Window};
use manifold_config::repair::Config;
use manifold_core::home::same_path;
use manifold_core::layout::PaneId;
use manifold_core::path_links::{set_path_link, ws_link_key};
use manifold_core::workspaces;
use manifold_git::agent_folder::offer;
use manifold_pulse::{PulseInfo, Status};
use manifold_ui::{Choice, ChoiceKind, DialogOptions, open_dialog};

use super::{OpenFolder, Workspace};
use crate::config;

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
        let home = manifold_config::paths::home_dir()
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
        let tab = self.tab_index_of_pane(id).and_then(|i| self.tabs.tab(i));
        let workspace = tab.and_then(|t| t.workspace_id.clone());
        let root = match &workspace {
            Some(ws) => self.workspace_root(ws, cx),
            None => pane.launch.cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
        };
        // A tab in the home folder is in no folder of its own.
        let root = root.filter(|r| !same(r, &home));
        let folder = cwd.clone();
        let check = cx.background_executor().spawn(async move { offer(&folder, root.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            if !check.await {
                return;
            }
            let _ =
                this.update_in(cx, |ws, window, cx| ws.ask_folder(id, cwd, workspace, window, cx));
        })
        .detach();
    }

    pub(super) fn ask_folder(
        &mut self,
        id: PaneId,
        cwd: String,
        workspace: Option<String>,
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
        let mut opts = match &workspace {
            Some(_) => DialogOptions::new(
                format!("Switch workspace to {name}?"),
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
                match (answer, workspace) {
                    (Answer::Tab, _) => ws.open_folder_tab(cwd, &name, window, cx),
                    (Answer::Switch, Some(workspace)) => ws.switch_folder(&workspace, &cwd, cx),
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

    /// Where a split of pane `id` starts instead of `cwd`: its workspace's folder now, when `cwd`
    /// is the folder its tab opened in and the workspace has moved since (a switch).
    pub(super) fn moved_root(&self, id: PaneId, cwd: Option<&Path>, cx: &App) -> Option<String> {
        let tab = self.tab_index_of_pane(id).and_then(|i| self.tabs.tab(i))?;
        let opened = tab.open_root.as_deref()?;
        let root = self.workspace_root(tab.workspace_id.as_deref()?, cx)?;
        let cwd = cwd?.to_string_lossy();
        (same(&cwd, opened) && !same(&root, opened)).then_some(root)
    }

    /// Workspace `id`'s folder on this device becomes `folder`: a re-link, so the synced folder
    /// stays. Its open panes go on where they run; a split of one started in the old folder and
    /// the next open start in the new one.
    pub(super) fn switch_folder(&mut self, id: &str, folder: &str, cx: &mut Context<Self>) {
        config::update(cx, |c| relinked(c, id, folder));
        self.refresh_missing(cx);
        cx.notify();
    }
}

/// `config` with workspace `id` in `folder` on this device: its re-link set, or cleared when
/// `folder` is the synced one. A workspace that went meanwhile changes nothing.
fn relinked(config: &Config, id: &str, folder: &str) -> Config {
    let Some(canonical) = workspaces::find(config, id).and_then(|w| w["rootCwd"].as_str()) else {
        return config.clone();
    };
    set_path_link(config, &ws_link_key(id), (canonical != folder).then_some(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_core::path_links::effective_path;
    use serde_json::json;

    #[test]
    fn a_switch_is_this_devices_folder_and_leaves_the_synced_one() {
        let config = json!({"workspaces": [{"id": "w", "name": "App", "rootCwd": "/code/app"}]});
        let config = config.as_object().unwrap().clone();
        let folder = |c: &Config| effective_path(c, "/code/app", &ws_link_key("w")).to_owned();
        let moved = relinked(&config, "w", "/code/new");
        assert_eq!(folder(&moved), "/code/new");
        assert_eq!(moved["workspaces"], config["workspaces"], "the synced entry as it was");
        // Back to the synced folder: no link left behind.
        assert_eq!(relinked(&moved, "w", "/code/app")["pathLinks"]["links"], json!({}));
        assert_eq!(relinked(&config, "gone", "/code/new"), config);
    }
}
