//! Where a pane runs: the pane menu's Connection (#578), targets and shells; a pick restarts the
//! pane in place on the new one, after a question.

use gpui::{Context, Window};
use serde_json::Value;
use trunkr_core::agents::find;
use trunkr_core::layout::PaneId;
use trunkr_core::server_place::ServerPlace;
use trunkr_core::shell::{PaneLaunch, shell_choices, shell_switch_confirm};
use trunkr_core::ssh::{
    MenuChoice, THIS_PC, is_own_target, menu_choices, menu_targets, switch_confirm, target_list,
};
use trunkr_ui::{MenuItem, flash_refused};

use super::{OpenOnServer, SwitchPaneSsh, Workspace};
use crate::icons;
use crate::launch::{config_hosts, give_ssh_session};

impl Workspace {
    /// A new tab in a server's folder, where the user is.
    pub(super) fn open_on_server(
        &mut self,
        action: &OpenOnServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = ServerPlace::new(&action.profile, &action.folder) else {
            return flash_refused(window, cx, "Not a folder of a server");
        };
        let launch = match action.agent.as_deref().map(find) {
            None => PaneLaunch::on_server(&at),
            Some(Some(def)) => self.launcher.server_agent_launch(def, None, &at),
            Some(None) => return flash_refused(window, cx, "No such agent"),
        };
        self.open_tab_at(launch, self.chosen_place(), window, cx);
    }

    /// The rows of the pane's target list, and whether "All servers…" follows them.
    fn ssh_choices(&self, pane: PaneId, cx: &Context<Self>) -> Option<(Vec<MenuChoice>, bool)> {
        let p = self.panes.get(&pane)?;
        let profiles = crate::config::list(cx, "sshProfiles");
        let home = trunkr_config::paths::home_dir().unwrap_or_default();
        let targets = target_list(&profiles, &config_hosts(&home));
        // The picker lies over the main window: a pane in its own window lists every target.
        if self.detached.panes.contains_key(&pane) {
            return Some((menu_choices(p.launch.ssh.as_ref(), &targets), false));
        }
        let mru = crate::picker::load_mru(cx);
        let (shown, more) = menu_targets(p.launch.ssh.as_ref(), &targets, &mru);
        Some((menu_choices(p.launch.ssh.as_ref(), &shown), more))
    }

    /// What the menu's Connection row says: the target on SSH, else "This PC" (with the pane's own
    /// shell after it, when it has one).
    pub(super) fn connection_value(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        Some(match (&p.launch.ssh, &p.launch.shell) {
            (Some(_), _) => p.ssh_label.clone().unwrap_or_else(|| "ssh".into()),
            (None, Some(shell)) => format!("{THIS_PC} \u{b7} {shell}"),
            (None, None) => THIS_PC.into(),
        })
    }

    /// The menu's Connection: the targets when there is one to pick or the pane is on one (a pane
    /// whose profile is gone keeps its way back to this device); the shells on a local pane; SFTP
    /// on a target. A pick restarts the pane, after a question.
    pub(super) fn connection_list(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(p) = self.panes.get(&pane) else { return Vec::new() };
        let Some((choices, more)) = self.ssh_choices(pane, cx) else { return Vec::new() };
        let this = cx.entity().downgrade();
        let mut items = Vec::new();
        if choices.len() >= 2 || more || p.launch.ssh.is_some() {
            items.push(MenuItem::Caption("Runs on".into()));
            for c in choices {
                let label = c.name.clone();
                let this = this.clone();
                let (target, name, current) = (c.target, c.name, c.current);
                let on_server = target.is_some();
                let pick = move |window: &mut Window, cx: &mut gpui::App| {
                    // The pane's own target: nothing to switch.
                    if current {
                        return;
                    }
                    let (target, name) = (target.clone(), name.clone());
                    let _ = this.update(cx, |ws, cx| ws.ask_target(pane, target, name, window, cx));
                };
                let icon = if on_server { icons::SERVER } else { icons::DEVICES };
                items.push(MenuItem::item(label, pick).icon(icon).current(current));
            }
            // Too many to list (#606): the picker finds the rest.
            if more {
                let this = this.clone();
                let all = move |window: &mut Window, cx: &mut gpui::App| {
                    let _ = this.update(cx, |ws, cx| {
                        ws.toggle_picker("", crate::picker::For::Pane(pane), window, cx)
                    });
                };
                let tip = "Those from Settings and from your SSH config";
                items.push(MenuItem::item("All servers\u{2026}", all).icon(icons::MORE).tip(tip));
            }
        }
        // An SSH pane runs no local shell: a pick there would change nothing.
        if p.launch.ssh.is_none() {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.push(MenuItem::Caption("Shell".into()));
            // What a pane without a pick of its own runs, and who says so.
            let project = self.workspace_launch(pane, cx);
            let kind = self.launcher.shell_kind(&PaneLaunch::default(), &project);
            let says = if project.shell.is_some() { "its project" } else { "Settings" };
            let unset = format!("As in {says} ({})", self.launcher.shell_name(kind));
            let own = p.launch.shell.as_deref();
            let shells = shell_choices(own, unset, self.launcher.shells(own));
            for (kind, name, current) in shells {
                let this = this.clone();
                let pick = move |window: &mut Window, cx: &mut gpui::App| {
                    let kind = kind.clone();
                    let _ = this.update(cx, |ws, cx| ws.ask_shell(pane, kind, window, cx));
                };
                items.push(MenuItem::item(name, pick).icon(icons::SHELL).current(current));
            }
        }
        // Its files in the SFTP window: a profile or a config host, never an ad-hoc destination
        // (its prompts would be the app's dialogs, which that one is meant never to have).
        let reference = p
            .launch
            .ssh
            .as_ref()
            .and_then(trunkr_core::ssh::SshRef::from_json)
            .filter(|r| !matches!(r, trunkr_core::ssh::SshRef::Adhoc(_)));
        if let Some(reference) = reference {
            let label = p.ssh_label.clone().unwrap_or_else(|| "ssh".into());
            let browse = move |window: &mut Window, cx: &mut gpui::App| {
                let (to, label) = (reference.clone(), label.clone());
                let target = Some(crate::sftp::Host { to, label, folder: None });
                let _ = this.update(cx, |ws, cx| ws.open_sftp_to(target, window, cx));
            };
            let tip = "The files on this pane\u{2019}s server";
            items.push(MenuItem::Separator);
            let browse = MenuItem::item(trunkr_core::sftp::OPEN, browse).icon(icons::TRANSFER);
            items.push(browse.tip(tip));
        }
        items
    }

