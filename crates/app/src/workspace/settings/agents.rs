//! Settings › Agents: which agent a new pane gets and what happens at a limit; for each agent with
//! accounts its permissions and its accounts, with who is signed in and what the plan has left;
//! the other agents found here, and the ones that are not. What happens when an agent needs the
//! user is the panel's own part under it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, SharedString, Subscription, Task, WeakEntity, Window,
    div, prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_chat::command::protocol;
use trunkr_config::paths::trunkr_home;
use trunkr_core::agent_programs::{maker, older_line, restart_label};
use trunkr_core::agents::{
    AGENTS, AgentDef, Home, Mode, install_page, is_bare_line, start_line_as_set,
};
use trunkr_core::awake;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::own_login::{self, OWN_LOGIN};
use trunkr_core::permission_mode::{self, BYPASS};
use trunkr_core::settings_index::row_of;
use trunkr_pulse::account_card::{CardResets, USAGE_PAGE, UsageLine, usage_line};
use trunkr_pulse::accounts::{
    AUTO, AccountStatus, account_dir, account_key, account_statuses, default_of, forget_login,
    used_when_full,
};
use trunkr_pulse::codex;
use trunkr_pulse::failover::Mark;
use trunkr_pulse::plugins_copy::CopyResult;
use trunkr_pulse::sign_in::Step;
use trunkr_ui::{
    Button, ButtonVariant, Choice, ChoiceKind, DialogOptions, MenuItem, OptionLine, Pressed,
    Problem, Select, SelectEvent, Size, Tip, agree, chrome, confirm, cut_text, flash,
    flash_refused, hsla, open_dialog, pressable,
};

use super::account_store::{accounts, moved, set_default, set_entry, without_account};
use super::needs_you::hook_fails;
use super::rows::{add_row, hash, irow_with};
use super::{
    SettingsEvent, SettingsPanel, card, cards, check, config_of, fold_box, heading, irow, more,
    note_row, row_box, spot, text, value,
};
use crate::agents::{Agents, Plans, ask_codex, codex_used, found, full, roomiest};
use crate::chat_pane::menus::CHAT_LINKS;
use crate::config::{AppConfig, set_setting, setting, setting_value};
use crate::icons::{self, agent_colour, agent_mark};
use crate::launch::{AGENT_CHAT, AUTOMATIC};
use crate::page_store::{SWITCH, are_on};
use crate::programs;
use crate::workspace::auto_account::{READABLE, is_automatic};
use crate::workspace::failover::ALWAYS;
use crate::workspace::projects::shown_folder;

/// How often the page looks whether a sign-in is through.
const SIGN_IN_LOOK: Duration = Duration::from_secs(2);
/// The switch "Switch at a limit": absent means on.
pub(in crate::workspace) const FAILOVER: &str = "failover";
/// How often the page looks at the clock: an account is full until a time.
const TICK: Duration = Duration::from_secs(30);

/// A sign-in the page asks the window for: a tab on an account that runs the agent's own.
pub(in crate::workspace) struct SignIn {
    pub(super) def: &'static AgentDef,
    /// `None`: its own login.
    pub(super) account: Option<String>,
    /// What the tab is called, after the agent.
    pub(super) name: String,
    /// The line that signs in.
    pub(super) line: String,
}

/// What signs in to `def`, started as `command`, where only its terminal can: OpenCode asks for the
/// provider first.
fn sign_in_line(def: &AgentDef, command: &str) -> Option<String> {
    let in_terminal = def.home.is_some() && !trunkr_pulse::sign_in::has(def.id);
    in_terminal.then(|| format!("{command} auth login"))
}

/// The ids of `agent`'s own rows in the search index: its permissions, the account of new panes,
/// adding one. `None` for an agent without accounts.
fn rows_of(agent: &str) -> Option<[&'static str; 4]> {
    Some(match agent {
        "claude" => [
            "set-version-claude",
            "set-permissions-claude",
            "set-new-panes-claude",
            "set-account-add-claude",
        ],
        "codex" => [
            "set-version-codex",
            "set-permissions-codex",
            "set-new-panes-codex",
            "set-account-add-codex",
        ],
        "opencode" => [
            "set-version-opencode",
            "set-permissions-opencode",
            "set-new-panes-opencode",
            "set-account-add-opencode",
        ],
        _ => return None,
    })
}

/// Whether indexed row `id` is on the page now: an agent's rows only while it is installed here.
pub(super) fn row_shown(id: &str, cx: &App) -> bool {
    let found = found(cx);
    match id {
        "set-default-agent" => !found.is_empty(),
        "set-agent-chat" | "set-chat-links" | "set-chat-pages" => {
            found.iter().any(|(def, _)| protocol(def).is_some())
        }
        "set-failover" => found.iter().any(|(def, _)| def.home.is_some()),
        _ => AGENTS
            .iter()
            .find(|def| rows_of(def.id).is_some_and(|rows| rows.contains(&id)))
            .is_none_or(|of| found.iter().any(|(def, _)| def.id == of.id)),
    }
}

/// What each of `modes` ([`modes_of`]) lets `def` do, under its name.
fn mode_lines(def: &AgentDef, modes: &[(&str, &str)]) -> Vec<OptionLine> {
    let line = |mode: &str| {
        let own = Mode::parse(mode);
        let text = match own {
            _ if def.home == Some(Home::Claude) => permission_mode::about(mode),
            Some(own) => own.about(),
            None => "As its own settings say",
        };
        OptionLine { text, warns: mode == BYPASS || own == Some(Mode::Full) }
    };
    modes.iter().map(|(mode, _)| line(mode)).collect()
}

/// The modes `def` can start in, each as `settings.agentModes` names it and as it reads: Claude
/// Code's are its own; none for an agent that has nothing but its default.
fn modes_of(def: &AgentDef) -> Vec<(&'static str, &'static str)> {
    if def.home == Some(Home::Claude) {
        return permission_mode::MODES.to_vec();
    }
    let own = def.modes.iter().map(|(mode, _)| (mode.id(), mode.label()));
    let default = (!def.modes.is_empty()).then_some(("", "Default"));
    default.into_iter().chain(own).collect()
}

/// Panes of `def`, started as `command`, run in `mode` from now on (`""`: its own default). The
/// line with it is one the user picked here, so it needs no other yes on this device.
fn save_mode(def: &AgentDef, command: &str, mode: &str, cx: &mut App) {
    set_entry(cx, "agentModes", def.id, (!mode.is_empty()).then(|| json!(mode)));
    let line = start_line_as_set(def, command, Some(mode));
    if !is_bare_line(&line) {
        crate::config::confirm_commands(cx, [line.as_str()]);
    }
}

/// A mode an agent can start in, for a list of them.
pub(in crate::workspace) struct Freedom {
    pub(in crate::workspace) mode: &'static str,
    pub(in crate::workspace) name: &'static str,
    pub(in crate::workspace) line: &'static str,
    /// It asks for nothing any more.
    pub(in crate::workspace) warns: bool,
    /// The one that is set.
    pub(in crate::workspace) on: bool,
}

/// Every mode of `def`, as its select lists them; none for an agent that has only its default.
pub(in crate::workspace) fn freedoms(def: &AgentDef, cx: &App) -> Vec<Freedom> {
    let modes = modes_of(def);
    let at = mode_at(def, &modes, cx);
    let lines = mode_lines(def, &modes);
    let each = modes.into_iter().zip(lines).enumerate();
    each.map(|(i, ((mode, name), OptionLine { text: line, warns }))| Freedom {
        mode,
        name,
        line,
        warns,
        on: i == at,
    })
    .collect()
}

/// Which of `modes` `def` starts in.
fn mode_at(def: &AgentDef, modes: &[(&str, &str)], cx: &App) -> usize {
    let set = setting_value(cx, "agentModes").and_then(|modes| modes.get(def.id)?.as_str());
    modes.iter().position(|(mode, _)| set == Some(mode)).unwrap_or(0)
}

/// Mode `mode` for `def`: one in which it asks for nothing any more only after a yes. `then` hears
/// the answer to that question.
pub(in crate::workspace) fn choose_mode(
    def: &'static AgentDef,
    command: &'static str,
    mode: &'static str,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut App) + 'static,
) {
    let answer = move |yes: bool, _: &mut Window, cx: &mut App| {
        if yes {
            save_mode(def, command, mode, cx);
        }
        then(cx);
    };
    if mode == BYPASS {
        crate::wizard::ask_bypass(window, cx, answer);
    } else if mode == Mode::Full.id() {
        let title = format!("Give {} full access?", def.name);
        let body = "It then runs any tool or command without asking.";
        agree(window, cx, title, body, Mode::Full.label(), "Cancel", answer);
    } else {
        save_mode(def, command, mode, cx);
    }
}

