//! Where a pane runs (Electron's `appendConnection`, `switchPaneSsh` and `switchPaneShell`):
//! the list the header's connection chip and the menu's Connection submenu show (#578), targets
//! and shells; a pick restarts the pane in place on the new one, after a question.

use gpui::{AnyElement, Context, Pixels, Point, Window, prelude::*};
use manifold_core::chrome::ChromeTheme;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::layout::PaneId;
use manifold_core::shell::{PaneLaunch, shell_choices, shell_switch_confirm};
use manifold_core::ssh::{
    MenuChoice, is_own_target, menu_choices, menu_targets, switch_confirm, target_list,
};
use manifold_ui::{MenuFamily, MenuItem, Tip, confirm, open_dropdown};
use serde_json::Value;

use super::card::header_part;
use super::{SwitchPaneSsh, Workspace};
use crate::launch::{config_hosts, give_ssh_session};

/// A target's name in the menus: an SSH target carries the header's ⇅, local does not.
fn shown(c: &MenuChoice) -> String {
    match c.target {
        Some(_) => format!("\u{21c5} {}", c.name),
        None => c.name.clone(),
    }
}

/// The connection chip's tooltip, which names the target whole: the chip cuts it (#610).
pub(super) fn connection_tip(value: &str) -> String {
    format!("{value}. Where this terminal runs; a switch restarts it")
}

impl Workspace {
    /// The rows of the pane's target list, and whether "All SSH targets…" follows them.
    fn ssh_choices(&self, pane: PaneId, cx: &Context<Self>) -> Option<(Vec<MenuChoice>, bool)> {
        let p = self.panes.get(&pane)?;
        let profiles = crate::config::list(cx, "sshProfiles");
        let home = dirs::home_dir().unwrap_or_default();
        let targets = target_list(&profiles, &config_hosts(&home));
        // The picker lies over the main window: a pane in its own window lists every target.
        if self.detached.panes.contains_key(&pane) {
            return Some((menu_choices(p.launch.ssh.as_ref(), &targets), false));
        }
        let mru = crate::picker::load_mru(cx);
        let (shown, more) = menu_targets(p.launch.ssh.as_ref(), &targets, &mru);
        Some((menu_choices(p.launch.ssh.as_ref(), &shown), more))
    }

    /// What the connection chip and the menu's Connection row say: "⇅ target" on SSH, "Local"
    /// (with the pane's own shell after it, when it has one) on a local pane.
    pub(super) fn connection_value(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        Some(match (&p.launch.ssh, &p.launch.shell) {
            (Some(_), _) => format!("\u{21c5} {}", p.ssh_label.as_deref().unwrap_or("ssh")),
            (None, Some(shell)) => format!("Local \u{b7} {shell}"),
            (None, None) => "Local".into(),
        })
    }

    /// The connection chip, `Local · pwsh ▾` or `⇅ web ▾` (#578): a press opens the
    /// list. An SSH pane's target is here, not in the header's folder.
    pub(super) fn render_connection_chip(
        &self,
        pane: PaneId,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let value = super::screenshot::connection(self.connection_value(pane)?, cx);
        let chip = super::agent::menu_tag(
            ("connection", pane),
            t.text_dim,
            t.text,
            frame,
            t,
            cx,
            Self::open_connection_menu,
        )
        .child(format!("{} \u{25be}", manifold_git::status::tag_text(&value)));
        let tip = connection_tip(&value);
        Some(
            header_part(frame)
                .child(Tip::new(("connection-tip", pane), tip, chip))
                .into_any_element(),
        )
    }

