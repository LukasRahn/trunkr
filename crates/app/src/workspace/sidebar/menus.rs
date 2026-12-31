//! The menus of the sidebar's rows: a new tab in a checkout, a project, a checkout, a closed saved
//! tab and a tab of no project. A chord acts on what the user is in, so a row shows one only where
//! that is the same.

use gpui::ClipboardItem;
use trunkr_core::agents::AgentDef;
use trunkr_core::layout::panes;
use trunkr_core::own_login;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{Place, Project, Saved, Trouble, branch_name};
use trunkr_core::sftp::visible_name;
use trunkr_core::ssh::SshRef;
use trunkr_git::service::Disk;
use trunkr_git::status::tag_text;
use trunkr_pulse::Agent;

use super::projects::{RowMenu, locked};
use super::*;
use crate::folder_move::is_under_way;
use crate::icons::{self, agent_lead};
use crate::servers::{self, Link, Servers};
use crate::sftp::Host;
use crate::workspace::accounts::room_label;
use crate::workspace::pane_agent::NewAgent;
use crate::workspace::projects::{
    CLEAN_UP, JustStart, Picture, UPDATE_ALL, WORKTREE_SETUP, agents_there, on_disk,
};
use crate::workspace::{ConnectServer, EditWorkspace, NewTab, ReopenTab};

/// The most agents and the most saved tabs a menu lists itself; more go into a submenu, so the menu
/// keeps to a dozen rows.
const AGENTS: usize = 4;
const SAVED_TABS: usize = 2;

pub(in crate::workspace) type Act =
    Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// A row that runs `f` on the workspace.
pub(in crate::workspace) fn item(
    label: impl Into<SharedString>,
    f: Act,
    cx: &Context<Workspace>,
) -> MenuItem {
    let this = cx.weak_entity();
    MenuItem::item(label, move |window, cx| {
        let _ = this.update(cx, |ws, cx| f(ws, window, cx));
    })
}

/// `row` with the key of `action` at its right end, if it has one.
fn with_key(row: MenuItem, action: KeyAction, cx: &App) -> MenuItem {
    let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
    match keys.chord(action) {
        Some(chord) => row.right(chord.to_owned()),
        None => row,
    }
}

/// Stands in these menus for a new folder of its own, no checkout: what starts there just starts.
pub(super) fn own_folder() -> Place {
    Place::here("", "")
}

fn is_own_folder(place: &Place) -> bool {
    place.project.is_empty() && place.folder.is_empty()
}

/// What starts `def` in `place`, under `account` ([`NewAgent`]).
fn starts(
    def: &AgentDef,
    account: Option<String>,
    place: Option<&Place>,
    cx: &Context<Workspace>,
) -> impl Fn(&mut Window, &mut App) + use<> {
    let (this, place) = (cx.weak_entity(), place.cloned());
    let action = NewAgent { id: Some(def.id.into()), account };
    move |window, cx| {
        let _ = this.update(cx, |ws, cx| match &place {
            Some(place) if is_own_folder(place) => {
                let NewAgent { id, account } = action.clone();
                ws.just_start(&JustStart { terminal: false, id, account }, window, cx)
            }
            _ => ws.new_agent_in(&action, place.clone(), window, cx),
        });
    }
}

fn start_row(
    label: impl Into<SharedString>,
    def: &AgentDef,
    account: Option<String>,
    place: Option<&Place>,
    cx: &Context<Workspace>,
) -> MenuItem {
    MenuItem::item(label, starts(def, account, place, cx)).lead(agent_lead(def.id))
}

/// `row` starts `def` under account `id` (`None`: its own login): its right end says `account`, for
/// a row whose name does not, and what is left of the plan, as far as that is known.
pub(in crate::workspace) fn with_room(
    row: MenuItem,
    def: &AgentDef,
    id: Option<&str>,
    account: Option<&str>,
    cx: &App,
) -> MenuItem {
    let says = account.map(tag_text).into_iter().chain(room_label(def.id, id, None, cx));
    let says = says.collect::<Vec<_>>().join(" \u{b7} ");
    if says.is_empty() { row } else { row.right(says) }
}

