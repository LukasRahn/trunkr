//! Home (Electron's `start-screen.ts` and `home-view.ts` at 1d9af70f, layout "R"): a page under
//! the title bar that covers the sidebar and the panes. Actions on the left with the account
//! button at their foot; on the right the search, the pinned workspaces, the activity calendar
//! (`calendar`, #677: a picked day narrows both lists), and Workspaces | Recent folders side by
//! side. The lists, the search and the keys are `manifold_core::home`; this file
//! draws them and does what a row asks. Opening, creating and editing a workspace and the picker
//! belong to other views (#15, #16): Home asks for them with their actions.
//!
//! The page holds the keyboard, not the search, as in Electron: the first printable key moves
//! into the search with its character, the arrows move the selection (←/→ in the search only
//! once the user has moved it), Enter opens, Esc clears.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;

use gpui::{
    Action, AnyElement, App, ClickEvent, Context, CursorStyle, Div, Entity, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point,
    ScrollHandle, SharedString, Stateful, Subscription, Task, WeakEntity, Window, div,
    linear_color_stop, linear_gradient, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::home::{self as lists, Column, ColumnKeys, NavKey, Selection, Sizes};
use manifold_core::path_links::{effective_path, fav_link_key, is_network_path, ws_link_key};
use manifold_core::picker::label_from_cwd;
use manifold_core::shell::PaneLaunch;
use manifold_core::workspaces::{self, MAX_PINNED, Refused};
use manifold_ui::text_input_actions::{Down, Left, Paste, Right, Up};
use manifold_ui::{
    HoverLook, MenuFamily, ScrollArea, TextFieldEvent, TextInput, Tip, chrome, focus_ring,
    hovering, hsla, open_menu, toast, toast_refused, ui_font,
};
use serde_json::{Map, Value};

use super::{
    EditWorkspace, NewTab, NewWorkspace, OpenFolder, OpenHome, OpenPicker, OpenWorkspace,
    Workspace, screenshot,
};
use crate::config::{self, AppConfig};
use crate::icons::{self, icon};
use manifold_core::clock::epoch_now_ms;

mod calendar;

/// How many recent folders the column lists, and how many the config keeps (`addRecent`).
const RECENTS: usize = 20;
/// Below this window height the Pinned row gives its room to the lists (every pin is a row too).
const PINS_MIN_HEIGHT: f32 = 600.0;
const ACTIONS_WIDTH: f32 = 236.0;
const MAIN_LEFT: f32 = 20.0;
const MAIN_RIGHT: f32 = 26.0;
/// Electron's `start-main` container breakpoint, measured after its padding and actions.
const STACKED_COLUMNS_WIDTH: f32 = 680.0;
const CLEAR: Rgba = Rgba::hexa(0, 0.0);
/// The hover groups of a list row and of a pin card.
const ROW: &str = "start-item";
const PIN: &str = "start-pin";
const PIN_LIMIT: &str = "Home already has as many pinned workspaces as it holds. Unpin one first.";
pub(super) const GONE: &str = "That workspace no longer exists.";

/// A saved workspace as a row of the Workspaces column or a pin card shows it.
struct WsRow {
    w: Value,
    id: String,
    name: String,
    /// Its folder on this device: a re-link wins over the synced one.
    path: String,
    missing: bool,
    open: bool,
    hidden: bool,
}

struct FolderRow {
    label: String,
    path: String,
    missing: bool,
}

impl WsRow {
    /// Its name and folder as Home shows them, `place` its place in its list: in screenshot mode
    /// (#944) one named after its folder by its place, the folder as the mode shows one.
    fn shown(&self, place: String, cx: &App) -> (String, Option<String>) {
        let keeps = !screenshot::on(cx) || screenshot::keeps_name(&self.w, cx);
        (if keeps { self.name.clone() } else { place }, screenshot::shown_path(&self.path, cx))
    }
}

impl FolderRow {
    fn of(f: lists::RecentFolder) -> FolderRow {
        FolderRow { label: label_from_cwd(&f.path), path: f.path, missing: f.missing }
    }

    /// Its name, its path and its tooltip as Home shows them, the `n`th folder: in screenshot
    /// mode (#944) as the mode shows a folder, else by its place.
    fn shown(&self, n: usize, cx: &App) -> (String, String, String) {
        let label = match screenshot::shows_folder_name(&self.path, cx) {
            true => self.label.clone(),
            false => format!("Folder {n}"),
        };
        let path = screenshot::shown_path(&self.path, cx).unwrap_or_default();
        let mut tip = if path.is_empty() { label.clone() } else { format!("{label}\n{path}") };
        if self.missing {
            tip.push_str("\nNot found on this device");
        }
        (label, path, tip)
    }
}

#[derive(Default)]
struct Lists {
    pins: Vec<WsRow>,
    workspaces: Vec<WsRow>,
    folders: Vec<FolderRow>,
    /// Every saved workspace, hidden ones too: what the empty note counts.
    total: usize,
    searching: bool,
    /// The lists are a picked day's (#677).
    picked: bool,
}

pub(super) struct Home {
    focus: FocusHandle,
    search: Entity<TextInput>,
    workspace: WeakEntity<Workspace>,
    sel: Option<Selection>,
    /// The selection moved since the user last typed: until then ←/→ in the search move its caret.
    navigated: bool,
    /// Each column's rows by identity (workspace id, folder path) as last drawn, so a re-render
    /// keeps the selected row rather than its index.
    ws_keys: Vec<String>,
    folder_keys: Vec<String>,
    /// Folders not found on this device, recents and workspace folders, as the last probe said.
    missing: HashSet<String>,
    /// The workspaces open in a tab, and how many tabs are, as of the last show.
    open: HashSet<String>,
    tabs: usize,
    /// The activity calendar's day the lists are narrowed to (#677): its workspaces and folders.
    picked: Option<NaiveDate>,
    home_dir: String,
    ws_scroll: ScrollHandle,
    folder_scroll: ScrollHandle,
    actions_scroll: ScrollHandle,
    /// The running probe; a newer one replaces (and so cancels) it.
    _probe: Task<()>,
    _search: Subscription,
    _activity: Subscription,
}

impl Home {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder("Search workspaces and folders\u{2026}".into(), cx);
            input
        });
        let events = cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            TextFieldEvent::Changed => this.query_changed(cx),
            TextFieldEvent::Submit => {
                this.open_selected(window, cx);
            }
        });
        // A read of the calendar's days ended (#677).
        let activity = cx.observe_global::<calendar::Activity>(|_, cx| cx.notify());
        Home {
            focus: cx.focus_handle(),
            search,
            workspace,
            sel: None,
            navigated: false,
            ws_keys: Vec::new(),
            folder_keys: Vec::new(),
            missing: HashSet::new(),
            open: HashSet::new(),
            tabs: 0,
            picked: None,
            home_dir: dirs::home_dir().map_or(String::new(), |h| h.to_string_lossy().into_owned()),
            ws_scroll: ScrollHandle::new(),
            folder_scroll: ScrollHandle::new(),
            actions_scroll: ScrollHandle::new(),
            _probe: Task::ready(()),
            _search: events,
            _activity: activity,
        }
    }

    /// Home comes up (Electron's `show`): a clean search, nothing selected or picked, the folders
    /// probed again, the calendar's days read again, and the keyboard taken from the pane behind
    /// it.
    pub(super) fn show(
        &mut self,
        open: HashSet<String>,
        tabs: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = open;
        self.tabs = tabs;
        self.search.update(cx, |s, cx| s.set_text("", cx));
        self.sel = None;
        self.navigated = false;
        self.picked = None;
        self.probe(cx);
        calendar::refresh(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> SharedString {
        self.search.read(cx).text()
    }

    /// What its pins, workspaces and recent folders say, tooltips too, as their rows show it.
    #[cfg(test)]
    pub(super) fn shown_texts(&self, cx: &App) -> Vec<String> {
        let shown = self.lists(cx);
        let pins = shown.pins.iter().enumerate().map(|(ix, r)| pin_texts(ix, r, 0, cx));
        let rows = shown.workspaces.iter().enumerate().map(|(ix, r)| workspace_texts(ix, r, cx));
        let folders = shown.folders.iter().enumerate().map(|(ix, f)| f.shown(ix + 1, cx));
        pins.chain(rows).chain(folders).flat_map(|(a, b, c)| [a, b, c]).collect()
    }

    fn lists(&self, cx: &App) -> Lists {
        let Some(config) = config_of(cx) else { return Lists::default() };
        let query = self.query(cx);
        let row = |w: &Value| {
            let id = w["id"].as_str().unwrap_or_default().to_owned();
            let synced = w["rootCwd"].as_str().unwrap_or_default();
            let path = effective_path(config, synced, &ws_link_key(&id)).to_owned();
            WsRow {
                w: w.clone(),
                name: w["name"].as_str().unwrap_or_default().to_owned(),
                missing: self.missing.contains(&path),
                open: self.open.contains(&id),
                hidden: workspaces::is_hidden(w),
                id,
                path,
            }
        };
        let recent = workspaces::recent(config);
        // A picked day lists every workspace and folder Claude Code worked in, hidden ones too.
        let day = self.picked.and_then(|date| calendar::day(cx, date));
        let listed = match day {
            Some(_) => recent.iter().collect(),
            None => lists::listed_workspaces(&recent, &query, |id| self.open.contains(id)),
        };
        let mut rows = lists::missing_last(listed.into_iter().map(row).collect(), |r| r.missing);
        match &day {
            Some(day) => rows.retain(|r| day.folders.iter().any(|f| inside(f, &r.path))),
            None => rows.retain(|r| lists::matches_query(&query, &[&r.name, &r.path])),
        }
        // Screenshot mode lists no private workspace, as the sidebar (#944); its folder stays out
        // of the recents all the same.
        let private = |r: &WsRow| screenshot::on(cx) && workspaces::is_private(&r.w);
        rows.retain(|r| !private(r));
        // A hidden workspace's folder stays out of the recents too: hiding must not bring it back.
        // A private one's synced root as well as its re-linked folder (#961), as the picker.
        let roots: Vec<String> = recent
            .iter()
            .flat_map(|w| {
                let synced = w["rootCwd"].as_str().filter(|_| screenshot::on(cx));
                let synced = synced.filter(|_| workspaces::is_private(w)).map(str::to_owned);
                [Some(row(w).path), synced].into_iter().flatten()
            })
            .collect();
        let roots: Vec<&str> = roots.iter().map(String::as_str).collect();
        let (home, missing) = (&self.home_dir, &self.missing);
        let found = match &day {
            Some(day) => {
                let day_folders: Vec<String> = day.folders.iter().cloned().collect();
                lists::day_folders(&day_folders, &roots, missing, cfg!(windows))
            }
            None => lists::recent_folders(&recents(config), home, &roots, missing, cfg!(windows)),
        };
        let mut folders: Vec<FolderRow> = found.into_iter().map(FolderRow::of).collect();
        folders.retain(|f| lists::matches_query(&query, &[&f.label, &f.path]));
        let mut pins: Vec<WsRow> = workspaces::pinned(config).iter().map(row).collect();
        pins.retain(|r| !private(r));
        Lists {
            pins,
            workspaces: rows,
            folders,
            // No private one in screenshot mode: a search would not find it either.
            total: recent
                .iter()
                .filter(|w| !(screenshot::on(cx) && workspaces::is_private(w)))
                .count(),
            searching: !query.trim().is_empty(),
            picked: day.is_some(),
        }
    }

    /// The rows changed: a new search starts over (the first hit while searching, nothing when
    /// the search was cleared); anything else keeps the selected row by its identity.
    fn sync(&mut self, shown: &Lists, query_changed: bool) {
        let ws: Vec<String> = shown.workspaces.iter().map(|r| r.id.clone()).collect();
        let folders: Vec<String> = shown.folders.iter().map(|f| f.path.clone()).collect();
        self.sel = if query_changed {
            let sizes = Sizes { workspaces: ws.len(), folders: folders.len() };
            shown.searching.then(|| lists::initial_selection(&sizes, Column::Workspaces)).flatten()
        } else {
            let old = ColumnKeys { workspaces: &self.ws_keys, folders: &self.folder_keys };
            let prev = lists::selected_key(self.sel, &old).map(str::to_owned);
            let keys = ColumnKeys { workspaces: &ws, folders: &folders };
            lists::follow_selection(self.sel, prev.as_deref(), &keys)
        };
        self.ws_keys = ws;
        self.folder_keys = folders;
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        // Typing hands ←/→ back to the caret, and a search ends a picked day.
        self.navigated = false;
        if !self.query(cx).is_empty() {
            self.picked = None;
        }
        let shown = self.lists(cx);
        self.sync(&shown, true);
        self.ws_scroll.set_offset(Point::default());
        self.folder_scroll.set_offset(Point::default());
        cx.notify();
    }

    /// Which recents and workspace folders are gone on this device, off the UI thread (a slow
    /// disk can take a moment). Until it answers, the last answer stands.
    fn probe(&mut self, cx: &mut Context<Self>) {
        let Some(config) = config_of(cx) else { return };
        let mut paths = recents(config);
        let day = self.picked.and_then(|date| calendar::day(cx, date));
        paths.extend(day.into_iter().flat_map(|d| d.folders));
        for w in workspaces::recent(config) {
            let id = w["id"].as_str().unwrap_or_default();
            let synced = w["rootCwd"].as_str().unwrap_or_default();
            paths.push(effective_path(config, synced, &ws_link_key(id)).to_owned());
        }
        // A network path is never looked at: it counts as present (`is_network_path`).
        let gone = |p: &String| !p.is_empty() && !is_network_path(p) && !Path::new(p).is_dir();
        let task = cx
            .background_executor()
            .spawn(async move { paths.into_iter().filter(gone).collect::<HashSet<String>>() });
        self._probe = cx.spawn(async move |this, cx| {
            let missing = task.await;
            let _ = this.update(cx, |home, cx| {
                home.missing = missing;
                cx.notify();
            });
        });
    }

    fn nav(&mut self, key: NavKey, cx: &mut Context<Self>) {
        self.navigated = true;
        let sizes = Sizes { workspaces: self.ws_keys.len(), folders: self.folder_keys.len() };
        self.sel = lists::move_selection(self.sel, key, &sizes);
        if let Some(sel) = self.sel {
            match sel.column {
                Column::Workspaces => self.ws_scroll.scroll_to_item(sel.index),
                Column::Folders => self.folder_scroll.scroll_to_item(sel.index),
            }
        }
        cx.notify();
    }

    /// An arrow in the search: ↑↓ always move the selection, ←→ only once the user has moved it
    /// since they typed; otherwise the field moves its caret.
    fn search_arrow(&mut self, key: NavKey, cx: &mut Context<Self>) {
        // While an IME composes they pick its candidate. This runs before the field's own guard.
        if self.search.read(cx).is_composing() || lists::arrow_owned_by_caret(key, self.navigated) {
            return;
        }
        cx.stop_propagation();
        self.nav(key, cx);
    }

    /// Opens the selected row; false when nothing is selected.
    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let keys = ColumnKeys { workspaces: &self.ws_keys, folders: &self.folder_keys };
        let (Some(sel), Some(key)) = (self.sel, lists::selected_key(self.sel, &keys)) else {
            return false;
        };
        let key = key.to_owned();
        let action: Box<dyn Action> = match sel.column {
            Column::Workspaces => Box::new(OpenWorkspace { id: key }),
            Column::Folders => Box::new(OpenFolder { path: key }),
        };
        window.dispatch_action(action, cx);
        true
    }

    /// Esc: clears the search, else the picked day, else the selection, else hands the chords
    /// back from the search to the page. False when there was nothing to do.
    fn escape(&mut self, in_search: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.query(cx).is_empty() {
            self.search.update(cx, |s, cx| s.set_text("", cx));
        } else if let Some(date) = self.picked {
            self.pick(date, cx);
        } else if self.sel.is_some() {
            self.sel = None;
            self.navigated = false;
            cx.notify();
        } else if in_search {
            window.focus(&self.focus, cx);
        } else {
            return false;
        }
        true
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let in_search = self.search.read(cx).is_focused(window);
        let k = &e.keystroke;
        let plain = !k.modifiers.modified();
        if plain && k.key == "escape" {
            if self.escape(in_search, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        // The search's own keys are the field's; its arrows come through `search_arrow`.
        if in_search {
            return;
        }
        let nav = match k.key.as_str() {
            "up" => Some(NavKey::Up),
            "down" => Some(NavKey::Down),
            "left" => Some(NavKey::Left),
            "right" => Some(NavKey::Right),
            _ => None,
        };
        if let Some(nav) = nav.filter(|_| plain) {
            cx.stop_propagation();
            self.nav(nav, cx);
        } else if plain && k.key == "enter" {
            if self.open_selected(window, cx) {
                cx.stop_propagation();
            }
        } else if let Some(text) = typed(e) {
            // The character goes along: the field had no input handler when the key went down,
            // so it would be lost.
            self.search.update(cx, |s, cx| {
                let next = format!("{}{text}", s.text());
                s.set_text(&next, cx);
            });
            window.focus(&self.search.focus_handle(cx), cx);
            cx.stop_propagation();
        }
    }

    /// Home owns paste even before its search is focused; a hidden terminal never receives it.
    fn paste_search(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let text = lists::pasted_query(&text);
        if text.is_empty() {
            return;
        }
        self.search.update(cx, |search, cx| search.insert_text(&text, cx));
        window.focus(&self.search.focus_handle(cx), cx);
    }

    fn pick_folder(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let options =
            PathPromptOptions { files: false, directories: true, multiple: false, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let path = path.to_string_lossy().into_owned();
                let _ = cx.update(|window, cx| {
                    window.dispatch_action(Box::new(OpenFolder { path }), cx);
                });
            }
        })
        .detach();
    }

    /// Back to the tabs: Electron's Resume while tabs are open only closes Home.
    fn resume(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.workspace.update(cx, |ws, cx| ws.activate_in_tab(window, cx));
    }

    /// A workspace row's or pin card's menu at the pointer: the sidebar's own (#582), its remove
    /// question naming it `name` as Home shows it in screenshot mode (#961).
    fn workspace_menu(
        &mut self,
        id: &str,
        name: Option<String>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let items = ws.update(cx, |ws, cx| ws.workspace_menu_items_as(id, name, cx));
        open_menu(window, cx, MenuFamily::Context, at, items);
    }

    /// The re-link chip of a workspace whose folder is missing here (`relinkChip`): the folder
    /// picked becomes this device's folder for it. The card's or row's own click stays its own.
    fn relink_chip(
        &self,
        id: (&'static str, usize),
        workspace: &str,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = ws_link_key(workspace);
        let (text, hover) = (t.text, t.hover);
        // Muted on Home (`#start .start-warn`): with several devices most rows can carry it, and
        // a wall of red read as a fault. The sidebar keeps the danger tint.
        div()
            .id(id)
            .flex_none()
            .px(px(5.0))
            .rounded(manifold_ui::rpx(4.0))
            .border_1()
            .border_color(hsla(t.border_active))
            .hover(move |s| s.bg(hsla(hover)).text_color(hsla(text)))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child("re-link")
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let home = cx.weak_entity();
                super::saved::pick_relink(key.clone(), cx, move |cx| {
                    let _ = home.update(cx, |home, cx| home.probe(cx));
                });
            }))
    }
}