    /// What a restart of pane `pane` ends, by name: "npm run dev stops."; `None` where nothing runs.
    fn restart_ends(&self, pane: PaneId, cx: &Context<Self>) -> Option<String> {
        let agent = self.agent_of(pane, cx).map(|agent| agent.name.to_owned());
        let command = || self.panes.get(&pane)?.view.read(cx).command().map(String::from);
        match agent.or_else(command) {
            Some(what) => Some(format!("{what} stops.")),
            None => self.loses(pane, cx).then(|| "What runs in it stops.".into()),
        }
    }

    /// A pick of another shell (`switchPaneShell`): nothing for the one the pane has; else, once
    /// confirmed, the pane restarts with it.
    fn ask_shell(
        &mut self,
        pane: PaneId,
        kind: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.get(&pane).is_none_or(|p| p.launch.shell == kind) {
            return;
        }
        let ends = self.restart_ends(pane, cx).unwrap_or_default();
        let asked = shell_switch_confirm(kind.as_deref(), cfg!(windows), &ends);
        self.ask_anew(pane, asked, window, cx, move |ws, window, cx| {
            ws.switch_shell(pane, kind, window, cx)
        });
    }

    /// The leaf takes `kind` and the pane a fresh shell of it, in the same place, folder and
    /// name. A shell that does not start closes the pane, as an exit would.
    pub(super) fn switch_shell(
        &mut self,
        pane: PaneId,
        kind: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone (or gone on SSH) while the question was up.
        if self.panes.get(&pane).is_none_or(|p| p.launch.ssh.is_some()) {
            return;
        }
        let Some(old) = self.panes.remove(&pane) else { return };
        let launch = PaneLaunch { shell: kind, ..old.launch.clone() };
        let waits = old.agent.waits.clone();
        // Its subscription goes with it, so the old shell's end closes nothing.
        drop(old);
        // The fresh shell is live: an old end would cover it and keep it out of "Close tab?".
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_shell(pane, launch.shell.as_deref()));
        self.start_pane_on(pane, launch, None, waits, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }

    /// A pick in the pane's "All SSH targets…" (#606): as a row of its target list, nothing for
    /// its own target, else the question.
    pub(super) fn switch_pane_ssh(
        &mut self,
        action: &SwitchPaneSsh,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&action.pane) else {
            trunkr_ui::flash_refused(window, cx, "That pane is closed");
            return;
        };
        if is_own_target(p.launch.ssh.as_ref(), &action.target) {
            return;
        }
        let (target, name) = (Some(action.target.clone()), action.name.clone());
        self.ask_target(action.pane, target, name, window, cx);
    }

    /// A pick of another target (`switchPaneSsh`): once confirmed, the pane restarts on it.
    fn ask_target(
        &mut self,
        pane: PaneId,
        target: Option<Value>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panes.get(&pane) else { return };
        let own = p.launch.start_command.clone();
        let ends = self.restart_ends(pane, cx).unwrap_or_default();
        let to = target.as_ref().map(|_| name.as_str());
        let asked = switch_confirm(to, own.as_deref(), &ends);
        self.ask_anew(pane, asked, window, cx, move |ws, window, cx| {
            ws.switch_target(pane, target, window, cx)
        });
    }

    /// The leaf takes `target` and the pane restarts on it, in the same place and name. A
    /// pane that goes on (or stays on) SSH keeps its tmux session id; back to local drops it, a
    /// later pick starts a fresh one. A folder is one of the server it was on.
    pub(super) fn switch_target(
        &mut self,
        pane: PaneId,
        target: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone while the question was up.
        let Some(old) = self.panes.get(&pane).map(|pane| pane.launch.clone()) else { return };
        let mut launch = PaneLaunch { ssh: target, ..old.clone() };
        if launch.ssh != old.ssh {
            launch.ssh_folder = None;
        }
        if launch.ssh.is_none() {
            launch.ssh_session = None;
        }
        self.restart_on(pane, launch, window, cx);
    }

    /// Pane `pane` starts anew as `launch` says, in the same place and name. What ran in the
    /// server's folder it leaves ends.
    pub(super) fn restart_on(
        &mut self,
        pane: PaneId,
        mut launch: PaneLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = |launch: &PaneLaunch| (launch.server_place(), launch.ssh_session.clone());
        if self.panes.get(&pane).is_some_and(|old| at(&old.launch) != at(&launch)) {
            self.end_there(&[pane], cx);
        }
        let Some(old) = self.panes.remove(&pane) else { return };
        give_ssh_session(&mut launch);
        let waits = old.agent.waits.clone();
        // Its subscription goes with it, so the old session's end shows nothing.
        drop(old);
        self.launcher.ssh_ended(pane);
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_ssh(pane, &launch));
        self.start_pane_on(pane, launch, None, waits, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }
}