/// An account's faint second line: who is signed in, and on which plan: what its login says, else
/// what the agent does (`said`). An API key the switch at a limit passes over (`left_out`) says why.
fn who(status: &AccountStatus, said: Option<&String>, left_out: bool) -> String {
    match status {
        AccountStatus::ApiKey { here: true, .. } if left_out => {
            "API key \u{b7} not used at a limit, it costs money".to_owned()
        }
        AccountStatus::ApiKey { here: true, .. } => "API key".to_owned(),
        AccountStatus::ApiKey { .. } => "No key on this device".to_owned(),
        AccountStatus::Login { signed_in: false, .. } => "Not signed in".to_owned(),
        AccountStatus::Login { email, plan, .. } => {
            let who = email.as_deref().unwrap_or("Signed in");
            plan.as_ref()
                .or(said)
                .map_or_else(|| who.to_owned(), |plan| format!("{who} \u{b7} {plan}"))
        }
    }
}

/// The Codex folder of its own login and of each of `accounts`, with the account's key. One whose id is no
/// folder's name has none.
fn codex_homes(accounts: &[Value], home: &Path, system: &Path) -> Vec<(String, PathBuf)> {
    let folder = |account: Option<&Value>| {
        let key = account_key("codex", account.map(|account| text(account, "id")));
        Some((key, codex::home_of(account, home, system)?))
    };
    std::iter::once(None).chain(accounts.iter().map(Some)).filter_map(folder).collect()
}

/// What a signed-in account of `agent` without any reading says where there can be none: on a Mac
/// (`mac`) Claude Code keeps its login in the Keychain, and the reading is asked with the login.
fn no_reading(agent: &AgentDef, mac: bool) -> Option<UsageLine> {
    let tip = "Claude Code keeps its login in the Keychain on macOS, which Trunkr does not read";
    (mac && agent.home == Some(Home::Claude)).then(|| UsageLine {
        text: "No plan usage".into(),
        full: false,
        tip: tip.into(),
        resets: None,
    })
}

/// What an account's row says of its plan at `now`: when it has room again, else what it has used,
/// else that this is still being asked (`reading`).
fn room_line(
    usage: Option<UsageLine>,
    reading: bool,
    full: Option<&Mark>,
    now: u64,
) -> Option<UsageLine> {
    let say = |text: String, tip: String| UsageLine { text, full: false, tip, resets: None };
    let Some(mark) = full else {
        let asked = "Codex is asked what its plan has left";
        return usage.or_else(|| reading.then(|| say("Reading\u{2026}".into(), asked.into())));
    };
    let until = mark.until_label(now);
    let mut tip = vec![match &until {
        Some(_) => "Its plan is used up until then".to_owned(),
        None => "Its plan is used up. Reset time unknown".to_owned(),
    }];
    let (used, resets) = usage.map(|usage| (usage.tip, usage.resets)).unzip();
    tip.extend(used);
    let text = until.map_or("Full".to_owned(), |until| format!("Full {until}"));
    Some(UsageLine { full: true, resets: resets.flatten(), ..say(text, tip.join("\n")) })
}

/// What the question about removing an account says: what becomes of the panes `open` on it, and of
/// a login and its chats (`folder`); without one it is an API key, which goes. `keychain`: macOS
/// has the login there, where it stays.
fn what_goes(open: bool, folder: Option<&str>, keychain: bool) -> String {
    let (panes, what) = match folder {
        None => ("Open panes keep it until they close.\n", "Its key is deleted.".to_owned()),
        Some(folder) if keychain => (
            "Open panes keep it until they close.\n",
            format!("Its login stays in the Keychain, your chats stay in {folder}."),
        ),
        Some(folder) => (
            "Open panes may be signed out.\n",
            format!("Its login here is deleted, your chats stay in {folder}."),
        ),
    };
    format!("{}{what}", if open { panes } else { "" })
}

/// What Copy plugins says when it is done.
fn copied(result: &std::io::Result<CopyResult>, name: &str) -> String {
    match result {
        Err(e) => format!("Could not copy plugins: {e}"),
        Ok(CopyResult { copied: 0, skipped: 0 }) => "No plugins found to copy".into(),
        Ok(CopyResult { copied: 0, .. }) => "It has all of them already".into(),
        Ok(CopyResult { copied, .. }) => {
            let what = if *copied == 1 { "plugin" } else { "plugins" };
            format!("Copied {copied} {what} into \u{201c}{name}\u{201d}")
        }
    }
}

/// An account as its row and its menu know it.
#[derive(Clone)]
struct Account {
    def: &'static AgentDef,
    /// `None`: its own login.
    id: Option<String>,
    name: String,
    login: bool,
    /// A login nobody signed in to yet.
    signed_out: bool,
    /// It takes over when another account is full.
    used: bool,
    /// The first and the last of its agent's accounts.
    ends: (bool, bool),
}

/// What a row of an account's menu does.
type Act = fn(&mut AgentsPage, &Account, &mut Window, &mut Context<AgentsPage>);

/// An account's ⋯. The agent's own login has only the first row: its login, folder and place are the agent's own.
fn account_menu(page: &WeakEntity<AgentsPage>, account: &Account) -> Vec<MenuItem> {
    let on = |act: Act| {
        let (page, account) = (page.clone(), account.clone());
        move |window: &mut Window, cx: &mut App| {
            let _ = page.update(cx, |page, cx| act(page, &account, window, cx));
        }
    };
    let used = MenuItem::item("Use when another is full", on(AgentsPage::toggle_used));
    let used = used.icon(icons::TURN).current(account.used);
    let used = if account.login { used } else { used.tip("Costs money for every token") };
    let mut items = vec![used];
    if account.id.is_none() {
        return items;
    }
    // Nothing to sort with one account.
    let (first, last) = account.ends;
    if !(first && last) {
        let up =
            MenuItem::item("Move up", on(|_, a, _, cx| move_account(a, true, cx))).icon(icons::UP);
        let down = MenuItem::item("Move down", on(|_, a, _, cx| move_account(a, false, cx)))
            .icon(icons::DOWN);
        items.push(if first { up.disabled() } else { up });
        items.push(if last { down.disabled() } else { down });
    }
    if account.login {
        // The row has a button for the first time.
        if !account.signed_out {
            items.push(
                MenuItem::item(
                    "Sign in again",
                    on(|page, a, _, cx| page.sign_in(a.def, a.id.clone(), a.name.clone(), cx)),
                )
                .icon(icons::SIGN_IN),
            );
        }
        let folder = MenuItem::item("Open its folder", on(AgentsPage::open_folder));
        items.push(folder.icon(icons::FOLDER));
        if account.def.home == Some(Home::Claude) {
            let copy = MenuItem::item("Copy plugins\u{2026}", on(AgentsPage::copy_plugins));
            items.push(copy.icon(icons::PIECE).tip("Those Claude Code has outside Trunkr"));
        }
    }
    items.push(MenuItem::Separator);
    items.push(MenuItem::item("Remove\u{2026}", on(AgentsPage::remove)).icon(icons::TRASH));
    items
}

fn move_account(account: &Account, up: bool, cx: &mut App) {
    if let Some(id) = &account.id {
        crate::config::update(cx, |config| moved(config, account.def.id, id, up));
    }
}

/// A select, and what listens to it.
struct Pick {
    select: Entity<Select>,
    _changed: Subscription,
}

impl Pick {
    fn shown(&self) -> Div {
        div().w(px(220.0)).child(self.select.clone())
    }
}

/// An agent installed here.
struct Installed {
    def: &'static AgentDef,
    /// What starts it.
    command: &'static str,
    /// Its permissions; `None` for one without modes.
    mode: Option<Pick>,
    /// The account of new panes; `None` for one without accounts.
    account: Option<Pick>,
}

/// What the selects are made from: another one makes them anew.
#[derive(PartialEq)]
struct Source {
    found: Vec<(&'static str, &'static str)>,
    accounts: [Option<Value>; 2],
    settings: [Option<Value>; 5],
    /// Which accounts "Automatic" is by now.
    automatic: [Option<String>; 2],
}

impl Source {
    fn now(cx: &App) -> Self {
        let list = |key: &str| config_of(cx).and_then(|config| config.get(key)).cloned();
        let set = |key: &str| setting_value(cx, key).cloned();
        Source {
            found: found(cx).iter().map(|(def, command)| (def.id, *command)).collect(),
            accounts: ["claudeAccounts", "agentAccounts"].map(list),
            settings: [
                "defaultAgent",
                "agentModes",
                "defaultClaudeAccountId",
                "defaultAccounts",
                AUTO,
            ]
            .map(set),
            automatic: READABLE.map(|agent| roomiest(agent.name(), cx)),
        }
    }
}