    pub(super) fn open_connection_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.connection_list(pane, cx);
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// Where the pane runs, as the connection chip and the menu's Connection submenu list it:
    /// the targets when there is one to pick, or the pane is on one (a pane whose profile is
    /// gone keeps its way back to local); the shells on a local pane; SFTP on a target. A pick
    /// restarts the pane, after a question.
    pub(super) fn connection_list(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(p) = self.panes.get(&pane) else { return Vec::new() };
        let Some((choices, more)) = self.ssh_choices(pane, cx) else { return Vec::new() };
        let this = cx.entity().downgrade();
        let mut items = Vec::new();
        if choices.len() >= 2 || more || p.launch.ssh.is_some() {
            items.push(MenuItem::Caption("Runs on".into()));
            // The first row is the local terminal: the targets count from 1.
            for (n, mut c) in choices.into_iter().enumerate() {
                // As screenshot mode shows a target (#944), the question after a pick too.
                if c.target.is_some() {
                    c.name = super::screenshot::target_name(c.name, n, cx);
                }
                let label = shown(&c);
                let this = this.clone();
                let (target, name, current) = (c.target, c.name, c.current);
                let pick = move |window: &mut Window, cx: &mut gpui::App| {
                    // The pane's own target: nothing to switch.
                    if current {
                        return;
                    }
                    let (target, name) = (target.clone(), name.clone());
                    let _ = this.update(cx, |ws, cx| ws.ask_target(pane, target, name, window, cx));
                };
                items.push(MenuItem::item(label, pick).current(current));
            }
            // Too many to list (#606): the picker finds the rest.
            if more {
                let this = this.clone();
                let all = move |window: &mut Window, cx: &mut gpui::App| {
                    let _ = this.update(cx, |ws, cx| ws.toggle_picker("@", Some(pane), window, cx));
                };
                let tip = "Search every SSH profile and ~/.ssh/config host";
                items.push(MenuItem::item("All SSH targets\u{2026}", all).tip(tip));
            }
        }
        // An SSH pane runs no local shell: a pick there would change nothing.
        if p.launch.ssh.is_none() {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.push(MenuItem::Caption("Shell".into()));
            for (kind, name, current) in shell_choices(p.launch.shell.as_deref(), cfg!(windows)) {
                let this = this.clone();
                let pick = move |window: &mut Window, cx: &mut gpui::App| {
                    let kind = kind.clone();
                    let _ = this.update(cx, |ws, cx| ws.ask_shell(pane, kind, window, cx));
                };
                items.push(MenuItem::item(name, pick).current(current));
            }
        }
        // Its files in the SFTP window: a profile or a config host, never an ad-hoc destination
        // (its prompts would be the app's dialogs, which that one is meant never to have).
        let reference = p
            .launch
            .ssh
            .as_ref()
            .and_then(manifold_core::ssh::SshRef::from_json)
            .filter(|r| !matches!(r, manifold_core::ssh::SshRef::Adhoc(_)));
        if let Some(reference) = reference {
            let label = p.ssh_label.clone().unwrap_or_else(|| "ssh".into());
            let browse = move |window: &mut Window, cx: &mut gpui::App| {
                let target = Some((reference.clone(), label.clone()));
                let _ = this.update(cx, |ws, cx| ws.open_sftp_to(target, window, cx));
            };
            let tip = "Open the SFTP browser on this pane\u{2019}s SSH target";
            items.push(MenuItem::Separator);
            items.push(MenuItem::item("SFTP browser", browse).tip(tip));
        }
        items.push(MenuItem::Note("Switching restarts the terminal.".into()));
        items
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
        let (title, body, ok) = shell_switch_confirm(kind.as_deref(), cfg!(windows));
        let this = cx.entity().downgrade();
        confirm(window, cx, title, body, ok, "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| ws.switch_shell(pane, kind, window, cx));
            }
        });
    }

    /// The leaf takes `kind` and the pane a fresh shell of it, in the same place, folder, name
    /// and colour. A shell that does not start closes the pane, as an exit would.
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
        // Its subscription goes with it, so the old shell's end closes nothing.
        drop(old);
        // The fresh shell is live: an old end would cover it and keep it out of "Close tab?".
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_shell(pane, launch.shell.as_deref()));
        self.start_pane(pane, launch, window, cx);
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
            manifold_ui::toast_refused(window, cx, "Pane closed");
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
        let (title, body, ok) =
            switch_confirm(target.as_ref().map(|_| name.as_str()), own.as_deref());
        let this = cx.entity().downgrade();
        confirm(window, cx, title, body, ok, "Cancel", move |yes, window, cx| {
            if yes {
                let _ = this.update(cx, |ws, cx| ws.switch_target(pane, target, window, cx));
            }
        });
    }

    /// The leaf takes `target` and the pane restarts on it, in the same place, name and colour. A
    /// pane that goes on (or stays on) SSH keeps its tmux session id; back to local drops it, a
    /// later pick starts a fresh one.
    pub(super) fn switch_target(
        &mut self,
        pane: PaneId,
        target: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone while the question was up.
        let Some(old) = self.panes.remove(&pane) else { return };
        let mut launch = PaneLaunch { ssh: target, ..old.launch.clone() };
        if launch.ssh.is_none() {
            launch.ssh_session = None;
        }
        give_ssh_session(&mut launch);
        // Its subscription goes with it, so the old session's end shows nothing.
        drop(old);
        self.launcher.ssh_ended(pane);
        self.ssh_panes.remove(&pane);
        let session = launch.ssh_session.as_deref();
        self.edit_leaf(pane, |tabs| tabs.set_ssh(pane, launch.ssh.as_ref(), session));
        self.start_pane(pane, launch, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }
}