fn copy(label: &'static str, text: String) -> MenuItem {
    MenuItem::item(label, move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
    .icon(icons::COPY)
}

impl Workspace {
    /// The agents to start, each a new tab in `place` (`None`: in no project), as a menu of its own.
    pub(in crate::workspace) fn agent_items(
        &self,
        place: Option<&Place>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        if let Some(place) = place.filter(|place| place.server().is_some()) {
            return self.agents_on_server(place, cx);
        }
        let agents = match self.agents_here(cx) {
            Ok(agents) => agents,
            Err(none) => return none,
        };
        let older = self.older_items(&agents, cx);
        let mut items: Vec<_> =
            agents.into_iter().map(|def| self.agent_row(def, place, cx)).collect();
        items.push(MenuItem::Separator);
        items.extend(older);
        items.push(self.agent_settings(cx));
        items
    }

    /// The agents installed here, the default one first; without any the rows that say so.
    pub(in crate::workspace) fn agents_here(
        &self,
        cx: &mut Context<Self>,
    ) -> Result<Vec<&'static AgentDef>, Vec<MenuItem>> {
        crate::agents::look_if_old(cx);
        let says = |line| MenuItem::item(line, |_, _| {}).icon(icons::AGENT).disabled();
        match crate::agents::to_start(cx) {
            None => Err(vec![says("Looking for agents\u{2026}")]),
            Some(none) if none.is_empty() => {
                Err(vec![says("No agents found"), self.agent_settings(cx)])
            }
            Some(agents) => Ok(agents),
        }
    }

    fn agent_settings(&self, cx: &mut Context<Self>) -> MenuItem {
        MenuItem::item("Agent settings", self.accounts_page(cx)).icon(icons::GEAR)
    }

    /// The row that starts `def` in `place`, with what is left of its plan. One with several accounts
    /// has them in a list beside it; the row itself takes the default one, which it names.
    fn agent_row(
        &self,
        def: &'static AgentDef,
        place: Option<&Place>,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let accounts = self.accounts_to_start(def);
        let Some((id, default)) = accounts.first() else {
            return with_room(start_row(def.name, def, None, place, cx), def, None, None, cx);
        };
        let place = place.cloned();
        let start = starts(def, None, place.as_ref(), cx);
        let list = self.accounts_list(def.name, vec![def], false, place, cx);
        let list = list.lead(agent_lead(def.id)).chooses(start);
        with_room(list, def, Some(id.as_str()).filter(|id| !id.is_empty()), Some(default), cx)
    }

    /// The row `label` with a list beside it: the accounts of `agents` to start one in `place` under,
    /// each with what is left of its plan. `named`: a row's name is its agent's, and its right end
    /// says the account too, as [`Self::agent_row`]'s does.
    fn accounts_list(
        &self,
        label: &'static str,
        agents: Vec<&'static AgentDef>,
        named: bool,
        place: Option<Place>,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let several = agents.iter().filter(|def| !self.accounts_to_start(def).is_empty());
        let several = several.filter_map(|def| Agent::from_name(def.id)).collect();
        let rows = move |ws: &Self, cx: &mut Context<Self>| {
            let mut rows: Vec<_> = agents
                .iter()
                .flat_map(|def| ws.account_rows(def, named, place.as_ref(), cx))
                .collect();
            rows.push(MenuItem::Separator);
            // The list of all of them, not one agent's accounts.
            if let Some(all) = crate::agents::to_start(cx).filter(|_| named) {
                rows.extend(ws.older_items(&all, cx));
            }
            rows.push(ws.agent_settings(cx));
            rows
        };
        self.plans_submenu(label, several, rows, cx)
    }

    /// A row for each account to start `def` under, or one for the login it has.
    fn account_rows(
        &self,
        def: &'static AgentDef,
        named: bool,
        place: Option<&Place>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let accounts = self.accounts_to_start(def);
        if accounts.is_empty() {
            let row = start_row(def.name, def, None, place, cx);
            return vec![with_room(row, def, None, None, cx)];
        }
        let row = |(id, name): (String, String)| {
            let own = id.is_empty();
            // A name too long for the menu is whole in the tip.
            let tip = if own { own_login::which(def.name) } else { name.clone() };
            let (label, account) = if named { (def.name.into(), Some(name)) } else { (name, None) };
            let row = start_row(label, def, Some(id.clone()), place, cx).tip(tip);
            with_room(row, def, (!own).then_some(&id), account.as_deref(), cx)
        };
        accounts.into_iter().map(row).collect()
    }

    /// The agents on the server `place` is on, the default one first, by the login they have there,
    /// and one row with the rest, for one that was not found.
    fn agents_on_server(&self, place: &Place, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(there) = place.server() else { return Vec::new() };
        let all = agents_there(servers::agents(&there.profile, cx).as_deref());
        let (found, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, at)| at.is_some());
        let found = crate::agents::default_first(found, |(def, _)| def.id, cx);
        let tip = "Agents on a server use the login they have there";
        let row = |(def, _): &(&'static AgentDef, _)| {
            start_row(def.name, def, None, Some(place), cx).tip(tip)
        };
        let mut items: Vec<_> = found.iter().map(row).collect();
        if !found.is_empty() && !others.is_empty() {
            let name = self.server_of(place).and_then(|there| there.name.clone());
            let act: Act = Box::new(move |_, window, cx| {
                let head = name.as_deref().map(|name| format!("Not found on {name}"));
                let head = head.unwrap_or("Not found there".into());
                let rows = others
                    .iter()
                    .map(|(def, _)| MenuItem::item(def.name, |_, _| {}).lead(agent_lead(def.id)));
                let rows = std::iter::once(MenuItem::Caption(head.into()))
                    .chain(rows.map(MenuItem::disabled))
                    .collect();
                let at = window.mouse_position();
                trunkr_ui::open_menu(window, cx, trunkr_ui::MenuFamily::Context, at, rows);
            });
            items.push(item("Others\u{2026}", act, cx).icon(icons::MORE));
        }
        items
    }

    /// "New agent" of a project's or a checkout's menu. `away`: its folder cannot be worked in.
    fn agent_menu(&self, place: &Place, away: bool, cx: &mut Context<Self>) -> MenuItem {
        self.agent_menu_row(place, away, cx).icon(icons::AGENT)
    }

    fn agent_menu_row(&self, place: &Place, away: bool, cx: &mut Context<Self>) -> MenuItem {
        if away {
            return MenuItem::item("New agent", |_, _| {}).disabled();
        }
        if place.server().is_some() {
            let agents = self.agents_on_server(place, cx);
            if agents.is_empty() {
                return MenuItem::item("New agent", |_, _| {}).disabled().right("None found");
            }
            return MenuItem::submenu("New agent", agents);
        }
        match self.agents_here(cx) {
            Ok(agents) => self.accounts_list("New agent", agents, true, Some(place.clone()), cx),
            Err(none) => MenuItem::submenu("New agent", none),
        }
    }

    pub(super) fn terminal_item(&self, place: Option<&Place>, cx: &Context<Self>) -> MenuItem {
        let there = place.and_then(|place| self.server_of(place)?.name.as_ref());
        let label = there.map_or("Terminal".to_owned(), |name| format!("Terminal on {name}"));
        let place = place.cloned();
        let act: Act = Box::new(move |ws, window, cx| match &place {
            Some(place) if is_own_folder(place) => {
                ws.just_start(&JustStart::terminal(), window, cx)
            }
            None => ws.new_tab(&NewTab, window, cx),
            _ => ws.new_tab_in(place.clone(), window, cx),
        });
        item(label, act, cx).icon(icons::SHELL)
    }

    /// What a project's menu has of the server that is on: its connection, its files there and which
    /// server it is.
    fn server_items(&self, id: &str, place: &Place, cx: &Context<Self>) -> Vec<MenuItem> {
        let Some((at, there)) = place.server().zip(self.server_of(place)) else {
            return Vec::new();
        };
        let id = id.to_owned();
        let change: Act = Box::new(move |ws, window, cx| ws.pick_project_server(&id, window, cx));
        let Some(name) = there.name.clone() else {
            return vec![item("Pick a server\u{2026}", change, cx).icon(icons::SERVER)];
        };
        let profile = at.profile.clone();
        let link = match there.link {
            Link::On | Link::Connecting | Link::Retry { .. } => {
                let act: Act = Box::new(move |_, _, cx| Servers::disconnect(&profile, cx));
                item("Disconnect Git and files", act, cx)
            }
            Link::Off | Link::Failed(_) | Link::Held => {
                item("Connect", Box::new(move |_, _, cx| Servers::connect(&profile, cx)), cx)
            }
        };
        let browse: Act = Box::new(move |ws, window, cx| {
            let to = SshRef::Profile { id: at.profile.clone() };
            let host = Host { to, label: name.clone(), folder: Some(at.folder.clone()) };
            ws.open_sftp_to(Some(host), window, cx);
        });
        let link = link.icon(icons::PLUG).tip("Its terminals and agents run on either way");
        let browse = item(trunkr_core::sftp::OPEN, browse, cx).icon(icons::TRANSFER);
        let browse = browse.tip("To and from this folder");
        vec![link, browse, item("Change server\u{2026}", change, cx).icon(icons::SERVER)]
    }

    /// What can be opened in `place`, `None` in no project: the menu of a row's ＋ and of the
    /// strip's arrow.
    pub(in crate::workspace) fn new_tab_items(
        &self,
        place: Option<Place>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let project = place.as_ref().map(|place| self.project_of_place(place));
        let earlier = match project {
            Some(None) => None,
            Some(id) => self.earlier_item(id, cx),
            None => self.earlier_item(None, cx),
        };
        let mut items = self.start_items(place, cx);
        let back: Vec<_> = earlier.into_iter().chain(self.reopen_item(cx)).collect();
        if !back.is_empty() {
            items.push(MenuItem::Separator);
            items.extend(back);
        }
        items
    }

    /// The agents' part of [`Self::start_items`], no longer than [`AGENTS`] rows.
    pub(super) fn start_agent_items(
        &self,
        place: Option<&Place>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        if let Some(place) = place.filter(|place| place.server().is_some()) {
            let mut items = self.agents_on_server(place, cx);
            if items.len() > AGENTS {
                let more = items.split_off(AGENTS - 1);
                items.push(MenuItem::submenu("More agents", more).icon(icons::MORE));
            }
            return items;
        }
        let mut agents = match self.agents_here(cx) {
            Ok(agents) => agents,
            Err(none) => return none,
        };
        let more = if agents.len() > AGENTS { agents.split_off(AGENTS - 1) } else { Vec::new() };
        let mut items: Vec<_> =
            agents.into_iter().map(|def| self.agent_row(def, place, cx)).collect();
        if !more.is_empty() {
            let more = self.accounts_list("More agents", more, true, place.cloned(), cx);
            items.push(more.icon(icons::MORE));
        }
        items
    }

    fn start_items(&self, place: Option<Place>, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut items = vec![MenuItem::Caption("New agent".into())];
        items.extend(self.start_agent_items(place.as_ref(), cx));
        items.push(MenuItem::Separator);
        items.push(with_key(self.terminal_item(place.as_ref(), cx), KeyAction::NewTab, cx));
        if Flags::this_build().browser_pane {
            let at = place.clone();
            let act: Act =
                Box::new(move |ws, window, cx| ws.browser_tab_in(at.clone(), window, cx));
            items.push(item("Browser", act, cx).icon(icons::GLOBE));
        }
        let at = place.clone();
        // The hosts are Ctrl+K's, which opens one where the user is.
        let act: Act = Box::new(move |ws, window, cx| {
            if let Some(at) = at.clone() {
                ws.go_to_place(at, window, cx);
            }
            ws.connect_server(&ConnectServer, window, cx);
        });
        items.push(item("Connect to a server\u{2026}", act, cx).icon(icons::SERVER));
        items.push(MenuItem::Separator);
        let Some(place) = place else {
            let act: Act = Box::new(|ws, window, cx| ws.new_saved_tab(None, window, cx));
            items.push(item("New saved tab\u{2026}", act, cx).icon(icons::SAVED));
            return items;
        };
        items.extend(self.saved_items(&place, cx));
        let at = place.clone();
        let act: Act =
            Box::new(move |ws, window, cx| ws.new_saved_tab(Some(at.clone()), window, cx));
        items.push(item("New saved tab\u{2026}", act, cx).icon(icons::SAVED));
        if let Some((spot, _)) = self.spot_of_place(&place)
            && let Some(row) = self.new_worktree_item(spot, cx)
        {
            items.extend([MenuItem::Separator, row]);
        }
        items
    }

    /// The closed saved tabs of `place`.
    fn saved_items(&self, place: &Place, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some((project, checkout)) = self.spot_of_place(place) else { return Vec::new() };
        let project = &self.projects.built[project];
        let saved = self.closed_tabs(project, checkout, true);
        let row = |named: bool, saved: &Saved| {
            let (name, id) = (visible_name(&saved.name), saved.id.clone());
            let label = if named { format!("Saved: {name}") } else { name };
            let act: Act = Box::new(move |ws, window, cx| ws.open_or_focus(&id, window, cx));
            item(label, act, cx).icon(icons::SAVED)
        };
        if saved.len() > SAVED_TABS {
            let all = saved.into_iter().map(|saved| row(false, saved)).collect();
            return vec![MenuItem::submenu("Saved tabs", all).icon(icons::SAVED)];
        }
        saved.into_iter().map(|saved| row(true, saved)).collect()
    }

    /// "New worktree…" of project `at`, in a repository the user trusted.
    fn new_worktree_item(&self, at: usize, cx: &Context<Self>) -> Option<MenuItem> {
        let project = self.projects.built.get(at)?;
        let id = project.id.clone();
        self.trusted_root(&id).filter(|_| self.is_repo_in_reach(project))?;
        let act: Act = Box::new(move |ws, window, cx| ws.new_worktree(&id, window, cx));
        Some(item("New worktree\u{2026}", act, cx).icon(icons::BRANCH))
    }

    pub(super) fn place_menu(&self, menu: &RowMenu, cx: &mut Context<Self>) -> Vec<MenuItem> {
        match menu {
            RowMenu::Project(id) => self.project_menu(id, cx),
            RowMenu::Checkout(id, folder) => self.checkout_menu(id, folder, cx),
        }
    }

    /// The menu of the project saved entry `id` leads.
    fn project_menu(&self, id: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(at) = self.projects.built.iter().position(|p| p.entries.iter().any(|e| e == id))
        else {
            return Vec::new();
        };
        let project = &self.projects.built[at];
        let Some(place) = self.place_at((at, 0)) else { return Vec::new() };
        let trouble = self.trouble((at, 0));
        let missing = trouble.is_some_and(Trouble::has_no_folder);
        let there = project.server();
        let (id, hidden, folder) = (project.id.clone(), project.hidden, project.folder.clone());
        let on = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let id = id.clone();
            Box::new(move |ws, window, cx| f(ws, &id, window, cx))
        };
        let off = |row: MenuItem| if missing { row.disabled() } else { row };
        let mut items =
            vec![self.agent_menu(&place, missing, cx), off(self.terminal_item(Some(&place), cx))];
        let worktrees = self.new_worktree_item(at, cx);
        let of_worktrees = worktrees.is_some() && there.is_none();
        items.extend(worktrees);
        if project.checkouts.len() == 1 {
            items.extend(self.pull_items((at, 0), cx));
        }
        items.extend(self.earlier_item(Some(&id), cx));
        items.extend(there.is_none().then(|| self.pages_item(&id, cx)));
        if trouble == Some(Trouble::Untrusted) {
            let trust = item("Trust\u{2026}", on(Workspace::ask_project_trust), cx);
            items.push(trust.icon(icons::LOCK));
        }
        let find = if missing { "Find folder\u{2026}" } else { "Change folder\u{2026}" };
        let hide = if hidden { "Show again" } else { "Hide" };
        let hide_id = id.clone();
        items.push(MenuItem::Separator);
        if there.is_some() {
            items.extend(self.server_items(&id, &place, cx));
            items.push(MenuItem::Separator);
        }
        items.extend([
            item("Rename\u{2026}", on(Workspace::ask_rename_project), cx).icon(icons::PENCIL),
            self.picture_item(project, cx),
            item(
                hide,
                Box::new(move |ws, window, cx| ws.hide_project(&hide_id, !hidden, window, cx)),
                cx,
            )
            .icon(if hidden { icons::EYE } else { icons::HIDE }),
        ]);
        let mut of_agents = Vec::new();
        if trouble == Some(Trouble::Moved) {
            let to = self.went_to(at).and_then(|to| to.rsplit(['/', '\\']).next());
            let follow = item("Follow", on(Workspace::follow_project), cx).icon(icons::FOLDER);
            items.push(follow.right(visible_name(to.unwrap_or_default())));
        }
        if there.is_none() {
            items.push(item(find, on(Workspace::pick_project_folder), cx).icon(icons::FOLDER));
        }
        if of_worktrees {
            let label = format!("{WORKTREE_SETUP}\u{2026}");
            items.push(item(label, on(Workspace::ask_setup), cx).icon(icons::WRENCH));
        }
        if there.is_none() && project.checkouts.len() > 1 && self.is_repo_in_reach(project) {
            let update = item(UPDATE_ALL, on(Workspace::update_worktrees), cx).icon(icons::FETCH);
            items.push(update.tip("Merges what is new in the main branch into each"));
            let label = format!("{CLEAN_UP}\u{2026}");
            items.push(item(label, on(Workspace::clean_up_worktrees), cx).icon(icons::BROOM));
        }
        of_agents.extend(self.about_row(&id, cx));
        of_agents.extend(self.library_row(&id, cx));
        if there.is_none() {
            // "Sync Claude memory" (#280): this device's switch for its memory notes.
            of_agents.extend(crate::sync::memory_switch(Some(&format!("ws:{id}")), cx));
        }
        if !of_agents.is_empty() {
            items.push(MenuItem::Separator);
            items.append(&mut of_agents);
        }
        items.push(MenuItem::Separator);
        items.extend(folder_items(&folder, missing, cx));
        items.push(MenuItem::Separator);
        let remove = item("Remove project\u{2026}", on(Workspace::ask_remove_project), cx);
        items.push(remove.icon(icons::TRASH).danger());
        items
    }

    /// The picture `project` goes by: choosing one, and taking away the one it has.
    fn picture_item(&self, project: &Project, cx: &Context<Self>) -> MenuItem {
        let act = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let id = project.id.clone();
            Box::new(move |ws, window, cx| f(ws, &id, window, cx))
        };
        let pick = |label| item(label, act(Workspace::pick_project_picture), cx);
        let other = match self.picture_of(project) {
            Picture::Letter { hides: false } => {
                return pick("Picture\u{2026}").icon(icons::IMAGE);
            }
            Picture::Letter { hides: true } => ("Use its own logo", icons::IMAGE),
            Picture::Chosen(_) | Picture::Found(_) => ("Remove", icons::CLOSE),
        };
        let other = item(other.0, act(Workspace::drop_project_picture), cx).icon(other.1);
        let choose = pick("Choose a file\u{2026}").icon(icons::FOLDER);
        MenuItem::submenu("Picture", vec![choose, other]).icon(icons::IMAGE)
    }

    /// The menu of the checkout in `folder` of project `id`.
    fn checkout_menu(&self, id: &str, folder: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let found = self.projects.built.iter().enumerate().find_map(|(at, project)| {
            let checkout = project.checkouts.iter().position(|c| c.folder == folder)?;
            (project.entries.iter().any(|entry| entry == id)).then_some((at, checkout))
        });
        let Some(spot) = found else { return Vec::new() };
        let Some(place) = self.place_at(spot) else { return Vec::new() };
        let project = &self.projects.built[spot.0];
        let checkout = &project.checkouts[spot.1];
        let trouble = self.trouble(spot);
        let away = trouble.is_some_and(Trouble::has_no_folder);
        let off = |row: MenuItem| if away { row.disabled() } else { row };
        let rename = folder.to_owned();
        let mut items =
            vec![self.agent_menu(&place, away, cx), off(self.terminal_item(Some(&place), cx))];
        items.extend(self.pull_items(spot, cx));
        items.extend(self.update_item(spot, cx));
        items.extend(self.clash_item(spot, cx));
        items.extend(self.setup_items(spot, cx));
        items.extend([
            MenuItem::Separator,
            item(
                "Rename\u{2026}",
                Box::new(move |ws, window, cx| ws.ask_rename_checkout(&rename, window, cx)),
                cx,
            )
            .icon(icons::PENCIL),
        ]);
        items.extend(folder_items(folder, away, cx));
        if let Some(branch) = branch_name(checkout) {
            let label = if checkout.branch.is_some() { "Copy branch" } else { "Copy commit" };
            items.push(copy(label, branch));
        }
        if self.is_repo_in_reach(project) && self.trusted_root(id).is_some() {
            let gone = trouble == Some(Trouble::Gone);
            let label = if gone { "Clean up\u{2026}" } else { "Remove worktree\u{2026}" };
            let (id, at) = (id.to_owned(), folder.to_owned());
            let act: Act =
                Box::new(move |ws, window, cx| ws.ask_remove_worktree(&id, &at, window, cx));
            let row = item(label, act, cx).icon(icons::TRASH).danger();
            let locked = checkout.locked.as_ref().map(|why| locked(why));
            let stays = match locked {
                _ if spot.1 == 0 => Some("This is the project's own folder".to_owned()),
                // git keeps the others' files in it.
                _ if checkout.main => Some("The repository itself is in this folder".to_owned()),
                None if self.is_removing(folder) => Some("Something is done in it now".to_owned()),
                None if self.is_setting_up(folder) => Some("Its setup is running".to_owned()),
                None if is_under_way(folder, cx) => Some("It is being renamed".to_owned()),
                locked => locked,
            };
            items.push(MenuItem::Separator);
            items.push(match stays {
                Some(why) => row.disabled().tip(why),
                None => row,
            });
        }
        items
    }

    /// The pull request of the checkout at `spot`, as its mark leads there, and what is left to do
    /// here once it is merged.
    fn pull_items(&self, spot: (usize, usize), cx: &Context<Self>) -> Vec<MenuItem> {
        let Some(pull) = self.work_at(spot).pull else { return Vec::new() };
        let label = format!("Pull request #{}", pull.number);
        let act: Act = Box::new(move |ws, window, cx| ws.show_pull(spot, window, cx));
        let mut items = vec![item(label, act, cx).icon(icons::GIT_PULL)];
        let checkout = &self.projects.built[spot.0].checkouts[spot.1];
        if let Some(branch) = checkout.branch.clone().filter(|_| pull.merged().is_some()) {
            let folder = checkout.folder.clone();
            let tip = self.finish_tip(&Disk::Here, &folder, &pull.base).unwrap_or_default();
            let (label, pull) = (format!("Finish #{}", pull.number), pull.clone());
            let act: Act =
                Box::new(move |ws, window, cx| ws.finish_pull(&folder, &branch, &pull, window, cx));
            items.push(item(label, act, cx).icon(icons::GIT_MERGED).tip(tip));
        }
        items
    }

    /// "Update from main" on the checkout at `spot`, where its branch is another one.
    fn update_item(&self, spot: (usize, usize), cx: &Context<Self>) -> Option<MenuItem> {
        let main = self.updates_from(spot)?;
        let folder = self.projects.built[spot.0].checkouts[spot.1].folder.clone();
        let busy = self.is_removing(&folder);
        let act: Act = Box::new(move |ws, window, cx| ws.update_checkout(&folder, window, cx));
        let tip = format!("Merges what is new in {main} into this branch");
        let item = item(format!("Update from {main}"), act, cx).icon(icons::FETCH).tip(tip);
        Some(if busy { item.disabled() } else { item })
    }

    /// What the mark of a checkout that changes the same lines as another leads to.
    fn clash_item(&self, spot: (usize, usize), cx: &Context<Self>) -> Option<MenuItem> {
        let words = self.clash_words(spot);
        let act: Act = Box::new(move |ws, window, cx| ws.show_clash(spot, window, cx));
        let clash = item("Show clash\u{2026}", act, cx).icon(icons::CLASH).tip(words.join("\n"));
        (!words.is_empty()).then_some(clash)
    }

    /// What there is to do about the setup of the worktree at `spot`.
    fn setup_items(&self, spot: (usize, usize), cx: &Context<Self>) -> Vec<MenuItem> {
        let project = &self.projects.built[spot.0];
        let checkout = &project.checkouts[spot.1];
        let folder = &checkout.folder;
        let on = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let folder = folder.clone();
            Box::new(move |ws, window, cx| f(ws, &folder, window, cx))
        };
        let mut items = Vec::new();
        if self.is_setting_up(folder) {
            if let Some(who) = self.starts_after_setup(folder) {
                let label = format!("Start {who} now");
                items.push(item(label, on(Workspace::skip_setup), cx).icon(icons::PLAY));
            }
            let cancel = on(|ws, folder, _, cx| ws.cancel_setup(folder, cx));
            items.push(item("Cancel setup", cancel, cx).icon(icons::CLOSE));
        } else if spot.1 > 0 && !checkout.main && self.has_setup(spot.0) {
            items.push(item("Run setup", on(Workspace::run_setup), cx).icon(icons::WRENCH));
        }
        if self.has_setup_output(folder) {
            let show = on(Workspace::show_setup_output);
            items.push(item("Setup output", show, cx).icon(icons::NAV_TERMINAL));
        }
        if !items.is_empty() {
            items.insert(0, MenuItem::Separator);
        }
        items
    }

    /// The menu of what git is making, or could not make.
    pub(super) fn pending_menu(&self, key: u64, cx: &Context<Self>) -> Vec<MenuItem> {
        let pending = self.projects.pending.iter().find(|pending| pending.key == key);
        let Some(pending) = pending else { return Vec::new() };
        if pending.failed.is_none() {
            let cancel = item("Cancel", Box::new(move |ws, _, cx| ws.cancel_pending(key, cx)), cx);
            return vec![cancel.icon(icons::CLOSE)];
        }
        vec![
            item(
                "Try again\u{2026}",
                Box::new(move |ws, window, cx| ws.retry_pending(key, window, cx)),
                cx,
            )
            .icon(icons::RELOAD),
            item("Remove from list", Box::new(move |ws, _, cx| ws.drop_pending(key, cx)), cx)
                .icon(icons::CLOSE),
        ]
    }

    /// The menu of a closed saved tab.
    pub(super) fn saved_menu(&self, id: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let on = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let id = id.to_owned();
            Box::new(move |ws, window, cx| f(ws, &id, window, cx))
        };
        let edit = EditWorkspace { id: id.to_owned() };
        vec![
            item("Open", on(Workspace::open_or_focus), cx).icon(icons::SAVED),
            MenuItem::Separator,
            item("Rename\u{2026}", on(Workspace::ask_rename_saved), cx).icon(icons::PENCIL),
            item(
                "Edit commands\u{2026}",
                Box::new(move |ws, window, cx| ws.edit_workspace(&edit, window, cx)),
                cx,
            )
            .icon(icons::SHELL),
            MenuItem::Separator,
            item("Delete saved tab\u{2026}", on(Workspace::ask_delete_saved), cx)
                .icon(icons::TRASH)
                .danger(),
        ]
    }

    /// Saved entry `id`'s menu for Home (#582): its project's where it leads one, else its own.
    pub(in crate::workspace) fn workspace_menu_items(
        &self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        if self.projects.built.iter().any(|p| p.id == id) {
            self.project_menu(id, cx)
        } else {
            self.saved_menu(id, cx)
        }
    }

    /// The menu of the tab of no project that holds `pane`.
    pub(super) fn tab_menu(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let on = |f: fn(&mut Workspace, PaneId, &mut Window, &mut Context<Workspace>)| -> Act {
            Box::new(move |ws, window, cx| f(ws, pane, window, cx))
        };
        // One whose panes are all out in windows of their own has nothing to save: the click would
        // do nothing.
        let tab = self.tab_index_of_pane(pane).and_then(|index| self.tabs.tab(index));
        let can_save = tab.is_some_and(|tab| !panes(&tab.tree).is_empty());
        let save = item("Save tab\u{2026}", on(Workspace::prompt_save_tab), cx).icon(icons::SAVED);
        let mut items = vec![
            item("Rename\u{2026}", on(Workspace::begin_rename_tab), cx).icon(icons::PENCIL),
            if can_save { save } else { save.disabled() },
        ];
        items.extend(self.make_project_item(pane, cx));
        items.extend(self.close_rows(pane, cx));
        items
    }

    /// The end of a tab's menu: Close for the tab that holds `pane`, with its key for the tab in
    /// front, which is the one that closes; and the way back for what closed last.
    pub(in crate::workspace) fn close_rows(
        &self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let close: Act = Box::new(move |ws, window, cx| ws.close_tab_of(pane, window, cx));
        let close = item("Close tab", close, cx).icon(icons::CLOSE).danger();
        let front = self.tab_index_of_pane(pane).is_some_and(|index| self.is_front_tab(index));
        let close = if front { with_key(close, KeyAction::CloseTab, cx) } else { close };
        let mut rows = vec![MenuItem::Separator, close];
        rows.extend(self.close_many_rows(pane, cx));
        rows.extend(self.reopen_item(cx));
        rows
    }

    /// "Reopen closed tab" with its key, while there is one (or a pane) to bring back.
    fn reopen_item(&self, cx: &mut Context<Self>) -> Option<MenuItem> {
        let what = if self.tabs.closed_a_pane()? { "pane" } else { "tab" };
        let act: Act = Box::new(|ws, window, cx| ws.reopen_tab(&ReopenTab, window, cx));
        let row = item(format!("Reopen closed {what}"), act, cx).icon(icons::EARLIER);
        Some(with_key(row, KeyAction::ReopenTab, cx))
    }

    /// "Library…" of a project's menu: all that is installed, with a tick for what its agents get.
    /// Its value says how many that are, or "All"; or that a project on a server gets none.
    fn library_row(&self, id: &str, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !Flags::this_build().mcp_library {
            return None;
        }
        let project = self.projects.built.iter().find(|p| p.entries.iter().any(|e| e == id))?;
        if project.server().is_some() {
            let act: Act = Box::new(|_, _, _| ());
            let row = item("Library\u{2026}", act, cx).icon(icons::NAV_LIBRARY);
            return Some(row.right("Not on servers").disabled());
        }
        let gets = self.project_entries(&project.entries, cx);
        let value = gets.map_or_else(|| "All".to_owned(), |n| n.to_string());
        let id = id.to_owned();
        let act: Act = Box::new(move |ws, window, cx| ws.show_project_library(&id, window, cx));
        Some(item("Library\u{2026}", act, cx).icon(icons::NAV_LIBRARY).right(value))
    }
}

