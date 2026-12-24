//! Screenshot mode (#762), for sharing the screen: while it is on, the sidebar, the title bar,
//! the pane headers, Home, the picker and the Connection menus (#944) name no host, user name or
//! folder. A pane keeps one of the app's own first names and is called by its number otherwise, a
//! plain tab by its place, an SSH target and a Claude account by their kind, the account button
//! "Account"; a folder is left out, and so is a saved workspace marked private. A saved
//! workspace named after its folder is called by its place too (#802). What the panes print is
//! left as it is, and so is Settings. One key turns it on and off for every window, and the
//! title bar says so while it is on. Not saved: every start begins with it off.
//!
//! Settings chooses which of hosts, user names and folders it hides ([`Kind`], #944): a value
//! shows as it is while the mode is off, or while every kind it can name is switched off. What is
//! none of them (a pane's own name, a private workspace, what agents do) is hidden whenever the
//! mode is on.

use gpui::{
    App, ClickEvent, Context, FontWeight, Global, SharedString, Window, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::keybindings::{Action as KeyAction, ResolvedBindings};
use manifold_core::layout::PaneId;
use manifold_core::names::PANE_NAMES;
use manifold_core::path_links::{effective_path, ws_link_key};
use manifold_core::picker::{Entry, Target, label_from_cwd};
use manifold_core::tearoff::{Origin, OriginKind};
use manifold_core::workspaces;
use manifold_ui::{MenuItem, Tip, hsla, toast_refused};
use serde_json::{Map, Value};

use super::{ToggleScreenshotMode, Workspace};
use crate::config::AppConfig;
use crate::icons;

/// On or off, for every window of the app.
#[derive(Clone, Copy, Default)]
pub(crate) struct ScreenshotMode(pub(crate) bool);

impl Global for ScreenshotMode {}

/// What screenshot mode can hide, each with its switch in Settings (#944).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Hosts,
    Users,
    Folders,
}

impl Kind {
    pub(crate) const ALL: [Kind; 3] = [Kind::Hosts, Kind::Users, Kind::Folders];

    /// Its switch, `settings.<key>`: hidden unless `false`. Synced, as the title-bar cat's.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Kind::Hosts => "screenshotHideHosts",
            Kind::Users => "screenshotHideUserNames",
            Kind::Folders => "screenshotHideFolders",
        }
    }

    const fn words(self) -> &'static str {
        match self {
            Kind::Hosts => "hosts",
            Kind::Users => "user names",
            Kind::Folders => "folders",
        }
    }
}

/// Whether screenshot mode is on.
pub(crate) fn on(cx: &App) -> bool {
    cx.try_global::<ScreenshotMode>().is_some_and(|m| m.0)
}

/// Whether screenshot mode hides `kind` now: it is on, and the switch for it is not off.
pub(crate) fn hides(cx: &App, kind: Kind) -> bool {
    on(cx) && crate::config::setting(cx, kind.key(), true)
}

/// Whether it hides any of the three: what can name each of them (a plain tab's title) shows as
/// it is only while it hides none.
pub(super) fn hides_any(cx: &App) -> bool {
    Kind::ALL.into_iter().any(|k| hides(cx, k))
}

/// Folder `path` as screenshot mode shows it: none while it hides folders, a home folder as `~`
/// while it hides user names (`C:\Users\ann\src` → `~\src`), else as it is.
pub(crate) fn shown_path(path: &str, cx: &App) -> Option<String> {
    // A network path names its server first (`\\fs01\…`): a host.
    let host = manifold_core::path_links::is_network_path(path) && hides(cx, Kind::Hosts);
    if hides(cx, Kind::Folders) || host {
        None
    } else if hides(cx, Kind::Users) {
        Some(home_as_tilde(path))
    } else {
        Some(path.to_owned())
    }
}

/// Whether the name of folder `path` (its last part) shows as it is: not while screenshot mode
/// hides folders, nor while it hides user names and this is a home folder, named after its user.
pub(crate) fn shows_folder_name(path: &str, cx: &App) -> bool {
    shown_path(path, cx).is_some_and(|p| p != "~")
}

/// Whether an SSH target's name or destination (`user@host`) shows as it is: not while screenshot
/// mode hides hosts, nor while it hides user names and the text has one.
pub(crate) fn shows_target(text: &str, cx: &App) -> bool {
    !hides(cx, Kind::Hosts) && !(text.contains('@') && hides(cx, Kind::Users))
}

/// `path` with the home folder it is in as `~`: the folder after a leading `Users` or `home` (after
/// the drive or root), or `/root`. Else as it is.
// shortcut: a home elsewhere (a profile on D:, `/mnt/c/Users/…`) keeps its name; read
// dirs::home_dir() too once one shows up.
fn home_as_tilde(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = trimmed.split(['/', '\\']).collect();
    let is = |at: usize, name: &str| parts.get(at).is_some_and(|p| p.eq_ignore_ascii_case(name));
    // The first `Users` or `home` part, also inside a WSL share (`\\wsl.localhost\Ubuntu\home\…`).
    let homes = |p: &&str| p.eq_ignore_ascii_case("users") || p.eq_ignore_ascii_case("home");
    let under = parts.iter().position(homes).filter(|&at| at + 1 < parts.len());
    let segments = if let Some(at) = under {
        at + 2
    } else if is(1, "root") {
        2
    } else {
        return path.to_owned();
    };
    let seps = trimmed.match_indices(['/', '\\']).map(|(i, _)| i);
    let end = seps.chain([trimmed.len()]).nth(segments - 1).unwrap_or(trimmed.len());
    format!("~{}", &trimmed[end..])
}

