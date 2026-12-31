//! A pane's account in its menu: which account of its agent it runs under, and the switch, which
//! restarts the pane in place and takes its conversation along ([`super::failover`]). Adding and
//! removing them is Settings' (#23).

use std::rc::Rc;

use gpui::{App, Context, SharedString, Window};
use trunkr_core::agents::{AgentDef, find, of_line};
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::layout::PaneId;
use trunkr_core::own_login::{self, OWN_LOGIN};
use trunkr_core::shell::{PaneLaunch, ShellKind};
use trunkr_pulse::Agent;
use trunkr_pulse::accounts::account_key;
use trunkr_ui::MenuItem;

use super::Workspace;
use super::failover::{Say, Stays};
use super::settings::Cat;
use crate::icons;

/// Said of a login account's pane in the home folder (#298).
const HOME_SETTINGS: &str = concat!(
    "In the home folder, ~/.claude/settings.json overrides this account's settings. ",
    "Open the terminal in another folder"
);

/// What a list of accounts says beside `agent`'s account `id` of its plan ([`crate::agents::room`]):
/// "full until 21:10", "full" or "40% left".
pub(super) fn room_label(
    agent: &str,
    id: Option<&str>,
    meter: Option<&str>,
    cx: &App,
) -> Option<String> {
    let room = crate::agents::room(&account_key(agent, id), meter, cx)?;
    Some(room.label(epoch_now_ms()))
}