/// "Open folder" and "Copy path". `away`: the folder is not there. One on the network is only shown,
/// never looked at; one on a server cannot be opened from here.
fn folder_items(folder: &str, away: bool, cx: &Context<Workspace>) -> Vec<MenuItem> {
    let (disk, plain) = on_disk(folder);
    if disk != Disk::Here {
        return vec![copy("Copy path", plain)];
    }
    let path = folder.to_owned();
    let act: Act = Box::new(move |ws, window, cx| ws.open_in_system(path.clone(), window, cx));
    let open = item("Open folder", act, cx).icon(icons::FOLDER);
    let shut = away || folder.is_empty() || is_network_path(folder);
    vec![if shut { open.disabled() } else { open }, copy("Copy path", plain)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::projects::tests::{change, folders, repository, tab, window};
    use gpui::TestAppContext;
    use serde_json::json;

    /// Each row as it reads: label, [right], (off) when greyed out, (red).
    fn read(items: Vec<MenuItem>) -> Vec<String> {
        let row = |i: MenuItem| match i {
            MenuItem::Item { label, right, disabled, danger, .. } => {
                let right = right.map(|r| format!(" [{r}]")).unwrap_or_default();
                let off = if disabled { " (off)" } else { "" };
                let red = if danger { " (red)" } else { "" };
                format!("{label}{right}{off}{red}")
            }
            MenuItem::Submenu { label, right, .. } => {
                label.to_string() + &right.map(|r| format!(" [{r}]")).unwrap_or_default()
            }
            MenuItem::Separator => "--".into(),
            _ => "?".into(),
        };
        items.into_iter().map(row).collect()
    }

    /// The rows named `keep` of `items`: which agents and switches there are is this PC's and the
    /// build's.
    fn among(items: Vec<MenuItem>, keep: &[&str]) -> Vec<String> {
        read(items).into_iter().filter(|row| keep.iter().any(|k| row.starts_with(k))).collect()
    }

    fn pick(items: Vec<MenuItem>, label: &str, cx: &mut gpui::VisualTestContext) {
        let row = items.into_iter().find_map(|i| match i {
            MenuItem::Item { label: l, on_select, .. } if l.as_ref() == label => Some(on_select),
            _ => None,
        });
        let row = row.unwrap_or_else(|| panic!("no {label}"));
        cx.update(|window, cx| row(window, cx));
        cx.run_until_parked();
    }

    /// The menus that start an agent have the default one in front. A row takes the account new panes
    /// get, and names it where there are several: those are in the list beside it, with what is left.
    #[gpui::test]
    fn an_agent_starts_under_the_account_you_pick(cx: &mut TestAppContext) {
        use crate::agents::{Agents, plans_read};
        use crate::workspace::failover::tests::setup;
        use trunkr_pulse::accounts::{Limit, Usage};
        use trunkr_pulse::failover::Candidate;
        let (view, cx, two) = setup(cx);
        let find = |id: &str| trunkr_core::agents::find(id).unwrap();
        let settings = "Agent settings";
        let look = |agents: &[&str], looked_at: Option<u64>, cx: &mut gpui::VisualTestContext| {
            let found = agents.iter().map(|id| (find(id), "echo")).collect();
            cx.update(|_, cx| cx.set_global(Agents { found, looked_at }));
            change(&view, cx, |ws, _, cx| read(ws.agent_items(None, cx)))
        };
        assert_eq!(look(&[], None, cx), ["Looking for agents\u{2026} (off)"]);
        let now = Some(trunkr_ui::mono_ms());
        assert_eq!(look(&[], now, cx), ["No agents found (off)", settings]);
        let all = ["claude", "codex", "opencode", "gemini", "copilot"];
        cx.update(|_, cx| {
            crate::config::set_setting(cx, "defaultAgent", json!("codex"));
            crate::config::set_setting(cx, "defaultClaudeAccountId", json!("w"));
        });
        change(&view, cx, |ws, _, cx| ws.launcher.reload(&cx.global::<AppConfig>().0.config));
        let own = trunkr_core::own_login::OWN_LOGIN;
        let rows = look(&all, now, cx);
        assert_eq!(rows[0], format!("Codex [{own}]"));
        assert_eq!(rows[1..3], ["Claude Code [Work]", "OpenCode"]);
        assert_eq!(rows[3..], ["Gemini CLI", "GitHub Copilot", "--", settings]);
        let start = change(&view, cx, |ws, _, cx| read(ws.start_agent_items(None, cx)));
        assert_eq!(start[..3], rows[..3]);
        assert_eq!(start[3..], ["More agents"]);

        let limit = |pct| Limit { key: "five_hour".into(), pct, resets_at: None };
        let read_now = |key: &str, pct| Candidate {
            key: key.into(),
            signed_in: true,
            allowed: true,
            identity: None,
            has_provider: true,
            billed: false,
            usage: Some(Usage {
                at: trunkr_core::clock::epoch_now_ms() as f64,
                limits: vec![limit(pct)],
                resets: Vec::new(),
            }),
        };
        let plans = [read_now("p", 60), read_now("claude:system", 100)];
        cx.update(|_, cx| plans_read(trunkr_pulse::Agent::Claude, &plans, cx));
        let list = |named, cx: &mut gpui::VisualTestContext| {
            change(&view, cx, |ws, _, cx| ws.account_rows(find("claude"), named, None, cx))
        };
        let rows = list(false, cx);
        let full = format!("{own} [full]");
        assert_eq!(read(rows.clone()), ["Work", &full, "Play [40% left]"]);
        // A flat list has the shape of the agents' own: the agent, then the account with its plan.
        let full = format!("Claude Code [{own} \u{b7} full]");
        let play = "Claude Code [Play \u{b7} 40% left]";
        assert_eq!(read(list(true, cx)), ["Claude Code [Work]", &full, play]);
        cx.update(|_, cx| crate::config::set_setting(cx, "defaultClaudeAccountId", json!("p")));
        let rows_of = |cx: &mut _| change(&view, cx, |ws, _, cx| read(ws.agent_items(None, cx)));
        assert_eq!(rows_of(cx)[1], play);
        cx.update(|_, cx| crate::config::set_setting(cx, "defaultClaudeAccountId", json!("w")));

        // Each start notes the folder of its account; the agent's own login has none.
        let under = |started: usize, cx: &mut gpui::VisualTestContext| {
            crate::workspace::failover::tests::until(cx, "the agent", |_| {
                two.starts.lock().unwrap().len() == started
            });
            two.starts.lock().unwrap().last().unwrap().profile.clone()
        };
        pick(rows.clone(), own, cx);
        assert_eq!(under(1, cx), None);
        pick(rows, "Play", cx);
        assert!(under(2, cx).is_some_and(|folder| folder.ends_with("p")));
        let row = change(&view, cx, |ws, _, cx| ws.agent_items(None, cx).swap_remove(1));
        let MenuItem::Submenu { on_select: Some(usual), .. } = row else { panic!("no choice") };
        cx.update(|window, cx| usual(window, cx));
        assert!(under(3, cx).is_some_and(|folder| folder.ends_with("w")));
    }

    /// A worktree can be removed from the rows of a repository the user trusted, but for the
    /// project's own folder, whose row says why not.
    #[gpui::test]
    fn a_menu_offers_what_its_row_can_do(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        for trusted in [false, true] {
            repository(&all, trusted, cx);
            let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
                "grid": {"rows": 1, "cols": 1}}]);
            let (view, cx) = window(entries, vec![tab(1, "1", &all[0], None)], cx);
            change(&view, cx, |ws, _, cx| {
                let keep = ["Trust", "New worktree", "Change folder", "Find folder"];
                let project = among(ws.workspace_menu_items("shop", cx), &keep);
                let first = if trusted { "New worktree\u{2026}" } else { "Trust\u{2026}" };
                assert_eq!(project, [first, "Change folder\u{2026}"]);
                let place = ws.place_at((0, 0));
                let new = among(ws.new_tab_items(place, cx), &["Terminal", "New worktree"]);
                assert_eq!(new.len(), if trusted { 2 } else { 1 }, "{new:?}");
                let checkout = |folder: &String| RowMenu::Checkout("shop".into(), folder.clone());
                if trusted {
                    let remove = ["Copy branch", "Remove worktree"];
                    let of = |ws: &Workspace, folder, cx: &mut _| {
                        among(ws.place_menu(&checkout(folder), cx), &remove)
                    };
                    let own = ["Copy branch", "Remove worktree\u{2026} (off) (red)"];
                    assert_eq!(of(ws, &all[0], cx), own);
                    let linked = ["Copy branch", "Remove worktree\u{2026} (red)"];
                    assert_eq!(of(ws, &all[1], cx), linked);
                }
            });
        }
    }

    /// A project whose folder is not here starts nothing and says where to look for it.
    #[gpui::test]
    fn a_missing_projects_menu_finds_its_folder(cx: &mut TestAppContext) {
        let entries = json!([{"id": "shop", "name": "Shop", "rootCwd": "/no/such/shop",
            "grid": {"rows": 1, "cols": 1}}]);
        let (view, cx) = window(entries, vec![tab(1, "1", "/elsewhere", None)], cx);
        change(&view, cx, |ws, _, cx| {
            let keep =
                ["New agent", "Terminal", "Find folder", "Change folder", "Open folder", "Hide"];
            let menu = among(ws.workspace_menu_items("shop", cx), &keep);
            let off = ["New agent (off)", "Terminal (off)"];
            let want = [off[0], off[1], "Hide", "Find folder\u{2026}", "Open folder (off)"];
            assert_eq!(menu, want);
        });
    }

    /// A project's menu has "Library…", which says how many of the installed entries it gets and
    /// opens the Library with a tick for each.
    #[gpui::test]
    fn a_projects_menu_opens_the_library_on_it(cx: &mut TestAppContext) {
        if !Flags::this_build().mcp_library {
            return;
        }
        let entries = json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]);
        let (view, cx) = window(entries, vec![tab(1, "1", "/elsewhere", None)], cx);
        let row = |cx: &mut gpui::VisualTestContext| {
            change(&view, cx, |ws, _, cx| among(ws.workspace_menu_items("a", cx), &["Library"]))
        };
        assert_eq!(row(cx), ["Library\u{2026} [All]"]);
        cx.update(|_, cx| {
            let server = |id: &str, but: &[&str]| {
                json!({"id": id, "name": id, "on": true,
                "url": "https://mcp.example.com", "projects": {"but": but}})
            };
            let servers = [server("git", &[]), server("time", &["b"]), server("notes", &["a"])];
            crate::config::set_setting(cx, trunkr_core::mcp_library::KEY, json!(servers));
        });
        assert_eq!(row(cx), ["Library\u{2026} [2]"]);
        let items = change(&view, cx, |ws, _, cx| ws.workspace_menu_items("a", cx));
        pick(items, "Library\u{2026}", cx);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| view.read(cx).on_library()));
        let ticks = ["git", "time", "notes"].map(|id| format!("lib-tick-server-{id}"));
        for tick in ticks {
            let tick: &'static str = tick.leak();
            assert!(cx.debug_bounds(tick).is_some(), "{tick}");
        }
    }

    /// A new name reaches the entry and its open tab.
    #[gpui::test]
    fn a_projects_menu_renames_it(cx: &mut TestAppContext) {
        let entries = json!([{"id": "a", "name": "Net", "rootCwd": "/x"}]);
        let (view, cx) = window(entries, vec![tab(1, "Net", "/x", Some("a"))], cx);
        let items = change(&view, cx, |ws, _, cx| ws.workspace_menu_items("a", cx));
        pick(items, "Rename\u{2026}", cx);
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Web");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.projects.built[0].name, "Web");
            assert_eq!(ws.tab_label(0, cx), "Web");
        });
    }

    /// #642: a tab of no project saves as it is from its row's menu, and is one of a project's then.
    #[gpui::test]
    fn a_loose_tab_is_saved_from_its_menu(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [solo] = &folders(&root, ["solo"]);
        let (view, cx) = window(json!([]), vec![tab(1, "Tab 1", solo, None)], cx);
        let items = change(&view, cx, |ws, _, cx| ws.tab_menu(1, cx));
        let save = "Save tab\u{2026}";
        let close = change(&view, cx, |_, _, cx| {
            let keys = crate::resolved_bindings(Some(&cx.global::<AppConfig>().0.config));
            format!("Close tab [{}] (red)", keys.chord(KeyAction::CloseTab).unwrap())
        });
        assert_eq!(
            read(items.clone()),
            ["Rename\u{2026}", save, "Make it a project\u{2026}", "--", close.as_str()]
        );
        pick(items, save, cx);
        cx.simulate_input("Solo");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let id = ws.tabs.tab(0).unwrap().workspace_id.clone().expect("the tab is not saved");
            let saved = trunkr_core::workspaces::find(&cx.global::<AppConfig>().0.config, &id);
            let saved = saved.unwrap();
            assert_eq!(saved["name"], "Solo");
            assert_eq!(trunkr_core::tree::all_leaf_ids(&saved["tree"]), ["pane-1"]);
            assert_eq!(ws.panes_in_tab(0), [1], "the pane left its tab");
        });
    }

    /// The key of "Close tab" closes the tab in front: no other tab's row shows it.
    #[gpui::test]
    fn only_the_front_tabs_row_has_the_key_that_closes_it(cx: &mut TestAppContext) {
        let tabs = vec![tab(1, "One", "/x", None), tab(2, "Two", "/x", None)];
        let (view, cx) = window(json!([]), tabs, cx);
        let close = |pane, cx: &mut gpui::VisualTestContext| {
            let rows = change(&view, cx, |ws, _, cx| read(ws.close_rows(pane, cx)));
            rows.into_iter().find(|row| row.starts_with("Close tab")).unwrap()
        };
        assert!(close(1, cx).starts_with("Close tab ["));
        assert_eq!(close(2, cx), "Close tab (red)");
    }

    /// "Make it a project…" asks for the name over the tab's row, with that of the folder in it, and
    /// Enter makes it one, with the tab in it.
    #[gpui::test]
    fn a_loose_tabs_folder_becomes_a_project(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [solo] = &folders(&root, ["solo"]);
        let (view, cx) = window(json!([]), vec![tab(1, "Tab 1", solo, None)], cx);
        let items = change(&view, cx, |ws, _, cx| ws.tab_menu(1, cx));
        pick(items, "Make it a project\u{2026}", cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        change(&view, cx, |ws, _, cx| {
            assert_eq!(ws.projects.built[0].name, "solo");
            assert_eq!(ws.place_of_tab(0).unwrap().folder, *solo);
            // The entry is a plain terminal: nothing of the tab was saved with it.
            assert!(ws.tabs.tab(0).unwrap().workspace_id.is_none());
            assert_eq!(ws.addable_folder(1), None);
            cx.notify();
        });
    }

    /// #642: a tab whose panes are all out in windows of their own has nothing to save: the row is
    /// greyed out, not a click that does nothing.
    #[gpui::test]
    fn a_tab_with_its_panes_torn_off_saves_nothing(cx: &mut TestAppContext) {
        use crate::workspace::tearoff::tests::{setup, tear_off};
        let (view, cx) = setup(cx);
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.set_workspace(0, None)));
        tear_off(&view, 2, cx);
        tear_off(&view, 1, cx);
        let rows = change(&view, cx, |ws, _, cx| {
            let tab = ws.tabs.tab(0).expect("the tab stays");
            assert!(panes(&tab.tree).is_empty(), "a pane is left in the tab");
            read(ws.tab_menu(ws.panes_in_tab(0)[0], cx))
        });
        assert!(rows.iter().any(|r| r == "Save tab\u{2026} (off)"), "{rows:?}");
    }
}