/// The page, only while it shows.
pub(super) struct AgentsPage {
    panel: WeakEntity<SettingsPanel>,
    /// What the selects were made from; `None` makes them at the next frame.
    from: Option<Source>,
    default_agent: Option<Pick>,
    /// In the catalog's order.
    installed: Vec<Installed>,
    /// Who is signed in, by [`account_key`]; empty until the first look.
    pub(super) statuses: Vec<AccountStatus>,
    /// Whether the agents that are not installed are listed, as the user left it; `None`: only
    /// while a look has found none at all.
    missing_open: Option<bool>,
    /// When "Check again" was pressed (`trunkr_ui::mono_ms`).
    asked_at: u64,
    /// What went wrong with one of Claude Code's accounts.
    problem: Problem,
    /// Looks at the logins; gone with the page.
    _look: Option<Task<()>>,
    _tick: Task<()>,
    _changed: [Subscription; 4],
}

impl AgentsPage {
    pub(super) fn new(panel: WeakEntity<SettingsPanel>, cx: &mut Context<Self>) -> Self {
        crate::agents::look_if_old(cx);
        AgentsPage {
            panel,
            from: None,
            default_agent: None,
            installed: Vec::new(),
            statuses: Vec::new(),
            missing_open: None,
            asked_at: 0,
            problem: Problem::default(),
            _look: None,
            _tick: cx.spawn(async move |page, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    let again = |page: &mut Self, cx: &mut Context<Self>| {
                        page.look_at_versions(cx);
                        cx.notify();
                    };
                    if page.update(cx, again).is_err() {
                        return;
                    }
                }
            }),
            // The selects follow at the next frame, a sync's change too.
            _changed: [
                cx.observe_global::<AppConfig>(|_, cx| cx.notify()),
                cx.observe_global::<Agents>(|_, cx| cx.notify()),
                cx.observe_global::<Plans>(|_, cx| cx.notify()),
                programs::observe(cx, |_, cx| cx.notify()),
            ],
        }
    }

    /// `select`, whose picks go to `on`.
    fn listen(
        select: Entity<Select>,
        window: &mut Window,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> Pick {
        let _changed = cx.subscribe_in(
            &select,
            window,
            move |page, _, SelectEvent::Changed(i), window, cx| {
                on(page, *i, window, cx);
                // The user's own pick: the select stays, and the keys with it.
                page.from = Some(Source::now(cx));
            },
        );
        Pick { select, _changed }
    }

    /// Which versions are here by now, and the newest there are.
    fn look_at_versions(&self, cx: &mut Context<Self>) {
        for agent in &self.installed {
            programs::look(agent.def.id, |_, _| {}, cx);
            programs::ask_newest(agent.def.id, cx);
        }
    }

    /// Which version of `agent` is installed, the way to a newer one, and how many panes run one from
    /// before, with a button for those at rest.
    fn version_row(
        &self,
        id: &'static str,
        agent: &Installed,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let def = agent.def;
        let newer = programs::newer(def.id, cx);
        let here = programs::installed(def.id, cx);
        let says = match here {
            Some(here) if newer.is_none() && programs::newest_known(def.id, cx) => {
                format!("{here} \u{b7} up to date")
            }
            Some(here) => here.to_string(),
            None if programs::looks(def.id, cx) => "Reading\u{2026}".to_owned(),
            None => "Unknown".to_owned(),
        };
        let ws = self.panel.upgrade().and_then(|panel| panel.read(cx).workspace.upgrade());
        let (older, idle) = ws.map_or((0, 0), |ws| {
            let ws = ws.read(cx);
            (ws.older_agents(def.id, cx).len(), ws.older_at_rest(def.id, cx).len())
        });
        let restart = (idle > 0).then(|| {
            let button =
                Button::new(SharedString::from(format!("{id}-restart")), restart_label(idle))
                    .size(Size::Compact)
                    .on_press(cx.listener(move |page, _: &Pressed, window, cx| {
                        page.restart_older(def, window, cx)
                    }));
            let tip = "They go on with their conversations. Working ones are left alone.";
            Tip::new(SharedString::from(format!("{id}-restart-tip")), tip, button).flex_none()
        });
        let update = newer.zip(maker(def.id)).map(|(newer, maker)| {
            let line = maker.update_line(agent.command);
            let tip = format!("Runs \u{201c}{line}\u{201d} in a new tab");
            let button = Button::new(
                SharedString::from(format!("{id}-update")),
                format!("Update to {newer}"),
            )
            .size(Size::Compact)
            .on_press(cx.listener(move |page, _: &Pressed, _, cx| {
                let event = SettingsEvent::Update(def, line.clone());
                let _ = page.panel.update(cx, |panel, cx| panel.leave(event, cx));
            }));
            Tip::new(SharedString::from(format!("{id}-update-tip")), tip, button).flex_none()
        });
        let ends = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .child(value(says, t).whitespace_nowrap())
            .children(restart)
            .children(update);
        irow_with(id, (older > 0).then(|| older_line(older)), ends, t)
    }

    /// Restarts the panes at rest that run an older `def`.
    fn restart_older(&mut self, def: &AgentDef, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.panel.upgrade().and_then(|panel| panel.read(cx).workspace.upgrade());
        if let Some(ws) = ws {
            ws.update(cx, |ws, cx| ws.restart_older(def.id, window, cx));
        }
        cx.notify();
    }

    /// The selects as the config and the installed agents have them now, and a fresh look at the
    /// logins.
    fn make(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = found(cx).to_vec();
        self.default_agent = (!found.is_empty()).then(|| {
            let ids: Vec<&str> = found.iter().map(|(def, _)| def.id).collect();
            let names = found.iter().map(|(def, _)| def.name.into()).collect();
            let now = crate::agents::default_agent(cx).map(|def| def.id);
            let at = ids.iter().position(|id| now == Some(*id)).unwrap_or(0);
            let leads = found.iter().map(|(def, _)| icons::agent_entry(def.id)).collect();
            let select = cx.new(|cx| Select::new(Size::Compact, names, at, cx).with_leads(leads));
            Self::listen(select, window, cx, move |_, i, _, cx| {
                if let Some(id) = ids.get(i) {
                    set_setting(cx, "defaultAgent", json!(id));
                }
            })
        });
        self.installed = found
            .into_iter()
            .map(|(def, command)| Installed {
                def,
                command,
                mode: Self::mode_pick(def, command, window, cx),
                account: def.home.map(|_| Self::account_pick(def, window, cx)),
            })
            .collect();
        self.from = Some(Source::now(cx));
        self.look_at_versions(cx);
        self.look_at_logins(cx);
    }

    fn mode_pick(
        def: &'static AgentDef,
        command: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Pick> {
        let modes = modes_of(def);
        if modes.is_empty() {
            return None;
        }
        let at = mode_at(def, &modes, cx);
        let labels = modes.iter().map(|(_, label)| (*label).into()).collect();
        let lines = mode_lines(def, &modes);
        let select = cx.new(|cx| Select::new(Size::Compact, labels, at, cx).with_lines(lines));
        Some(Self::listen(select, window, cx, move |page, i, window, cx| {
            if let Some((mode, _)) = modes.get(i) {
                page.pick_mode(def, command, mode, window, cx);
            }
        }))
    }

    /// Mode `mode` for `def`: one in which it asks for nothing any more only after a yes.
    fn pick_mode(
        &mut self,
        def: &'static AgentDef,
        command: &'static str,
        mode: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = cx.weak_entity();
        choose_mode(def, command, mode, window, cx, move |cx| {
            // After a no the select has to go back, too.
            let _ = page.update(cx, |page, cx| {
                page.from = None;
                cx.notify();
            });
        });
    }

    /// The account of `def`'s new panes: its own login, then the user's. Where the plans can be read,
    /// "Automatic" stands in front, with the account it is by now.
    fn account_pick(def: &'static AgentDef, window: &mut Window, cx: &mut Context<Self>) -> Pick {
        let list = accounts(def.id, cx);
        let now = config_of(cx).and_then(|config| default_of(config, def.id));
        let ids: Vec<String> = list.iter().map(|a| text(a, "id").to_owned()).collect();
        let at = ids.iter().position(|id| now.as_ref() == Some(id)).map_or(0, |i| i + 1);
        let names = list.iter().map(|a| SharedString::from(text(a, "name").to_owned()));
        let mut names: Vec<SharedString> = std::iter::once(OWN_LOGIN.into()).chain(names).collect();
        let readable = READABLE.iter().any(|agent| agent.name() == def.id) && !ids.is_empty();
        let automatic = readable && is_automatic(def.id, cx);
        let first = usize::from(readable);
        let mut ends = vec![None; names.len()];
        if readable {
            let now = roomiest(def.id, cx);
            let now = now.map(|key| ids.iter().position(|id| *id == key).map_or(0, |i| i + 1));
            ends.insert(0, now.filter(|_| automatic).map(|i| names[i].clone()));
            names.insert(0, AUTOMATIC.into());
        }
        let at = if automatic { 0 } else { at + first };
        let select = cx.new(|cx| Select::new(Size::Compact, names, at, cx).with_ends(ends));
        Self::listen(select, window, cx, move |_, i, _, cx| {
            let Some(i) = i.checked_sub(first) else {
                return set_entry(cx, AUTO, def.id, Some(json!(true)));
            };
            if automatic || setting_value(cx, AUTO).is_some() {
                set_entry(cx, AUTO, def.id, None);
            }
            // The row's own account, whatever the config lists by now.
            let id = i.checked_sub(1).and_then(|i| ids.get(i));
            set_default(def.id, id.map(String::as_str), cx);
        })
    }

    /// Reads who is signed in, now and then every 2 s for as long as someone is not, and asks Codex
    /// what its accounts have used.
    fn look_at_logins(&mut self, cx: &mut Context<Self>) {
        let Some(home) = trunkr_home() else { return };
        let with_accounts = self.installed.iter().filter(|agent| agent.def.home.is_some());
        let agents: Vec<(&str, Vec<Value>)> =
            with_accounts.map(|agent| (agent.def.id, accounts(agent.def.id, cx))).collect();
        let system = crate::agents::system_homes();
        let codex_homes = codex_homes(&accounts("codex", cx), &home, &system.codex);
        let read = Arc::new(move || {
            let of =
                |(agent, list): &(&str, Vec<Value>)| account_statuses(agent, list, &home, &system);
            agents.iter().flat_map(of).collect::<Vec<_>>()
        });
        self._look = Some(cx.spawn(async move |page, cx| {
            loop {
                let read = read.clone();
                let statuses = cx.background_executor().spawn(async move { read() }).await;
                let waits = statuses.iter().any(AccountStatus::signed_out);
                let shown = page.update(cx, |page, cx| {
                    if page.statuses != statuses {
                        page.statuses = statuses;
                        cx.notify();
                        let here = |key: &String| {
                            let of = page.statuses.iter().find(|status| status.key() == key);
                            matches!(of, Some(AccountStatus::Login { signed_in: true, .. }))
                        };
                        let ask = codex_homes.iter().filter(|(key, _)| here(key)).cloned();
                        ask_codex(ask.collect(), cx);
                    }
                });
                if shown.is_err() || !waits {
                    return;
                }
                cx.background_executor().timer(SIGN_IN_LOOK).await;
            }
        }));
    }

    /// Signs in to account `id` of `def` (`None`: its own login): in the browser, while the page
    /// stays, or in a tab where only its terminal can.
    pub(super) fn sign_in(
        &mut self,
        def: &'static AgentDef,
        account: Option<String>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if trunkr_pulse::sign_in::has(def.id) {
            return self.sign_in_here(def, account, cx);
        }
        let Some(agent) = self.installed.iter().find(|agent| agent.def.id == def.id) else {
            return;
        };
        let Some(line) = sign_in_line(def, agent.command) else { return };
        let event = SettingsEvent::SignIn(SignIn { def, account, name, line });
        let _ = self.panel.update(cx, |panel, cx| panel.leave(event, cx));
    }

    fn sign_in_here(
        &mut self,
        def: &'static AgentDef,
        account: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.problem.clear();
        cx.notify();
        let ws = self.panel.upgrade().and_then(|panel| panel.read(cx).workspace.upgrade());
        let Some(ws) = ws else { return };
        match ws.update(cx, |ws, cx| ws.sign_in_to(def, account, cx)) {
            Ok(Some(of)) => cx
                .observe(&of, |page, of, cx| {
                    match of.read(cx).step() {
                        Step::Done => page.look_at_logins(cx),
                        Step::Failed(why) => page.problem.set(why.clone()),
                        _ => {}
                    }
                    cx.notify();
                })
                .detach(),
            Ok(None) => {}
            Err(why) => self.problem.set(why),
        }
    }

    fn toggle_used(&mut self, account: &Account, _: &mut Window, cx: &mut Context<Self>) {
        let key = account_key(account.def.id, account.id.as_deref());
        set_entry(cx, "failoverAccounts", &key, Some(json!(!account.used)));
    }

    fn open_folder(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let id = account.id.as_deref();
        let dir =
            trunkr_home().zip(id).and_then(|(home, id)| account_dir(&home, account.def.id, id));
        // An account that came with a sync has one only once it ran here.
        match dir.filter(|dir| dir.is_dir()) {
            Some(dir) => cx.open_with_system(&dir),
            None => flash_refused(window, cx, "No folder on this device yet"),
        }
    }

    fn remove(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = account.id.clone() else { return };
        let title = format!("Remove account \u{201c}{}\u{201d}?", account.name);
        let agent = account.def.id;
        let ws = self.panel.upgrade().and_then(|panel| panel.read(cx).workspace.upgrade());
        let open = ws.is_some_and(|ws| ws.read(cx).open_on(agent, &id));
        let home = trunkr_home().filter(|_| account.login);
        let folder = home.as_ref().and_then(|home| account_dir(home, agent, &id));
        let folder = folder.map(|dir| shown_folder(&dir.to_string_lossy()));
        let keychain = cfg!(target_os = "macos") && account.def.home == Some(Home::Claude);
        let body = what_goes(open, folder.as_deref(), keychain);
        self.problem.clear();
        cx.notify();
        let page = cx.weak_entity();
        confirm(window, cx, title, body, "Remove account", "Cancel", move |remove, _, cx| {
            if !remove {
                return;
            }
            crate::config::update(cx, |config| without_account(config, agent, &id));
            if let Some(sign_in) = crate::agent_sign_in::under_way(agent, Some(&id), cx) {
                sign_in.update(cx, |sign_in, cx| sign_in.cancel(cx));
            }
            let Some(home) = home else { return };
            let gone = cx.background_executor().spawn(async move {
                forget_login(&home, agent, &id, &crate::agents::system_homes())
            });
            cx.spawn(async move |cx| {
                let Err(e) = gone.await else { return };
                log::warn!("a removed account's login is still there: {e}");
                let _ = page.update(cx, |page, cx| {
                    page.problem.set(format!("Its login could not be deleted: {e}"));
                    cx.notify();
                });
            })
            .detach();
        });
    }

    /// Asked first, as it writes into the account's folder, then done off the UI thread.
    fn copy_plugins(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = account.id.clone() else { return };
        let (agent, name) = (account.def.id, account.name.clone());
        let mut opts = DialogOptions::new(
            format!("Copy plugins into \u{201c}{name}\u{201d}?"),
            vec![
                Choice::new("Cancel", ChoiceKind::Normal, false),
                Choice::new("Copy plugins", ChoiceKind::Primary, true),
            ],
        );
        opts.body = Some(
            "Copies the plugins Claude Code has outside Trunkr into this account. Those it has \
             stay. Agents you start from then on use them."
                .into(),
        );
        self.problem.clear();
        cx.notify();
        let page = cx.weak_entity();
        open_dialog(window, cx, opts, move |ok, window, cx| {
            if !ok {
                return;
            }
            let target = trunkr_home().and_then(|home| account_dir(&home, agent, &id));
            let dirs = crate::pulse::claude_dir().zip(target);
            let copy = cx.background_executor().spawn(async move {
                let (source, target) = dirs.ok_or_else(|| std::io::Error::other("no folder"))?;
                trunkr_pulse::plugins_copy::copy_system_plugins_into(&source, &target)
            });
            window
                .spawn(cx, async move |cx| {
                    let result = copy.await;
                    let _ = cx.update(|window, cx| {
                        let said = copied(&result, &name);
                        if result.is_ok() {
                            return flash(window, cx, said);
                        }
                        let _ = page.update(cx, |page, cx| {
                            page.problem.set(said);
                            cx.notify();
                        });
                    });
                })
                .detach();
        });
    }

    /// "Switch at a limit". That an agent stopped is read off its status: with agent status off
    /// nobody notices.
    fn failover_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-failover");
        let status = setting_value(cx, "pulse").is_some_and(|pulse| pulse["enabled"] == true);
        let tip = if status { r.tip } else { Some("Needs agent status") };
        let ws = self.panel.upgrade().map(|panel| panel.read(cx).workspace.clone());
        let desc = ws.and_then(|ws| hook_fails(&ws, cx)).or(r.desc);
        check(r.id, setting(cx, FAILOVER, true), r.label, desc, tip, |on, _, cx| {
            set_setting(cx, FAILOVER, json!(on))
        })
        .disabled(!status)
        .into_any_element()
    }

    /// "Continue after a limit": the same as "Always" on the line under a pane that waits.
    fn continue_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-continue");
        let status = setting_value(cx, "pulse").is_some_and(|pulse| pulse["enabled"] == true);
        let tip = if status { r.tip } else { Some("Needs agent status") };
        check(r.id, setting(cx, ALWAYS, false), r.label, r.desc, tip, |on, _, cx| {
            set_setting(cx, ALWAYS, json!(on))
        })
        .disabled(!status)
        .into_any_element()
    }

    /// Whether the computer stays awake while agents work.
    fn awake_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-awake");
        let status = setting_value(cx, "pulse").is_some_and(|pulse| pulse["enabled"] == true);
        let tip = if status { r.tip } else { Some("Needs agent status") };
        check(r.id, setting(cx, awake::KEY, true), r.label, r.desc, tip, |on, _, cx| {
            set_setting(cx, awake::KEY, json!(on))
        })
        .disabled(!status)
        .into_any_element()
    }

    /// Whether an agent opens as a chat or in a terminal; a pane's own menu switches it there.
    fn chat_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-agent-chat");
        check(r.id, setting(cx, AGENT_CHAT, false), r.label, r.desc, r.tip, |on, _, cx| {
            set_setting(cx, AGENT_CHAT, json!(on))
        })
        .into_any_element()
    }

    /// Whether a click on a file in a chat asks where it goes; off, it opens in this app. Where a
    /// page opens is Terminal's "Links open in".
    fn links_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-chat-links");
        let kept = crate::config::setting_value(cx, CHAT_LINKS);
        let asks = kept.is_none_or(|kept| kept.get("file").is_none());
        check(r.id, asks, r.label, r.desc, r.tip, |on, _, cx| {
            let kept = crate::config::setting_value(cx, CHAT_LINKS).and_then(Value::as_object);
            let mut kept = kept.cloned().unwrap_or_default();
            match on {
                true => drop(kept.shift_remove("file")),
                false => drop(kept.insert("file".into(), "here".into())),
            }
            set_setting(cx, CHAT_LINKS, kept.into())
        })
        .into_any_element()
    }

    /// Whether agents write pages into their answers at all, and beside their terminals.
    fn pages_row(&self, cx: &App) -> AnyElement {
        let r = row_of("set-chat-pages");
        check(r.id, are_on(cx), r.label, r.desc, r.tip, |on, _, cx| {
            set_setting(cx, SWITCH, json!(on))
        })
        .into_any_element()
    }

    /// An agent with accounts: how much it may do, which account new panes use, and the accounts.
    fn section(&self, agent: &Installed, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let def = agent.def;
        let [version, permissions, new_panes, add] = rows_of(def.id)?;
        // How it starts, then who it can be.
        let mut general: Vec<AnyElement> = Vec::new();
        if def.home == Some(Home::Claude) {
            let close = cx.listener(|page, _: &Pressed, _, cx| {
                page.problem.clear();
                cx.notify();
            });
            let problem = self.problem.row("set-agents-problem", t, close);
            general.extend(problem.map(IntoElement::into_any_element));
        }
        general.push(self.version_row(version, agent, t, cx));
        general.extend(agent.mode.as_ref().map(|pick| irow(permissions, pick.shown(), t)));
        general.extend(agent.account.as_ref().map(|pick| irow(new_panes, pick.shown(), t)));
        let list = accounts(def.id, cx);
        let mut rows = vec![self.account_row(def, None, (true, true), t, cx)];
        for (i, account) in list.iter().enumerate() {
            let ends = (i == 0, i + 1 == list.len());
            rows.push(self.account_row(def, Some(account), ends, t, cx));
        }
        let page = cx.weak_entity();
        rows.push(add_row(add, t, move |window, cx| {
            super::add_account::ask(page.clone(), def, window, cx);
        }));
        let title = div().flex().items_center().gap(px(tokens::SPACE_SM));
        let title =
            title.child(agent_mark(def.id, tokens::ICON, agent_colour(def.id, t))).child(def.name);
        Some(div().child(heading(title, false, t)).child(cards(vec![general, rows], t)))
    }

    /// One account: its name over who is signed in, what its plan has left, Sign in while nobody
    /// is, and its menu.
    fn account_row(
        &self,
        def: &'static AgentDef,
        entry: Option<&Value>,
        ends: (bool, bool),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = entry.map(|a| text(a, "id").to_owned());
        let key = account_key(def.id, id.as_deref());
        let status = self.statuses.iter().find(|status| status.key() == key);
        let account = Account {
            def,
            id,
            name: entry.map_or(OWN_LOGIN, |a| text(a, "name")).to_owned(),
            login: entry.is_none_or(|a| text(a, "kind") != "api-key"),
            signed_out: status.is_some_and(AccountStatus::signed_out),
            used: config_of(cx).is_none_or(|config| used_when_full(config, def.id, entry)),
            ends,
        };
        let n = hash(&key);
        let name = cut_text(("set-account-name", n), account.name.clone())
            .text_size(px(tokens::UI_FONT_MD))
            .text_color(hsla(t.text));
        // Its own name: a tip says which login that is.
        let name = match entry {
            Some(_) => name.into_any_element(),
            None => {
                let which = own_login::which(def.name);
                let name = Tip::new(("set-account-own", n), which, name);
                div().flex().child(name).into_any_element()
            }
        };
        let (said, reading) = codex_used(&key, cx);
        let plan = said.and_then(|said| said.plan.as_ref());
        let left_out = !account.used && setting(cx, FAILOVER, true);
        let line = match crate::agent_sign_in::under_way(def.id, account.id.as_deref(), cx) {
            Some(_) => "Finish in your browser".into(),
            None => status.map(|status| who(status, plan, left_out)).unwrap_or_default(),
        };
        let line = cut_text(("set-account-who", n), line)
            .min_h(px(tokens::UI_FONT_SM * tokens::LINE_HEIGHT))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim));
        let now = trunkr_core::clock::epoch_now_ms();
        let usage = match status {
            Some(AccountStatus::Login { signed_in: true, usage, .. }) => {
                let usage = usage.as_ref().or(said.and_then(|said| said.usage.as_ref()));
                let usage = usage.and_then(|usage| usage_line(usage, now as f64));
                let usage = usage.or_else(|| no_reading(def, cfg!(target_os = "macos")));
                room_line(usage, reading, full(&key, cx).as_ref(), now)
            }
            _ => None,
        };
        let usage = usage.map(|usage| {
            let limits = div()
                .debug_selector(|| "set-account-usage".into())
                .whitespace_nowrap()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(if usage.full { t.warning } else { t.text_dim }))
                .child(usage.text);
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(Tip::new(("set-account-usage", n), usage.tip, limits))
                .children(usage.resets.map(|resets| resets_link(n, resets, t)))
        });
        let under_way = crate::agent_sign_in::under_way(def.id, account.id.as_deref(), cx);
        let waits = under_way.is_some();
        let ends = under_way.map(|of| {
            let again = of.downgrade();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .child(
                    Button::new(("set-account-page", n), "Open the page again")
                        .variant(ButtonVariant::Text)
                        .size(Size::Compact)
                        .on_press(move |_, _, cx| {
                            let _ = again.update(cx, |of, cx| of.open_page(cx));
                        }),
                )
                .child(
                    Button::new(("set-account-cancel", n), "Cancel")
                        .size(Size::Compact)
                        .on_press(move |_, _, cx| of.update(cx, |of, cx| of.cancel(cx))),
                )
        });
        let sign_in = (account.signed_out && !waits).then(|| {
            let account = account.clone();
            let button = Button::new(("set-account-signin", n), "Sign in")
                .size(Size::Compact)
                .on_press(cx.listener(move |page, _: &Pressed, _, cx| {
                    page.sign_in(def, account.id.clone(), account.name.clone(), cx)
                }));
            let tip = super::add_account::how_it_signs_in(def);
            Tip::new(("set-account-signin-tip", n), tip, button).flex_none()
        });
        let page = cx.weak_entity();
        let more = more(("set-account-more", n), move |_| account_menu(&page, &account));
        row_box()
            .gap(px(tokens::SPACE_MD))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(name)
                    .child(line),
            )
            .children(usage)
            .children(ends)
            .children(sign_in)
            .child(more)
            .into_any_element()
    }

    /// An agent's mark and name on a row of its own; one that is not `here` is dimmed.
    fn agent_line(def: &AgentDef, here: bool, t: &ChromeTheme) -> Div {
        let colour = if here { t.text } else { t.text_dim };
        let mark = if here { agent_colour(def.id, t) } else { t.text_dim };
        row_box()
            .when(!here, |d| d.min_h(px(40.0)).py(px(tokens::SPACE_XS)))
            .gap(px(tokens::SPACE_MD))
            .child(agent_mark(def.id, tokens::ICON, mark))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(colour))
                    .child(def.name),
            )
    }

    /// Whether the agents that are not installed are listed.
    fn lists_missing(&self, cx: &App) -> bool {
        let looked = || cx.try_global::<Agents>().is_some_and(|agents| agents.looked_at.is_some());
        self.missing_open.unwrap_or_else(|| self.installed.is_empty() && looked())
    }

    /// The agents without accounts that are here, each with its permissions; then the ones that are
    /// not, folded, each with the command that would start it, those with an install page first.
    fn others(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let here = self.installed.iter().filter(|agent| agent.def.home.is_none());
        let mut rows: Vec<AnyElement> = here
            .map(|agent| {
                let mode = match &agent.mode {
                    Some(mode) => mode.shown().into_any_element(),
                    None => value("Asks by its own rules", t).w(px(220.0)).into_any_element(),
                };
                // What the select beside it is of, as in the sections above.
                let what = agent.mode.is_some().then(|| value("Permissions", t).flex_none());
                Self::agent_line(agent.def, true, t).children(what).child(mode).into_any_element()
            })
            .collect();
        let is_here = |def: &AgentDef| self.installed.iter().any(|agent| agent.def.id == def.id);
        let mut missing: Vec<&AgentDef> = AGENTS.iter().filter(|def| !is_here(def)).collect();
        missing.sort_by_key(|def| install_page(def.id).is_none());
        let open = self.lists_missing(cx);
        if !missing.is_empty() {
            let label = div()
                .text_size(px(tokens::UI_FONT_MD))
                .text_color(hsla(t.text))
                .child("Not installed");
            let press = cx.listener(move |page, _: &(), _, cx| {
                page.missing_open = Some(!open);
                cx.notify();
            });
            let count = value(missing.len().to_string(), t);
            let press = move |window: &mut Window, cx: &mut App| press(&(), window, cx);
            let fold = fold_box("set-agents-missing", label, count, open, t, press);
            rows.push(fold.into_any_element());
        }
        if open {
            let how = "Install one and it appears above by itself. Trunkr looks for the program \
                       named on the right.";
            rows.push(note_row(how, t));
            rows.extend(missing.into_iter().map(|def| {
                let command = value(def.commands[0], t).font_family(trunkr_ui::mono_font());
                let install = install_page(def.id).map(|page| install_link(def, page, t));
                Self::agent_line(def, false, t).children(install).child(command).into_any_element()
            }));
        }
        // From the press until a look that began then has ended.
        let looked_at = cx.try_global::<Agents>().and_then(|agents| agents.looked_at);
        let looks = looked_at.is_none_or(|at| at < self.asked_at);
        let again = Button::new("set-agents-look", row_of("set-agents-look").label)
            .size(Size::Compact)
            .busy(looks)
            .disabled(looks)
            .on_press(cx.listener(|page, _: &Pressed, _, cx| {
                page.asked_at = trunkr_ui::mono_ms();
                crate::agents::look(cx);
                cx.notify();
            }));
        let title = div()
            .flex()
            .items_end()
            .justify_between()
            .child(heading("Other agents", false, t))
            .child(div().pb(px(tokens::SPACE_SM)).child(spot("set-agents-look", again)));
        div().child(title).child(card(rows, t))
    }
}