impl Workspace {
    /// The account of `agent`'s pane `p` runs it under: its id, unless that names no account, or
    /// another agent's: then it runs as System. The menu's row, its list's ✓ and the restart
    /// question all go by it.
    pub(super) fn running_account<'a>(&self, p: &'a super::Pane, agent: &str) -> Option<&'a str> {
        p.launch.account.as_deref().filter(|id| self.launcher.account_agent(id) == Some(agent))
    }

    /// Reads quietly what Claude Code's accounts have left, so a menu that starts one says it when it
    /// opens. Codex tells it with each turn in a pane, and has to be asked before that, which only its
    /// own list does.
    pub(super) fn look_at_plans(&self, cx: &mut Context<Self>) {
        self.read_plans(Agent::Claude, None, self.main_window, |_, _| false, |_, _, _, _| (), cx);
    }

    /// Whether an open pane runs on `agent`'s account `id`: it keeps that until it closes.
    pub(super) fn open_on(&self, agent: &str, id: &str) -> bool {
        let on = |p: &super::Pane| {
            p.account_error.is_none() && self.running_account(p, agent) == Some(id)
        };
        self.panes.values().any(on)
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

    /// The accounts a new pane of `def` can run under, its default first: the id of each, `""` for the
    /// agent's own login, and its name. None where there is only that login.
    pub(super) fn accounts_to_start(&self, def: &AgentDef) -> Vec<(String, String)> {
        let accounts = self.launcher.accounts(def.id);
        if accounts.is_empty() {
            return accounts;
        }
        let default = self.launcher.default_account(def.id).unwrap_or_default();
        let own = std::iter::once((String::new(), OWN_LOGIN.to_owned()));
        let mut all: Vec<_> = own.chain(accounts).collect();
        all.sort_by_key(|(id, _)| *id != default);
        all
    }

    /// The account a new pane of `def` runs under where `picked` was picked of
    /// [`Self::accounts_to_start`]; without a pick the default one.
    pub(super) fn account_to_start(&self, def: &AgentDef, picked: Option<&str>) -> Option<String> {
        match picked {
            Some(id) => (!id.is_empty()).then(|| id.to_owned()),
            None => self.launcher.default_account(def.id),
        }
    }

    /// A menu's row `label` whose list, `rows`, has accounts of `agents`: it says at once what is
    /// known of their plans, and again once that was read.
    pub(super) fn plans_submenu(
        &self,
        label: impl Into<SharedString>,
        agents: Vec<Agent>,
        rows: impl Fn(&Self, &mut Context<Self>) -> Vec<MenuItem> + 'static,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        if agents.is_empty() {
            return MenuItem::submenu(label, rows(self, cx));
        }
        let (this, rows) = (cx.weak_entity(), Rc::new(rows));
        MenuItem::submenu_lazy(label, move |list, window, cx| {
            let shown = this.update(cx, |ws, cx| rows(ws, cx));
            list.ready(shown.unwrap_or_default(), window, cx);
            let (agents, rows) = (agents.clone(), rows.clone());
            let _ = this.update(cx, |ws, cx| {
                let rows = move |ws: &Self, cx: &mut Context<Self>| rows(ws, cx);
                let show = move |rows, window: &mut Window, cx: &mut App| {
                    list.ready(rows, window, cx);
                };
                ws.show_with_plans(agents, rows, show, window, cx);
            });
        })
    }

    /// Finds out what accounts of `agents` have left, and `show`s `rows`, a list of them that is up
    /// in `window`, again with each answer.
    pub(super) fn show_with_plans(
        &self,
        agents: Vec<Agent>,
        rows: impl Fn(&Self, &mut Context<Self>) -> Vec<MenuItem> + 'static,
        show: impl Fn(Vec<MenuItem>, &mut Window, &mut App) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (at, shown) = (window.window_handle(), Rc::new((rows, show)));
        for agent in agents {
            let shown = shown.clone();
            let then = move |ws: &mut Self, _, window: &mut Window, cx: &mut Context<_>| {
                let (rows, show) = &*shown;
                let rows = rows(ws, cx);
                show(rows, window, cx);
            };
            self.read_plans(agent, None, at, |account, _| account.signed_in, then, cx);
        }
    }

    /// The same for [`Self::account_list`] of pane `pane`.
    pub(super) fn show_accounts(
        &self,
        pane: PaneId,
        show: impl Fn(Vec<MenuItem>, &mut Window, &mut App) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let agent = self.accounts_agent(pane, cx).and_then(Agent::from_name);
        let rows = move |ws: &Self, cx: &mut Context<Self>| ws.account_list(pane, cx);
        self.show_with_plans(agent.into_iter().collect(), rows, show, window, cx);
    }

    /// [`Self::account_list`] as a list beside the pane's menu, on the row `label`.
    pub(super) fn account_menu(
        &self,
        label: &'static str,
        agent: &str,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let agents = Agent::from_name(agent).into_iter().collect();
        self.plans_submenu(label, agents, move |ws, cx| ws.account_list(pane, cx), cx)
    }

    /// The pane's account to pick, the menu's Account: its own login and every account of its agent,
    /// each with what is left of its plan, the pane's own with ✓, and the way to the accounts in
    /// Settings. A pick restarts the pane, after a question.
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
        let name_of = find(agent).map_or("the agent", |def| def.name);
        // The limit the pane's own account met is in the others' way too.
        let met = crate::agents::full(&account_key(agent, current.as_deref()), cx);
        let met = met.and_then(|mark| mark.meter);
        let mut items = Vec::new();
        for (id, name) in choices {
            let is = id == current;
            let left = room_label(agent, id.as_deref(), met.as_deref(), cx);
            let (label, own) = (name, id.is_none());
            let this = this.clone();
            let pick = move |window: &mut Window, cx: &mut gpui::App| {
                if !is {
                    let id = id.clone();
                    let _ = this.update(cx, |ws, cx| ws.ask_account(pane, id, window, cx));
                }
            };
            let item = MenuItem::item(label, pick).lead(icons::agent_lead(agent, cx)).current(is);
            let item = if own { item.tip(own_login::which(name_of)) } else { item };
            // A full one can be picked all the same.
            items.push(match left {
                Some(left) => item.right(left),
                None => item,
            });
        }
        items.push(MenuItem::Separator);
        items.push(MenuItem::item("Agent settings", self.accounts_page(cx)).icon(icons::GEAR));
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
        if let Some(ends) = self.ends_by_restart(pane, cx).said() {
            body = format!("{body} {ends}");
        }
        self.ask_anew(pane, (title, body, "Switch".into()), window, cx, move |ws, window, cx| {
            ws.activate_unless_detached(pane, window, cx);
            ws.move_pane(pane, account, Say::Nothing, window, cx);
        });
    }

    /// The leaf takes `account` and the pane a fresh shell under it, in the same place, folder,
    /// and name, without the conversation it was in ([`Self::move_pane`] takes that along).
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
