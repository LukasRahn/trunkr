//! The menus of the sidebar's rows: a new tab in a checkout, a project, a checkout, a closed saved
//! tab and a tab of no project. No shortcut but Ctrl+T's: a chord acts on what the user is in, not on
//! this row.

use gpui::ClipboardItem;
use trunkr_core::layout::panes;
use trunkr_core::path_links::is_network_path;
use trunkr_core::projects::{GitState, Place, Saved, Trouble, branch_name};
use trunkr_core::sftp::visible_name;

use super::projects::RowMenu;
use super::*;
use crate::workspace::pane_agent::NewAgent;
use crate::workspace::{EditWorkspace, OpenPicker};

/// The most agents and the most saved tabs a menu lists itself; more go into a submenu, so the menu
/// keeps to a dozen rows.
const AGENTS: usize = 4;
const SAVED_TABS: usize = 2;

type Act = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

fn item(label: impl Into<SharedString>, f: Act, cx: &Context<Workspace>) -> MenuItem {
    let this = cx.weak_entity();
    MenuItem::item(label, move |window, cx| {
        let _ = this.update(cx, |ws, cx| f(ws, window, cx));
    })
}

fn copy(label: &'static str, text: String) -> MenuItem {
    MenuItem::item(label, move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

impl Workspace {
    /// The installed agents, each a new tab in `place`.
    pub(in crate::workspace) fn agent_items(&self, place: &Place, cx: &mut Context<Self>) -> Vec<MenuItem> {
        crate::agents::look_if_old(cx);
        let found: Vec<_> = crate::agents::found(cx).iter().map(|(def, _)| *def).collect();
        let agent = |def: &'static trunkr_core::agents::AgentDef| {
            let place = place.clone();
            let action = NewAgent { id: Some(def.id.into()), account: None };
            let act: Act = Box::new(move |ws, window, cx| {
                ws.new_agent_in(&action, Some(place.clone()), window, cx)
            });
            item(def.name, act, cx)
        };
        found.into_iter().map(agent).collect()
    }

    /// "New agent" of a project's or a checkout's menu.
    fn agent_menu(&self, place: &Place, cx: &mut Context<Self>) -> MenuItem {
        let agents = self.agent_items(place, cx);
        if agents.is_empty() {
            return MenuItem::item("New agent", |_, _| {}).disabled().right("None found");
        }
        MenuItem::submenu("New agent", agents)
    }

    fn terminal_item(&self, place: &Place, cx: &Context<Self>) -> MenuItem {
        let place = place.clone();
        let act: Act =
            Box::new(move |ws, window, cx| ws.new_tab_in(Some(place.clone()), window, cx));
        item("Terminal", act, cx)
    }

    /// What can be opened in `place`: the menu of a row's ＋.
    pub(super) fn new_tab_items(&self, place: Place, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let mut items = self.agent_items(&place, cx);
        if items.len() > AGENTS {
            let more = items.split_off(AGENTS - 1);
            items.push(MenuItem::submenu("More agents", more));
        }
        let chord = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let terminal = self.terminal_item(&place, cx);
        items.push(match chord.chord(KeyAction::NewTab) {
            Some(chord) => terminal.right(chord.to_owned()),
            None => terminal,
        });
        if Flags::this_build().browser_pane {
            let at = place.clone();
            let act: Act =
                Box::new(move |ws, window, cx| ws.browser_tab_in(Some(at.clone()), window, cx));
            items.push(item("Browser", act, cx));
        }
        let at = place.clone();
        // The hosts are Ctrl+K's, which opens one where the user is.
        let act: Act = Box::new(move |ws, window, cx| {
            ws.go_to_place(at.clone(), window, cx);
            ws.open_picker(&OpenPicker { query: "@".into() }, window, cx);
        });
        items.push(item("SSH\u{2026}", act, cx));
        items.push(MenuItem::Separator);
        items.extend(self.saved_items(&place, cx));
        let folder = place.folder.clone();
        let act: Act =
            Box::new(move |ws, window, cx| ws.new_saved_tab(folder.clone(), window, cx));
        items.push(item("New saved tab\u{2026}", act, cx));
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
            item(label, act, cx)
        };
        if saved.len() > SAVED_TABS {
            let all = saved.into_iter().map(|saved| row(false, saved)).collect();
            return vec![MenuItem::submenu("Saved tabs", all)];
        }
        saved.into_iter().map(|saved| row(true, saved)).collect()
    }

    /// "New worktree…" of project `at`, in a repository the user trusted.
    fn new_worktree_item(&self, at: usize, cx: &Context<Self>) -> Option<MenuItem> {
        let project = self.projects.built.get(at)?;
        let id = project.id.clone();
        self.trusted_root(&id)?;
        let act: Act = Box::new(move |ws, window, cx| {
            if let Some(root) = ws.trusted_root(&id) {
                // No pane it hangs on: it opens a tab.
                ws.new_worktree(0, root, true, window, cx);
            }
        });
        Some(item("New worktree\u{2026}", act, cx))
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
        let missing = trouble == Some(Trouble::Missing);
        let (id, hidden, folder) = (project.id.clone(), project.hidden, project.folder.clone());
        let on = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let id = id.clone();
            Box::new(move |ws, window, cx| f(ws, &id, window, cx))
        };
        let off = |row: MenuItem| if missing { row.disabled() } else { row };
        let mut items =
            vec![off(self.agent_menu(&place, cx)), off(self.terminal_item(&place, cx))];
        items.extend(self.new_worktree_item(at, cx));
        if trouble == Some(Trouble::Untrusted) {
            items.push(item("Trust\u{2026}", on(Workspace::ask_trust), cx));
        }
        let find = if missing { "Find folder\u{2026}" } else { "Change folder\u{2026}" };
        let hide = if hidden { "Show again" } else { "Hide" };
        let hide_id = id.clone();
        items.extend([
            MenuItem::Separator,
            item("Rename\u{2026}", on(Workspace::ask_rename_entry), cx),
            item(
                hide,
                Box::new(move |ws, window, cx| ws.hide_project(&hide_id, !hidden, window, cx)),
                cx,
            ),
            item(find, on(Workspace::pick_project_folder), cx),
        ]);
        let mut of_agents = Vec::new();
        of_agents.extend(self.about_row(&id, cx));
        of_agents.extend(self.mcp_servers_row(&id, cx));
        // "Sync Claude memory" (#280): this device's switch for its memory notes.
        of_agents.extend(crate::sync::memory_switch(Some(&format!("ws:{id}")), cx));
        if !of_agents.is_empty() {
            items.push(MenuItem::Separator);
            items.append(&mut of_agents);
        }
        items.push(MenuItem::Separator);
        items.extend(folder_items(&folder, missing, cx));
        items.push(MenuItem::Separator);
        items.push(item("Remove project\u{2026}", on(Workspace::ask_remove_project), cx).danger());
        items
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
        let away = matches!(trouble, Some(Trouble::Missing | Trouble::Gone));
        let off = |row: MenuItem| if away { row.disabled() } else { row };
        let rename = folder.to_owned();
        let mut items = vec![
            off(self.agent_menu(&place, cx)),
            off(self.terminal_item(&place, cx)),
            MenuItem::Separator,
            item(
                "Rename\u{2026}",
                Box::new(move |ws, window, cx| ws.ask_rename_checkout(&rename, window, cx)),
                cx,
            ),
        ];
        items.extend(folder_items(folder, away, cx));
        if let Some(branch) = branch_name(checkout) {
            let label = if checkout.branch.is_some() { "Copy branch" } else { "Copy commit" };
            items.push(copy(label, branch));
        }
        // git keeps its main worktree, and the project stands on its own folder.
        let listed = project.git == GitState::Repo && spot.1 > 0 && !checkout.main;
        if let Some(root) = self.trusted_root(id).filter(|_| listed) {
            let gone = trouble == Some(Trouble::Gone);
            let label = if gone { "Clean up\u{2026}" } else { "Remove worktree\u{2026}" };
            let act: Act =
                Box::new(move |ws, window, cx| ws.manage_worktrees(root.clone(), window, cx));
            items.extend([MenuItem::Separator, item(label, act, cx).danger()]);
        }
        items
    }

    /// The menu of a closed saved tab.
    pub(super) fn saved_menu(&self, id: &str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let on = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| -> Act {
            let id = id.to_owned();
            Box::new(move |ws, window, cx| f(ws, &id, window, cx))
        };
        let edit = EditWorkspace { id: id.to_owned() };
        vec![
            item("Open", on(Workspace::open_or_focus), cx),
            MenuItem::Separator,
            item("Rename\u{2026}", on(Workspace::ask_rename_entry), cx),
            item(
                "Edit layout and commands\u{2026}",
                Box::new(move |ws, window, cx| ws.edit_workspace(&edit, window, cx)),
                cx,
            ),
            MenuItem::Separator,
            item("Delete saved tab\u{2026}", on(Workspace::ask_delete_saved), cx).danger(),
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

    pub(super) fn open_tab_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.tab_menu(pane, cx);
        trunkr_ui::open_menu(window, cx, MenuFamily::Context, at, items);
    }

    /// The menu of the tab of no project that holds `pane`.
    fn tab_menu(&self, pane: PaneId, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let on = |f: fn(&mut Workspace, PaneId, &mut Window, &mut Context<Workspace>)| -> Act {
            Box::new(move |ws, window, cx| f(ws, pane, window, cx))
        };
        // One whose panes are all out in windows of their own has nothing to save: the click would
        // do nothing.
        let tab = self.tab_index_of_pane(pane).and_then(|index| self.tabs.tab(index));
        let can_save = tab.is_some_and(|tab| !panes(&tab.tree).is_empty());
        let save = item("Save tab\u{2026}", on(Workspace::prompt_save_tab), cx);
        let mut items = vec![
            item("Rename", on(Workspace::begin_rename_tab), cx),
            if can_save { save } else { save.disabled() },
        ];
        if self.addable_folder(pane).is_some() {
            items.push(item("Add as project", on(Workspace::add_as_project), cx));
        }
        items.extend([
            MenuItem::Separator,
            item("Close tab", on(Workspace::close_tab_of), cx),
        ]);
        items
    }

    /// "MCP servers…" of a project's menu (#631, with the MCP library): which of the installed
    /// servers its agents get. Its value says how many it chose, or "All".
    fn mcp_servers_row(&self, id: &str, cx: &mut Context<Self>) -> Option<MenuItem> {
        if !Flags::this_build().mcp_library {
            return None;
        }
        let chosen = crate::mcp_library::workspace_choice(cx, id);
        let value = chosen.map_or_else(|| "All".to_owned(), |chosen| chosen.len().to_string());
        let id = id.to_owned();
        let act: Act = Box::new(move |ws, window, cx| ws.ask_mcp_servers(&id, window, cx));
        Some(item("MCP servers\u{2026}", act, cx).right(value))
    }
}

/// "Open folder" and "Copy path". `away`: the folder is not there. One on the network is only shown,
/// never looked at.
fn folder_items(folder: &str, away: bool, cx: &Context<Workspace>) -> [MenuItem; 2] {
    let path = folder.to_owned();
    let act: Act =
        Box::new(move |ws, window, cx| ws.open_in_system(path.clone(), window, cx));
    let open = item("Open folder", act, cx);
    let shut = away || folder.is_empty() || is_network_path(folder);
    [if shut { open.disabled() } else { open }, copy("Copy path", folder.to_owned())]
}