impl Render for AgentsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.from.as_ref() != Some(&Source::now(cx)) {
            self.make(window, cx);
        }
        let t = *chrome(cx);
        let mut top = Vec::new();
        match &self.default_agent {
            Some(pick) => top.push(irow("set-default-agent", pick.shown(), &t)),
            None => {
                let looked = cx.try_global::<Agents>().is_some_and(|a| a.looked_at.is_some());
                let line = if looked { "No agents found" } else { "Looking for agents\u{2026}" };
                top.push(note_row(line, &t));
            }
        }
        if self.installed.iter().any(|agent| protocol(agent.def).is_some()) {
            top.push(self.chat_row(cx));
            top.push(self.links_row(cx));
            top.push(self.pages_row(cx));
        }
        if self.installed.iter().any(|agent| agent.def.home.is_some()) {
            top.push(self.failover_row(cx));
            top.push(self.continue_row(cx));
        }
        if !self.installed.is_empty() {
            top.push(self.awake_row(cx));
        }
        let sections: Vec<Div> =
            self.installed.iter().filter_map(|agent| self.section(agent, &t, cx)).collect();
        div().child(card(top, &t)).children(sections).child(self.others(&t, cx))
    }
}

/// An account's limit resets at the end of its usage: a click opens Claude's usage page, where the
/// user uses one. The app never uses one itself: that cannot be undone.
fn resets_link(n: usize, resets: CardResets, t: &ChromeTheme) -> Tip {
    let link = trunkr_ui::link(div().id(("set-account-resets", n)), t)
        .debug_selector(|| "set-account-resets".into())
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_SM))
        .child(format!("{} \u{2197}", resets.label));
    let link = pressable(("set-account-resets", n), link, tokens::RADIUS_XS, |_, _, cx| {
        cx.open_url(USAGE_PAGE)
    });
    Tip::new(("set-account-resets-tip", n), resets.tip, link).flex_none()
}