/// Whether folder `path` is in workspace folder `root`, as this device's filesystem compares them.
fn inside(path: &str, root: &str) -> bool {
    lists::inside(path, root, cfg!(windows))
}

fn config_of(cx: &App) -> Option<&Map<String, Value>> {
    cx.try_global::<AppConfig>().map(|c| &c.0.config)
}

/// The recents the column considers, newest first.
fn recents(config: &Map<String, Value>) -> Vec<String> {
    let list = config.get("recents").and_then(Value::as_array).map(Vec::as_slice);
    let recents = list.unwrap_or_default().iter().take(RECENTS).filter_map(Value::as_str);
    recents.map(String::from).collect()
}

/// The text a key press on the page types, when it starts typing (`startsTyping`): a printable
/// key without a chord modifier, AltGr included.
fn typed(e: &KeyDownEvent) -> Option<&str> {
    let k = &e.keystroke;
    let text = k.key_char.as_deref().filter(|t| !t.chars().any(char::is_control))?;
    let m = k.modifiers;
    let key = lists::TypingKey {
        key: text,
        ctrl: m.control,
        alt: m.alt,
        meta: m.platform,
        composing: false,
        alt_graph: m.control && m.alt,
    };
    lists::starts_typing(&key, cfg!(target_os = "macos")).then_some(text)
}

