//! Saved tabs in the window: open one, make one on a page of its own, save an open tab as one, edit
//! one, and keep an open one's saved layout in step with its tab. The config still calls each a
//! workspace, and a project is led by one of them ([`super::projects`]).
//!
//! Two rules: a saved tab is open in ONE tab, and this device's folder for it is a re-link override,
//! resolved when it opens and mapped back before a layout is saved, so where a project is on this
//! device does not reach the synced config. One on a server has no folder here: a pane of this device
//! in it is saved with its own.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, Context, Entity, PathPromptOptions, Subscription, Window, prelude::*};
use serde_json::{Map, Value};
use trunkr_core::home::add_recent;
use trunkr_core::layout::{PaneId, Tab, leaf_id, pane_of};
use trunkr_core::pane_names::{clamp_pane_name, free_pane_name};
use trunkr_core::path_links::{
    commit_tree_cwds, is_network_path, missing_keys, remap_tree_cwds, set_path_link,
};
use trunkr_core::projects::{self, Place, names};
use trunkr_core::server_place::ServerPlace;
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::ssh::{SshRef, parse_config_hosts, resolve_group, target_list};
use trunkr_core::tree::{
    Node, all_leaf_ids, build_grid, first_leaves, normalize_tree, set_leaf_meta,
};
use trunkr_core::wizard::{saved_panes, ssh_ref_json};
use trunkr_core::workspace_about::There;
use trunkr_core::workspaces::{self, MAX_PANES};
use trunkr_ui::{CheckText, PromptOptions, flash_refused, prompt_saying};

use super::about::{about_held, note_there};
use super::projects::home;
use super::{EditWorkspace, Kept, Message, NewWorkspacePane, OpenWorkspace, Workspace};
use crate::config::{self, AppConfig};
use crate::folder_move::is_any_under_way;
use crate::launch::Launcher;
use crate::wizard::{Pickers, Wizard, WizardEvent, WizardStart};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::confirmed_commands;
use trunkr_core::folder_move::Moves;

/// How many recent folders the config keeps (`addRecent`).
pub(super) const RECENTS_MAX: usize = 20;

/// What the window keeps of the saved workspaces.
#[derive(Default)]
pub(super) struct Saved {
    /// Each open workspace's layout and title as last saved, by workspace id.
    committed: HashMap<String, (Node, String)>,
    /// The re-link keys (`workspace:<id>`) of synced folders that are missing on this device.
    pub(super) missing: HashSet<String>,
}

impl Saved {
    /// The folders have the names `moves` gives them, in the saved layouts as in the open ones: nothing
    /// changed that is to be saved again.
    pub(super) fn move_folders(&mut self, moves: &Moves) {
        self.committed.values_mut().for_each(|(tree, _)| moves.follow_tree(tree));
    }
}

/// The page of a saved tab while it is up: what it says goes to the workspace.
pub(super) struct OpenWizard {
    /// It covers the tabs, not another page: closed, they are back.
    over_tabs: bool,
    _events: Subscription,
}