/// The way to the agent's own page about installing it.
pub(in crate::workspace) fn install_link(
    def: &AgentDef,
    page: &'static str,
    t: &ChromeTheme,
) -> Tip {
    let id = SharedString::from(format!("set-agent-install-{}", def.id));
    let selector = id.to_string();
    let link = trunkr_ui::link(div().id(id.clone()), t)
        .debug_selector(move || selector)
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_SM))
        .child("Install \u{2197}");
    let tip = SharedString::from(format!("{id}-tip"));
    let link = pressable(id, link, tokens::RADIUS_XS, move |_, _, cx| cx.open_url(page));
    Tip::new(tip, page, link).flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::onboarding::bare_window;
    use crate::workspace::settings::tests::{agents_page, draw_now};
    use gpui::{VisualTestContext, point};
    use trunkr_core::agents::find;

    fn def(id: &str) -> &'static AgentDef {
        find(id).unwrap()
    }

    /// `at` pressed as the user presses it, in the frame drawn now.
    fn click(at: &'static str, cx: &mut VisualTestContext) {
        draw_now(cx);
        let bounds = cx.debug_bounds(at).unwrap_or_else(|| panic!("{at} is not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        draw_now(cx);
    }

    /// Entry `i` picked in the select `of` finds on the page.
    fn choose(
        page: &Entity<AgentsPage>,
        of: impl Fn(&AgentsPage) -> &Pick,
        i: usize,
        cx: &mut VisualTestContext,
    ) {
        let select = cx.update(|_, cx| of(page.read(cx)).select.clone());
        cx.update(|_, cx| select.update(cx, |_, cx| cx.emit(SelectEvent::Changed(i))));
        cx.run_until_parked();
    }

    #[test]
    fn each_agent_signs_in_its_own_way() {
        let line = |id: &str| sign_in_line(def(id), def(id).commands[0]);
        assert_eq!(line("opencode").as_deref(), Some("opencode auth login"));
        assert!(trunkr_pulse::sign_in::has("claude") && trunkr_pulse::sign_in::has("codex"));
        for id in ["claude", "codex", "gemini"] {
            assert_eq!(line(id), None, "{id} needs no terminal for it");
        }
    }

    /// Only the modes an agent has are offered: Claude Code's own seven, none beside a default.
    #[test]
    fn an_agent_offers_the_modes_it_has() {
        let labels = |id: &str| -> Vec<&str> {
            modes_of(def(id)).into_iter().map(|(_, label)| label).collect()
        };
        assert_eq!(labels("claude").len(), permission_mode::MODES.len());
        assert_eq!(labels("codex"), ["Default", "Auto", "Full access"]);
        assert_eq!(labels("opencode"), ["Default", "Full access"]);
        assert!(labels("goose").is_empty());
        for agent in AGENTS {
            for (id, _) in modes_of(agent).into_iter().filter(|_| agent.home != Some(Home::Claude))
            {
                assert!(id.is_empty() || Mode::parse(id).is_some(), "{} {id}", agent.id);
            }
            assert_eq!(rows_of(agent.id).is_some(), agent.home.is_some(), "{}", agent.id);
        }
    }

    #[test]
    fn an_accounts_line_says_who_is_signed_in_and_on_which_plan() {
        let login = |signed_in, email: Option<&str>, plan: Option<&str>| {
            who(
                &AccountStatus::Login {
                    key: "w".into(),
                    signed_in,
                    email: email.map(Into::into),
                    plan: plan.map(Into::into),
                    usage: None,
                },
                None,
                false,
            )
        };
        let ann = "ann@example.com";
        assert_eq!(login(true, Some(ann), Some("Max")), "ann@example.com \u{b7} Max");
        assert_eq!(login(true, Some(ann), None), ann);
        assert_eq!(login(true, None, None), "Signed in");
        assert_eq!(login(false, Some(ann), None), "Not signed in");
        let key = |here, left| who(&AccountStatus::ApiKey { key: "k".into(), here }, None, left);
        assert_eq!((&*key(true, false), &*key(false, true)), ("API key", "No key on this device"));
        // One the switch at a limit passes over does not do so in silence.
        assert_eq!(key(true, true), "API key \u{b7} not used at a limit, it costs money");
    }

    /// Only Claude Code's accounts on a Mac say that there is no reading: anywhere else one comes.
    #[test]
    fn a_mac_says_why_claudes_plan_usage_is_missing() {
        let said = no_reading(def("claude"), true).expect("the hint");
        assert_eq!(said.text, "No plan usage");
        assert!(said.tip.contains("Keychain") && !said.full);
        assert!(no_reading(def("claude"), false).is_none());
        assert!(no_reading(def("codex"), true).is_none());
    }

    /// The question about removing an account says what goes and what stays, each in one line.
    #[test]
    fn removing_an_account_says_what_goes_and_what_stays() {
        let of = |open, folder, keychain| what_goes(open, folder, keychain);
        assert_eq!(of(false, None, false), "Its key is deleted.");
        assert_eq!(
            of(true, None, false),
            "Open panes keep it until they close.\nIts key is deleted."
        );
        let folder = Some("~/a");
        assert_eq!(of(false, folder, false), "Its login here is deleted, your chats stay in ~/a.");
        assert!(of(true, folder, false).starts_with("Open panes may be signed out.\n"));
        let mac = of(false, folder, true);
        assert_eq!(mac, "Its login stays in the Keychain, your chats stay in ~/a.");
    }

    /// An account's room: when it has some again, else what is used, else that Codex is asked.
    #[test]
    fn a_full_account_says_until_when_in_place_of_its_usage() {
        let now = 1_798_200_000_000;
        let used = || {
            let text = "5 h: 42% used".into();
            Some(UsageLine { text, full: false, tip: "A".into(), resets: None })
        };
        let mark = |guess| Mark { until: now + 3_600_000, set: now, meter: None, guess };
        let line = |usage, reading, full: Option<&Mark>| {
            room_line(usage, reading, full, now).map(|line| (line.text, line.tip))
        };
        assert_eq!(line(None, false, None), None);
        assert_eq!(line(None, true, None).unwrap().0, "Reading\u{2026}");
        assert_eq!(line(used(), true, None).unwrap(), ("5 h: 42% used".into(), "A".into()));
        let until = mark(false).until_label(now).unwrap();
        let (text, tip) = line(used(), false, Some(&mark(false))).unwrap();
        assert_eq!(text, format!("Full {until}"));
        assert_eq!(tip, "Its plan is used up until then\nA");
        let (text, tip) = line(None, false, Some(&mark(true))).unwrap();
        assert_eq!((&*text, &*tip), ("Full", "Its plan is used up. Reset time unknown"));
    }

    #[test]
    fn copy_plugins_says_what_it_did() {
        let done =
            |copied_now, skipped| copied(&Ok(CopyResult { copied: copied_now, skipped }), "Work");
        assert_eq!(done(0, 0), "No plugins found to copy");
        assert_eq!(done(0, 3), "It has all of them already");
        assert_eq!(done(1, 0), "Copied 1 plugin into \u{201c}Work\u{201d}");
        assert_eq!(done(4, 1), "Copied 4 plugins into \u{201c}Work\u{201d}");
        let err = std::io::Error::other("locked");
        assert_eq!(copied(&Err(err), "Work"), "Could not copy plugins: locked");
    }

    /// An account's ⋯ fits its account: the own login has only the switch, an API key no login and
    /// no folder; Remove… comes last. The rows are built, never run.
    #[test]
    fn an_account_menu_fits_its_account() {
        let page = WeakEntity::new_invalid();
        let work = Account {
            def: def("codex"),
            id: Some("a".into()),
            name: "Work".into(),
            login: true,
            signed_out: false,
            used: true,
            ends: (true, false),
        };
        // Each row's label: ✓ on, - greyed out, ! red.
        let rows = |account: Account| -> Vec<String> {
            let item = |item: MenuItem| match item {
                MenuItem::Item { label, current, disabled, danger, .. } => {
                    let on = current == Some(true);
                    let marks = [(on, "✓"), (disabled, "-"), (danger, "!")];
                    let marks = marks.iter().filter(|(on, _)| *on).map(|(_, mark)| *mark);
                    Some(marks.collect::<String>() + &label)
                }
                _ => None,
            };
            account_menu(&page, &account).into_iter().filter_map(item).collect()
        };
        let used = "✓Use when another is full";
        assert_eq!(
            rows(work.clone()),
            [used, "-Move up", "Move down", "Sign in again", "Open its folder", "Remove\u{2026}"]
        );
        let new = Account { signed_out: true, ends: (true, true), ..work.clone() };
        assert_eq!(rows(new), [used, "Open its folder", "Remove\u{2026}"]);
        let claude = Account { def: def("claude"), ends: (false, true), ..work.clone() };
        let plugins = "Copy plugins\u{2026}";
        assert_eq!(
            rows(claude.clone()),
            [
                used,
                "Move up",
                "-Move down",
                "Sign in again",
                "Open its folder",
                plugins,
                "Remove\u{2026}"
            ]
        );
        let key = Account { login: false, used: false, ends: (true, true), ..claude };
        assert_eq!(rows(key), ["Use when another is full", "Remove\u{2026}"]);
        assert_eq!(rows(Account { id: None, ..work }), [used]);
    }

    /// A sync that changes the accounts or the default while the page is open: "New panes use"
    /// lists them as they are now, and a pick saves the account it shows and leaves the select.
    #[gpui::test]
    fn new_panes_use_follows_a_sync(cx: &mut gpui::TestAppContext) {
        fn config(cx: &mut App) -> &mut trunkr_config::repair::Config {
            &mut cx.global_mut::<AppConfig>().0.config
        }
        let (view, cx) = bare_window(cx);
        let work = json!({"id": "w", "name": "Work", "kind": "login"});
        cx.update(|_, cx| config(cx).insert("claudeAccounts".into(), json!([work.clone()])));
        let page = agents_page(&view, &["claude", "codex"], cx);
        let account =
            |page: &AgentsPage| page.installed[0].account.as_ref().unwrap().select.clone();
        let shown = cx.update(|_, cx| account(page.read(cx)));
        cx.update(|_, cx| assert_eq!(shown.read(cx).selected(), 1, "its own login"));
        // A sync: Home comes in before Work, and Work becomes the default.
        cx.update(|_, cx| {
            let home = json!({"id": "h", "name": "Home", "kind": "login"});
            config(cx).insert("claudeAccounts".into(), json!([home, work]));
            let settings = config(cx).get_mut("settings").and_then(Value::as_object_mut).unwrap();
            settings.insert("defaultClaudeAccountId".into(), json!("w"));
        });
        draw_now(cx);
        let shown = cx.update(|_, cx| account(page.read(cx)));
        cx.update(|_, cx| {
            assert_eq!(shown.read(cx).selected(), 3, "Automatic, System, Home, Work")
        });
        // Home, picked where it is listed now.
        choose(&page, |page| page.installed[0].account.as_ref().unwrap(), 2, cx);
        draw_now(cx);
        let saved = cx.update(|_, cx| setting_value(cx, "defaultClaudeAccountId").cloned());
        assert_eq!(saved, Some(json!("h")));
        let now = cx.update(|_, cx| account(page.read(cx)));
        assert_eq!(now.entity_id(), shown.entity_id(), "its own pick rebuilt it");
        // Codex's default is a setting of its own.
        cx.update(|_, cx| {
            let team = json!({"id": "t", "agent": "codex", "name": "Team", "kind": "login"});
            config(cx).insert("agentAccounts".into(), json!([team]));
        });
        draw_now(cx);
        choose(&page, |page| page.installed[1].account.as_ref().unwrap(), 2, cx);
        let of = |agent: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| default_of(config_of(cx).unwrap(), agent))
        };
        assert_eq!(of("codex", cx).as_deref(), Some("t"));
        assert_eq!(of("claude", cx).as_deref(), Some("h"));
        choose(&page, |page| page.installed[1].account.as_ref().unwrap(), 1, cx);
        assert_eq!(of("codex", cx), None, "System again");
    }

    /// Full access is set only after a yes; its line then runs here without another one. A no
    /// leaves the mode, and the select shows it again.
    #[gpui::test]
    fn full_access_asks_first_and_its_line_needs_no_other_yes(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        let page = agents_page(&view, &["codex"], cx);
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let set = setting_value(cx, "agentModes").and_then(|m| m.get("codex")).cloned();
                let shown = page.read(cx).installed[0].mode.as_ref().unwrap().select.read(cx);
                (set, shown.selected(), crate::config::confirmed_here(cx).to_vec())
            })
        };
        let pick = |i, cx: &mut VisualTestContext| {
            choose(&page, |page| page.installed[0].mode.as_ref().unwrap(), i, cx)
        };
        pick(2, cx);
        assert_eq!(state(cx).0, None, "set before the answer");
        click("button:dialog-choice-0", cx);
        assert_eq!(state(cx), (None, 0, vec![]), "Cancel changed something");
        pick(2, cx);
        click("button:dialog-choice-1", cx);
        let full = start_line_as_set(def("codex"), "codex", Some("full"));
        assert_eq!(state(cx), (Some(json!("full")), 2, vec![full.clone()]));
        // Auto asks for nothing, and Default is no setting at all.
        pick(1, cx);
        let auto = start_line_as_set(def("codex"), "codex", Some("auto"));
        let (set, _, confirmed) = state(cx);
        assert_eq!((set, confirmed), (Some(json!("auto")), vec![full, auto]));
        pick(0, cx);
        assert_eq!(state(cx).0, None);
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0));
    }

    /// An account's row shows the limit resets it can use, and a click on them opens Claude's
    /// usage page (the app never uses one); without any it shows nothing of them.
    #[gpui::test]
    fn a_limit_reset_on_an_account_opens_claudes_usage_page(cx: &mut gpui::TestAppContext) {
        use trunkr_pulse::accounts::{Limit, Reset, Usage};
        let (view, cx) = bare_window(cx);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let work = json!([{"id": "w", "name": "Work", "kind": "login"}]);
                c.insert("claudeAccounts".into(), work);
                c
            })
        });
        let page = agents_page(&view, &["claude"], cx);
        // The row as a current reading with `resets` draws it: where its resets are, if shown.
        let shown = |resets: Vec<Reset>, cx: &mut VisualTestContext| {
            let five = Limit { key: "five_hour".into(), pct: 10, resets_at: None };
            let at = trunkr_core::clock::epoch_now_ms() as f64;
            let usage = Some(Usage { at, limits: vec![five], resets });
            let (key, email, plan) = ("w".into(), None, None);
            let status = AccountStatus::Login { key, signed_in: true, email, plan, usage };
            page.update(cx, |page, cx| {
                page.statuses = vec![status];
                cx.notify();
            });
            draw_now(cx);
            cx.debug_bounds("set-account-resets")
        };
        assert_eq!(shown(vec![], cx), None, "no reset: nothing about resets");
        let ended = Reset { left: 1, ends_at: Some("2020-01-01T00:00:00Z".into()) };
        assert_eq!(shown(vec![ended], cx), None, "one that ended is none");
        let at =
            shown(vec![Reset { left: 2, ends_at: None }], cx).expect("the row shows its resets");
        assert_eq!(cx.opened_url(), None);
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw_now(cx);
        assert_eq!(cx.opened_url().as_deref(), Some(USAGE_PAGE));
    }

    /// A Codex account's row while Codex is asked about it, once it answered, and once a pane met
    /// its limit; with agent status off nobody would notice that.
    #[gpui::test]
    fn a_codex_accounts_row_says_what_its_plan_has_left(cx: &mut gpui::TestAppContext) {
        use trunkr_pulse::accounts::{Limit, Usage};
        use trunkr_pulse::codex::plan::Used;
        use trunkr_pulse::limits::Hit;
        let (view, cx) = bare_window(cx);
        let page = agents_page(&view, &["codex"], cx);
        let key = "codex:system";
        page.update(cx, |page, _| {
            let login = AccountStatus::Login {
                key: key.into(),
                signed_in: true,
                email: None,
                plan: None,
                usage: None,
            };
            page.statuses = vec![login];
        });
        let wide = |cx: &mut VisualTestContext| {
            draw_now(cx);
            cx.debug_bounds("set-account-usage").map(|at| f32::from(at.size.width))
        };
        assert_eq!(wide(cx), None, "nobody asked yet");
        cx.update(|_, cx| crate::agents::codex_says(key, None, cx));
        let reading = wide(cx).expect("it says that it reads");
        let now = trunkr_core::clock::epoch_now_ms();
        let limit = |key: &str| Limit { key: key.into(), pct: 41, resets_at: None };
        let limits = vec![limit("five_hour"), limit("seven_day")];
        let usage = Some(Usage { at: now as f64, limits, resets: vec![] });
        let used = Used { plan: Some("Plus".into()), usage };
        cx.update(|_, cx| crate::agents::codex_says(key, Some(used), cx));
        let used = wide(cx).expect("what is used");
        assert!(used > reading, "{used} {reading}");
        let hit = Hit {
            agent: trunkr_pulse::Agent::Codex,
            sid: "s".into(),
            event: "codex:s:1".into(),
            meter: None,
            provider: None,
            until: None,
        };
        cx.update(|_, cx| crate::agents::met_limit(key, &hit, cx));
        assert!(wide(cx).expect("that it is full") < reading);

        let press = |cx: &mut VisualTestContext| {
            click("set-failover", cx);
            cx.update(|_, cx| setting(cx, FAILOVER, true))
        };
        cx.update(|_, cx| set_setting(cx, "pulse", json!({"enabled": false})));
        assert!(press(cx), "it takes no click without agent status");
        cx.update(|_, cx| set_setting(cx, "pulse", json!({"enabled": true})));
        assert!(!press(cx));
    }

    /// An agent that is not installed has no part of its own, only a line under "Not installed",
    /// which opens on a click; without any agent there is no default to pick.
    #[gpui::test]
    fn an_agent_that_is_not_here_is_only_listed(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        let page = agents_page(&view, &["codex", "goose"], cx);
        cx.update(|_, cx| {
            let ids: Vec<&str> = page.read(cx).installed.iter().map(|a| a.def.id).collect();
            assert_eq!(ids, ["codex", "goose"]);
            assert!(row_shown("set-new-panes-codex", cx) && row_shown("set-default-agent", cx));
            assert!(!row_shown("set-new-panes-claude", cx) && row_shown("set-agents-look", cx));
        });
        assert!(cx.debug_bounds("row-set-new-panes-codex").is_some());
        assert!(cx.debug_bounds("row-set-new-panes-claude").is_none());
        // The last of the page.
        let panel = cx.update(|_, cx| view.read(cx).open.settings.as_ref().unwrap().0.clone());
        cx.update(|_, cx| {
            let scroll = &panel.read(cx).scroll;
            scroll.set_offset(point(px(0.0), -scroll.max_offset().y));
        });
        click("set-agents-missing", cx);
        cx.update(|_, cx| assert!(page.read(cx).lists_missing(cx)));
        click("set-agents-missing", cx);
        cx.update(|_, cx| assert!(!page.read(cx).lists_missing(cx)));

        cx.update(|_, cx| cx.set_global(Agents { looked_at: Some(0), ..Agents::default() }));
        draw_now(cx);
        cx.update(|_, cx| {
            assert!(page.read(cx).default_agent.is_none() && page.read(cx).installed.is_empty());
            assert!(!row_shown("set-default-agent", cx) && !row_shown("set-failover", cx));
        });
    }

    /// Nothing said how to get an agent: without one they are listed at once, and the ones most
    /// people start with lead to their own page. A look that still runs opens nothing.
    #[gpui::test]
    fn without_an_agent_the_page_leads_to_one(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        let page = agents_page(&view, &[], cx);
        for id in ["claude", "codex", "opencode"] {
            let link: &'static str = format!("set-agent-install-{id}").leak();
            click(link, cx);
            assert_eq!(cx.opened_url().as_deref(), install_page(id), "{id}");
        }
        click("set-agents-missing", cx);
        assert!(cx.debug_bounds("set-agent-install-claude").is_none(), "folded by the user");
        cx.update(|_, cx| {
            page.update(cx, |page, _| page.missing_open = None);
            cx.set_global(Agents::default());
        });
        draw_now(cx);
        assert!(cx.debug_bounds("set-agent-install-claude").is_none(), "nobody looked yet");
    }

    /// The page is there only while it shows, so nothing looks at the logins behind another one.
    #[gpui::test]
    fn the_page_goes_with_its_turn(cx: &mut gpui::TestAppContext) {
        let (view, cx) = bare_window(cx);
        let page = agents_page(&view, &["claude"], cx).downgrade();
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.open_settings_on(crate::workspace::settings::Cat::Terminal, window, cx)
            })
        });
        draw_now(cx);
        assert!(page.upgrade().is_none(), "the page outlived its turn");
    }
}