/// A click that asks for `action`: a new tab, or another view's (the wizard, the picker, a
/// workspace opening).
fn ask(action: impl Action) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        window.dispatch_action(action.boxed_clone(), cx)
    }
}

/// Pins or unpins `id`, decided on the config as it is now; a refusal is said (`writePinned`).
pub(super) fn set_pinned(id: &str, pinned: bool, window: &mut Window, cx: &mut App) {
    let mut refused = None;
    config::update(cx, |c| {
        workspaces::set_pinned(c, id, pinned, MAX_PINNED).unwrap_or_else(|r| {
            refused = Some(r);
            c.clone()
        })
    });
    if let Some(r) = refused {
        toast_refused(window, cx, refusal(r));
    }
}

/// Hides or shows `id` and says where it went (`writeHidden`, #1228).
pub(super) fn set_hidden(id: &str, hidden: bool, window: &mut Window, cx: &mut App) {
    let mut refused = None;
    config::update(cx, |c| {
        workspaces::set_hidden(c, id, hidden).unwrap_or_else(|r| {
            refused = Some(r);
            c.clone()
        })
    });
    match refused {
        Some(r) => toast_refused(window, cx, refusal(r)),
        None if hidden => toast(window, cx, "Moved to Hidden"),
        None => toast(window, cx, "Back in Workspaces"),
    }
}