/// The chip's tooltip: what the mode hides now; the chord follows it.
fn chip_tip(cx: &App) -> String {
    let kinds: Vec<&str> =
        Kind::ALL.into_iter().filter(|&k| hides(cx, k)).map(Kind::words).collect();
    let what = match kinds.is_empty() {
        true => "pane names".to_owned(),
        false => format!("{} and pane names", kinds.join(", ")),
    };
    format!(
        "Hides {what} in the sidebar, title bar, pane headers, Home and the picker. Not what the \
         panes print. Click to turn off"
    )
}

/// Pane `id`'s name `name` as screenshot mode shows it: one of the app's own first names as it
/// is, any other (typed, an agent's, a session's title) by the pane's number.
pub(super) fn pane_name(name: &str, id: PaneId) -> String {
    if PANE_NAMES.contains(&name) { name.to_owned() } else { format!("Pane {id}") }
}

/// Whether saved workspace `w` keeps its name in screenshot mode: not a private one, nor one
/// named after its folder (New workspace and its edit take the folder's when none is typed, and a
/// user folder's name is the user's, #802), the synced one's or this device's re-link's, while
/// the mode hides that folder's name ([`shows_folder_name`]).
pub(super) fn keeps_name(w: &Value, cx: &App) -> bool {
    let name = w["name"].as_str().unwrap_or_default().trim().to_lowercase();
    let synced = w["rootCwd"].as_str().unwrap_or_default();
    let key = ws_link_key(w["id"].as_str().unwrap_or_default());
    let here = cx.try_global::<AppConfig>().map(|c| effective_path(&c.0.config, synced, &key));
    let named_after = |folder: &str| {
        label_from_cwd(folder).trim().to_lowercase() == name && !shows_folder_name(folder, cx)
    };
    !workspaces::is_private(w) && !named_after(synced) && !here.is_some_and(named_after)
}

/// Closed saved workspace `w`'s name where the sidebar lists it, the `n`th closed one: in
/// screenshot mode by its place, unless it [`keeps_name`].
pub(super) fn closed_name(w: &Value, n: usize, cx: &App) -> String {
    if on(cx) && !keeps_name(w, cx) {
        return format!("Workspace {n}");
    }
    w["name"].as_str().unwrap_or_default().to_owned()
}

/// The connection chip's value: an SSH target by its kind ([`shows_target`]), a local shell as it
/// is.
pub(super) fn connection(value: String, cx: &App) -> String {
    if value.starts_with('\u{21c5}') && !shows_target(&value, cx) {
        "\u{21c5} SSH".into()
    } else {
        value
    }
}

/// SSH target `name`, the `n`th of a list: as it is, or by its place ([`shows_target`]).
pub(crate) fn target_name(name: String, n: usize, cx: &App) -> String {
    if shows_target(&name, cx) { name } else { format!("SSH {n}") }
}

/// The account chip's value: System as it is, an account (often an email) by its kind while the
/// mode hides user names.
pub(super) fn account(value: String, cx: &App) -> String {
    if hides(cx, Kind::Users) && value != "System" { "Account".into() } else { value }
}

/// A torn-off pane's name `name` and where it came from, as its window shows them, its OS title
/// (taskbar, Alt+Tab) too: in screenshot mode the pane as [`pane_name`] names it, a workspace it
/// came from by its kind, and a tab as the sidebar shows a plain tab's title.
pub(super) fn torn_off(name: &str, from: &Origin, pane: PaneId, cx: &App) -> (String, Origin) {
    if !on(cx) {
        return (name.to_owned(), from.clone());
    }
    let label = match from.kind {
        OriginKind::Workspace => "Workspace".into(),
        OriginKind::Tab if !hides_any(cx) => from.label.clone(),
        OriginKind::Tab => "Tab".into(),
    };
    (pane_name(name, pane), Origin { label, kind: from.kind })
}

/// Picker entry `entry`, the `n`th row, as screenshot mode shows its two lines: a folder, a saved
/// workspace and an SSH target as Home and the Connection menus show them. An open pane's are
/// masked where they are made ([`Workspace::open_panes`]).
pub(crate) fn picker_lines(entry: &Entry, n: usize, cx: &App) -> (String, String) {
    let (label, detail) = (entry.label.clone(), entry.detail.clone());
    if !on(cx) {
        return (label, detail);
    }
    match &entry.target {
        Target::Folder { path, .. } => {
            let label = if shows_folder_name(path, cx) { label } else { format!("Folder {n}") };
            (label, shown_path(path, cx).unwrap_or_default())
        }
        Target::Workspace { id } => {
            let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
            let w = config.and_then(|c| workspaces::find(c, id));
            let label =
                if w.is_some_and(|w| keeps_name(w, cx)) { label } else { format!("Workspace {n}") };
            // Its path, after "hidden · " for a hidden one: only that prefix comes off, as a
            // folder's own name may hold " · ".
            let path = detail.strip_prefix("hidden \u{b7} ").unwrap_or(&detail);
            let head = &detail[..detail.len() - path.len()];
            let detail = match shown_path(path, cx) {
                Some(path) => format!("{head}{path}"),
                None => head.trim_end_matches(" \u{b7} ").to_owned(),
            };
            (label, detail)
        }
        Target::Ssh { .. } => {
            let detail = if shows_target(&detail, cx) { detail } else { String::new() };
            (target_name(label, n, cx), detail)
        }
        Target::Action { .. }
        | Target::Layout { .. }
        | Target::Duplicate { .. }
        | Target::BlockPane { .. }
        | Target::Pane { .. } => (label, detail),
    }
}

