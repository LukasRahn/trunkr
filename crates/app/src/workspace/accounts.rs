//! A pane's account in its menu: which account of its agent it runs under, and the switch, which
//! restarts the pane in place and takes its conversation along ([`super::failover`]). Adding and
//! removing them is Settings' (#23).

use gpui::{App, Context, Window};
use trunkr_core::agents::{find, of_line};
use trunkr_core::layout::PaneId;
use trunkr_core::own_login::{self, OWN_LOGIN};
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_pulse::accounts::account_key;
use trunkr_ui::MenuItem;

use super::Workspace;
use super::failover::{Say, Stays};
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

    /// The account of `agent`'s pane `p` runs it under: its id, unless that names no account, or
    /// another agent's: then it runs as System. The menu's row, its list's ✓ and the restart
    /// question all go by it.
    pub(super) fn running_account<'a>(&self, p: &'a super::Pane, agent: &str) -> Option<&'a str> {
        p.launch.account.as_deref().filter(|id| self.launcher.account_agent(id) == Some(agent))
    }

    /// How many open panes are in a conversation of `agent`'s that account `id` keeps.
    pub(super) fn conversations_on(&self, agent: &str, id: &str) -> usize {
        let on = |p: &&super::Pane| {
            p.account_error.is_none()
                && self.running_account(p, agent) == Some(id)
                && p.agent.remembered.as_ref().is_some_and(|thread| thread.agent.name() == agent)
        };
        self.panes.values().filter(on).count()
    }

    /// The agent whose accounts pane `pane` picks from: the one in it, else its account's, else
    /// Claude Code. `None` on an SSH pane or one in WSL, which run no account, for an agent that
    /// has none, and while the pane is on its way to another one.
    pub(super) fn accounts_agent(&self, pane: PaneId, cx: &App) -> Option<&'static str> {
        let p = self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        if self.moving(pane) || self.in_wsl(pane, cx) {
            return None;
        }
        if let Some(def) = self.agent_of(pane, cx) {
            return def.home.map(|_| def.id);
        }
        let own = p.launch.account.as_deref().and_then(|id| self.launcher.account_agent(id));
        Some(own.and_then(find).map_or("claude", |def| def.id))
    }

    /// The account a pane that runs `command` starts on beside `pane`, whose agent asked for it: the
    /// same agent goes on with that pane's own, System too, and another one has its default, as a
    /// new terminal of it.
    pub(super) fn account_beside(&self, pane: PaneId, command: &str, cx: &App) -> Option<String> {
        let p = self.panes.get(&pane)?;
        match of_line(command).filter(|def| def.home.is_some()) {
            None => p.launch.account.clone(),
            Some(def) if self.accounts_agent(pane, cx) == Some(def.id) => {
                self.running_account(p, def.id).map(str::to_owned)
            }
            Some(def) => self.launcher.default_account(def.id),
        }
    }

    /// The Account row's value: the pane's account by name, or System. `None` where there are no
    /// accounts to pick from.
    pub(super) fn account_value(&self, pane: PaneId, cx: &App) -> Option<String> {
        let agent = self.accounts_agent(pane, cx)?;
        if self.launcher.accounts(agent).is_empty() {
            return None;
        }
        Some(self.account_label(self.running_account(self.panes.get(&pane)?, agent)))
    }

    /// Whether `pane`'s shell is WSL's: what is set for an agent on this machine does not reach it.
    pub(super) fn in_wsl(&self, pane: PaneId, cx: &App) -> bool {
        let Some(p) = self.panes.get(&pane) else { return false };
        self.launcher.shell_kind(&p.launch, &self.workspace_launch(pane, cx)) == ShellKind::Wsl
    }

    /// What is wrong with pane `pane`'s account, if something is: it could not be applied, or the
    /// pane sits in the home folder, whose `~/.claude` settings Claude Code puts over the account's
    /// (#298).
    pub(super) fn account_trouble(&self, pane: PaneId, cx: &App) -> Option<String> {
        let p = self.panes.get(&pane)?;
        if let Some(e) = &p.account_error {
            return Some(format!("{e}. This terminal runs without its account"));
        }
        let folder = p.git.reported().unwrap_or(&p.cwd);
        let id = self.running_account(p, "claude").filter(|_| !self.in_wsl(pane, cx))?;
        self.launcher.home_settings_win(id, folder).then(|| HOME_SETTINGS.to_owned())
    }

    /// The pane's account to pick, the menu's Account: its own login and every account of its agent, the
    /// pane's own with ✓, and the way to the accounts in Settings. A pick
    /// restarts the pane, after a question.
    pub(super) fn account_list(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(agent) = self.accounts_agent(pane, cx) else { return Vec::new() };
        let accounts = self.launcher.accounts(agent);
        let Some(p) = self.panes.get(&pane).filter(|_| !accounts.is_empty()) else {
            return Vec::new();
        };
        let current = self.running_account(p, agent).map(str::to_owned);
        let this = cx.entity().downgrade();
        let choices = std::iter::once((None, OWN_LOGIN.to_owned()))
            .chain(accounts.into_iter().map(|(id, name)| (Some(id), name)));
        let now = trunkr_core::clock::epoch_now_ms();
        let name_of = trunkr_core::agents::find(agent).map_or("the agent", |def| def.name);
        let mut items = Vec::new();
        for (id, name) in choices {
            let is = id == current;
            // A full one can be picked all the same.
            let mark = crate::agents::full(&account_key(agent, id.as_deref()), cx);
            let full = mark.map(|mark| mark.until_label(now).unwrap_or_else(|| "full".into()));
            let (label, own) = (name, id.is_none());
            let this = this.clone();
            let pick = move |window: &mut Window, cx: &mut gpui::App| {
                if !is {
                    let id = id.clone();
                    let _ = this.update(cx, |ws, cx| ws.ask_account(pane, id, window, cx));
                }
            };
            // A name too long for the menu ends in "\u{2026}": the tip carries it whole.
            let tip = if own { own_login::which(name_of) } else { label.clone() };
            let item = MenuItem::item(label, pick).current(is).tip(tip);
            items.push(match full {
                Some(full) => item.right(full),
                None => item,
            });
        }
        items.push(MenuItem::Separator);
        items.push(MenuItem::item("Agent settings", self.accounts_page(cx)));
        items
    }

    /// Opens the accounts in Settings, which draws in the main window: picked in a torn-off one, that
    /// comes forward (#612).
    pub(super) fn accounts_page(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(&mut Window, &mut gpui::App) + use<> {
        let (this, main) = (cx.weak_entity(), self.main_window);
        move |window, cx| {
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
        }
    }

    /// Another account picked there: the pane goes on under it once confirmed. The question says
    /// what becomes of the pane's conversation, so its files are looked for first; one that cannot
    /// go along says why instead.
    fn ask_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let check = match self.check_move(pane, account.as_deref(), cx) {
            Some(Ok(check)) => check,
            Some(Err(why)) => {
                let name = self.account_label(account.as_deref());
                return self.say_stays(pane, Some(&name), &why, cx);
            }
            None => {
                // Codex names its conversation nowhere but in its files, where several can fit.
                let info = self.pulse_of(pane, cx);
                let codex = info.is_some_and(|info| self.codex_speaks(pane, &info, cx));
                let goes = if codex { " without this conversation" } else { "" };
                return self.confirm_account(pane, account, goes, window, cx);
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let checked = cx.background_executor().spawn(async move { check.run() }).await;
            // In the window that asked: `update_in` gives the one that drew the workspace last.
            let _ = cx.update(|window, cx| {
                this.update(cx, |ws, cx| match checked {
                    Ok(_) => {
                        let goes = " and goes on with this conversation";
                        ws.confirm_account(pane, account, goes, window, cx)
                    }
                    Err(Stays::NoConversation) => ws.confirm_account(pane, account, "", window, cx),
                    Err(why) => {
                        let name = ws.account_label(account.as_deref());
                        ws.say_stays(pane, Some(&name), &why, cx)
                    }
                })
            });
        })
        .detach();
    }

    /// "Switch to “Work”?"; `goes`: how the pane restarts.
    fn confirm_account(
        &mut self,
        pane: PaneId,
        account: Option<String>,
        goes: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Switch to “{}”?", self.account_label(account.as_deref()));
        let mut body = format!("The pane restarts{goes}.");
        if let Some(ends) = self.ends_in(&[pane], cx).said() {
            body = format!("{body} {ends}");
        }
        self.ask_anew(pane, (title, body, "Switch".into()), window, cx, move |ws, window, cx| {
            ws.activate_unless_detached(pane, window, cx);
            ws.move_pane(pane, account, Say::Nothing, window, cx);
        });
    }

    /// The leaf takes `account` and the pane a fresh shell under it, in the same place, folder,
    /// name and colour, without the conversation it was in ([`Self::move_pane`] takes that along).
    /// A shell that does not start says why in its place.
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
        let waits = old.agent.waits.clone();
        // Its subscription goes with it, so the old shell's end closes nothing.
        drop(old);
        self.launcher.ssh_ended(pane);
        // The fresh shell is live: an old end would cover it, keep it out of "Close tab?", and
        // a pending reconnect would restart it.
        self.ssh_panes.remove(&pane);
        self.edit_leaf(pane, |tabs| tabs.set_account(pane, launch.account.as_deref()));
        self.start_pane_on(pane, launch, None, waits, window, cx);
        self.activate_unless_detached(pane, window, cx);
    }
}