fn refusal(r: Refused) -> &'static str {
    match r {
        Refused::Limit => PIN_LIMIT,
        Refused::Missing => GONE,
    }
}

fn opened_at(w: &Value) -> u64 {
    w["lastOpenedAt"].as_f64().map_or(0, |v| v as u64)
}

impl Workspace {
    /// Ctrl+Shift+H.
    pub(super) fn open_home(&mut self, _: &OpenHome, window: &mut Window, cx: &mut Context<Self>) {
        self.show_home(window, cx);
    }

    /// Under Home, what is open changed: its rows say so, its search and selection stay.
    pub(super) fn refresh_home(&mut self, cx: &mut Context<Self>) {
        let open = self.open_workspaces();
        let tabs = self.tabs.count();
        self.home.update(cx, |home, cx| {
            home.open = open;
            home.tabs = tabs;
            cx.notify();
        });
    }

    /// Home over the sidebar and the panes (Electron's `showStart`): from the chord, the brand,
    /// and whenever the last tab goes.
    pub(super) fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The last tab gone: no workspace's layout under Home (#940).
        self.follow_tab_layout(window, cx);
        let open = self.open_workspaces();
        let tabs = self.tabs.count();
        self.home.update(cx, |home, cx| home.show(open, tabs, window, cx));
        self.page = Some(self.home.clone().into());
        cx.notify();
    }

    /// A new tab with a shell in `path`, a favorite's re-link on this device applied, and the
    /// folder first in the recents (Electron's `openFolderFromStart`).
    pub(super) fn open_folder(
        &mut self,
        action: &OpenFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let link = fav_link_key(&action.path);
        let target = match config_of(cx) {
            Some(c) => effective_path(c, &action.path, &link).to_owned(),
            None => action.path.clone(),
        };
        let launch = PaneLaunch { cwd: Some(PathBuf::from(&target)), ..self.launcher.fresh() };
        let id = self.open_pane(launch.clone(), window, cx);
        self.tabs.open_tab(id, &launch);
        self.activate(id, window, cx);
        config::update(cx, |c| lists::add_recent(c, &target, RECENTS));
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let shown = self.lists(cx);
        self.sync(&shown, false);
        let short = f32::from(window.viewport_size().height) < PINS_MIN_HEIGHT;
        let main_width =
            f32::from(window.viewport_size().width) - ACTIONS_WIDTH - MAIN_LEFT - MAIN_RIGHT;
        let show_pins = !shown.searching && !shown.picked && !shown.pins.is_empty() && !short;
        let pins = show_pins.then(|| self.render_pins(&shown.pins, &t, cx));
        // The calendar steps aside for a search's results, as the pins do.
        let calendar = (!shown.searching && !short)
            .then(|| self.render_calendar(main_width, &t, cx))
            .flatten();
        // Electron's radial glow from the top, as a fall from the top edge.
        let glow = linear_gradient(
            180.0,
            linear_color_stop(hsla(t.text.mix(t.ground, 0.07)), 0.0),
            linear_color_stop(hsla(t.ground), 0.35),
        );
        let main = div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .pt(px(30.0))
            .pr(px(MAIN_RIGHT))
            .pl(px(MAIN_LEFT))
            .child(self.render_search(window, &t, cx))
            .children(pins)
            .children(calendar)
            .child(self.render_columns(&shown, main_width, &t, cx));
        div()
            .track_focus(&self.focus)
            .key_context("Home")
            .capture_action(cx.listener(Self::paste_search))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .bg(glow)
            .font_family(ui_font())
            .text_color(hsla(t.text))
            .child(self.render_actions(&t, cx))
            .child(main)
    }
}

