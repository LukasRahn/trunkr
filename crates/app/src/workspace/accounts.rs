//! A pane's account in its menu: which account of its agent it runs under, and the switch, which
//! restarts the pane's shell in place. Adding and removing them is Settings' (#23).

use gpui::{Context, Window};
use trunkr_core::agents::find;
use trunkr_core::layout::PaneId;
use trunkr_core::shell::PaneLaunch;
use trunkr_ui::{MenuItem, confirm};

use super::Workspace;
use super::settings::Cat;

/// Said of a login account's pane in the home folder (#298).
const HOME_SETTINGS: &str = concat!(
    "In the home folder, ~/.claude/settings.json overrides this account's settings. ",
    "Open the terminal in another folder"
);

// The active pane's header menu without a mouse, for screenshots of it
// (`--actions workspace::OpenHeaderMenu`). Debug builds only.
#[cfg(debug_assertions)]
gpui::actions!(workspace, [OpenHeaderMenu]);

impl Workspace {
    #[cfg(debug_assertions)]
    pub(super) fn open_header_menu_here(
        &mut self,
        _: &OpenHeaderMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Where its button is: the right end of the pane's header.
        let card = self.drags.pane_bounds.get(&self.active).map(|spot| spot.bounds.get());
        let high = gpui::px(crate::theme::frame(cx).header_h);
        let at = card.map_or_else(Default::default, |card| {
            gpui::point(card.right() - high * 2.0, card.top() + high)
        });
        self.open_header_menu(self.active, at, window, cx);
    }

    /// The account pane `p` runs: its id, unless that names no account, which runs as System. The
    /// menu's row, its list's ✓ and the restart question all go by it.
    pub(super) fn running_account<'a>(&self, p: &'a super::Pane) -> Option<&'a str> {
        p.launch.account.as_deref().filter(|id| self.launcher.account_name(id).is_some())
    }

    /// The agent whose accounts pane `p` picks from: its account's, else the one its start command
    /// starts where that has accounts, else Claude Code.
    fn accounts_agent(&self, p: &super::Pane) -> &'static str {
        let own = p.launch.account.as_deref().and_then(|id| self.launcher.account_agent(id));
        let by_line = p.by_line.filter(|def| def.home.is_some());
        own.and_then(find).or(by_line).map_or("claude", |def| def.id)
    }

    /// The Account row's value: the pane's account by name, or System
    /// (also for an id that names no account: it runs as System). `None` on an SSH pane, which runs
    /// no account, and where there are no accounts to pick from.
    pub(super) fn account_value(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        if p.launch.ssh.is_some() || self.launcher.accounts(self.accounts_agent(p)).is_empty() {
            return None;
        }
        let name = self.running_account(p).and_then(|id| self.launcher.account_name(id));
        Some(name.unwrap_or("System").to_owned())
    }

    /// What is wrong with pane `pane`'s account, if something is: it could not be applied, or the
    /// pane sits in the home folder, whose `~/.claude` settings Claude Code puts over the account's
    /// (#298).
    pub(super) fn account_trouble(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        if let Some(e) = &p.account_error {
            return Some(format!("{e}. This terminal runs without its account"));
        }
        let folder = p.git.reported().unwrap_or(&p.cwd);
        let id = self.running_account(p)?;
        self.launcher.home_settings_win(id, folder).then(|| HOME_SETTINGS.to_owned())
    }

    /// The pane's account to pick, the menu's Account: System and every account of its agent, the
    /// pane's own with ✓, and the way to the accounts in Settings. A pick
    /// restarts the pane, after a question.
    pub(super) fn account_list(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        if self.account_value(pane).is_none() {
            return Vec::new();
        }
        let Some(p) = self.panes.get(&pane) else { return Vec::new() };
        let current = self.running_account(p).map(str::to_owned);
        let this = cx.entity().downgrade();
        let accounts = self.launcher.accounts(self.accounts_agent(p));
        let choices = std::iter::once((None, "System".to_owned()))
            .chain(accounts.into_iter().map(|(id, name)| (Some(id), name)));
        let mut items = Vec::new();
        for (id, name) in choices {
            let is = id == current;
            let label = name.clone();
            let this = this.clone();
            let pick = move |window: &mut Window, cx: &mut gpui::App| {
                let (id, name) = (id.clone(), name.clone());
                let _ = this.update(cx, |ws, cx| ws.ask_account(pane, id, name, window, cx));
            };
            // A name too long for the menu ends in "\u{2026}": the tip carries it whole.
            items.push(MenuItem::item(label.clone(), pick).current(is).tip(label));
        }
        // Settings draws in the main window: picked in a torn-off one, that comes forward (#612).
        let main = self.main_window;
        let settings = move |window: &mut Window, cx: &mut gpui::App| {
            let open = |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| ws.open_settings_on(Cat::Agents, window, cx));
            };
            if window.window_handle() == main {
                open(window, cx);
            } else {
                let _ = main.update(cx, |_, window, cx| {
                    window.activate_window();
                    open(window, cx);
                });
            }
        };
        items.push(MenuItem::Separator);
        items.push(MenuItem::item("Agent settings", settings));
        items
    }

    /// A pick there (`switchPaneAccount`): nothing for the account the pane has; else, once
    /// confirmed, the pane restarts under the other one.
    fn ask_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panes.get(&pane).is_none_or(|p| self.running_account(p) == account.as_deref()) {
            return;
        }
        let this = cx.entity().downgrade();
        let body =
            format!("This terminal restarts with “{name}”. Running processes in it will end.");
        let title = "Switch account";
        confirm(window, cx, title, body, "Restart terminal", "Cancel", move |ok, window, cx| {
            if ok {
                let _ = this.update(cx, |ws, cx| ws.switch_account(pane, account, window, cx));
            }
        });
    }

    /// The leaf takes `account` and the pane a fresh shell under it, in the same place, folder,
    /// name and colour. A shell that does not start says why in its place.
    pub(super) fn switch_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It may have gone while the question was up.
        let Some(old) = self.panes.remove(&pane) else { return };
        let launch = PaneLaunch { account, ..old.launch.clone() };
        // Its subscription goes with it, so the old shell's end closes nothing.
        drop(old);
        self.launcher.ssh_ended(pane);
        // The fresh shell is live: an old end would cover it, keep it out of "Close tab?", and
        // a pending reconnect would restart it.
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_account(pane, launch.account.as_deref()));
        self.start_pane(pane, launch, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }
}