impl Workspace {
    /// The key and the title bar's chip: on, or off again, in every window.
    pub(super) fn toggle_screenshot_mode(
        &mut self,
        _: &ToggleScreenshotMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = ScreenshotMode(!on(cx));
        cx.set_global(next);
        // Home and the account button read it too; a torn-off window follows the notify.
        cx.refresh_windows();
        cx.notify();
    }

    /// Pane `id`'s name where the sidebar and the headers show it.
    pub(super) fn shown_pane_label(&self, id: PaneId, cx: &App) -> SharedString {
        let name = self.pane_label(id);
        if on(cx) { pane_name(&name, id).into() } else { name }
    }

    /// Pane `id`'s folder where its header shows it: none on an SSH pane, whose target is on its
    /// connection chip, and none while screenshot mode hides its name.
    pub(super) fn shown_folder(&self, id: PaneId, cx: &App) -> Option<String> {
        let on_ssh = self.panes.get(&id).is_some_and(|p| p.launch.ssh.is_some());
        self.shown_place(id, cx).filter(|_| !on_ssh)
    }

    /// Pane `id`'s folder, or its SSH target, as screenshot mode shows it: none while it hides
    /// that one.
    pub(super) fn shown_place(&self, id: PaneId, cx: &App) -> Option<String> {
        let p = self.panes.get(&id)?;
        let shown = match &p.ssh_label {
            Some(target) => shows_target(target, cx),
            None => shows_folder_name(&p.git.reported().unwrap_or(&p.cwd).to_string_lossy(), cx),
        };
        self.folder_label(id).filter(|_| shown)
    }

    /// Tab `index`'s title where the sidebar and Activity show it: a plain tab of one pane by
    /// that pane's name once it has one of its own (#976, [`manifold_core::layout::Tabs::shown_title`]). In
    /// screenshot mode a saved workspace's tab keeps a name the user gave it ([`keeps_name`]); a
    /// plain tab's title is a folder (a home folder's is the user's name) or a host, so it is its
    /// place in the list while the mode hides any of them, and never a pane's name.
    pub(super) fn shown_tab_title(&self, index: usize, cx: &App) -> SharedString {
        if !on(cx) {
            return self.tabs.shown_title(index).to_owned().into();
        }
        let title = self.tabs.title(index);
        let keeps = match self.saved_of_tab(index, cx) {
            Some(w) => keeps_name(w, cx),
            None => !hides_any(cx),
        };
        if keeps { title.to_owned().into() } else { format!("Tab {}", index + 1).into() }
    }

    /// Saved workspace `id`'s name as the sidebar shows it, for a question about it (#834): its
    /// tab's title while it is open, else its closed row's. One the sidebar does not list (a
    /// private one, from Home) by its own name, as Home shows it.
    pub(super) fn shown_workspace_name(&self, id: &str, cx: &App) -> String {
        if let Some(index) = self.tabs.tab_of_workspace(id) {
            return self.shown_tab_title(index, cx).into();
        }
        let (_, _, closed, hidden) = self.listed_workspaces(cx);
        let mut listed = closed.iter().chain(&hidden).enumerate();
        if let Some((n, w)) = listed.find(|(_, w)| w["id"] == id) {
            return closed_name(w, n + 1, cx);
        }
        let config = cx.try_global::<AppConfig>().map(|c| &c.0.config);
        let found = config.and_then(|c| workspaces::find(c, id));
        found.and_then(|w| w["name"].as_str()).unwrap_or_default().to_owned()
    }

    /// Whether screenshot mode leaves tab `index` out of the sidebar: it shows a private saved
    /// workspace. For the lists that take any tab, as Put away (#763) does.
    pub(super) fn tab_left_out(&self, index: usize, cx: &App) -> bool {
        on(cx) && self.saved_of_tab(index, cx).is_some_and(workspaces::is_private)
    }

    /// The saved workspace tab `index` shows, if it still exists.
    fn saved_of_tab<'a>(&self, index: usize, cx: &'a App) -> Option<&'a Value> {
        let id = self.tabs.tab(index)?.workspace_id.as_deref()?;
        workspaces::find(&cx.try_global::<AppConfig>()?.0.config, id)
    }

    /// The title bar's sign while screenshot mode is on; a click turns it off.
    pub(super) fn screenshot_chip(
        &self,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        if !on(cx) {
            return None;
        }
        let chip = div()
            .id("screenshot-chip")
            .debug_selector(|| "screenshot-chip".into())
            // A button in the drag area must not move the window.
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(24.0))
            .px(px(10.0))
            .ml(px(6.0))
            .rounded_full()
            .border_1()
            .border_color(hsla(t.accent.with_alpha(0.45)))
            .bg(hsla(t.accent.with_alpha(0.14)))
            .hover(|s| s.bg(hsla(t.accent.with_alpha(0.26))))
            .cursor_pointer()
            .whitespace_nowrap()
            .text_size(px(tokens::UI_FONT_SM))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.accent))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_screenshot_mode(&ToggleScreenshotMode, window, cx)
            }))
            .child(icons::icon(icons::LOCK, 12.0).text_color(hsla(t.accent)))
            .child("Screenshot mode");
        let tip = bindings.labeled(&chip_tip(cx), KeyAction::ScreenshotMode);
        Some(Tip::new("screenshot-chip-tip", tip, chip).flex_none())
    }
}