impl Home {
    /// The left column: the actions, and the account button at its foot.
    fn render_actions(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let row = |id, glyph, label, sub| action_row(id, glyph, label, sub, false, t);
        let mut actions = div().flex().flex_col().gap(px(4.0));
        if self.tabs > 0 {
            let hint = lists::resume_hint(self.tabs, 0);
            let resume = action_row("resume", icons::RELOAD, "Resume", hint, true, t);
            let resume = resume.on_click(cx.listener(Self::resume));
            actions = actions.child(hovering("resume", resume, action_look(t)));
        }
        let new = row("new-ws", icons::PLUS, "New workspace", "name \u{b7} folder \u{b7} grid")
            .on_click(ask(NewWorkspace));
        let folder =
            row("folder", icons::FOLDER, "Open folder\u{2026}", "shell in a picked folder")
                .on_click(cx.listener(Self::pick_folder));
        let terminal = row("terminal", icons::SHELL, "Empty terminal", "shell in your home")
            .on_click(ask(NewTab));
        // The launcher's own SSH scope: hosts, profiles and ad-hoc user@host in one place.
        let ssh = row("ssh", icons::SERVER, "SSH", "connect to a host")
            .on_click(ask(OpenPicker { query: "@".into() }));
        // A short window scrolls the column (`.start-lcol`), with the slim bar, rather than cut the
        // account button off; a tall one keeps the button at the foot.
        let column = div()
            .flex()
            .flex_col()
            .min_h_full()
            .pt(px(30.0))
            .pr(px(14.0))
            .pb(px(16.0))
            .pl(px(26.0))
            .child(
                actions
                    .child(hovering("new-ws", new, action_look(t)))
                    .child(hovering("folder", folder, action_look(t)))
                    .child(hovering("terminal", terminal, action_look(t)))
                    .child(hovering("ssh", ssh, action_look(t))),
            )
            .child(div().flex_1().min_h(px(12.0)))
            .child(
                div()
                    .flex_none()
                    .p(px(3.0))
                    .border_1()
                    .border_color(hsla(t.border))
                    .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
                    .bg(hsla(t.bg_elev.mix(CLEAR, 0.7)))
                    .child(super::sidebar::account_button(true, t, cx)),
            );
        div()
            .flex_none()
            .w(px(ACTIONS_WIDTH))
            .min_h(px(0.0))
            .child(ScrollArea::new("home-actions", &self.actions_scroll).child(column))
    }

    /// The search field: Electron's launcher field in a bigger size, with the chord's hint.
    fn render_search(&self, window: &Window, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let focused = self.search.read(cx).is_focused(window);
        // The launcher's chord as bound now (`renderHint`); no hint while it is unbound.
        let bindings = crate::resolved_bindings(config_of(cx));
        let chord = bindings.chord(manifold_core::keybindings::Action::Launcher).map(str::to_owned);
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .h(px(50.0))
            .px(px(16.0))
            .mb(px(22.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(if focused { t.accent } else { t.border_active }))
            .rounded(manifold_ui::rpx(tokens::RADIUS_LG))
            .cursor(CursorStyle::IBeam)
            .when(focused, |d| d.child(focus_ring(tokens::RADIUS_LG, 1.0, t)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.search.focus_handle(cx), cx)
                }),
            )
            .capture_action(cx.listener(|this, _: &Up, _, cx| this.search_arrow(NavKey::Up, cx)))
            .capture_action(
                cx.listener(|this, _: &Down, _, cx| this.search_arrow(NavKey::Down, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &Left, _, cx| this.search_arrow(NavKey::Left, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &Right, _, cx| this.search_arrow(NavKey::Right, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(19.0))
                    .text_color(hsla(t.text_faint))
                    .child("\u{2315}"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .text_color(hsla(t.text))
                    .child(self.search.clone()),
            )
            .children(chord.map(|chord| {
                div()
                    .flex_none()
                    .opacity(0.7)
                    .font_family(manifold_ui::mono_font())
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .whitespace_nowrap()
                    .child(chord)
            }))
    }

    /// The Pinned row: four cards to a row (a sync merge can bring more, and all show).
    fn render_pins(&self, pins: &[WsRow], t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let now = epoch_now_ms();
        let mut grid = div().flex().flex_col().gap(px(10.0)).mb(px(22.0));
        for (at_row, chunk) in pins.chunks(4).enumerate() {
            let mut cards = div().flex().gap(px(10.0));
            for (at, r) in chunk.iter().enumerate() {
                let card = self.pin_card(at_row * 4 + at, r, now, t, cx);
                cards = cards.child(div().flex_1().min_w(px(0.0)).child(card));
            }
            grid = grid.child(cards.children((chunk.len()..4).map(|_| div().flex_1())));
        }
        div().flex_none().child(section_title("Pinned", None, t)).child(grid)
    }

    /// A pinned workspace: its layout beside the name and "1 pane · 5 min ago"; the folder is in
    /// the tooltip.
    fn pin_card(
        &self,
        ix: usize,
        r: &WsRow,
        now: u64,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (name, detail, tip) = pin_texts(ix, r, now, cx);
        let menu_id = r.id.clone();
        let shown = screenshot::on(cx).then(|| name.clone());
        let missing = r.missing;
        let card = div()
            .id(("home-pin", ix))
            .group(PIN)
            .relative()
            .flex()
            .items_center()
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(10.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.border))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .when(missing, |d| d.opacity(0.55).hover(|s| s.opacity(1.0)))
            .when(r.open, |d| d.child(open_stripe(t)))
            .on_click(ask(OpenWorkspace { id: r.id.clone() }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.workspace_menu(&menu_id, shown.clone(), e.position, window, cx)
                }),
            )
            .child(thumb(&r.w, PIN, false, t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w(px(0.0))
                            .child(line(name, tokens::UI_FONT_MD, t.text))
                            .when(r.open, |d| d.child(tag("open", false, t)))
                            .when(missing, |d| {
                                d.child(self.relink_chip(("home-pin-relink", ix), &r.id, t, cx))
                            }),
                    )
                    .child(line(detail, tokens::UI_FONT_XS, t.text_dim)),
            );
        // `.start-pin:hover`, eased.
        let look = HoverLook::bg(t.bg_elev, t.bg_active).border(t.border, t.border_active);
        Tip::new(("home-pin-tip", ix), tip, hovering(("home-pin", ix), card, look))
            .into_any_element()
    }

    /// Workspaces | Recent folders, each scrolling on its own.
    fn render_columns(
        &self,
        shown: &Lists,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let stacked = width <= STACKED_COLUMNS_WIDTH;
        let column_width = if stacked { width } else { (width - 20.0) / 2.0 };
        let now = epoch_now_ms();
        let mut ws_rows = Vec::new();
        for (ix, r) in shown.workspaces.iter().enumerate() {
            ws_rows.push(self.workspace_row(ix, r, now, column_width > 420.0, t, cx));
        }
        if ws_rows.is_empty() {
            let note = if shown.picked {
                "No saved workspace that day."
            } else {
                lists::workspaces_empty_note(shown.searching, shown.total)
            };
            ws_rows.push(empty_note(note, t));
        }
        let mut folder_rows = Vec::new();
        for (ix, f) in shown.folders.iter().enumerate() {
            folder_rows.push(self.folder_row(ix, f, t, cx));
        }
        if folder_rows.is_empty() {
            let note = if shown.picked {
                "No other folder that day."
            } else if shown.searching {
                "No folder matches."
            } else {
                "Folders you open will show up here."
            };
            folder_rows.push(empty_note(note, t));
        }
        // `.start-list`: `padding: 0 4px 20px 0` (a row's own 4 px margin is part of the 20) and a
        // stable gutter.
        let list = |id: &'static str, handle: &ScrollHandle| {
            ScrollArea::new(id, handle).stable_gutter().padding(4.0, 16.0)
        };
        let ws = list("home-ws", &self.ws_scroll).children(ws_rows);
        let folders = list("home-folders", &self.folder_scroll).children(folder_rows);
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .when(stacked, |d| d.flex_col())
            .gap(px(if stacked { 14.0 } else { 20.0 }))
            .child(column("Workspaces", shown.workspaces.len(), ws, t))
            .child(column("Recent folders", shown.folders.len(), folders, t))
    }