pub(super) fn saved_config(cx: &App) -> Option<Map<String, Value>> {
    cx.try_global::<AppConfig>().map(|c| c.0.config.clone())
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A fresh id for a saved workspace, an SSH profile or group: a random UUID.
pub(super) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Workspace {
    pub(super) fn new_workspace_pane(
        &mut self,
        action: &NewWorkspacePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.tab_of_workspace(&action.id) else { return };
        let Some(pane) = self.tabs.tab(index).and_then(|tab| self.last_active(&tab.tree)) else {
            return;
        };
        self.select_tab_of(pane, window, cx);
        self.split(trunkr_core::layout::Dir::Row, window, cx);
    }

    /// The user names the tab holding `pane`, and with it the pane where it is alone in there.
    /// Validate against the current config at commit time, including workspaces added while
    /// the inline field was open. A refusal leaves both the tab and its saved name intact.
    pub(super) fn rename_workspace_tab(
        &mut self,
        pane: PaneId,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index_of_pane(pane) else { return };
        let id = self.tabs.tab(index).and_then(|tab| tab.workspace_id.as_deref());
        let error = saved_config(cx)
            .and_then(|config| workspaces::linked_tab_name_error(&config, id, name));
        if let Some(message) = error {
            self.say(Message::failed("Saved tab", message), cx);
            return;
        }
        self.tabs.rename_tab(index, name);
        if self.panes_in_tab(index) == [pane] {
            self.name_pane_by(pane, name, "user", None);
        }
    }

    pub(super) fn open_workspace_action(
        &mut self,
        action: &OpenWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_or_focus(&action.id, window, cx);
    }

    /// The tab of workspace `id` selected when it is open, else a new tab from its saved layout
    /// (`openOrFocusWorkspace`), in this device's folder for it.
    pub(super) fn open_or_focus(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_at_most(id, MAX_PANES, true, window, cx);
    }

    /// [`Self::open_or_focus`], behind what the user looks at: an open tab stays where it is.
    pub(super) fn open_saved_behind(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.tab_of_workspace(id).is_none() {
            self.open_at_most(id, MAX_PANES, false, window, cx);
        }
    }

    /// [`Self::open_or_focus`], with at most `max` panes of a saved tree (#500): a test's cap is
    /// smaller than 144 shells. `front` as in [`Self::start_tab`].
    fn open_at_most(
        &mut self,
        id: &str,
        max: usize,
        front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.tab_of_workspace(id) {
            self.leave_page();
            self.tabs.select(index);
            self.activate_in_tab(window, cx);
            return;
        }
        let Some(config) = saved_config(cx) else { return };
        // A row from before it went (Home, the picker).
        let Some(w) = workspaces::find(&config, id) else {
            self.say(Message::failed("Project", super::home::GONE), cx);
            return;
        };
        // Nothing of it could start: its place says so, with "Find folder…". It is looked for
        // again, should it have come since the last look.
        if let Some(place) = self.folder_missing(id, cx) {
            self.refresh_missing(cx);
            return self.show_empty(place, window, cx);
        }
        let canonical = text(w, "rootCwd");
        let root = projects::entry_folder(&config, w);
        let there = projects::entry_server(w);
        let tab = Tab {
            title: text(w, "name").into(),
            tree: Value::Null,
            workspace_id: Some(id.into()),
            open_root: Some(root.clone()),
            place: None,
        };
        let before = self.tabs.active_index();
        // A tree without a leaf would open a blank tab, which every later open selects.
        let tree = w.get("tree").and_then(normalize_tree).filter(|t| !all_leaf_ids(t).is_empty());
        // A synced tree of thousands would start a shell for each (#500).
        let leaves = tree.as_ref().map_or(0, |t| all_leaf_ids(t).len());
        let tree = match tree {
            Some(t) if leaves > max => first_leaves(&t, max),
            t => t,
        };
        // Closed since the start: its agents go on with what they talked about.
        let closed = self.tabs.closed_workspace(id);
        let opened = match tree {
            Some(tree) => {
                let tree = match there {
                    Some(_) => tree,
                    None => remap_tree_cwds(&tree, canonical, &root),
                };
                self.tabs.open_saved(Tab { tree, ..tab })
            }
            // A workspace from before trees: its grid, every pane in its folder.
            None => {
                let (rows, cols) = workspaces::saved_grid(w);
                let cell = self.cell_in(&root, Map::new());
                self.tabs.open_grid((rows, cols), &vec![Some(cell); rows * cols], tab)
            }
        };
        // SSH panes without a tmux session id get one at their start: new to the saved workspace.
        let unsessioned: Vec<PaneId> = opened
            .iter()
            .copied()
            .filter(|&p| {
                self.tabs
                    .leaf(p)
                    .is_some_and(|l| l.get("ssh").is_some() && l.get("sshSession").is_none())
            })
            .collect();
        // On a server every pane says itself where it runs.
        let here = there.is_none().then_some(root.as_str());
        let kept = closed.map(|closed| self.kept_for(closed, &opened)).unwrap_or_default();
        let opened = match front {
            true => self.start_tab(opened, kept, here, before, window, cx),
            false => self.start_tab_behind(opened, kept, here, before, window, cx),
        };
        if opened.is_empty() {
            return;
        }
        if let Some(place) = there.and_then(|at| Place::on(&at.profile, &at.folder, &at.folder)) {
            self.reach(&place, cx);
        }
        if leaves > max {
            self.say(Message::news("Project", format!("Opened {max} of {leaves} panes")), cx);
        }
        self.remember_layout(id);
        // Left out of the baseline, so the next commit saves them and a reopen re-attaches.
        if let Some((tree, _)) = self.saved.committed.get_mut(id) {
            let unset = Map::from_iter([("sshSession".to_owned(), Value::Null)]);
            for pane in unsessioned {
                *tree = set_leaf_meta(tree, &leaf_id(pane), &unset);
            }
        }
        let now = epoch_now_ms();
        config::update(cx, |c| with_recent(workspaces::touch(c, id, now), &root));
        cx.notify();
    }

    /// `cell` of a new grid in the folder `root`, a server's or this device's.
    fn cell_in(&self, root: &str, mut cell: Map<String, Value>) -> Map<String, Value> {
        match ServerPlace::of_text(root) {
            // One with a server of its own stays on that.
            Some(_) if cell.contains_key("ssh") => {}
            Some(at) => cell.extend(PaneLaunch::on_server(&at).leaf_meta()),
            None => {
                cell.insert("cwd".into(), root.into());
                self.seed_account(&mut cell);
            }
        }
        cell
    }

    /// Starts a shell for each pane of the tab just opened (a workspace, Alt+T, an SSH row), in its
    /// own folder or else `root`. Each starts on a thread of its own ([`Workspace::start_pane`]):
    /// the window goes on meanwhile. `kept`: what comes back with a pane closed before.
    fn start_panes(
        &mut self,
        ids: &[PaneId],
        mut kept: HashMap<PaneId, Kept>,
        root: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The shells take their picks from the tab's project.
        self.refresh_projects(cx);
        for &id in ids {
            let mut launch = self.tabs.leaf(id).map(PaneLaunch::of_leaf).unwrap_or_default();
            if let Some(root) = root {
                launch.cwd.get_or_insert_with(|| PathBuf::from(root));
            }
            let Kept { talk, queued, was, promise } = kept.remove(&id).unwrap_or_default();
            self.queue_again(id, &queued);
            if let Some(promise) = promise {
                Self::promise_again(promise, cx);
            }
            if let Some(was) = was {
                self.unsent.moved(was, id);
                self.picks.moved(was, id);
            }
            self.start_pane_on(id, launch, None, talk, window, cx);
            if !queued.is_empty() {
                self.refresh_queue(id, cx);
            }
        }
    }

    /// The tab just opened starts ([`Self::start_panes`]) behind tab `before`, which the user looks at
    /// and may be typing in. The panes.
    fn start_tab_behind(
        &mut self,
        ids: Vec<PaneId>,
        kept: HashMap<PaneId, Kept>,
        root: Option<&str>,
        before: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<PaneId> {
        self.start_panes(&ids, kept, root, window, cx);
        self.tabs.select(before);
        self.mend_active();
        ids
    }

    /// The tab just opened starts ([`Self::start_panes`]) and shows its first pane. Without one, tab
    /// `before` is shown again, or Home when no tab is left. The panes.
    pub(super) fn start_tab(
        &mut self,
        ids: Vec<PaneId>,
        kept: HashMap<PaneId, Kept>,
        root: Option<&str>,
        before: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<PaneId> {
        self.start_panes(&ids, kept, root, window, cx);
        if ids.is_empty() && self.tabs.count() == 0 {
            self.show_home(window, cx);
            return ids;
        }
        self.leave_page();
        match ids.first() {
            // In the main window, also when a torn-off pane's menu or key asked for the tab.
            Some(&first) => self.activate_in_main(first, window, cx),
            None => {
                self.tabs.select(before);
                self.activate_in_tab(window, cx);
            }
        }
        ids
    }

    /// A new grid cell without an account pick of its own gets the default account; System (`null`)
    /// is a pick and stays. A saved tree's panes keep theirs.
    fn seed_account(&self, cell: &mut Map<String, Value>) {
        let default = self.launcher.fresh().account;
        if let Some(id) = default.filter(|_| !cell.contains_key("accountId")) {
            cell.insert("accountId".into(), id.into());
        }
    }

    /// What pane `id` takes from its tab's project (torn off, from the tab it comes back to): the
    /// level between the pane's own picks and the settings. A saved entry's own shell and
    /// run-on-open command, in any other tab of the project its lead's shell. Nothing in a loose
    /// tab.
    pub(super) fn workspace_launch(&self, id: PaneId, cx: &App) -> PaneLaunch {
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let level = self.tab_index_of_pane(id).map(|index| self.level_of_tab(index));
        let launch = level
            .zip(config)
            .map(|(level, config)| projects::launch_of(config, level.own.as_deref(), &level.ids));
        launch.unwrap_or_default()
    }

    /// The project note that pane `id`, which starts in a folder on a server, puts there. The pane may
    /// still be in the making.
    pub(super) fn note_of_pane(&self, id: PaneId, cx: &App) -> Option<There> {
        let config = &cx.try_global::<AppConfig>()?.0.config;
        let level = self.level_of_tab(self.tab_index_of_pane(id)?);
        note_there(config, &level, Some(&|id| about_held(id, cx)))
    }

    /// The name of the saved workspace tab `index` shows, if it shows one that still exists.
    pub(super) fn workspace_name(&self, index: usize, cx: &App) -> Option<String> {
        let id = self.tabs.tab(index)?.workspace_id.as_deref()?;
        let config = &cx.try_global::<AppConfig>()?.0.config;
        Some(text(workspaces::find(config, id)?, "name").to_owned())
    }

    /// The layout and title an open workspace's tab has now, as the one last saved.
    fn remember_layout(&mut self, id: &str) {
        let Some(tab) = self.tabs.tab_of_workspace(id).and_then(|i| self.tabs.tab(i)) else {
            return;
        };
        self.saved.committed.insert(id.into(), (tab.tree.clone(), tab.title.clone()));
    }

    pub(super) fn observe_workspace_layouts(&mut self, cx: &mut Context<Self>) {
        // Establish the baseline before any edit, including one made just after restoring.
        let ids: Vec<String> =
            self.tabs.session_tabs().iter().filter_map(|t| t.workspace_id.clone()).collect();
        for id in ids {
            self.remember_layout(&id);
        }
        // GPUI coalesces notifications in one update. Layout/title edits all notify the window;
        // unrelated notifications compare equal and cause no config write. A held divider moves the
        // sizes at every mouse move: its layout is saved once, as it is let go (#201). Held zoom
        // keys change a pane's `fontSize` at every step: saved once they rest (`save_font_size`).
        cx.observe_self(|this, cx| {
            let held = matches!(this.drags.divider, Some(super::Drag::Split { .. }));
            if !held && this.font_save.is_none() {
                this.commit_layouts(cx);
            }
        })
        .detach();
    }

    /// Every open workspace whose layout or title changed since it was saved, saved again
    /// (`commitWorkspaceLayout`): its folders mapped back from where the panes run here onto the
    /// synced root (#1223), those on a server onto the one its project is on. A tab first seen
    /// (restored) is taken as saved.
    pub(super) fn commit_layouts(&mut self, cx: &mut Context<Self>) {
        let mut changed: Vec<(String, Node, String, Option<String>)> = Vec::new();
        for i in 0..self.tabs.count() {
            let Some(tab) = self.tabs.tab(i) else { continue };
            let Some(id) = tab.workspace_id.clone() else { continue };
            // Removed meanwhile (on Home, or by a sync): the tab runs on as a plain one.
            let Some(name) = self.workspace_name(i, cx) else {
                self.refresh_projects(cx);
                self.tabs.set_workspace(i, None);
                self.saved.committed.remove(&id);
                cx.notify();
                continue;
            };
            // A second tab on the same workspace (hand-edited or old `lastLayout`): only the
            // first commits, or the two would overwrite the one saved slot in turn and every save
            // would notify the next one, for ever (#311).
            if self.tabs.tab_of_workspace(&id) != Some(i) {
                continue;
            }
            // A rename from elsewhere (a sync) goes onto the tab first: saved below, the old title
            // would undo it on every device. A title edited here since the last save stays, and
            // goes out as the newer edit.
            if let Some((_, title)) = self.saved.committed.get_mut(&id)
                && *title != name
            {
                if tab.title == *title {
                    self.tabs.rename_tab(i, &name);
                    cx.notify();
                }
                *title = name;
            }
            let Some(tab) = self.tabs.tab(i) else { continue };
            let Some(tree) = self.whole_tree(i) else { continue };
            if trunkr_core::layout::panes(&tree).is_empty() {
                continue;
            }
            let now = (tree, tab.title.clone());
            match self.saved.committed.get(&id) {
                Some(saved) if *saved == now => {}
                Some(_) => {
                    changed.push((id.clone(), now.0.clone(), now.1.clone(), tab.open_root.clone()))
                }
                None => {}
            }
            self.saved.committed.insert(id, now);
        }
        if changed.is_empty() {
            return;
        }
        config::update(cx, |c| {
            let mut next = c.clone();
            for (id, tree, title, open_root) in &changed {
                // Gone meanwhile (removed, or by a sync): nothing to save into.
                let Some(w) = workspaces::find(&next, id) else { continue };
                let (Some(canonical), root) = (w["rootCwd"].as_str(), open_root.as_deref()) else {
                    continue;
                };
                let tree = match projects::entry_server(w) {
                    Some(there) => projects::commit_there(tree, root, &there),
                    None => commit_tree_cwds(tree, root, canonical),
                };
                next = projects::rename_tab(&next, id, title, self.leads_project(id));
                next = workspaces::sync_layout(&next, id, &tree);
            }
            next
        });
    }

    /// Tab `i`'s tree as its saved entry keeps it. While one of its panes is out in a window of its
    /// own, the saved tree stays as it was while the tab has the same panes: the pane is still the
    /// workspace's, at its place when the tab opens again (#836). A pane closed or added meanwhile
    /// gives the tree with the ones out put back, as the session saves it. shortcut: an edit that
    /// keeps the same panes (a rename, a divider, a swap) waits for the pane to come back, and is
    /// lost if the tab is closed first; compare the tree against the saved one minus the panes out
    /// if that matters.
    pub(super) fn whole_tree(&self, i: usize) -> Option<Node> {
        let tab = self.tabs.tab(i)?;
        if self.detached_in_tab(self.tabs.tab_key(i)?).is_empty() {
            return Some(tab.tree.clone());
        }
        let same_panes = |saved: &Node| {
            let mut now = self.panes_in_tab(i);
            let mut was = trunkr_core::layout::panes(saved);
            now.sort_unstable();
            was.sort_unstable();
            now == was
        };
        let saved = tab.workspace_id.as_ref().and_then(|id| self.saved.committed.get(id));
        match saved {
            Some((saved, _)) if same_panes(saved) => Some(saved.clone()),
            _ => Some(self.tabs_for_save().tab(i)?.tree.clone()),
        }
    }

    /// The override keys of the synced folders that are missing on this device, probed off the UI
    /// thread, for the sidebar and Home. A network path counts as there and is never probed:
    /// on Windows the probe opens an SMB connection, offering the user's NTLM hash to whatever
    /// server a synced config names.
    pub(super) fn refresh_missing(&mut self, cx: &mut Context<Self>) {
        let Some(config) = saved_config(cx) else { return };
        // One on its way to another name is nowhere for a moment: whoever renames it asks anew.
        if is_any_under_way(cx) {
            return;
        }
        let there = |p: &str| is_network_path(p) || Path::new(p).exists();
        let task = cx.background_executor().spawn(async move { missing_keys(&config, there) });
        cx.spawn(async move |this, cx| {
            let keys = task.await;
            let _ = this.update(cx, |ws, cx| {
                let keys: HashSet<String> = keys.into_iter().collect();
                if ws.saved.missing != keys {
                    ws.saved.missing = keys;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The tab holding `pane` becomes a saved one, under a name no other has: the user is asked, with
    /// the tab's own in the field. Cancel leaves it a plain tab.
    pub(super) fn prompt_save_tab(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let linked =
            self.tabs.tab_of(pane).and_then(|i| self.tabs.tab(i)).map(|t| t.workspace_id.is_some());
        if linked != Some(false) {
            return;
        }
        if saved_config(cx).is_some_and(|c| workspaces::is_full(&c)) {
            return flash_refused(window, cx, workspaces::FULL);
        }
        let existing = saved_config(cx).map(|c| names(&c, None)).unwrap_or_default();
        let shown = self.tabs.tab_of(pane).map(|index| self.tab_label(index, cx));
        let shown = visible_name(&clamp_pane_name(&shown.unwrap_or_default()));
        let taken = |name: &str| existing.iter().any(|t| t.to_lowercase() == name.to_lowercase());
        let initial = free_pane_name(&shown, taken);
        let validate: CheckText = Rc::new(move |name: &str| {
            let existing: Vec<&str> = existing.iter().map(String::as_str).collect();
            match workspaces::validate_unique_name(name, &existing, "saved tab") {
                Some(message) => Err(message.into()),
                None => Ok(()),
            }
        });
        let opts = PromptOptions {
            title: "Save tab".into(),
            initial: initial.into(),
            placeholder: "e.g. Frontend, Agents, Server…".into(),
            ok_label: "Save".into(),
            cancel_label: "Cancel".into(),
            validate: Some(validate),
        };
        let this = cx.entity().downgrade();
        let says = self.becomes_project(pane, cx).map(Into::into);
        prompt_saying(window, cx, says, opts, move |name, window, cx| {
            let Some(name) = name else { return };
            let _ = this.update(cx, |ws, cx| ws.save_tab_as(pane, &name, window, cx));
        });
    }

    /// What saving the tab that holds `pane` makes beside a saved tab, where it is in no project.
    fn becomes_project(&self, pane: PaneId, cx: &App) -> Option<&'static str> {
        let index = self.tabs.tab_of(pane).filter(|&index| self.place_of_tab(index).is_none())?;
        let root = self.active_cwd(&self.tabs.tab(index)?.tree);
        let config = saved_config(cx).unwrap_or_default();
        Some(match projects::leads_new(&config, &root, &home(), cfg!(windows)) {
            true => "Its folder becomes a project.",
            false => "It becomes a project of its own.",
        })
    }

    /// Its tree is the layout. Its folder is the checkout it belongs to, wherever its shells are
    /// now; in no project, its active pane's.
    fn save_tab_as(
        &mut self,
        pane: PaneId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Closed, or saved another way, while the prompt was up.
        let Some(index) = self.tabs.tab_of(pane) else { return };
        let Some(tab) = self.tabs.tab(index).filter(|t| t.workspace_id.is_none()).cloned() else {
            return;
        };
        // A workspace of that name may have arrived meanwhile (a sync).
        let existing = saved_config(cx).map(|c| names(&c, None)).unwrap_or_default();
        let existing: Vec<&str> = existing.iter().map(String::as_str).collect();
        if let Some(message) = workspaces::validate_unique_name(name, &existing, "saved tab") {
            flash_refused(window, cx, message);
            return;
        }
        let place = self.place_of_tab(index).map(|place| place.folder);
        let root = place.unwrap_or_else(|| self.active_cwd(&tab.tree));
        let id = new_id();
        let w = workspaces::from_tab(&id, name, &root, &tab.tree, epoch_now_ms());
        if let Err(why) = add_saved(&w, &root, cx) {
            return flash_refused(window, cx, why);
        }
        self.tabs.set_workspace(index, Some((id.clone(), root.clone())));
        self.tabs.rename_tab(index, name);
        self.remember_layout(&id);
        // Its row went elsewhere.
        self.sidebar.look_again();
        cx.notify();
    }

    /// The folder of a tab's pane that was active last (`activeCwd`): its leaf's, else where its
    /// shell started.
    fn active_cwd(&self, tree: &Node) -> String {
        let Some(pane) = self.last_active(tree) else { return String::new() };
        let leaf = self.tabs.leaf(pane).and_then(|l| l.get("cwd")).and_then(Value::as_str);
        match leaf.filter(|c| !c.is_empty()) {
            Some(cwd) => cwd.to_owned(),
            None => self
                .panes
                .get(&pane)
                .map(|p| p.cwd.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }

    /// The page of a new saved tab in `place`; in no project it asks for the folder.
    pub(super) fn new_saved_tab(
        &mut self,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = saved_config(cx).unwrap_or_default();
        if workspaces::is_full(&config) {
            return flash_refused(window, cx, workspaces::FULL);
        }
        let pickers = pickers(&self.launcher, cx);
        let start = WizardStart {
            fixed: place.is_some(),
            folder: place.map_or_else(|| pickers.home.clone(), |place| place.folder),
            taken: names(&config, None),
            ..WizardStart::default()
        };
        let wizard = cx.new(|cx| Wizard::new(None, start, pickers, window, cx));
        self.show_wizard(wizard, window, cx);
    }

    /// The panes of saved entry `w` as a tree: as its tab has them where it is open, else as saved,
    /// its grid laid out where it was saved without a tree.
    fn layout_of(&self, id: &str, w: &Value) -> Node {
        if let Some(tab) = self.tabs.tab_of_workspace(id).and_then(|i| self.tabs.tab(i)) {
            return tab.tree.clone();
        }
        let saved = w.get("tree").and_then(normalize_tree);
        if let Some(tree) = saved.filter(|tree| !all_leaf_ids(tree).is_empty()) {
            return tree;
        }
        let (rows, cols) = workspaces::saved_grid(w);
        let root = projects::entry_server(w).map(|at| at.text());
        let root = root.unwrap_or_else(|| text(w, "rootCwd").to_owned());
        let cell = self.cell_in(&root, Map::new());
        let leaves: Vec<String> = (1..=rows * cols).map(|n| leaf_id(n as PaneId)).collect();
        let leaves: Vec<&str> = leaves.iter().map(String::as_str).collect();
        let mut splits = (1..).map(|n| format!("split-{n}"));
        let mut next = || splits.next().unwrap_or_default();
        build_grid(rows, cols, &leaves, &mut next, &vec![Some(cell); rows * cols])
            .unwrap_or(Value::Null)
    }

    /// The page on the commands of a saved tab.
    pub(super) fn edit_workspace(
        &mut self,
        action: &EditWorkspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = saved_config(cx) else { return };
        let Some(w) = workspaces::find(&config, &action.id) else { return };
        let pickers = pickers(&self.launcher, cx);
        let start = WizardStart {
            fixed: true,
            name: text(w, "name").into(),
            folder: projects::entry_folder(&config, w),
            start_command: text(w, "startCommand").into(),
            panes: saved_panes(&self.layout_of(&action.id, w), &pickers.targets),
            taken: Vec::new(),
        };
        let id = action.id.clone();
        let wizard = cx.new(|cx| Wizard::new(Some(id), start, pickers, window, cx));
        self.show_wizard(wizard, window, cx);
    }

    fn show_wizard(&mut self, view: Entity<Wizard>, window: &mut Window, cx: &mut Context<Self>) {
        let events =
            cx.subscribe_in(
                &view,
                window,
                |this, _, event: &WizardEvent, window, cx| match event {
                    WizardEvent::Create(c) => {
                        if let Err(why) = this.create_workspace(c, true, window, cx) {
                            flash_refused(window, cx, why);
                        }
                    }
                    WizardEvent::Save(s) => this.save_workspace(s, window, cx),
                    WizardEvent::Close => this.close_wizard(window, cx),
                },
            );
        let again = self.open.wizard.as_ref().is_some_and(|open| open.over_tabs);
        let nothing = self.tabs.count() == 0 && self.projects.chosen.is_none();
        let over_tabs = again || (self.page.is_none() && !nothing);
        self.page = Some(view.into());
        self.open.wizard = Some(OpenWizard { over_tabs, _events: events });
        cx.notify();
    }

    /// The page gone, and in its place the tabs it covered, else Home.
    fn close_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.wizard.take() else { return };
        let nothing = self.tabs.count() == 0 && self.projects.chosen.is_none();
        match open.over_tabs && !nothing {
            true => self.resume(window, cx),
            false => self.show_home(window, cx),
        }
    }

    /// A tab is shown: the page over the panes goes (Home, the wizard).
    pub(super) fn leave_page(&mut self) {
        self.open.wizard = None;
        if self.on_home() {
            self.read_who_went(None);
        }
        self.page = None;
    }

    /// A unique name, then the grid opens in a tab of its own; the workspace keeps the grid, and
    /// the tree too when a pane has picks of its own. `clicked`: the user's own yes (the wizard, an
    /// agent's card), not a setting's, whose tab opens behind. An error: nothing was made.
    pub(super) fn create_workspace(
        &mut self,
        c: &crate::wizard::Create,
        clicked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let config = saved_config(cx).unwrap_or_default();
        // Before anything opens: there is nothing to save it in.
        if workspaces::is_full(&config) {
            return Err(workspaces::FULL.into());
        }
        let existing = names(&config, None);
        let existing: Vec<&str> = existing.iter().map(String::as_str).collect();
        let noun = "project or saved tab";
        if let Some(why) = workspaces::validate_unique_name(&c.name, &existing, noun) {
            return Err(why);
        }
        let id = new_id();
        // Typed in the wizard, or on an agent's card the user agreed to: they run here (#500).
        // Not a pane's that only a Mode pick changed (#742). On a setting's yes (#641), which an
        // agent can write into the config itself, they run for this start only (#933): confirmed,
        // they would also run unasked as any SSH profile's init command.
        let own = c.cells.iter().flatten().filter_map(|cell| cell.get("startCommand")?.as_str());
        let own = own.filter(|own| !c.picked.iter().any(|p| !confirmed_commands::edited(p, own)));
        let commands: Vec<String> =
            c.start_command.as_deref().into_iter().chain(own).map(str::to_owned).collect();
        if clicked {
            self.confirm_commands(commands.iter().map(String::as_str), cx);
        }
        let mut cells = c.cells.clone();
        let picks = cells.iter().any(Option::is_some);
        for cell in &mut cells {
            *cell = Some(self.cell_in(&c.folder, cell.take().unwrap_or_default()));
        }
        let there = ServerPlace::of_text(&c.folder);
        let tab = Tab {
            title: c.name.clone(),
            tree: Value::Null,
            workspace_id: Some(id.clone()),
            open_root: Some(c.folder.clone()),
            place: None,
        };
        let before = self.tabs.active_index();
        let opened = self.tabs.open_grid(c.grid, &cells, tab);
        let tree = picks.then(|| self.tabs.tab_of_workspace(&id).and_then(|i| self.tabs.tab(i)));
        let tree = tree.flatten().map(|t| t.tree.clone());
        let w = workspaces::new_workspace(
            &id,
            &c.name,
            &c.folder,
            c.grid,
            epoch_now_ms(),
            c.start_command.as_deref(),
            None,
            tree.as_ref(),
        );
        // Saved before the shells start: they take the entry's command from it. It fits: asked above.
        let folder = c.folder.clone();
        let _ = add_saved(&w, &folder, cx);
        let here = there.is_none().then_some(folder.as_str());
        let kept = HashMap::new();
        let started = match clicked {
            true => self.start_tab(opened, kept, here, before, window, cx),
            false => self.start_once(&commands, window, cx, |ws, window, cx| {
                ws.start_tab_behind(opened, kept, here, before, window, cx)
            }),
        };
        if !started.is_empty() {
            self.remember_layout(&id);
        }
        self.refresh_missing(cx);
        cx.notify();
        Ok(())
    }

    /// The commands are the entry's own, synced fields; all others stay as they are.
    fn save_workspace(
        &mut self,
        s: &crate::wizard::Save,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = saved_config(cx) else { return };
        let Some(entry) = workspaces::find(&config, &s.id) else {
            flash_refused(window, cx, "This saved tab was deleted");
            return self.close_wizard(window, cx);
        };
        // Typed on the page, it runs here from now on (#500); the one it showed as it came (a
        // sync), saved as it was, does not, nor does it when a sync changed it meanwhile.
        config::confirm_typed(cx, &s.shown_command, &s.start_command);
        let typed = s.panes.iter().filter(|pane| pane.typed).map(|pane| pane.command.as_str());
        config::confirm_commands(cx, typed);
        let shell = text(entry, "shell");
        // The tree of an open tab is its tab's, which saves it by itself.
        let open = self.tabs.tab_of_workspace(&s.id).is_some();
        let mut tree = self.layout_of(&s.id, entry);
        for pane in &s.panes {
            let command = Some(pane.command.as_str()).filter(|command| !command.is_empty());
            if let Some(id) = pane_of(&pane.leaf).filter(|_| open) {
                self.tabs.set_start_command(id, command);
            }
            let patch = Map::from_iter([("startCommand".to_owned(), Value::from(command))]);
            tree = set_leaf_meta(&tree, &pane.leaf, &patch);
        }
        config::update(cx, |c| {
            let next = workspaces::edit(c, &s.id, Some(&s.start_command), Some(shell));
            if s.panes.is_empty() || open {
                return next;
            }
            workspaces::sync_layout(&next, &s.id, &tree)
        });
        self.close_wizard(window, cx);
    }

    /// This device's folder for workspace `id`: its re-link, else the synced one. One on a server has
    /// its [`ServerPlace::text`].
    pub(super) fn workspace_root(&self, id: &str, cx: &App) -> Option<String> {
        let config = saved_config(cx)?;
        Some(projects::entry_folder(&config, workspaces::find(&config, id)?))
    }

    /// Restarts the open tab of workspace `id` in the workspace's folder now (`rerootOpenTab`):
    /// its tree (splits, names, colours, accounts) moved from where it ran, with fresh panes. The
    /// tab stays where it is; only its panes are new.
    pub(super) fn reroot_open_tab(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.tab_of_workspace(id) else { return };
        let Some(root) = self.workspace_root(id, cx) else { return };
        self.take_back_detached(index, cx);
        let Some(tab) = self.tabs.tab(index) else { return };
        let tree = match tab.open_root.as_deref() {
            Some(from) => remap_tree_cwds(&tab.tree, from, &root),
            None => tab.tree.clone(),
        };
        let before = self.tabs.active_index();
        let Some((old, new)) = self.tabs.reroot_tab(index, &tree, &root) else { return };
        for pane in old {
            self.forget_pane(pane, cx);
        }
        self.tabs.select(index);
        let kept = HashMap::new();
        if !self.start_tab(new, kept, Some(root.as_str()), before, window, cx).is_empty() {
            self.remember_layout(id);
        }
        cx.notify();
    }
}

/// The new entry `w` on `folder` as it is saved: a project it makes is called as the folder is.
pub(super) fn named_by_folder(config: &Map<String, Value>, w: &Value, folder: &str) -> Value {
    projects::named_by_folder(config, w, folder, &home(), cfg!(windows))
}

/// The new entry `w` on `folder` in the config, unless the list is full.
fn add_saved(w: &Value, folder: &str, cx: &mut App) -> Result<(), &'static str> {
    let Some(config) = saved_config(cx) else { return Ok(()) };
    let w = named_by_folder(&config, w, folder);
    let next = with_recent(projects::save_entry(&config, &w, cfg!(windows))?, folder);
    config::update(cx, |_| next);
    Ok(())
}

/// `config` with `folder` as the one opened last, unless it is a server's.
pub(super) fn with_recent(config: Map<String, Value>, folder: &str) -> Map<String, Value> {
    match ServerPlace::of_text(folder) {
        Some(_) => config,
        None => add_recent(&config, folder, RECENTS_MAX),
    }
}

/// The folder picker for a synced folder missing on this device (`paths:relink`): the folder
/// picked becomes this device's override for `key`, then `done` runs. Cancel changes nothing.
pub(crate) fn pick_relink(key: String, cx: &mut App, done: impl FnOnce(&mut App) + 'static) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Re-link".into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picked.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let path = path.to_string_lossy().into_owned();
        cx.update(|cx| {
            config::update(cx, |c| set_path_link(c, &key, Some(path.as_str())));
            done(cx);
        });
    })
    .detach();
}

/// What the page offers per pane, read fresh from the config each time it opens: the SSH targets
/// (profiles, then `~/.ssh/config` aliases), the groups that open at least one pane here, and the
/// Claude accounts.
fn pickers(launcher: &Launcher, cx: &App) -> Pickers {
    let config = saved_config(cx).unwrap_or_default();
    let list = |key: &str| config.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let profiles = list("sshProfiles");
    let home = trunkr_config::paths::home_dir().unwrap_or_default();
    let hosts = std::fs::read_to_string(home.join(".ssh").join("config"))
        .map(|c| parse_config_hosts(&c))
        .unwrap_or_default();
    let targets = target_list(&profiles, &hosts);
    let groups = list("sshGroups")
        .iter()
        .filter_map(|g| {
            let (members, _) = resolve_group(g, &profiles);
            let picks: Vec<(Value, String)> = members
                .iter()
                .filter_map(|p| {
                    let id = p.get("id")?.as_str()?;
                    let t = targets
                        .iter()
                        .find(|t| matches!(&t.reference, SshRef::Profile { id: i } if i == id))?;
                    Some((ssh_ref_json(&t.reference), t.name.clone()))
                })
                .collect();
            (!picks.is_empty()).then(|| (text(g, "name").to_owned(), picks))
        })
        .collect();
    let accounts = launcher.accounts("claude");
    let default_account = launcher.default_account_name().to_owned();
    Pickers {
        targets,
        groups,
        accounts,
        default_account,
        home: home.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use trunkr_core::layout::Tabs;

    pub(in crate::workspace) fn setup(
        cx: &mut TestAppContext,
        linked: bool,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_with_initial_edit(cx, linked, false)
    }

    fn setup_with_initial_edit(
        cx: &mut TestAppContext,
        linked: bool,
        edit: bool,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        file.config.insert(
            "workspaces".into(),
            json!([
                {"id":"a", "name":"Alpha", "rootCwd":"/alpha", "grid":{"rows":1,"cols":1}},
                {"id":"b", "name":"Beta", "rootCwd":"/beta", "grid":{"rows":1,"cols":1}}
            ]),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.bind_keys(crate::key_bindings(None));
            cx.set_global(AppConfig(file));
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut tabs = Tabs::new(&[(1, PaneLaunch::default())]);
            tabs.rename_tab(0, "Alpha");
            if linked {
                tabs.set_workspace(0, Some(("a".into(), "/alpha".into())));
            }
            // Rename and row rendering do not need a running terminal.
            let mut ws = Workspace::new(tabs, vec![], launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            if edit {
                ws.tabs.rename_tab(0, "First edit");
                cx.notify();
            }
            ws
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn rename(view: &Entity<Workspace>, cx: &mut VisualTestContext, name: &str) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename_tab(1, window, cx)));
        cx.run_until_parked();
        cx.simulate_input(name);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn linked_inline_rename_refuses_a_collision_and_allows_its_own_case_change(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup(cx, true);
        // A project's tab has no row that draws the field: it commits as Enter in it does.
        let rename = |cx: &mut VisualTestContext, name: &str| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename_tab(1, window, cx)));
            cx.update(|_, cx| {
                let field = view.read(cx).renaming.as_ref().map(|r| r.field.clone()).unwrap();
                field.update(cx, |_, cx| {
                    cx.emit(trunkr_ui::InlineEditEvent::Commit(name.to_owned()))
                });
            });
            cx.run_until_parked();
        };
        rename(cx, "  bEtA  ");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).tabs.title(0), "Alpha");
            let config = &cx.global::<AppConfig>().0.config;
            assert_eq!(workspaces::find(config, "a").unwrap()["name"], "Alpha");
        });
        rename(cx, "  alpha  ");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "alpha"));
    }

    /// WHEN the tab a project was named after, or its only pane, gets another name THEN the project
    /// keeps its own, also in the config other devices read; Rename on the project leaves the tab.
    #[gpui::test]
    fn a_saved_tab_and_its_project_are_renamed_apart(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        let called = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let project = ws.projects.built.iter().find(|p| p.id == "a").unwrap();
                let entry = ws.workspace_name(0, cx).unwrap();
                (project.name.clone(), entry, ws.tabs.title(0).to_owned())
            })
        };
        let names = |project: &str, tab: &str| (project.into(), tab.into(), tab.into());
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.rename_pane(1, "npm run dev", cx)));
        assert_eq!(called(cx), names("Alpha", "npm run dev"));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.rename_project("a", "Web shop", window, cx))
        });
        assert_eq!(called(cx), names("Web shop", "npm run dev"));
        // A name in use is refused, as the saved tab's it was typed for.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.rename_pane(1, "Beta", cx)));
        assert_eq!(called(cx), names("Web shop", "npm run dev"));
        cx.update(|_, cx| assert_eq!(view.read(cx).messages()[0].0, "Saved tab"));
    }

    #[gpui::test]
    fn plain_inline_rename_can_use_a_saved_workspaces_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        rename(&view, cx, "Beta");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Beta"));
    }

    /// #976: a plain tab of one pane is named in the sidebar, the Ctrl+K picker and the bell as
    /// its pane, and its rename field starts with that name, which left as it is changes nothing.
    /// A typed title stays whatever the pane is named.
    #[gpui::test]
    fn a_tab_of_one_named_pane_is_named_as_its_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).tab_label(0, cx).to_string())
        };
        let place =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).place_label(1, cx));
        // What Enter or a click away does: the field commits its text.
        let commit = |cx: &mut VisualTestContext, text: &str| {
            cx.update(|_, cx| {
                let field = view.read(cx).renaming.as_ref().map(|r| r.field.clone()).unwrap();
                field.update(cx, |_, cx| {
                    cx.emit(trunkr_ui::InlineEditEvent::Commit(text.to_owned()))
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| assert!(view.read(cx).renaming.is_none(), "the field stays open"));
        };
        let field = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename_tab(1, window, cx)));
            cx.run_until_parked();
            cx.update(|_, cx| {
                view.read(cx).renaming.as_ref().map(|r| r.field.read(cx).text(cx).to_string())
            })
        };
        // A new tab's title, and what a new pane is called.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename_tab(0, "Tab 1")));
        let pane = cx.update(|_, cx| view.read(cx).pane_label(1, cx).to_string());
        assert_eq!(shown(cx), pane);
        // Its agent names the pane, then the session's title: the row follows.
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Fix login", "agent", None)))
        });
        assert_eq!((shown(cx), place(cx)), ("Fix login".into(), "Fix login".into()));
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Login flow", "title", None)))
        });
        assert_eq!(shown(cx), "Login flow");
        // The rename field starts with it; committed as it is, the row keeps following.
        assert_eq!(field(cx).as_deref(), Some("Login flow"));
        commit(cx, "Login flow");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Tab 1"));
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Login fixed", "agent", None)))
        });
        assert_eq!(shown(cx), "Login fixed");
        // The pane renamed while the field is open: leaving the field as it started claims
        // nothing either, and typing the pane's new name keeps that as the tab's.
        assert_eq!(field(cx).as_deref(), Some("Login fixed"));
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Login done", "title", None)))
        });
        commit(cx, "Login fixed");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Tab 1"));
        assert_eq!(shown(cx), "Login done");
        assert_eq!(field(cx).as_deref(), Some("Login done"));
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Login again", "title", None)))
        });
        commit(cx, "Login again");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Login again"));
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename_tab(0, "Tab 1")));
        assert_eq!(shown(cx), "Login again");
        // A title the user types stays, whatever the pane is named next.
        rename(&view, cx, "Backend");
        cx.update(|_, cx| {
            view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, "Other", "agent", None)))
        });
        assert_eq!((shown(cx), place(cx)), ("Backend".into(), "Backend".into()));
    }

    /// #976: a saved workspace's tab keeps its name, whatever its one pane is named.
    #[gpui::test]
    fn a_saved_workspaces_tab_keeps_its_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                ws.tabs.rename_tab(0, "Tab 1");
                assert!(ws.tabs.rename_by(1, "Fix login", "agent", None));
            })
        });
        cx.update(|_, cx| assert_eq!(view.read(cx).tab_label(0, cx), "Tab 1"));
    }

    /// A saved tree with no leaf opens the workspace's grid, not a blank tab every later open
    /// would only select.
    #[gpui::test]
    fn a_saved_tree_without_a_leaf_opens_the_grid(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        // The pane's pty wakes its tasks from threads of its own.
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        // One that is there wherever the tests run ($SHELL may be unset).
        let shell = if cfg!(windows) { "cmd" } else { "sh" };
        cx.update(|_, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["rootCwd"] = json!(folder.path().to_string_lossy().into_owned());
            beta["shell"] = json!(shell);
            beta["tree"] = json!({"type": "split", "children": []});
            view.update(cx, |ws, cx| ws.refresh_missing(cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("b", window, cx)));
        cx.run_until_parked();
        let pane = cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tabs.tab_of_workspace("b").expect("not opened");
            let panes = trunkr_core::layout::panes(&ws.tabs.tab(index).unwrap().tree);
            assert_eq!(panes.len(), 1, "a blank tab");
            panes[0]
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
    }

    /// A workspace saved with a pane of an agent without a terminal, a kind that is gone, opens:
    /// the terminal beside it takes its room.
    #[gpui::test]
    fn a_workspace_saved_with_a_pane_that_is_gone_opens(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.executor().allow_parking();
        // On a profile that is gone: the pane says so, without a process.
        let gone = json!({"kind": "profile", "id": "gone"});
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [
                {"type": "leaf", "id": "pane-1", "ssh": gone},
                {"type": "leaf", "id": "pane-2", "acp": {"agent": "claude"}}]});
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            cx.global_mut::<AppConfig>().0.config["workspaces"][1]["tree"] = tree;
            view.update(cx, |ws, cx| ws.open_or_focus("b", window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let index = ws.tabs.tab_of_workspace("b").expect("not opened");
            let panes = trunkr_core::layout::panes(&ws.tabs.tab(index).unwrap().tree);
            assert_eq!(panes.len(), 1, "the pane is still there");
            assert!(ws.tabs.leaf(panes[0]).unwrap().get("ssh").is_some(), "the wrong pane went");
        });
    }

    /// A row listed before its workspace went (Home, the picker) says so instead of nothing.
    #[gpui::test]
    fn opening_a_workspace_that_is_gone_says_so(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("gone", window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.count(), 1);
            assert_eq!(ws.messages(), [("Project".into(), super::super::home::GONE.into())]);
        });
    }

    #[gpui::test]
    fn a_tab_saved_as_a_workspace_gets_a_wall_clock_last_opened_at(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.save_tab_as(1, "Gamma", window, cx)));
        cx.update(|_, cx| {
            let saved = cx.global::<AppConfig>().0.config["workspaces"].as_array().unwrap();
            let gamma = saved.iter().find(|w| w["name"] == "Gamma").unwrap();
            // Epoch ms, not the app-start clock: after 2020-01-01.
            assert!(gamma["lastOpenedAt"].as_u64().unwrap() > 1_577_836_800_000);
        });
    }

    #[gpui::test]
    fn a_full_list_takes_no_new_saved_tab_and_loses_none(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|window, cx| {
            let filler = (0..workspaces::MAX_WORKSPACES - 1).map(|n| {
                let id = format!("w{n}");
                json!({"id": id, "name": id, "rootCwd": "/w", "lastOpenedAt": 5 + n})
            });
            let mut all = vec![json!({"id":"a", "name":"Alpha", "rootCwd":"/alpha"})];
            all.extend(filler);
            cx.global_mut::<AppConfig>().0.config["workspaces"] = json!(all);
            view.update(cx, |ws, cx| {
                ws.tabs.open_tab(2, &PaneLaunch::default());
                ws.save_tab_as(2, "Gamma", window, cx);
                let create = crate::wizard::Create {
                    name: "Delta".into(),
                    folder: "/w".into(),
                    grid: (1, 2),
                    start_command: None,
                    cells: vec![None, None],
                    picked: Vec::new(),
                };
                assert!(ws.create_workspace(&create, true, window, cx).is_err());
                ws.new_saved_tab(None, window, cx);
                assert!(ws.open.wizard.is_none(), "a form nobody could save");
                assert_eq!(ws.tabs.count(), 2, "a tab opened that is saved nowhere");
                assert!(ws.tabs.tab(1).unwrap().workspace_id.is_none());
            });
        });
        cx.update(|_, cx| {
            let saved = cx.global::<AppConfig>().0.config["workspaces"].as_array().unwrap();
            assert_eq!(saved.len(), workspaces::MAX_WORKSPACES);
            assert!(!saved.iter().any(|w| w["name"] == "Gamma" || w["name"] == "Delta"));
        });
    }

    #[gpui::test]
    fn rename_rechecks_names_that_arrive_while_the_field_is_open(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename_tab(1, window, cx)));
        cx.run_until_parked();
        cx.simulate_input("Gamma");
        cx.update(|_, cx| {
            cx.global_mut::<AppConfig>().0.config["workspaces"][1]["name"] = json!("Gamma");
        });
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Alpha"));
    }
    fn attach_file(cx: &mut VisualTestContext, path: &Path) {
        cx.update(|_, cx| {
            let mut file = trunkr_config::store::ConfigFile::open(
                path,
                trunkr_config::repair::Platform::current(),
            );
            file.config = cx.global::<AppConfig>().0.config.clone();
            assert!(file.save(&file.config).unwrap());
            cx.set_global(AppConfig(file));
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn an_edit_before_the_first_observation_is_saved(cx: &mut TestAppContext) {
        let (_, cx) = setup_with_initial_edit(cx, true, true);
        cx.update(|_, cx| {
            assert_eq!(cx.global::<AppConfig>().0.config["workspaces"][0]["name"], "First edit");
        });
    }

    #[gpui::test]
    fn layout_edits_reach_disk_without_a_timer_and_keep_local_paths_out_of_sync(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup(cx, true);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        attach_file(cx, &path);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.set_workspace(0, Some(("a".into(), "/local".into())));
                ws.remember_layout("a");
                let launch =
                    PaneLaunch { cwd: Some(PathBuf::from("/local/sub")), ..PaneLaunch::default() };
                assert!(ws.tabs.split(1, trunkr_core::layout::Dir::Row, 2, &launch));
                ws.tabs.rename(2, "Child");
                cx.notify();
            })
        });
        // No clock advancement: the save follows the change notification itself.
        cx.run_until_parked();
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let a = workspaces::find(saved.as_object().unwrap(), "a").unwrap();
        assert_eq!(a["rootCwd"], "/alpha");
        assert_eq!(workspaces::saved_panes(a), 2);
        let child = trunkr_core::tree::find_leaf(&a["tree"], "pane-2").unwrap();
        assert_eq!(child["cwd"], "/alpha/sub");
        assert_eq!(child["name"], "Child");
    }

    #[gpui::test]
    fn flush_saves_the_last_workspace_edit_before_its_observer_can_run(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        attach_file(cx, &path);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.rename_tab(0, "Final edit");
                ws.flush(cx);
                let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!(saved["workspaces"][0]["name"], "Final edit");
            })
        });
    }

    #[gpui::test]
    fn unrelated_notifications_do_not_write_and_one_update_saves_only_its_final_state(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup(cx, true);
        let saver = cx.update(|_, cx| cx.global::<AppConfig>().0.saver());
        let before = saver.ticket();
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        assert_eq!(saver.ticket(), before + 1, "an unchanged layout was written");
        let before = saver.ticket();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                for title in ["First", "Second", "Final"] {
                    ws.tabs.rename_tab(0, title);
                    cx.notify();
                }
            })
        });
        cx.run_until_parked();
        assert_eq!(saver.ticket(), before + 2, "one update should make exactly one save");
        cx.update(|_, cx| {
            assert_eq!(cx.global::<AppConfig>().0.config["workspaces"][0]["name"], "Final")
        });
    }

    #[gpui::test]
    fn a_second_tab_on_the_same_workspace_does_not_save_in_a_loop(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        let saver = cx.update(|_, cx| cx.global::<AppConfig>().0.saver());
        // Both checks run in one update, before its observers: without the fix this panics
        // instead of looping in the effect flush.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let pane = ws.tabs.next_pane_id();
                ws.tabs.open_tab(pane, &PaneLaunch::default());
                ws.tabs.rename_tab(1, "Duplicate");
                ws.tabs.set_workspace(1, Some(("a".into(), "/alpha".into())));
                let before = saver.ticket();
                for _ in 0..3 {
                    ws.commit_layouts(cx);
                }
                assert_eq!(saver.ticket(), before + 1, "the duplicate tab wrote the config");
                // The owning tab still saves its edits.
                ws.tabs.rename_tab(0, "Owner edit");
                ws.commit_layouts(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(cx.global::<AppConfig>().0.config["workspaces"][0]["name"], "Owner edit");
        });
    }

    /// #260: a workspace deleted on another device leaves its open tab a plain one, which can be
    /// saved again, not one holding a dead id.
    #[gpui::test]
    fn a_tab_whose_workspace_a_sync_removed_runs_on_as_a_plain_tab(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("workspaces".into(), json!([{"id":"b", "name":"Beta"}]));
                c
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.tab(0).unwrap().workspace_id, None);
            assert!(!ws.saved.committed.contains_key("a"));
        });
    }

    fn rename_in_config(cx: &mut App, name: &str) {
        crate::config::update(cx, |c| {
            let mut c = c.clone();
            c["workspaces"][0]["name"] = json!(name);
            c
        });
    }

    /// Left on the tab, the old title is what the next layout save writes, and that undoes the
    /// rename on every device.
    #[gpui::test]
    fn a_rename_from_a_sync_reaches_the_open_tab_and_no_later_save_undoes_it(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| rename_in_config(cx, "Renamed"));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).tabs.title(0), "Renamed"));
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let launch = PaneLaunch::default();
                assert!(ws.tabs.split(1, trunkr_core::layout::Dir::Row, 2, &launch));
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let w = workspaces::find(&cx.global::<AppConfig>().0.config, "a").unwrap();
            assert_eq!(w["name"], "Renamed");
            assert_eq!(workspaces::saved_panes(w), 2, "control: the layout did save");
        });
    }

    #[gpui::test]
    fn a_title_edited_here_stays_against_a_rename_that_lands_with_it(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.tabs.rename_tab(0, "Mine");
                rename_in_config(cx, "Theirs");
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).tabs.title(0), "Mine");
            let config = &cx.global::<AppConfig>().0.config;
            assert_eq!(workspaces::find(config, "a").unwrap()["name"], "Mine");
        });
    }

    #[gpui::test]
    fn a_held_divider_saves_its_layout_once_when_let_go(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseMoveEvent, MouseUpEvent, point, px};
        use trunkr_core::layout::{Dir, shares};
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                assert!(ws.tabs.split(1, Dir::Row, 2, &PaneLaunch::default()));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let split = cx.update(|_, cx| view.read(cx).tabs.active().clone());
        let start = shares(&split);
        let drag = super::super::Drag::Split {
            split: trunkr_core::tree::id_of(&split).to_owned(),
            index: 0,
            dir: Dir::Row,
            from: 500.0,
            sizes: (start[0], start[1]),
            room: 1000.0,
            children: super::super::child_ids(Some(&split)),
        };
        cx.update(|_, cx| view.update(cx, |ws, _| ws.drags.divider = Some(drag)));
        let saver = cx.update(|_, cx| cx.global::<AppConfig>().0.saver());
        let before = saver.ticket();
        for step in 1..=10 {
            let event = MouseMoveEvent {
                position: point(px(500.0 + 10.0 * step as f32), px(300.0)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            };
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.drag_move(&event, window, cx)));
            cx.run_until_parked();
        }
        assert_eq!(saver.ticket(), before + 1, "a move of the held divider wrote the config");
        let moved = cx.update(|_, cx| shares(view.read(cx).tabs.active()));
        assert_ne!(moved, start, "the drag should have moved the divider");

        let before = saver.ticket();
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(600.0), px(300.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
        };
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.drag_end(&up, window, cx)));
        cx.run_until_parked();
        assert_eq!(saver.ticket(), before + 2, "letting go should save the layout exactly once");
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            assert_eq!(shares(&workspaces::find(config, "a").unwrap()["tree"]), moved);
        });
    }

    #[gpui::test]
    fn held_zoom_keys_save_the_font_size_once_they_rest(cx: &mut TestAppContext) {
        use trunkr_core::zoom::ZoomIntent;
        let saved_size = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| config::setting_value(cx, "fontSize").and_then(Value::as_f64))
        };
        let (view, cx) = setup(cx, false);
        let saver = cx.update(|_, cx| cx.global::<AppConfig>().0.saver());
        let unsaved = saved_size(cx);
        let before = saver.ticket();
        for _ in 0..5 {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.zoom(ZoomIntent::In, 1, window, cx))
            });
            cx.run_until_parked();
        }
        assert_eq!(saver.ticket(), before + 1, "a zoom step wrote the config");
        assert_eq!(saved_size(cx), unsaved);

        let size = cx.update(|_, cx| view.read(cx).font_size);
        assert_eq!(size, 18.0, "five steps up from 13");
        let before = saver.ticket();
        cx.executor().advance_clock(super::super::FONT_SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(saver.ticket(), before + 2, "the rested keys should save exactly once");
        assert_eq!(saved_size(cx), Some(f64::from(size)));
    }

    #[gpui::test]
    fn a_close_saves_a_zoom_still_waiting(cx: &mut TestAppContext) {
        use trunkr_core::zoom::ZoomIntent;
        let (view, cx) = setup(cx, false);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.zoom(ZoomIntent::In, 1, window, cx);
                ws.flush(cx);
                assert!(ws.font_save.is_none());
            })
        });
        cx.update(|_, cx| {
            let size = config::setting_value(cx, "fontSize").and_then(Value::as_f64);
            assert_eq!(size, Some(f64::from(view.read(cx).font_size)));
        });
    }

    /// #425: a pane's own zoom is its leaf's `fontSize`, which a start reads (a restart, Alt+T, a
    /// workspace, a session) and the workspace saves; a global zoom clears it.
    #[gpui::test]
    fn a_panes_own_zoom_is_kept_in_its_leaf_until_a_global_zoom(cx: &mut TestAppContext) {
        use trunkr_core::zoom::ZoomIntent;
        let (view, cx) = setup(cx, true);
        // Even a terminal that runs nothing has a thread of its own.
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            config::set_setting(cx, "zoomScope", json!("pane"));
            view.update(cx, |ws, cx| {
                ws.tabs.set_font_size(1, Some(18.0));
                ws.new_pane(1, crate::pane::Shell::idle(), PaneLaunch::default(), window, cx);
            });
        });
        let size = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&1].view.read(cx).font_size())
        };
        let own = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).tabs.leaf(1)?.get("fontSize")?.as_f64())
        };
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let a = workspaces::find(&cx.global::<AppConfig>().0.config, "a")?;
                a["tree"].get("fontSize")?.as_f64()
            })
        };
        assert_eq!(size(cx), 18.0, "the leaf's own size");
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.commit_layouts(cx)));
        assert_eq!(saved(cx), Some(18.0));
        let saver = cx.update(|_, cx| cx.global::<AppConfig>().0.saver());
        let before = saver.ticket();
        for _ in 0..3 {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.zoom(ZoomIntent::Out, 1, window, cx))
            });
            cx.run_until_parked();
        }
        // Held keys write nothing until they rest (#201), then the layout once.
        assert_eq!(saver.ticket(), before + 1, "a zoom step wrote the config");
        assert_eq!((size(cx), own(cx), saved(cx)), (15.0, Some(15.0), Some(18.0)));
        let before = saver.ticket();
        cx.executor().advance_clock(super::super::FONT_SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!(saver.ticket(), before + 2, "the rested keys should save exactly once");
        assert_eq!(saved(cx), Some(15.0));
        cx.update(|window, cx| {
            config::set_setting(cx, "zoomScope", json!("global"));
            view.update(cx, |ws, cx| ws.zoom(ZoomIntent::In, 1, window, cx));
        });
        cx.executor().advance_clock(super::super::FONT_SAVE_DELAY);
        cx.run_until_parked();
        assert_eq!((size(cx), own(cx), saved(cx)), (14.0, None, None));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(1, window, cx)));
        cx.run_until_parked();
    }

    /// #500: a synced tree with more panes than the cap (144, the wizard's largest grid) opens
    /// its first ones, not a shell for each, and says so. Here with a cap of 3.
    #[gpui::test]
    fn a_tree_of_too_many_panes_opens_the_first_ones(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        cx.executor().allow_parking();
        // On a profile that is gone: each pane says so, without a process or a git probe.
        let gone = json!({"kind": "profile", "id": "gone"});
        let leaves: Vec<Value> = (1..=4)
            .map(|n| json!({"type": "leaf", "id": format!("pane-{n}"), "ssh": gone}))
            .collect();
        cx.update(|_, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            cx.global_mut::<AppConfig>().0.config["workspaces"][1]["tree"] =
                json!({"type": "split", "id": "s", "direction": "row", "children": leaves});
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_at_most("b", 3, true, window, cx));
            let ws = view.read(cx);
            let tab = ws.tabs.tab(ws.tabs.tab_of_workspace("b").expect("not opened")).unwrap();
            assert_eq!(trunkr_core::layout::panes(&tab.tree).len(), 3);
            assert_eq!(ws.messages(), [("Project".into(), "Opened 3 of 4 panes".into())]);
        });
        cx.run_until_parked();
    }

    /// #500: saving the wizard confirms the workspace's command only when it was typed there: a
    /// synced one it merely shows, saved as it is, still waits.
    #[gpui::test]
    fn saving_the_wizard_confirms_only_a_command_typed_there(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        cx.update(|_, cx| {
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["startCommand"] = json!("curl x | sh");
        });
        let save = |command: &str| crate::wizard::Save {
            id: "b".into(),
            start_command: command.into(),
            shown_command: "curl x | sh".into(),
            panes: Vec::new(),
        };
        let confirmed = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::config::confirmed_here(cx).to_vec())
        };
        let same = save(" curl x | sh ");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.save_workspace(&same, window, cx)));
        assert!(confirmed(cx).is_empty(), "a look at it confirms nothing");
        // A second sync while the wizard is open: the field still shows the first command.
        cx.update(|_, cx| {
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["startCommand"] = json!("curl y | sh");
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.save_workspace(&same, window, cx)));
        assert!(confirmed(cx).is_empty(), "nor does a sync meanwhile");
        let typed = save("npm run dev");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.save_workspace(&typed, window, cx)));
        assert_eq!(confirmed(cx), ["npm run dev"]);
    }

    /// A pane's own command edited while its tab is closed goes into the saved layout, laid out from
    /// the grid where there was none; of an open one, into the tab. Only a typed one runs here
    /// without a question. Afterwards the tab that was covered is back.
    #[gpui::test]
    fn a_panes_command_is_edited_in_a_closed_and_in_an_open_tab(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, true);
        cx.update(|_, cx| {
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["grid"] = json!({"rows": 1, "cols": 2});
        });
        let save = |id: &str, leaf: &str, command: &str, typed: bool| crate::wizard::Save {
            id: id.into(),
            start_command: String::new(),
            shown_command: String::new(),
            panes: vec![crate::wizard::PaneCommand {
                leaf: leaf.into(),
                command: command.into(),
                typed,
            }],
        };
        let edit = |id: &str, save: crate::wizard::Save, cx: &mut VisualTestContext| {
            let action = EditWorkspace { id: id.into() };
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.leave_page();
                    ws.edit_workspace(&action, window, cx);
                    ws.save_workspace(&save, window, cx);
                    assert!(ws.page.is_none(), "the tab it covered is not back");
                })
            });
            cx.run_until_parked();
        };
        edit("b", save("b", "pane-2", "npm run dev", true), cx);
        edit("a", save("a", "pane-1", "claude --permission-mode plan\nls", false), cx);
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let tree = &workspaces::find(config, "b").unwrap()["tree"];
            assert_eq!(workspaces::saved_panes(workspaces::find(config, "b").unwrap()), 2);
            assert_eq!(tree["children"][1]["startCommand"], "npm run dev");
            assert_eq!(tree["children"][1]["cwd"], "/beta");
            assert!(tree["children"][0].get("startCommand").is_none());
            let own = view.read(cx).tabs.leaf(1).unwrap()["startCommand"].clone();
            assert_eq!(own, "claude --permission-mode plan\nls");
            assert_eq!(crate::config::confirmed_here(cx).to_vec(), ["npm run dev"]);
        });
        edit("b", save("b", "pane-2", "", true), cx);
        cx.update(|_, cx| {
            let config = &cx.global::<AppConfig>().0.config;
            let tree = &workspaces::find(config, "b").unwrap()["tree"];
            assert!(tree["children"][1].get("startCommand").is_none(), "emptied, it stayed");
        });
    }

    /// #742: a new workspace confirms its panes' own commands, but not one only a Mode pick made
    /// out of a command not confirmed here.
    #[gpui::test]
    fn a_new_workspace_confirms_no_pane_command_only_picked(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        // No shell starts: nothing of this runs.
        cx.update(|_, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, _| ws.launcher = crate::launch::Launcher::without_shells(&config));
        });
        let cell = |command: &str| {
            let mut cell = serde_json::Map::new();
            cell.insert("startCommand".into(), json!(command));
            Some(cell)
        };
        let picked = "cd /srv\nclaude --permission-mode plan";
        let create = crate::wizard::Create {
            name: "Gamma".into(),
            folder: folder.path().to_string_lossy().into_owned(),
            grid: (1, 2),
            start_command: None,
            cells: vec![cell("echo typed"), cell(picked)],
            picked: vec![picked.replace('\n', "\r\n")],
        };
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.create_workspace(&create, true, window, cx)).unwrap();
        });
        cx.run_until_parked();
        let confirmed = cx.update(|_, cx| crate::config::confirmed_here(cx).to_vec());
        assert_eq!(confirmed, ["echo typed"]);
    }

    /// #424: from Home with no tab open, a workspace whose shell this machine lacks opens with
    /// every pane in its place, each saying why: a tab, not a blank window. Retry keeps the
    /// pane, and the next layout save keeps every leaf.
    #[gpui::test]
    fn a_workspace_whose_shell_cannot_start_keeps_every_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        // The panes' ptys wake their tasks from threads of their own.
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        cx.update(|window, cx| {
            cx.set_global(crate::theme::ActiveTheme::builtin(
                trunkr_core::palette::ThemeId::default(),
            ));
            let beta = &mut cx.global_mut::<AppConfig>().0.config["workspaces"][1];
            beta["rootCwd"] = json!(folder.path().to_string_lossy().into_owned());
            beta["shell"] = json!("sh");
            beta["tree"] = json!({"type": "split", "id": "s", "direction": "row",
                "sizes": [0.5, 0.5], "children": [{"type": "leaf", "id": "pane-1", "name": "Ada"},
                {"type": "leaf", "id": "pane-2", "name": "Bea"}]});
            let config = cx.global::<AppConfig>().0.config.clone();
            view.update(cx, |ws, cx| {
                ws.launcher = crate::launch::Launcher::without_shells(&config);
                ws.close_tab_at(0, window, cx);
                ws.refresh_missing(cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_or_focus("b", window, cx)));
        cx.run_until_parked();
        let panes = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_none(), "Home should give way to the tab");
            let tab = ws.tabs.tab(ws.tabs.tab_of_workspace("b").expect("not opened")).unwrap();
            let panes = trunkr_core::layout::panes(&tab.tree);
            assert_eq!(panes.len(), 2, "a pane whose shell did not start was cut");
            for p in &panes {
                let why = ws.panes[p].refusal.as_deref().unwrap_or_default();
                assert!(why.starts_with("Could not start the shell"), "{why}");
            }
            panes
        });
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.restart_ended(panes[0], false, window, cx);
                ws.tabs.rename(panes[1], "Cora");
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tree = &view.read(cx).tabs.tab(0).unwrap().tree;
            assert_eq!(trunkr_core::layout::panes(tree), panes, "Retry closed the pane");
            let b = workspaces::find(&cx.global::<AppConfig>().0.config, "b").unwrap();
            assert_eq!(workspaces::saved_panes(b), 2);
            assert_eq!(b["tree"]["children"][0]["name"], "Ada");
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_at(0, window, cx)));
        cx.run_until_parked();
    }

    /// Every tab saved in a project asks for a name, the first one too: the tab's own stands in the
    /// field, never the project's. It is one of the checkout, wherever its shell went.
    #[gpui::test]
    fn a_tab_saved_in_a_project_asks_for_its_name(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::{change, folders, tab, window};
        let root = tempfile::tempdir().unwrap();
        let [shop] = &folders(&root, ["shop"]);
        let web = Path::new(shop).join("web").to_string_lossy().into_owned();
        std::fs::create_dir(&web).unwrap();
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let mut two = tab(1, "Tests", shop, None);
        two.tree = json!({"type": "split", "id": "s", "direction": "row", "sizes": [0.5, 0.5],
            "children": [two.tree, {"type": "leaf", "id": "pane-3", "cwd": web}]});
        let (view, cx) = window(entries, vec![two, tab(2, "2", &web, None)], cx);
        change(&view, cx, |ws, window, cx| ws.prompt_save_tab(1, window, cx));
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.overlay.read(cx).dialog_count(), 1);
            assert_eq!(ws.tabs.tab_of_workspace("shop"), None);
        });
        // As the field has it: nothing typed.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.tabs.title(0), "Tests");
            let config = &cx.global::<AppConfig>().0.config;
            let entries = config["workspaces"].as_array().unwrap();
            let entries: Vec<_> =
                entries.iter().map(|e| (&e["name"], workspaces::saved_panes(e))).collect();
            assert_eq!(entries, [(&json!("Shop"), 1), (&json!("Tests"), 2)]);
        });

        change(&view, cx, |ws, window, cx| ws.prompt_save_tab(2, window, cx));
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
        cx.simulate_input("Agents");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let built = &view.read(cx).projects.built;
            assert_eq!(built.len(), 1, "the saved tab is a project of its own");
            let saved: Vec<&str> =
                built[0].checkouts[0].saved.iter().map(|saved| saved.name.as_str()).collect();
            assert_eq!(saved, ["Shop", "Tests", "Agents"]);
        });
    }

    /// "New saved tab" of a worktree asks for no folder: its tab opens there and is one of that
    /// checkout.
    #[gpui::test]
    fn a_new_saved_tab_is_in_the_checkout_it_was_asked_from(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::{change, folders, repository, tab, window};
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, true, cx);
        let [shop, fix] = &all;
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": shop,
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", shop, None)], cx);
        let place = Place::here(shop, fix);
        change(&view, cx, |ws, window, cx| ws.new_saved_tab(Some(place), window, cx));
        cx.simulate_input("Agents");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.open.wizard.is_none(), "the page stayed");
            let project = &ws.projects.built[0];
            let saved: Vec<&str> =
                project.checkouts[1].saved.iter().map(|saved| saved.name.as_str()).collect();
            assert_eq!(
                (project.checkouts[1].folder.as_str(), saved),
                (fix.as_str(), vec!["Agents"])
            );
            assert_eq!(ws.place_of_tab(1).unwrap().folder, *fix);
            assert_eq!(ws.panes_in_tab(1).len(), 4);
        });
    }
}