/// "Private" in a saved workspace's menu: a ✓ switch. Screenshot mode does not list a private
/// workspace. A key of the workspace's own, so it syncs with it.
pub(super) fn private_row(
    config: &Map<String, Value>,
    id: &str,
    cx: &Context<Workspace>,
) -> MenuItem {
    let private = workspaces::find(config, id).is_some_and(workspaces::is_private);
    let (id, this) = (id.to_owned(), cx.weak_entity());
    MenuItem::item("Private", move |window, cx| {
        let mut gone = false;
        crate::config::update(cx, |c| {
            workspaces::set_private(c, &id, !private).unwrap_or_else(|_| {
                gone = true;
                c.clone()
            })
        });
        if gone {
            toast_refused(window, cx, super::home::GONE);
        }
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .current(private)
    .tip("Not listed in screenshot mode")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Shell;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::{Tabs, leaf_id};
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;
    use manifold_pulse::activity_log::Entry;
    use manifold_pulse::inbox::label as inbox_label;
    use manifold_pulse::{PulseInfo, Status};
    use serde_json::json;

    /// What a pane and its tab say where the user works: a host, a user name, a folder.
    const SECRET: &str = "root@prod-db-7:/home/lukas/acme";

    /// Two tabs in a drawn window with the keys bound: a plain one with pane 1, named and titled
    /// [`SECRET`], and one on the saved workspace "Ops" (pane 2, named Gustav).
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let ops = json!({"id": "ops", "name": "Ops", "rootCwd": "/srv/backend"});
        file.config.insert("workspaces".into(), json!([ops]));
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
            cx.bind_keys(crate::key_bindings(None));
        });
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                vec![(1, PaneLaunch::default()), (2, PaneLaunch::default())];
            let mut tabs = Tabs::new(&ids[..1], 1);
            tabs.open_tab(2, &PaneLaunch::default());
            tabs.select(0);
            let none = || "none".to_owned();
            let shells = ids
                .iter()
                .map(|(id, launch)| {
                    let shell = Shell::start_pane(
                        Err(none()),
                        Some(none()),
                        manifold_core::theme_file::Palette::builtin(ThemeId::default()),
                    );
                    (*id, launch.clone(), shell.unwrap())
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws.tabs.rename_tab(0, SECRET);
            ws.tabs.rename(1, SECRET);
            ws.tabs.set_workspace(1, Some(("ops".into(), "/srv/backend".into())));
            ws.tabs.rename_tab(1, "Ops");
            ws.tabs.rename(2, "Gustav");
            ws.sidebar.visible = true;
            ws
        });
        cx.update(|window, cx| {
            window.activate_window();
            let focus = view.read(cx).panes[&1].view.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        });
        draw(cx);
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// The screenshot mode key as bound by default.
    fn press_key(cx: &mut VisualTestContext) {
        let resolved = crate::resolved_bindings(None);
        let key = crate::stroke_of(&resolved, KeyAction::ScreenshotMode).expect("a default key");
        cx.simulate_keystrokes(&key);
        draw(cx);
    }

    /// Every name the sidebar and the headers show, with the folders the headers show.
    fn shown(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let mut names = vec![ws.shown_tab_title(0, cx).to_string()];
            names.extend([1, 2].map(|id| ws.shown_pane_label(id, cx).to_string()));
            names.extend(ws.shown_folder(1, cx));
            // The title bar's Activity: its list, and what the agents did.
            let listed = ws.with_inbox_panes(cx, |p| p.iter().map(inbox_label).collect::<Vec<_>>());
            names.extend(listed);
            names.extend(ws.shown_log(usize::MAX, cx).into_iter().flat_map(|e| [e.label, e.text]));
            // The side panel's Activity (#760): each agent's card.
            let cards = ws.activity_agents(cx).into_iter();
            names.extend(cards.flat_map(|r| [r.name, r.tab, r.state, r.detail]));
            names
        })
    }

    /// #944's three kinds: a host, a user name and a folder. Not SECRET's words: the picker and
    /// the Connection menu list this machine's `~/.ssh/config` hosts too.
    const HOST: &str = "prod-db-7";
    const USER: &str = "kq-user";
    const FOLDER: &str = "acme-q9";

    /// What Home, the picker and the Connection menus name (#944): a recent folder in [`USER`]'s
    /// home, a pinned saved workspace named after its folder [`FOLDER`], and an SSH profile
    /// named [`HOST`] that logs in as [`USER`].
    fn fill(cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("recents".into(), json!([format!("/home/{USER}/{FOLDER}")]));
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                let root = format!("/srv/{FOLDER}");
                saved.push(json!({"id": "q9", "name": FOLDER, "rootCwd": root, "pinned": true}));
                let profile = json!({"id": "p1", "name": HOST, "host": HOST, "user": USER});
                c.insert("sshProfiles".into(), json!([profile]));
                c
            })
        });
        draw(cx);
    }

    fn set_mode(on: bool, cx: &mut VisualTestContext) {
        cx.update(|_, cx| cx.set_global(ScreenshotMode(on)));
        draw(cx);
    }

    /// Everything [`shown`] reads, and what Home, the picker (all of it, as Home's SSH row
    /// opens it on `@`), pane 1's Connection menu and the two chips say.
    fn everything(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        let mut all = shown(view, cx);
        all.extend(cx.update(|_, cx| view.read(cx).home.read(cx).shown_texts(cx)));
        for query in ["", "@"] {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.toggle_picker(query, None, window, cx))
            });
            let picker = cx.update(|_, cx| view.read(cx).open.picker.as_ref().unwrap().0.clone());
            all.extend(cx.update(|_, cx| picker.read(cx).shown_lines(cx)));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.toggle_picker(query, None, window, cx))
            });
        }
        let menu = cx.update(|_, cx| view.update(cx, |ws, cx| ws.connection_list(1, cx)));
        all.extend(menu.into_iter().filter_map(|i| match i {
            MenuItem::Item { label, .. } => Some(label.to_string()),
            _ => None,
        }));
        cx.update(|_, cx| {
            all.push(connection(format!("\u{21c5} {USER}@{HOST}"), cx));
            all.push(account(format!("{USER}@example.com"), cx));
        });
        all
    }

    /// #944: WHEN screenshot mode is on THEN Home's recent folders and SSH picker and the panes'
    /// Connection menus show no host, user name or folder path, as the sidebar does.
    #[gpui::test]
    fn on_home_the_picker_and_the_connection_menu_name_no_host_user_or_folder(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = setup(cx);
        fill(cx);
        let before = everything(&view, cx);
        for word in [HOST, USER, FOLDER, "/home/", "/srv/"] {
            assert!(before.iter().any(|t| t.contains(word)), "the setup shows no {word}");
        }
        set_mode(true, cx);
        let after = everything(&view, cx);
        for word in [HOST, USER, FOLDER, "/home/", "/srv/", "~"] {
            assert!(after.iter().all(|t| !t.contains(word)), "{word} shows: {after:?}");
        }
        // Each by its place, as the sidebar names a tab ("Ops" is the first, and keeps its name).
        for name in ["Folder 1", "Workspace 2", "Pinned 1", "SSH 1"] {
            assert!(after.iter().any(|t| t == name), "no {name}: {after:?}");
        }
    }

    /// #944 review: in the picker a saved workspace's folder whose own name holds " · " stays
    /// hidden, and with folder paths shown a private workspace's folder is no recent folder there,
    /// as on Home.
    #[gpui::test]
    fn the_picker_hides_a_dotted_folder_and_a_private_workspaces_folder(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let secret = "/srv/zz-private";
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("recents".into(), json!([secret]));
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                let dotted = format!("/srv/{FOLDER} \u{b7} old/api");
                saved.push(json!({"id": "d1", "name": "d", "rootCwd": dotted}));
                saved.push(json!({"id": "p1", "name": "p", "rootCwd": secret, "private": true}));
                c
            })
        });
        set_mode(true, cx);
        let hidden = everything(&view, cx);
        assert!(hidden.iter().all(|t| !t.contains(FOLDER)), "the dotted folder shows: {hidden:?}");
        cx.update(|_, cx| crate::config::set_setting(cx, Kind::Folders.key(), json!(false)));
        draw(cx);
        let shown = everything(&view, cx);
        assert!(shown.iter().any(|t| t.contains(FOLDER)), "folder paths are not shown: {shown:?}");
        assert!(shown.iter().all(|t| !t.contains("zz-private")), "private folder shows: {shown:?}");
    }

    /// #944 review: WHEN screenshot mode hides hosts and user names THEN Backspace on an SSH row
    /// reached with the arrows (Home's SSH row opens the picker on `@`) does not spell out its
    /// `user@host` in the field.
    #[gpui::test]
    fn backspace_on_a_hidden_ssh_row_spells_out_no_target(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        fill(cx);
        let field_after_backspace = |on: bool, cx: &mut VisualTestContext| {
            set_mode(on, cx);
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.toggle_picker("@", None, window, cx))
            });
            draw(cx);
            // On the first SSH row, the profile's: the arrows clamp there.
            cx.dispatch_action(crate::picker::SelectUp);
            cx.dispatch_action(manifold_ui::text_input_actions::Backspace);
            draw(cx);
            let picker = cx.update(|_, cx| view.read(cx).open.picker.as_ref().unwrap().0.clone());
            let field = cx.update(|_, cx| picker.read(cx).shown_lines(cx))[0].clone();
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.toggle_picker("@", None, window, cx))
            });
            field
        };
        let plain = field_after_backspace(false, cx);
        assert!(plain.contains(HOST), "the keys did not reach the profile's row: {plain:?}");
        let masked = field_after_backspace(true, cx);
        assert!(!masked.contains(HOST) && !masked.contains(USER), "spelled out: {masked:?}");
    }

    /// #944 design check: the picker numbers a hidden row within its group, as Home does, so the
    /// one host is "SSH 1" below the saved workspaces too.
    #[gpui::test]
    fn the_picker_numbers_a_hidden_row_within_its_group(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        fill(cx);
        set_mode(true, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.toggle_picker("", None, window, cx)));
        let picker = cx.update(|_, cx| view.read(cx).open.picker.as_ref().unwrap().0.clone());
        let lines = cx.update(|_, cx| picker.read(cx).shown_lines(cx));
        for name in ["SSH 1", "Folder 1"] {
            assert!(lines.iter().any(|t| t == name), "no {name}: {lines:?}");
        }
    }

    /// #944: WHEN the user switches "hosts" (or "user names", or "folder paths") off in Settings
    /// THEN screenshot mode shows that kind as it is and still hides the others. A folder in a
    /// home folder shows from `~` while user names are hidden.
    #[gpui::test]
    fn a_kind_switched_off_shows_and_the_others_stay_hidden(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        fill(cx);
        set_mode(true, cx);
        for (kind, word) in [(Kind::Hosts, HOST), (Kind::Users, USER), (Kind::Folders, FOLDER)] {
            cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!(false)));
            draw(cx);
            let shown = everything(&view, cx);
            assert!(shown.iter().any(|t| t.contains(word)), "{kind:?} off, no {word}: {shown:?}");
            for other in [HOST, USER, FOLDER].into_iter().filter(|w| *w != word) {
                assert!(shown.iter().all(|t| !t.contains(other)), "{kind:?} off, {other} shows");
            }
            // What the sidebar cannot tell apart stays hidden: a plain tab, a pane's own name.
            assert!(shown.iter().all(|t| !t.contains("prod-db-7:/home")), "{shown:?}");
            if kind == Kind::Folders {
                let path = format!("~/{FOLDER}");
                assert!(shown.contains(&path), "no {path}: {shown:?}");
            }
            cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!(true)));
        }
    }

    /// #944: WHEN the user never touched the switches THEN screenshot mode hides all three, as
    /// before; one that is not a yes or no counts as untouched.
    #[gpui::test]
    fn untouched_switches_hide_all_three(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx);
        set_mode(true, cx);
        let hidden =
            |cx: &mut VisualTestContext| cx.update(|_, cx| Kind::ALL.map(|k| hides(cx, k)));
        assert_eq!(hidden(cx), [true; 3], "untouched");
        for kind in Kind::ALL {
            cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!("no")));
        }
        assert_eq!(hidden(cx), [true; 3], "not a yes or no");
        set_mode(false, cx);
        assert_eq!(hidden(cx), [false; 3], "off");
    }

    /// #944: WHEN screenshot mode is off THEN every place shows everything, whatever the
    /// switches say.
    #[gpui::test]
    fn off_every_place_shows_everything_whatever_the_switches(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        fill(cx);
        let all = everything(&view, cx);
        assert!(all.iter().any(|t| t.contains(&format!("/home/{USER}/{FOLDER}"))), "{all:?}");
        for value in [true, false] {
            for kind in Kind::ALL {
                cx.update(|_, cx| crate::config::set_setting(cx, kind.key(), json!(value)));
            }
            draw(cx);
            assert_eq!(everything(&view, cx), all, "switches {value}");
        }
    }

    /// A home folder's part of a path: `~`, on either device's rules.
    #[test]
    fn a_home_folder_reads_as_a_tilde() {
        assert_eq!(home_as_tilde("C:\\Users\\ann\\src"), "~\\src");
        assert_eq!(home_as_tilde("/home/ann/"), "~");
        assert_eq!(home_as_tilde("/Users/ann/x/y"), "~/x/y");
        assert_eq!(home_as_tilde("/root"), "~");
        assert_eq!(home_as_tilde("/srv/backend"), "/srv/backend");
        assert_eq!(home_as_tilde("C:\\Users"), "C:\\Users");
        // #944 review: a WSL share's home too.
        assert_eq!(home_as_tilde("\\\\wsl.localhost\\Ubuntu\\home\\ann\\proj"), "~\\proj");
    }

    /// WHEN the key is pressed THEN the mode turns on or off, and the title bar shows while it
    /// is on.
    #[gpui::test]
    fn the_key_turns_it_on_and_off_and_the_title_bar_says_so(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx);
        assert!(cx.debug_bounds("screenshot-chip").is_none(), "on at the start");
        press_key(cx);
        assert!(cx.update(|_, cx| on(cx)), "the key did not turn it on");
        assert!(cx.debug_bounds("screenshot-chip").is_some(), "the title bar does not say so");
        press_key(cx);
        assert!(!cx.update(|_, cx| on(cx)), "the key did not turn it off");
        assert!(cx.debug_bounds("screenshot-chip").is_none(), "the chip stayed");
        // The chip turns it off too.
        press_key(cx);
        let at = cx.debug_bounds("screenshot-chip").expect("the chip");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        draw(cx);
        assert!(!cx.update(|_, cx| on(cx)), "a click on the chip left it on");
    }

    /// WHEN screenshot mode is on THEN no host, user name or folder path shows in the sidebar,
    /// the title bar or a pane header.
    #[gpui::test]
    fn on_no_host_user_or_folder_shows(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // What an agent of pane 1 asked of the tools, logged under the names it had then.
        let asked = Entry {
            at: 0,
            leaf_id: leaf_id(1),
            label: format!("{SECRET} \u{b7} {SECRET}"),
            text: format!("Asked to open {SECRET}"),
            color: None,
        };
        cx.update(|_, cx| view.update(cx, |ws, _| ws.activity_log.add(asked)));
        // Its agent works on a file there: its card in Activity names the file too.
        let editing = PulseInfo {
            status: Status::Working,
            label: "Editing".into(),
            detail: Some(SECRET.into()),
            ..PulseInfo::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(editing, cx));
        });
        let before = shown(&view, cx);
        assert!(before.iter().any(|n| n.contains("prod-db-7")), "the setup shows none: {before:?}");
        assert!(cx.update(|_, cx| view.read(cx).shown_folder(2, cx)).is_some(), "no folder");
        press_key(cx);
        let after = shown(&view, cx);
        for secret in ["prod-db-7", "root", "lukas", "acme", "/"] {
            assert!(after.iter().all(|n| !n.contains(secret)), "{secret} shows: {after:?}");
        }
        assert_eq!(after[..3], ["Tab 1", "Pane 1", "Gustav"], "the app's own name stays");
        assert!(after.contains(&"Pane 1 \u{b7} Tab 1".to_owned()), "{after:?}");
        assert!(after.contains(&"Asked Manifold's tools".to_owned()), "{after:?}");
        assert_eq!(cx.update(|_, cx| view.read(cx).shown_folder(2, cx)), None);
        // A saved workspace's tab keeps the name the user gave it.
        assert_eq!(cx.update(|_, cx| view.read(cx).shown_tab_title(1, cx)), "Ops");
        // An SSH target and an account by their kind, a local shell as it is.
        cx.update(|_, cx| {
            assert_eq!(connection("\u{21c5} root@prod-db-7".into(), cx), "\u{21c5} SSH");
            assert_eq!(connection("Local \u{b7} pwsh".into(), cx), "Local \u{b7} pwsh");
            assert_eq!(account("lukas@example.com".into(), cx), "Account");
            assert_eq!(account("System".into(), cx), "System");
        });
        // A torn-off pane's window and its OS title.
        let from = Origin { label: "/home/lukas".into(), kind: OriginKind::Tab };
        let (name, torn) = cx.update(|_, cx| torn_off(SECRET, &from, 1, cx));
        assert_eq!((name.as_str(), torn.label.as_str()), ("Pane 1", "Tab"));
        // Off again: all as it was.
        press_key(cx);
        assert_eq!(shown(&view, cx), before);
    }

    /// WHEN screenshot mode is on THEN a workspace marked private is not listed.
    #[gpui::test]
    fn on_a_private_workspace_is_not_listed(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // Its row: the open workspace's tab.
        let listed = |cx: &mut VisualTestContext| cx.debug_bounds("tab-row-1").is_some();
        press_key(cx);
        assert!(listed(cx), "a workspace not marked private is left out");
        cx.update(|_, cx| {
            crate::config::update(cx, |c| workspaces::set_private(c, "ops", true).unwrap())
        });
        draw(cx);
        assert!(!listed(cx), "a private workspace is listed");
        // Its name does not reach Activity either.
        assert_eq!(cx.update(|_, cx| view.read(cx).shown_tab_title(1, cx)), "Tab 2");
        // Put away (#763), it is not listed there either.
        cx.update(|_, cx| view.update(cx, |ws, _| assert!(ws.tabs.put_away(1))));
        draw(cx);
        let away = |cx: &mut VisualTestContext| cx.debug_bounds("away-row-1").is_some();
        assert!(!away(cx), "a private workspace is listed as put away");
        press_key(cx);
        assert!(away(cx), "off, it is listed again");
    }

    /// #802: WHEN screenshot mode is on and a saved workspace's name is its folder's name (what
    /// New workspace names it when none is typed, a user folder's being the user's) THEN the
    /// sidebar calls it by its place: an open one "Tab N", a closed one "Workspace N", whose
    /// hover shows the same. A name the user gave it stays; off, every name shows.
    #[gpui::test]
    fn on_a_workspace_named_after_its_folder_shows_no_name(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let home = json!({"id": "home", "name": "ann", "rootCwd": "C:\\Users\\ann"});
        let shouted = json!({"id": "up", "name": "ANN", "rootCwd": "C:\\Users\\ann\\"});
        let notes = json!({"id": "notes", "name": "Notes", "rootCwd": "/home/ann/scratch"});
        // Re-linked on this device to the user folder, and named after it there (an edit).
        let moved = json!({"id": "moved", "name": "ann", "rootCwd": "/srv/api"});
        let (list, more) = (home.clone(), [shouted.clone(), notes.clone(), moved.clone()]);
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                saved.push(list);
                saved.extend(more);
                let here = "C:\\Users\\ann";
                manifold_core::path_links::set_path_link(&c, "workspace:moved", Some(here))
            })
        });
        draw(cx);
        let tab = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).shown_tab_title(1, cx).to_string())
        };
        let closed =
            |w: &Value, cx: &mut VisualTestContext| cx.update(|_, cx| closed_name(w, 2, cx));
        press_key(cx);
        assert_eq!(closed(&home, cx), "Workspace 2", "a closed one named after its folder");
        assert_eq!(closed(&shouted, cx), "Workspace 2", "whatever the case");
        assert_eq!(closed(&notes, cx), "Notes", "a name the user gave it");
        assert_eq!(closed(&moved, cx), "Workspace 2", "named after its folder on this device");
        assert_eq!(tab(cx), "Ops", "an open one the user named");
        // The open one named after its folder too (as New workspace names it).
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                saved[0]["name"] = json!("Backend");
                c
            })
        });
        draw(cx);
        assert_eq!(tab(cx), "Tab 2", "an open one named after its folder");
        press_key(cx);
        let titled = cx.update(|_, cx| view.read(cx).tabs.title(1).to_owned());
        assert_eq!(tab(cx), titled, "off: its tab's name");
        assert_eq!(closed(&home, cx), "ann", "off: its name");
    }

    /// #834: WHEN screenshot mode is on THEN the questions that close or remove a workspace named
    /// after its folder name it as the sidebar does ("Tab N" open, "Workspace N" closed); off,
    /// they name it as before.
    #[gpui::test]
    fn on_the_close_and_remove_questions_name_no_folder(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // The open one named after its folder (/srv/backend), and a closed one after the user's.
        let home = json!({"id": "home", "name": "ann", "rootCwd": "/home/ann"});
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                saved[0]["name"] = json!("Backend");
                saved.push(home);
                // A hidden one, listed after the closed ones: the sidebar's "Workspace 2".
                let old = json!({"id": "old", "name": "ann", "rootCwd": "/x/ann", "hidden": true});
                saved.push(old);
                c
            })
        });
        draw(cx);
        let close = |cx: &mut VisualTestContext| {
            asked(&view, cx, |ws, w, cx| {
                // Its pane runs, so closing it asks: the test's shells never start, and their
                // end comes in through the executor.
                ws.panes.get_mut(&2).unwrap().refusal = None;
                ws.ssh_panes.clear();
                ws.close_tab_of(2, w, cx)
            })
        };
        let remove = |id: &str, cx: &mut VisualTestContext| {
            asked(&view, cx, |ws, w, cx| ws.confirm_remove_as(id.into(), None, w, cx))
        };
        press_key(cx);
        assert_eq!(close(cx), "Close \u{201c}Tab 2\u{201d}?");
        assert_eq!(remove("home", cx), "Remove \u{201c}Workspace 1\u{201d}?");
        assert_eq!(remove("old", cx), "Remove \u{201c}Workspace 2\u{201d}?", "a hidden one");
        cx.update(|_, cx| cx.set_global(ScreenshotMode(false)));
        let titled = cx.update(|_, cx| view.read(cx).tabs.title(1).to_owned());
        assert_eq!(close(cx), format!("Close \u{201c}{titled}\u{201d}?"), "off: its tab's name");
        assert_eq!(remove("home", cx), "Remove \u{201c}ann\u{201d}?", "off: its name");
    }

    /// #961: WHEN screenshot mode is on and folder paths are shown THEN Home lists no folder
    /// that is a private workspace's synced root or its re-linked folder.
    #[gpui::test]
    fn home_lists_neither_folder_of_a_relinked_private_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (synced, here) = ("/srv/zz-synced", "/srv/zz-here");
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                c.insert("recents".into(), json!([synced, here, "/srv/plain"]));
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                saved.push(json!({"id": "p1", "name": "p", "rootCwd": synced, "private": true}));
                manifold_core::path_links::set_path_link(&c, "workspace:p1", Some(here))
            })
        });
        set_mode(true, cx);
        cx.update(|_, cx| crate::config::set_setting(cx, Kind::Folders.key(), json!(false)));
        draw(cx);
        let home = cx.update(|_, cx| view.read(cx).home.read(cx).shown_texts(cx));
        assert!(home.iter().any(|t| t.contains("/srv/plain")), "paths are not shown: {home:?}");
        assert!(home.iter().all(|t| !t.contains("zz-")), "a private folder shows: {home:?}");
    }

    /// #961: WHEN screenshot mode is on and the user clicks × on a Home workspace row, or picks
    /// Remove workspace… in its menu, THEN the question names that row as the row itself shows it.
    #[gpui::test]
    fn homes_remove_question_names_the_row_clicked(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // The open Ops first on Home, then two closed ones named after their folders: Home's
        // "Workspace 2" and "Workspace 3", the sidebar's closed "Workspace 1" and "Workspace 2".
        cx.update(|_, cx| {
            crate::config::update(cx, |c| {
                let mut c = c.clone();
                let saved = c.get_mut("workspaces").and_then(Value::as_array_mut).unwrap();
                saved[0]["lastOpenedAt"] = json!(3000);
                saved.push(json!({"id": "a", "name": "ann", "rootCwd": "/home/ann",
                    "lastOpenedAt": 2000}));
                saved.push(json!({"id": "b", "name": "bob", "rootCwd": "/home/bob",
                    "lastOpenedAt": 1000}));
                c
            })
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        set_mode(true, cx);
        let texts = cx.update(|_, cx| view.read(cx).home.read(cx).shown_texts(cx));
        let question = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let host = manifold_ui::OverlayHost::for_window(window, cx).expect("an overlay");
                host.read(cx).top_dialog_title(cx).map(|t| t.to_string())
            })
        };
        for ix in 1..3 {
            let name = &texts[3 * ix];
            assert_eq!(name, &format!("Workspace {}", ix + 1), "Home's row {ix}: {texts:?}");
            let named = format!("Remove \u{201c}{name}\u{201d}?");
            let selector = ["home-ws-kill-0", "home-ws-kill-1", "home-ws-kill-2"][ix];
            let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            assert_eq!(question(cx).as_deref(), Some(named.as_str()), "row {ix}'s ×");
            cx.simulate_keystrokes("escape");
            draw(cx);
            // Its menu's Remove workspace…, the menu's last row.
            let row = ["home-ws-row-0", "home-ws-row-1", "home-ws-row-2"][ix];
            let at = cx.debug_bounds(row).unwrap_or_else(|| panic!("no {row}")).center();
            cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            draw(cx);
            let last = (0..40).rev().find_map(|i| cx.debug_bounds(format!("menu-row-{i}").leak()));
            cx.simulate_click(last.expect("its menu").center(), gpui::Modifiers::none());
            assert_eq!(question(cx).as_deref(), Some(named.as_str()), "row {ix}'s menu");
            cx.simulate_keystrokes("escape");
            draw(cx);
        }
    }

    /// What the question `ask` opens on top says.
    fn asked(
        view: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        ask: impl FnOnce(&mut Workspace, &mut gpui::Window, &mut Context<Workspace>),
    ) -> String {
        cx.update(|window, cx| view.update(cx, |ws, cx| ask(ws, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let host = manifold_ui::OverlayHost::for_window(window, cx).expect("an overlay");
            host.read(cx).top_dialog_title(cx).expect("no question").to_string()
        })
    }

    /// The Private row marks the workspace, and its ✓ says so.
    #[gpui::test]
    fn the_private_row_marks_the_workspace(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let row = |cx: &mut VisualTestContext| {
            let items =
                cx.update(|_, cx| view.update(cx, |ws, cx| ws.workspace_menu_items("ops", cx)));
            items.into_iter().find_map(|i| match i {
                MenuItem::Item { label, current, on_select, .. } if &*label == "Private" => {
                    Some((current, on_select))
                }
                _ => None,
            })
        };
        let (ticked, pick) = row(cx).expect("no Private row");
        assert!(!ticked);
        cx.update(|window, cx| pick(window, cx));
        cx.run_until_parked();
        let private = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let c = &cx.global::<AppConfig>().0.config;
                workspaces::find(c, "ops").is_some_and(workspaces::is_private)
            })
        };
        assert!(private(cx), "not marked");
        assert!(row(cx).expect("the row").0, "no tick");
        let (_, pick) = row(cx).expect("the row");
        cx.update(|window, cx| pick(window, cx));
        assert!(!private(cx), "still marked");
    }
}