    /// A workspace's row: its layout, name, "N panes · folder", when it was opened, the "open"
    /// (or a search's "hidden") tag, then ✎ and ×, which show under the pointer.
    fn workspace_row(
        &self,
        ix: usize,
        r: &WsRow,
        now: u64,
        show_age: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.sel == Some(Selection { column: Column::Workspaces, index: ix });
        let (name, subtitle, tip) = workspace_texts(ix, r, cx);
        let (menu_id, kill_id) = (r.id.clone(), r.id.clone());
        let edit = ask(EditWorkspace { id: r.id.clone() });
        // The sidebar's confirm, which also unlinks an open tab at once.
        // In screenshot mode it names the row as the row shows it (#961): the sidebar's place
        // can be another row's.
        let shown = screenshot::on(cx).then(|| name.clone());
        let menu_name = shown.clone();
        let kill = cx.listener(move |this, _: &ClickEvent, window, cx| {
            let (id, name) = (kill_id.clone(), shown.clone());
            let _ = this.workspace.update(cx, |ws, cx| ws.confirm_remove_as(id, name, window, cx));
        });
        let age = show_age
            .then(|| lists::age(opened_at(&r.w), now))
            .flatten()
            .map(|age| age_label(age, t));
        let row = item(("home-ws", ix), selected, r.missing, t)
            .debug_selector(move || format!("home-ws-row-{ix}"))
            .when(r.open, |d| d.child(open_stripe(t)))
            .on_click(ask(OpenWorkspace { id: r.id.clone() }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.workspace_menu(&menu_id, menu_name.clone(), e.position, window, cx)
                }),
            )
            .child(thumb(&r.w, ROW, selected, t).mr(px(6.0)))
            .child(body(name, subtitle, t))
            .children(age)
            .when(r.open, |d| d.child(tag("open", false, t)))
            .when(!r.open && r.hidden, |d| d.child(tag("hidden", true, t)))
            .when(r.missing, |d| d.child(self.relink_chip(("home-ws-relink", ix), &r.id, t, cx)))
            .child(row_button(("home-ws-edit", ix), "\u{270e}", 13.0, t, edit))
            .child(
                row_button(("home-ws-kill", ix), "\u{d7}", 15.0, t, kill)
                    .debug_selector(move || format!("home-ws-kill-{ix}")),
            );
        let row = hovering(("home-ws", ix), row, item_look(selected, t));
        Tip::new(("home-ws-tip", ix), tip, row).into_any_element()
    }

    fn folder_row(&self, ix: usize, f: &FolderRow, t: &ChromeTheme, cx: &App) -> AnyElement {
        let selected = self.sel == Some(Selection { column: Column::Folders, index: ix });
        let (label, path, tip) = f.shown(ix + 1, cx);
        let row = item(("home-folder", ix), selected, f.missing, t)
            .on_click(ask(OpenFolder { path: f.path.clone() }))
            .child(
                // As wide as the layout preview with its margin, so the names line up across
                // the columns.
                div()
                    .flex_none()
                    .size(px(26.0))
                    .mr(px(26.0))
                    .rounded(manifold_ui::rpx(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(hsla(t.bg))
                    .child(icon(icons::FOLDER, 14.0).text_color(hsla(t.text_dim))),
            )
            .child(body(label, path, t));
        let row = hovering(("home-folder", ix), row, item_look(selected, t));
        Tip::new(("home-folder-tip", ix), tip, row).into_any_element()
    }
}

/// Pin card `ix`'s name, its line under it and its tooltip, as Home shows them.
fn pin_texts(ix: usize, r: &WsRow, now: u64, cx: &App) -> (String, String, String) {
    let summary = lists::pane_summary(&r.w);
    let detail = match lists::age(opened_at(&r.w), now) {
        Some(age) => format!("{summary} \u{b7} {age}"),
        None => summary,
    };
    let (name, path) = r.shown(format!("Pinned {}", ix + 1), cx);
    let tip = match path {
        Some(path) => format!("{name}\n{detail}\n{path}"),
        None => format!("{name}\n{detail}"),
    };
    (name, detail, tip)
}

/// Workspace row `ix`'s name, its line under it and its tooltip, as Home shows them.
fn workspace_texts(ix: usize, r: &WsRow, cx: &App) -> (String, String, String) {
    let (name, path) = r.shown(format!("Workspace {}", ix + 1), cx);
    let summary = lists::pane_summary(&r.w);
    let subtitle = match path {
        Some(path) => format!("{summary} \u{b7} {path}"),
        None => summary,
    };
    let mut tip = if r.open {
        format!("{name} (open, click to focus)\n{subtitle}")
    } else {
        format!("{name}\n{subtitle}")
    };
    if r.missing {
        tip.push_str("\nThis workspace\u{2019}s folder is missing on this device");
    }
    (name, subtitle, tip)
}

/// A left-column action: an icon tile, the title and one hint line; a card under the pointer.
fn action_row(
    id: &'static str,
    glyph: &'static [u8],
    label: &'static str,
    sub: impl Into<SharedString>,
    accent: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let (fg, bg) = if accent {
        (t.accent, t.accent.mix(CLEAR, 0.16))
    } else {
        (t.text_dim, t.text.mix(CLEAR, 0.05))
    };
    div()
        .id(id)
        .group(id)
        .flex()
        .items_center()
        .gap(px(12.0))
        .min_w(px(0.0))
        .px(px(10.0))
        .py(px(9.0))
        .border_1()
        .border_color(hsla(CLEAR))
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
        .child(
            div()
                .flex_none()
                .size(px(32.0))
                .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(bg))
                .child(
                    icon(glyph, 16.0)
                        .text_color(hsla(fg))
                        .when(!accent, |d| d.group_hover(id, |s| s.text_color(hsla(t.text)))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.0))
                .child(
                    manifold_ui::cut_text((gpui::ElementId::from(id), "label"), label)
                        .text_size(px(tokens::UI_FONT_MD))
                        .text_color(hsla(t.text)),
                )
                .child(
                    manifold_ui::cut_text((gpui::ElementId::from(id), "sub"), sub)
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint)),
                ),
        )
}

/// A list row's box: the hover fill, the keyboard selection's accent edge, and set back while
/// its folder is missing here (full strength again under the pointer or the selection).
fn item(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    missing: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .group(ROW)
        .relative()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(11.0))
        .mb(px(4.0))
        .bg(hsla(if selected { t.bg_active } else { t.bg_elev }))
        .border_1()
        .border_color(hsla(if selected { t.accent } else { t.border }))
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
        .when(missing && !selected, |d| d.opacity(0.55).hover(|s| s.opacity(1.0)))
}

/// A list row's colours under the pointer (`.start-item:hover`), eased; none on the selected one.
fn item_look(selected: bool, t: &ChromeTheme) -> HoverLook {
    if selected {
        HoverLook::default()
    } else {
        HoverLook::bg(t.bg_elev, t.bg_active).border(t.border, t.border_active)
    }
}

/// A left-column action's card under the pointer (`.start-action:hover`), eased.
fn action_look(t: &ChromeTheme) -> HoverLook {
    HoverLook::bg(CLEAR, t.bg_elev).border(CLEAR, t.border)
}

/// One of Workspaces | Recent folders: its heading with the count of rows shown, and its list.
fn column(title: &'static str, count: usize, list: ScrollArea, t: &ChromeTheme) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.0))
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .child(section_title(title, Some(count), t))
        .child(div().flex_1().min_h(px(0.0)).child(list))
}

/// A workspace open in a tab: the accent stripe along the left edge, the full height and round
/// with the card's corners (`box-shadow: inset 3px 0 0 var(--accent)`).
fn open_stripe(t: &ChromeTheme) -> Div {
    div()
        .absolute()
        .inset_0()
        .border_l(px(3.0))
        .border_color(hsla(t.accent))
        // Inside the card's 1 px border.
        .rounded(manifold_ui::rpx(tokens::RADIUS_MD) - px(1.0))
}

/// The layout preview: a cell per pane, an SSH pane's in the accent; lit while `group` is under
/// the pointer or the row is selected.
fn thumb(w: &Value, group: &'static str, lit: bool, t: &ChromeTheme) -> Div {
    const W: f32 = 46.0;
    const H: f32 = 32.0;
    let cells = lists::thumb_rects(w).into_iter().map(|c| {
        let (base, bright) = if c.ssh {
            (t.accent.mix(t.bg_active, 0.3), t.accent.mix(t.bg, 0.4))
        } else {
            (t.bg_active, t.bg)
        };
        div()
            .absolute()
            .left(px(c.rect.x * W))
            .top(px(c.rect.y * H))
            .w(px(c.rect.w * W))
            .h(px(c.rect.h * H))
            .bg(hsla(if lit { bright } else { base }))
            .border_1()
            .border_color(hsla(t.bg_elev))
            .group_hover(group, |s| s.bg(hsla(bright)))
    });
    div()
        .relative()
        .flex_none()
        .w(px(W))
        .h(px(H))
        .rounded(manifold_ui::rpx(4.0))
        .overflow_hidden()
        .bg(hsla(t.border))
        .children(cells)
}

/// A row's name and the line under it, each cut short with an ellipsis.
fn body(label: impl Into<SharedString>, sub: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(line(label, tokens::UI_FONT_MD, t.text))
        .child(line(sub, tokens::UI_FONT_XS, t.text_dim))
}

fn line(text: impl Into<SharedString>, size: f32, colour: Rgba) -> Div {
    div()
        .min_w(px(0.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(size))
        .text_color(hsla(colour))
        .child(text.into())
}

/// When a workspace was opened last: faint, level with its name.
fn age_label(age: String, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .self_start()
        .mt(px(1.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_faint))
        .whitespace_nowrap()
        .child(age)
}

/// The "open" tag (`.sb-open-tag`), or its muted twin "hidden".
fn tag(text: &'static str, muted: bool, t: &ChromeTheme) -> Div {
    let (fg, edge) = if muted { (t.text_dim, t.text_faint) } else { (t.accent, t.accent) };
    div()
        .flex_none()
        .self_start()
        .mt(px(1.0))
        .px(px(5.0))
        .rounded(manifold_ui::rpx(4.0))
        .border_1()
        .border_color(hsla(edge))
        .opacity(0.9)
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(fg))
        .child(text)
}

/// ✎ or × at a row's end: hidden until the row is under the pointer; a click on it is its own,
/// never the row's.
fn row_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    size: f32,
    t: &ChromeTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (hover, text) = (t.hover, t.text);
    div()
        .id(id)
        .flex_none()
        .size(px(20.0))
        .rounded(manifold_ui::rpx(4.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size))
        .text_color(hsla(t.text_dim))
        .opacity(0.0)
        .group_hover(ROW, |s| s.opacity(0.6))
        .hover(move |s| s.opacity(1.0).bg(hsla(hover)).text_color(hsla(text)))
        .on_click(move |e, window, cx| {
            cx.stop_propagation();
            on_click(e, window, cx);
        })
        .child(glyph)
}

/// A section's heading (`.start-sec-title`), with the count of what its column shows.
fn section_title(title: &'static str, count: Option<usize>, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .mb(px(10.0))
        .ml(px(2.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(title.to_uppercase())
        .children(count.map(|n| {
            div().ml(px(8.0)).font_weight(FontWeight::MEDIUM).opacity(0.8).child(n.to_string())
        }))
}

fn empty_note(text: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .px(px(2.0))
        .py(px(10.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::EntityInputHandler;
    use gpui::{ClipboardItem, TestAppContext, VisualTestContext, size};

    fn setup(cx: &mut TestAppContext) -> (Entity<Home>, &mut VisualTestContext) {
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.bind_keys(crate::key_bindings(None));
        });
        let (home, cx) =
            cx.add_window_view(|window, cx| Home::new(WeakEntity::new_invalid(), window, cx));
        cx.update(|window, cx| window.focus(&home.read(cx).focus.clone(), cx));
        cx.run_until_parked();
        (home, cx)
    }

    #[gpui::test]
    fn paste_on_the_page_focuses_search_and_replaces_its_selection(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut file = manifold_config::store::ConfigFile::detached(
                manifold_config::repair::Platform::current(),
            );
            file.config.insert(
                "recents".into(),
                serde_json::json!(["/one two three", "/replacement query", "/another"]),
            );
            cx.set_global(AppConfig(file));
        });
        let (home, cx) = setup(cx);
        cx.write_to_clipboard(ClipboardItem::new_string("  one \r\n  two\n\nthree  ".into()));
        cx.simulate_keystrokes("ctrl-shift-v");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let search = home.read(cx).search.read(cx);
            assert_eq!(search.text().as_ref(), "one two three");
            assert!(search.is_focused(window));
            assert_eq!(home.read(cx).folder_keys, ["/one two three"]);
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
        cx.write_to_clipboard(ClipboardItem::new_string("  replacement\nquery  ".into()));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).query(cx).as_ref(), "replacement query");
            assert_eq!(home.read(cx).folder_keys, ["/replacement query"]);
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
        cx.update(|_, cx| assert_eq!(home.read(cx).query(cx).as_ref(), "one two three"));
    }

    /// An arrow during a composition picks the IME's candidate, not a row (#261).
    #[gpui::test]
    fn an_ime_keeps_the_arrows_from_homes_list(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut file = manifold_config::store::ConfigFile::detached(
                manifold_config::repair::Platform::current(),
            );
            file.config.insert("recents".into(), serde_json::json!(["/one", "/two"]));
            cx.set_global(AppConfig(file));
        });
        let (home, cx) = setup(cx);
        let search = cx.update(|_, cx| home.read(cx).search.clone());
        cx.update(|window, cx| window.focus(&search.focus_handle(cx), cx));
        cx.run_until_parked();
        // A blank: it filters nothing out, so a row is there to move to.
        search.update_in(cx, |search, window, cx| {
            search.replace_and_mark_text_in_range(None, " ", None, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        cx.update(|_, cx| assert_eq!(home.read(cx).sel, None));
        search.update_in(cx, |search, window, cx| search.unmark_text(window, cx));
        cx.simulate_keystrokes("down");
        cx.update(|_, cx| assert!(home.read(cx).sel.is_some()));
    }

    /// Acceptance (#891): a tab closed from Home's menu leaves Home's search as typed, and Home
    /// counts the tabs left.
    #[gpui::test]
    fn closing_a_tab_under_home_keeps_its_search(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        let home = cx.update(|_, cx| view.read(cx).home.clone());
        cx.update(|_, cx| {
            home.read(cx).search.clone().update(cx, |search, cx| search.set_text("api", cx));
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_at(0, window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).query(cx).as_ref(), "api", "the search was wiped");
            assert_eq!(home.read(cx).tabs, 0, "Home still counts the closed tab");
        });
    }

    #[gpui::test]
    fn blank_paste_does_not_erase_search_or_take_the_pages_focus(cx: &mut TestAppContext) {
        let (home, cx) = setup(cx);
        cx.update(|_, cx| {
            home.read(cx).search.clone().update(cx, |search, cx| search.set_text("keep", cx));
        });
        cx.write_to_clipboard(ClipboardItem::new_string(" \t\r\n ".into()));
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" });
        cx.update(|window, cx| {
            assert_eq!(home.read(cx).query(cx).as_ref(), "keep");
            assert!(home.read(cx).focus.is_focused(window));
        });
    }

    #[gpui::test]
    fn lists_stack_at_the_content_breakpoint_and_resize_back(cx: &mut TestAppContext) {
        let (home, cx) = setup(cx);
        for (width, stacked) in [(1280.0, false), (962.0, true), (700.0, true), (963.0, false)] {
            cx.simulate_resize(size(px(width), px(700.0)));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let home = home.read(cx);
                let ws = home.ws_scroll.bounds();
                let folders = home.folder_scroll.bounds();
                assert!(ws.size.height > px(0.0) && folders.size.height > px(0.0));
                if stacked {
                    assert_eq!(ws.origin.x, folders.origin.x, "columns did not stack at {width}");
                    assert!(folders.origin.y >= ws.bottom());
                    assert!((ws.size.height - folders.size.height).abs() < px(1.0));
                } else {
                    assert_eq!(ws.origin.y, folders.origin.y, "columns did not unstack at {width}");
                    assert!(folders.origin.x >= ws.right());
                }
            });
        }
    }
}
