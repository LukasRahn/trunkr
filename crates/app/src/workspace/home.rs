//! Home: a page right of the sidebar, over the strip, the panes and the panel, and what a start with
//! nothing to come back to shows. Actions on the left; on the right the search, the activity
//! calendar (`calendar`, #677: a picked day narrows both lists), and Projects | Recent folders, side
//! by side or in a narrow page under each other; without a recent folder the projects alone. Over
//! the calendar stand what goes on now (`now`) and today as lanes, under it the picked day (`day`).
//! All of it scrolls as one under the search, which stays.
//! Before the first project it is one step: `Just start`, the other ways small under it.
//!
//! The projects are the window's own (`Workspace::projects`), read as the page is drawn. The lists,
//! the search and the keys are `trunkr_core::home`; this file draws them and does what a row asks.
//! Adding a project and the picker belong to other views: Home asks for them with their actions.
//!
//! The search has the keyboard: the arrows move the selection from there (←/→ only once the user has
//! moved it), Enter opens, Esc clears and then goes back to what Home covers. Tab goes on to the
//! actions and the lists, and what is typed there still goes into the search.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;

use gpui::{
    Action, AnyElement, App, ClickEvent, Context, CursorStyle, Div, ElementId, Entity, FocusHandle,
    Focusable, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, Point, ScrollHandle,
    SharedString, Stateful, Subscription, Task, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::{Map, Value};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::home::{self as lists, Column, ColumnKeys, NavKey, Selection, Sizes};
use trunkr_core::layout::PaneId;
use trunkr_core::path_links::{effective_path, fav_link_key, is_network_path};
use trunkr_core::picker::label_from_cwd;
use trunkr_core::projects::{Place, Trouble};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;
use trunkr_ui::text_input_actions::{Down, Left, Paste, Right, Up};
use trunkr_ui::{
    Align, Button, ButtonVariant, HoverLook, Hovering, MenuFamily, MenuItem, Pressed, ScrollArea,
    TextFieldEvent, TextInput, Tip, chrome, cut_text, focus_visible, go_into, hovering, hsla,
    menu_anchor, open_dropdown, open_menu, picked_row, pressable, row_ring, tabbing_in, ui_font,
    walk,
};

use super::pane_agent::NewAgent;
use super::projects::{JustStart, Picture, what_starts};
use super::sidebar::{BUTTON, ROW, row_button, swap};
use super::{AddProject, AddServerProject, CloneRepository, OpenFolder, OpenHome, Workspace};
use crate::agents::none_here;
use crate::config::{self, AppConfig};
use crate::icons::{self, icon};
use trunkr_core::clock::epoch_now_ms;

mod calendar;
mod day;
mod glides;
pub(super) mod now;

pub(super) use calendar::worked_folders;

/// How many recent folders the column lists, and how many the config keeps (`addRecent`).
const RECENTS: usize = 20;
const WINDOWS: bool = cfg!(windows);
/// Below this window height the calendar gives its room to the lists.
const CALENDAR_MIN_HEIGHT: f32 = 600.0;
/// The actions' column, and in a page narrower than `NARROW` beside the sidebar.
const ACTIONS_WIDTH: f32 = 236.0;
const ACTIONS_NARROW: f32 = 168.0;
const NARROW: f32 = 620.0;
const MAIN_LEFT: f32 = 20.0;
const MAIN_RIGHT: f32 = 26.0;
/// The page is no wider: in a wide window it stands in the middle, and a row's name and its age stay
/// near each other. The calendar's whole year fills it.
const PAGE_MAX: f32 = ACTIONS_WIDTH + MAIN_LEFT + calendar::WIDEST + MAIN_RIGHT;
/// The width below which the lists stand under each other, measured without the padding and the
/// actions.
const STACKED_COLUMNS_WIDTH: f32 = 680.0;
/// Below this width of a column its rows show no age.
const AGE_MIN_WIDTH: f32 = 260.0;
/// A list row, the room under it, the heading over a list, and the room under the last row.
const ROW_HEIGHT: f32 = 48.0;
const ROW_GAP: f32 = 4.0;
const HEADING: f32 = 28.0;
const LIST_END: f32 = 16.0;
/// A list's scroll bar.
const BAR: f32 = 8.0;
/// What tells the rows of the second list from those of the first.
const OTHER_COLUMN: usize = 1 << 20;
/// Between the two lists while they stand side by side.
const COLUMNS_GAP: f32 = 20.0;
/// The tile of an action's icon, and the room of a row's.
const TILE: f32 = 32.0;
/// How much of a name fits on a button.
const ON_BUTTON: usize = 28;
const NO_PICTURE: Picture = Picture::Letter { hides: false };
const CLEAR: Rgba = Rgba::hexa(0, 0.0);
/// The way to the first agent.
const GET_AGENT: &str = "Get an agent";
/// Said for a saved tab that went meanwhile.
pub(super) const GONE: &str = "That saved tab is gone";

/// A project as a row of the Projects column shows it.
struct ProjectRow {
    id: String,
    name: String,
    /// "3 worktrees · ~\\code\\shop", "build-box · /work/api".
    line: String,
    picture: Picture,
    opened: u64,
    /// Why there is no folder to go to.
    trouble: Option<Trouble>,
    open: bool,
    hidden: bool,
}

struct FolderRow {
    label: String,
    path: String,
    /// `path` as the row shows it.
    short: String,
    missing: bool,
}

impl FolderRow {
    fn of(f: lists::RecentFolder, home: &str) -> FolderRow {
        FolderRow {
            label: visible_name(&label_from_cwd(&f.path)),
            short: visible_name(&lists::short_path(&f.path, home, WINDOWS)),
            path: f.path,
            missing: f.missing,
        }
    }
}

#[derive(Default)]
struct Lists {
    projects: Vec<ProjectRow>,
    folders: Vec<FolderRow>,
    /// Every project, hidden ones too: what the empty note counts.
    total: usize,
    searching: bool,
    /// The lists are a picked day's (#677).
    picked: bool,
}

pub(super) struct Home {
    focus: FocusHandle,
    search: Entity<TextInput>,
    /// The first step's button, the column of what can be started, and the two lists.
    first: FocusHandle,
    actions: FocusHandle,
    list: FocusHandle,
    workspace: WeakEntity<Workspace>,
    sel: Option<Selection>,
    /// The selection moved since the user last typed: until then ←/→ in the search move its caret.
    navigated: bool,
    /// Each column's rows by identity (project id, folder path) as last drawn, so a re-render
    /// keeps the selected row rather than its index.
    project_keys: Vec<String>,
    folder_keys: Vec<String>,
    /// The recents, and a picked day's folders, not found on this device, as the last probe said.
    missing: HashSet<String>,
    /// The activity calendar's day the lists are narrowed to (#677): its projects and folders.
    picked: Option<NaiveDate>,
    /// The list of what goes on now, and the question that stands open in it.
    now: FocusHandle,
    question: FocusHandle,
    opened: now::Opened,
    /// Every row of that list shows.
    all_now: bool,
    /// The day over the calendar, and the keyboard in it.
    shows: day::Shows,
    day_keys: FocusHandle,
    past_keys: FocusHandle,
    /// The calendar.
    year: FocusHandle,
    /// What of the page is on its way to another place.
    glides: glides::Glides,
    /// How wide the page is beside the sidebar, as the window lays it out (`render_page_body`).
    pub(super) width: f32,
    home_dir: String,
    /// All that is under the search.
    pub(super) page_scroll: ScrollHandle,
    actions_scroll: ScrollHandle,
    /// The running probe; a newer one replaces (and so cancels) it.
    _probe: Task<()>,
    _search: Subscription,
    _activity: [Subscription; 2],
    _to_parts: [Subscription; 2],
}

impl Home {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut input = TextInput::new(false, "", cx);
            input.set_placeholder("Search projects and folders\u{2026}".into(), cx);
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
        // The first agent came, or the look for them is over.
        let agents = cx.observe_global::<crate::agents::Agents>(|_, cx| cx.notify());
        let [focus, list] = [cx.focus_handle(), cx.focus_handle().tab_stop(true)];
        // What had the keyboard in the page is gone: on in its search.
        let to_search = cx.on_focus(&focus, window, |this, window, cx| {
            let ws = this.workspace.upgrade();
            let starting = ws.is_some_and(|ws| ws.read(cx).on_first_step(cx));
            window.focus(&this.keys(starting, cx), cx);
        });
        // Come to by key, the lists begin at their first row.
        let to_list = cx.on_focus(&list, window, |this, window, cx| {
            if this.sel.is_none() && window.last_input_was_keyboard() {
                this.nav(NavKey::Down, cx);
            }
            cx.notify();
        });
        Home {
            focus,
            search,
            first: cx.focus_handle().tab_stop(true),
            actions: cx.focus_handle(),
            list,
            workspace,
            sel: None,
            navigated: false,
            project_keys: Vec::new(),
            folder_keys: Vec::new(),
            missing: HashSet::new(),
            picked: None,
            now: cx.focus_handle(),
            question: cx.focus_handle(),
            opened: now::Opened::First,
            all_now: false,
            shows: day::Shows::default(),
            day_keys: cx.focus_handle(),
            past_keys: cx.focus_handle(),
            year: cx.focus_handle().tab_stop(true).tab_index(4),
            glides: glides::Glides::default(),
            width: f32::from(window.viewport_size().width),
            home_dir: trunkr_config::paths::home_dir()
                .map_or(String::new(), |h| h.to_string_lossy().into_owned()),
            page_scroll: ScrollHandle::new(),
            actions_scroll: ScrollHandle::new(),
            _probe: Task::ready(()),
            _search: events,
            _activity: [activity, agents],
            _to_parts: [to_search, to_list],
        }
    }

    /// Home comes up: a clean search, nothing selected or picked, the folders probed again, the
    /// calendar's days read again, and the keyboard taken from the pane behind it. The window calls
    /// it, so nothing of the window's is read here. `starting`: with its first step.
    fn show(&mut self, starting: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_text("", cx));
        self.sel = None;
        self.navigated = false;
        self.picked = None;
        (self.opened, self.all_now) = (now::Opened::First, false);
        self.glides.begin_anew();
        self.page_scroll.set_offset(Point::default());
        self.probe(cx);
        calendar::refresh(cx);
        crate::agents::look_for_one(cx);
        self.away_is_known(cx);
        self.day_begins(cx);
        window.focus(&self.keys(starting, cx), cx);
        cx.notify();
    }

    /// What of it takes the keyboard: the search, or the button of its first step.
    pub(super) fn keys(&self, starting: bool, cx: &App) -> FocusHandle {
        if starting { self.first.clone() } else { self.search.focus_handle(cx) }
    }

    fn query(&self, cx: &App) -> SharedString {
        self.search.read(cx).text()
    }

    fn lists(&self, cx: &App) -> Lists {
        let Some(config) = config_of(cx) else { return Lists::default() };
        let query = self.query(cx);
        let workspace = self.workspace.upgrade();
        let ws = workspace.as_ref().map(|ws| ws.read(cx));
        let built = ws.map_or(&[][..], |ws| &ws.projects.built);
        let open = ws.map(open_projects).unwrap_or_default();
        // A picked day lists every project an agent worked in, hidden ones too.
        let day = self.picked.and_then(|date| calendar::day(cx, date));
        let mut found =
            lists::listed_projects(config, built, &query, |at| day.is_some() || open.contains(&at));
        if let Some(day) = &day {
            // In one of its worktrees counts too, wherever that is.
            let holds = |folder: &str| day.folders.iter().any(|f| inside(f, folder));
            found.retain(|&at| built[at].checkouts.iter().any(|c| holds(&c.folder)));
        }
        let row = |at: usize| {
            let project = &built[at];
            let folder = lists::short_path(&project.folder, &self.home_dir, WINDOWS);
            let server = project.server();
            let on = server.as_ref().and_then(|at| crate::servers::name(&at.profile, cx));
            let folder = on.map_or(folder.clone(), |on| format!("{on} \u{b7} {folder}"));
            let line = || visible_name(&lists::project_line(project.checkouts.len(), &folder));
            ProjectRow {
                id: project.id.clone(),
                name: visible_name(&project.name),
                line: ws.and_then(|ws| ws.went_says(at)).unwrap_or_else(line),
                picture: ws.map_or(NO_PICTURE, |ws| ws.picture_of(project)),
                opened: lists::last_opened(config, project),
                trouble: ws.and_then(|ws| ws.trouble((at, 0))).filter(|t| t.has_no_folder()),
                open: open.contains(&at),
                hidden: project.hidden,
            }
        };
        let rows = found.into_iter().map(row).collect();
        let projects = lists::missing_last(rows, |r: &ProjectRow| r.trouble.is_some());
        // A hidden project's folder stays out too: hiding must not bring it back as a folder.
        let (home, missing) = (&self.home_dir, &self.missing);
        let found = match &day {
            Some(day) => {
                let worked: Vec<String> = day.folders.iter().cloned().collect();
                let roots = built.iter().flat_map(|p| &p.checkouts).map(|c| &*c.folder);
                lists::day_folders(&worked, &roots.collect::<Vec<_>>(), missing, WINDOWS)
            }
            None => {
                let roots: Vec<&str> = built.iter().map(|p| &*p.folder).collect();
                lists::recent_folders(&recents(config), home, &roots, missing, WINDOWS)
            }
        };
        let mut folders: Vec<FolderRow> =
            found.into_iter().map(|f| FolderRow::of(f, home)).collect();
        folders.retain(|f| lists::matches_query(&query, &[&f.label, &f.path]));
        Lists {
            projects,
            folders,
            total: built.len(),
            searching: !query.trim().is_empty(),
            picked: day.is_some(),
        }
    }

    /// The rows changed: a new search starts over (the first hit while searching, nothing when
    /// the search was cleared); anything else keeps the selected row by its identity.
    fn sync(&mut self, shown: &Lists, query_changed: bool) {
        let projects: Vec<String> = shown.projects.iter().map(|r| r.id.clone()).collect();
        let folders: Vec<String> = shown.folders.iter().map(|f| f.path.clone()).collect();
        self.sel = if query_changed {
            let sizes = Sizes { projects: projects.len(), folders: folders.len() };
            shown.searching.then(|| lists::initial_selection(&sizes, Column::Projects)).flatten()
        } else {
            let old = ColumnKeys { projects: &self.project_keys, folders: &self.folder_keys };
            let prev = lists::selected_key(self.sel, &old).map(str::to_owned);
            let keys = ColumnKeys { projects: &projects, folders: &folders };
            lists::follow_selection(self.sel, prev.as_deref(), &keys)
        };
        self.project_keys = projects;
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
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    /// Which recents are gone on this device, off the UI thread (a slow disk can take a moment).
    /// Until it answers, the last answer stands. The window knows it of the projects' folders.
    fn probe(&mut self, cx: &mut Context<Self>) {
        let Some(config) = config_of(cx) else { return };
        let mut paths = recents(config);
        let day = self.picked.and_then(|date| calendar::day(cx, date));
        paths.extend(day.into_iter().flat_map(|d| d.folders));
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
        let sizes = Sizes { projects: self.project_keys.len(), folders: self.folder_keys.len() };
        self.sel = lists::move_selection(self.sel, key, &sizes);
        cx.notify();
    }

    /// An arrow outside the search. The keyboard goes with the one mark there is: up and down stay in
    /// the column it is in, → leads from what can be started into the lists, ← out of them again.
    fn arrow(&mut self, key: NavKey, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.sel.is_none_or(|sel| sel.column == Column::Projects);
        let empty = self.project_keys.is_empty() && self.folder_keys.is_empty();
        if self.year.is_focused(window) {
            return self.next_day(matches!(key, NavKey::Right | NavKey::Down), cx);
        }
        for part in [&self.now, &self.day_keys, &self.past_keys].map(FocusHandle::clone) {
            if part.contains_focused(window, cx) {
                return match key {
                    NavKey::Up | NavKey::Down => walk(&part, key == NavKey::Up, window, cx),
                    NavKey::Left => go_into(&self.actions, window, cx),
                    NavKey::Right => {}
                };
            }
        }
        match key {
            NavKey::Up | NavKey::Down if self.actions.contains_focused(window, cx) => {
                walk(&self.actions, key == NavKey::Up, window, cx)
            }
            NavKey::Right if self.actions.contains_focused(window, cx) => {
                if !empty {
                    window.focus(&self.list, cx);
                }
            }
            NavKey::Left if first => go_into(&self.actions, window, cx),
            _ => {
                window.focus(&self.list, cx);
                self.nav(key, cx);
            }
        }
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
        let keys = ColumnKeys { projects: &self.project_keys, folders: &self.folder_keys };
        let (Some(sel), Some(key)) = (self.sel, lists::selected_key(self.sel, &keys)) else {
            return false;
        };
        let key = key.to_owned();
        match sel.column {
            Column::Projects => self.open_project(key, window, cx),
            Column::Folders => window.dispatch_action(Box::new(OpenFolder { path: key }), cx),
        }
        true
    }

    /// Does `act` in the window once this click or key is done with: what it does may bring Home up
    /// again, which is busy until then.
    fn in_window(
        &self,
        act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |ws, cx| act(ws, window, cx));
        });
    }

    /// Project `id`: where the user was in it last, else as a click on its row in the sidebar.
    fn open_project(&self, id: String, window: &mut Window, cx: &mut App) {
        self.in_window(move |ws, window, cx| ws.go_to_project(&id, window, cx), window, cx);
    }

    /// Esc: clears the search, else the picked day, else goes back to what Home covers.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.query(cx).is_empty() {
            self.search.update(cx, |s, cx| s.set_text("", cx));
        } else if let Some(date) = self.picked {
            self.pick(date, cx);
        } else {
            self.in_window(|ws, window, cx| _ = ws.leave_home(window, cx), window, cx);
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let in_search = self.search.read(cx).is_focused(window);
        let k = &e.keystroke;
        let plain = !k.modifiers.modified();
        // What is typed into an answer stays there; Esc leaves it.
        if self.question.contains_focused(window, cx) {
            if plain && k.key == "escape" {
                cx.stop_propagation();
                window.focus(&self.search.focus_handle(cx), cx);
            }
            return;
        }
        if plain && k.key == "escape" {
            cx.stop_propagation();
            return self.escape(window, cx);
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
        let nav = nav.filter(|_| plain);
        // The one step there is, a few smaller ones under it, and nothing to search.
        if self.starting(cx) {
            if let Some(nav) = nav {
                cx.stop_propagation();
                walk(&self.focus, matches!(nav, NavKey::Up | NavKey::Left), window, cx);
            } else if plain && k.key == "enter" {
                cx.stop_propagation();
                window.dispatch_action(Box::new(JustStart::default()), cx);
            }
            return;
        }
        if let Some(nav) = nav {
            cx.stop_propagation();
            self.arrow(nav, window, cx);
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

    /// Home owns paste even before its search is focused; a hidden terminal never receives it. What
    /// is pasted into an answer goes there.
    fn paste_search(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.contains_focused(window, cx) {
            return;
        }
        cx.stop_propagation();
        if self.starting(cx) {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let text = lists::pasted_query(&text);
        if text.is_empty() {
            return;
        }
        self.search.update(cx, |search, cx| search.insert_text(&text, cx));
        window.focus(&self.search.focus_handle(cx), cx);
    }

    /// A project's menu: the sidebar's own (#582).
    fn project_menu(&self, id: &str, cx: &mut App) -> Vec<MenuItem> {
        let Some(ws) = self.workspace.upgrade() else { return Vec::new() };
        ws.update(cx, |ws, cx| ws.workspace_menu_items(id, cx))
    }

    /// "Find folder\u{2026}" of a project whose folder is missing here, or "Pick a server\u{2026}",
    /// as in the sidebar. The row's own click stays its own.
    fn find_chip(
        &self,
        ix: usize,
        project: &str,
        trouble: Trouble,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = project.to_owned();
        let (text, hover) = (t.text, t.button_hover());
        // Muted on Home: with several devices most rows can carry it, and a wall of red read as a
        // fault.
        div()
            .id(("home-find", ix))
            .flex_none()
            .px(px(tokens::SPACE_XS))
            .rounded(trunkr_ui::rpx(4.0))
            .bg(hsla(t.button()))
            .hover(move |s| s.bg(hsla(hover)).text_color(hsla(text)))
            .cursor_pointer()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(trouble.text())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let id = id.clone();
                let find =
                    move |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                        match trouble {
                            Trouble::NoServer => ws.pick_project_server(&id, window, cx),
                            Trouble::Moved => ws.follow_project(&id, window, cx),
                            _ => ws.pick_project_folder(&id, window, cx),
                        }
                    };
                this.in_window(find, window, cx);
            }))
    }
}

/// No project yet, and no folder was opened: Home is its first step.
fn starting(ws: &Workspace, cx: &App) -> bool {
    ws.projects.built.is_empty() && config_of(cx).is_none_or(|config| recents(config).is_empty())
}

/// The projects with a tab open, by their index.
fn open_projects(ws: &Workspace) -> HashSet<usize> {
    let tabs = 0..ws.tabs.count();
    tabs.filter_map(|index| ws.spot_of_tab(index)).map(|spot| spot.0).collect()
}

/// Whether folder `path` is in a project's folder `root`, as this device's filesystem compares
/// them.
fn inside(path: &str, root: &str) -> bool {
    lists::inside(path, root, WINDOWS)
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
pub(super) fn typed(e: &KeyDownEvent) -> Option<&str> {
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

/// A click that asks for `action`: another view's (the wizard, the picker), or a folder opening.
fn ask(action: impl Action) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        window.dispatch_action(action.boxed_clone(), cx)
    }
}

/// The same for what is a button.
fn press(action: impl Action) -> impl Fn(&Pressed, &mut Window, &mut App) + 'static {
    move |_: &Pressed, window: &mut Window, cx: &mut App| {
        window.dispatch_action(action.boxed_clone(), cx)
    }
}

impl Workspace {
    /// Ctrl+Shift+H: Home, and on it back to where the user was.
    pub(super) fn open_home(&mut self, _: &OpenHome, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_home(window, cx) {
            self.show_home(window, cx);
        }
    }

    /// Back from Home to what it covers. False without anything under it, or not on Home.
    fn leave_home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let covers = self.tabs.count() > 0 || self.on_empty_place();
        let leaves = self.on_home() && covers;
        if leaves {
            self.resume(window, cx);
        }
        leaves
    }

    /// Whether Home is the page that shows.
    pub(super) fn on_home(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.entity_id() == self.home.entity_id())
    }

    /// Whether the page that shows is Home with its first step.
    pub(super) fn on_first_step(&self, cx: &App) -> bool {
        self.on_home() && starting(self, cx)
    }

    /// Home over the strip, the panes and the panel: from the chord, the brand, and whenever the
    /// last tab goes.
    pub(super) fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A folder that came or went meanwhile: its project's row says so.
        self.refresh_missing(cx);
        let starting = starting(self, cx);
        self.home.update(cx, |home, cx| home.show(starting, window, cx));
        self.page = Some(self.home.clone().into());
        self.home_says_who_waits(cx);
        cx.notify();
    }

    /// Project `id`: the pane of it that was active last, in whichever of its worktrees; with none
    /// open, as a click on its row in the sidebar.
    pub(super) fn go_to_project(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.projects.built.iter().position(|p| p.id == id) else { return };
        let in_it = |index| self.spot_of_tab(index).is_some_and(|spot| spot.0 == at);
        if let Some(pane) = self.last_pane_of(in_it) {
            if let Some(place) = self.place_at((at, 0)) {
                self.reach(&place, cx);
            }
            self.select_tab_of(pane, window, cx);
        } else if let Some(place) = self.place_at((at, 0)) {
            self.choose(place, window, cx);
        }
    }

    /// A new tab with a shell in `path`, a favorite's re-link on this device applied, and the
    /// folder first in the recents.
    pub(super) fn open_folder(
        &mut self,
        action: &OpenFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.open_folder_behind(&action.path, window, cx);
        self.activate_in_main(id, window, cx);
    }

    /// [`Self::open_folder`], behind what the user looks at.
    pub(super) fn open_folder_behind(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let target = match config_of(cx) {
            Some(c) => effective_path(c, path, &fav_link_key(path)).to_owned(),
            None => path.to_owned(),
        };
        let launch = PaneLaunch { cwd: Some(PathBuf::from(&target)), ..self.launcher.fresh() };
        let id = self.open_tab_behind(launch, None, window, cx);
        config::update(cx, |c| lists::add_recent(c, &target, RECENTS));
        id
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let shown = self.lists(cx);
        self.sync(&shown, false);
        // Tab goes round in the search, the actions and the lists, in this order: a group of its own
        // among the window's stops, as each of the three is in it.
        let page = tabbing_in(div(), "Home", &self.focus)
            .track_focus(&self.focus)
            .tab_group()
            .tab_index(1)
            // A press leaves the keyboard in the search.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .capture_action(cx.listener(Self::paste_search))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_row()
            .justify_center()
            .overflow_hidden()
            .bg(crate::ground::of_page(&t, cx))
            .font_family(ui_font())
            .text_color(hsla(t.text));
        if self.starting(cx) {
            return page.child(self.render_start(&t, cx));
        }
        let short = f32::from(window.viewport_size().height) < CALENDAR_MIN_HEIGHT;
        let width = self.width.min(PAGE_MAX);
        let main_width = width - self.actions_width() - MAIN_LEFT - MAIN_RIGHT;
        self.glides.begin(shown.searching, &self.page_scroll, cx);
        let away = if shown.searching { None } else { self.render_away(main_width, &t, cx) };
        let now = if shown.searching { None } else { self.render_now(main_width, &t, cx) };
        // The days and the calendar step aside for a search's results.
        let [today, past] =
            if shown.searching { [None, None] } else { self.render_days(main_width, &t, cx) };
        let calendar = (!shown.searching && !short)
            .then(|| self.render_calendar(main_width, window, &t, cx))
            .flatten();
        let columns = self.render_columns(&shown, main_width, window, &t, cx);
        let under = div()
            .relative()
            .flex()
            .flex_col()
            .child(self.glides.top())
            .children(away.map(|away| self.glides.part("away", away)))
            .children(now)
            .children(today.map(|day| self.glides.part("today", day)))
            .children(calendar.map(|calendar| self.glides.part("calendar", calendar)))
            .children(past.map(|day| self.glides.part("past", day)))
            .child(self.glides.part("lists", columns))
            .child(self.glides.end());
        // Its bar beside the rows, which end where the search does.
        let under = ScrollArea::new("home-page", &self.page_scroll)
            .bar_in_margin()
            .padding(BAR, LIST_END)
            .child(under);
        let main = div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .pt(px(tokens::SPACE_XL))
            .pr(px(MAIN_RIGHT))
            .pl(px(MAIN_LEFT))
            .child(self.render_search(window, &t, cx))
            .child(div().flex_1().min_h(px(0.0)).mr(px(-BAR)).child(under));
        let columns = div().flex().w_full().max_w(px(PAGE_MAX)).min_h(px(0.0));
        page.child(columns.child(self.render_actions(&t, cx)).child(main))
    }
}

impl Home {
    fn actions_width(&self) -> f32 {
        if self.width < NARROW { ACTIONS_NARROW } else { ACTIONS_WIDTH }
    }

    /// No project yet, and no folder was opened.
    fn starting(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|ws| starting(ws.read(cx), cx))
    }

    /// The draft worked in last that no pane is in: its folder and its name.
    fn last_draft(&self, cx: &App) -> Option<(String, String)> {
        let ws = self.workspace.upgrade()?;
        let drafts = ws.read(cx).resting_drafts();
        drafts.first().map(|draft| (draft.folder.clone(), visible_name(&draft.name())))
    }

    /// Where a new agent starts: the project the user is in, or was in last. With its name.
    fn place_of_new(&self, cx: &App) -> Option<(Place, String)> {
        let ws = self.workspace.upgrade()?;
        let ws = ws.read(cx);
        let built = &ws.projects.built;
        let there = |at: &usize| ws.trouble((*at, 0)).is_none();
        let last = || {
            let config = config_of(cx)?;
            let last = |at: &usize| lists::last_opened(config, &built[*at]);
            let shown = (0..built.len()).filter(|&at| !built[at].hidden).filter(there);
            Some((shown.max_by_key(last)?, 0))
        };
        let spot = ws.chosen_spot().filter(|spot| ws.trouble(*spot).is_none()).or_else(last)?;
        Some((ws.place_at(spot)?, trunkr_core::projects::label(built, spot)))
    }

    /// Where the links to the agents are, for who has none here yet.
    fn get_agent(&self, window: &mut Window, cx: &mut App) {
        self.in_window(|ws, window, cx| ws.open_settings_page("Agents", window, cx), window, cx);
    }

    /// Starts an agent in the project the user works in; the right button has every agent there is.
    /// Where none is there, the way to the first.
    fn new_agent_row(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let at = self.place_of_new(cx);
        // A server has agents of its own.
        let on_server = at.as_ref().is_some_and(|(place, _)| place.server().is_some());
        if none_here(cx) && !on_server {
            let row = action_row("get-agent", icons::AGENT, GET_AGENT, "No agents found", false, t);
            let row = hovering("get-agent", row, action_look(t, cx)).on_press(
                tokens::RADIUS_MD,
                cx.listener(|this, _, window, cx| this.get_agent(window, cx)),
            );
            return Some(div().id("get-agent-row").child(row));
        }
        let (place, name) = at?;
        let row =
            action_row("new-agent", icons::AGENT, "New agent", format!("In {name}"), false, t);
        let (ws, at) = (self.workspace.clone(), place.clone());
        let row = hovering("new-agent", row, action_look(t, cx)).on_press(
            tokens::RADIUS_MD,
            cx.listener(move |this, _, window, cx| {
                let place = Some(place.clone());
                let start = move |ws: &mut Workspace, window: &mut Window, cx: &mut Context<_>| {
                    ws.new_agent_in(&NewAgent { id: None, account: None }, place, window, cx)
                };
                this.in_window(start, window, cx);
            }),
        );
        let menu = div().id("new-agent-menu").on_mouse_down(
            MouseButton::Right,
            move |e: &MouseDownEvent, window, cx| {
                if let Ok(items) = ws.update(cx, |ws, cx| ws.agent_items(Some(&at), cx)) {
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }
            },
        );
        Some(menu.child(row))
    }

    /// Goes on with the draft on `folder`.
    fn go_on(&self, folder: String, window: &mut Window, cx: &mut App) {
        self.in_window(move |ws, window, cx| ws.go_on_with(&folder, window, cx), window, cx);
    }

    /// Before the first project: the one next step, the other ways to begin small under it, and
    /// that no account is needed.
    fn render_start(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let tabs = self.workspace.upgrade().map_or(0, |ws| ws.read(cx).tabs.count());
        let start = Button::new("home-start", "Just start")
            .variant(ButtonVariant::Primary)
            .focus_handle(&self.first)
            .on_press(|_, window, cx| window.dispatch_action(Box::new(JustStart::default()), cx));
        let draft = self.last_draft(cx).map(|(folder, name)| {
            let name = match name.chars().count() > ON_BUTTON {
                true => name.chars().take(ON_BUTTON).chain(['\u{2026}']).collect(),
                false => name,
            };
            Button::new("home-start-draft", format!("Go on with {name}")).on_press(
                cx.listener(move |this, _, window, cx| this.go_on(folder.clone(), window, cx)),
            )
        });
        let add = Button::new("home-start-add", "Add project")
            .on_press(|_, window, cx| window.dispatch_action(Box::new(AddProject), cx));
        let resume = Button::new("home-start-resume", "Resume").on_press(
            cx.listener(|this, _, window, cx| this.in_window(Workspace::resume, window, cx)),
        );
        let clone = Button::new("home-start-clone", "Clone a repository")
            .on_press(|_, window, cx| window.dispatch_action(Box::new(CloneRepository), cx));
        // Without an agent "Just start" opens the terminal: what is missing stands in its place.
        let terminal = match none_here(cx) {
            true => Button::new("home-start-get-agent", GET_AGENT)
                .on_press(cx.listener(|this, _, window, cx| this.get_agent(window, cx))),
            false => Button::new("home-start-terminal", "Terminal").on_press(|_, window, cx| {
                window.dispatch_action(Box::new(JustStart::terminal()), cx)
            }),
        };
        let server = Button::new("home-start-ssh", "Folder on a server")
            .on_press(|_, window, cx| window.dispatch_action(Box::new(AddServerProject), cx));
        let others = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(tokens::SPACE_SM))
            .children((tabs > 0).then_some(resume))
            .children(draft)
            .child(terminal)
            .child(add)
            .child(clone)
            .child(server);
        let signed_out = crate::account::state(cx).status == trunkr_account::AuthStatus::LoggedOut;
        let account = signed_out.then(|| {
            div()
                .flex()
                .flex_wrap()
                .justify_center()
                .gap(px(8.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("An account is optional. It syncs your settings.")
                .child(pressable(
                    "home-sign-in",
                    crate::account_card::link("home-sign-in", "Sign in", t)
                        .text_color(hsla(t.text_dim)),
                    tokens::RADIUS_XS,
                    press(crate::account_card::SignIn),
                ))
        });
        div()
            .debug_selector(|| "home-start".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(tokens::SPACE_XL))
            // The middle of what is looked at lies over the middle of the page.
            .pb(px(72.0))
            .child(icons::mark(44.0))
            .child(
                div()
                    .mt(px(tokens::SPACE_XL))
                    .text_size(px(tokens::UI_FONT_LG * 1.6))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Where to begin"),
            )
            .child(
                div()
                    .mt(px(8.0))
                    .text_center()
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text_dim))
                    .child(format!("{} in a new folder of its own", what_starts(cx)))
                    .child("Make it a project whenever you like"),
            )
            .child(div().mt(px(tokens::SPACE_XL)).child(start))
            .child(div().mt(px(tokens::SPACE_LG)).child(others))
            .children(account.map(|line| div().mt(px(40.0)).child(line)))
    }

    /// The left column: what can be started.
    fn render_actions(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let tabs = self.workspace.upgrade().map_or(0, |ws| ws.read(cx).tabs.count());
        let mut actions = div().flex().flex_col().gap(px(tokens::SPACE_XS));
        if tabs > 0 {
            let hint = lists::resume_hint(tabs);
            let resume = action_row("resume", icons::RELOAD, "Resume", hint, true, t);
            let resume = hovering("resume", resume, action_look(t, cx));
            actions = actions.child(resume.on_press(
                tokens::RADIUS_MD,
                cx.listener(|this, _, window, cx| this.in_window(Workspace::resume, window, cx)),
            ));
        }
        let new = self.new_agent_row(t, cx);
        let row = |id, glyph, label, sub| {
            hovering(id, action_row(id, glyph, label, sub, false, t), action_look(t, cx))
        };
        let round = tokens::RADIUS_MD;
        let draft = self.last_draft(cx).map(|(folder, name)| {
            let row = action_row("draft", icons::EARLIER, "Go on with", name, false, t);
            hovering("draft", row, action_look(t, cx)).on_press(
                round,
                cx.listener(move |this, _, window, cx| this.go_on(folder.clone(), window, cx)),
            )
        });
        let just =
            action_row("just-start", icons::BOLT, "Just start", "Without a project", false, t);
        let actions = actions
            .children(new)
            .child(
                hovering("just-start", just, action_look(t, cx))
                    .on_press(round, press(JustStart::default())),
            )
            .children(draft)
            .child(
                row(
                    "add-project",
                    icons::PLUS,
                    "Add project",
                    concat!("A folder on ", trunkr_core::here!()),
                )
                .on_press(round, press(AddProject)),
            )
            .child(
                row("clone", icons::BRANCH, "Clone a repository", "From an address")
                    .on_press(round, press(CloneRepository)),
            )
            .child(row("terminal", icons::SHELL, "Empty terminal", "In your home folder").on_press(
                round,
                cx.listener(|this, _, window, cx| {
                    this.in_window(|ws, window, cx| ws.new_tab_in(None, window, cx), window, cx)
                }),
            ))
            .child(
                row("ssh", icons::SERVER, "Folder on a server", "Add it as a project")
                    .on_press(round, press(AddServerProject)),
            );
        // A short window scrolls the column, with the slim bar.
        let narrow = self.width < NARROW;
        let column = actions
            .pt(px(tokens::SPACE_XL))
            .pb(px(tokens::SPACE_LG))
            .pl(px(if narrow { tokens::SPACE_XS } else { tokens::SPACE_LG }))
            .pr(px(if narrow { 0.0 } else { tokens::SPACE_MD }));
        div()
            .track_focus(&self.actions)
            .tab_group()
            .tab_index(1)
            .flex_none()
            .w(px(self.actions_width()))
            .min_h(px(0.0))
            .child(ScrollArea::new("home-actions", &self.actions_scroll).child(column))
    }

    /// The search field over the two lists. Ctrl+K searches everything, from the title bar.
    fn render_search(&self, window: &Window, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let focused = self.search.read(cx).is_focused(window);
        div()
            .tab_group()
            .tab_index(0)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .h(px(50.0))
            .px(px(16.0))
            .mb(px(24.0))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(if focused { t.field_focus() } else { t.field_line() }))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
            .cursor(CursorStyle::IBeam)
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
                div().flex_none().child(icon(icons::SEARCH, 16.0).text_color(hsla(t.text_faint))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(tokens::UI_FONT_LG))
                    .text_color(hsla(t.text))
                    .child(self.search.clone()),
            )
    }

    /// Projects | Recent folders.
    fn render_columns(
        &self,
        shown: &Lists,
        width: f32,
        window: &Window,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        // The keys are in the lists, not in the search over them. The row Enter opens is lit, none
        // while the ring is in the other column.
        let keys = focus_visible(&self.list, window);
        let lit = self.sel.filter(|_| !self.actions.contains_focused(window, cx));
        // Nothing to list there takes no room from the projects.
        let beside = !shown.folders.is_empty() || shown.searching || shown.picked;
        let stacked = width <= STACKED_COLUMNS_WIDTH;
        let column_width = if stacked || !beside { width } else { (width - COLUMNS_GAP) / 2.0 };
        let now = epoch_now_ms();
        let mut projects = Vec::new();
        for (ix, r) in shown.projects.iter().enumerate() {
            let age = lists::age(r.opened, now).filter(|_| column_width >= AGE_MIN_WIDTH);
            let selected = lit == Some(Selection { column: Column::Projects, index: ix });
            projects.push(self.project_row(ix, r, age, (selected, keys), t, cx));
        }
        if projects.is_empty() {
            let note = if shown.picked {
                "No project that day."
            } else {
                lists::projects_empty_note(shown.searching, shown.total)
            };
            projects.push(empty_note(note, t));
        }
        let mut folders = Vec::new();
        for (ix, f) in shown.folders.iter().enumerate() {
            let selected = lit == Some(Selection { column: Column::Folders, index: ix });
            folders.push(self.folder_row(ix, f, (selected, keys), t));
        }
        if folders.is_empty() {
            let note =
                if shown.picked { "No other folder that day." } else { "No folder matches." };
            folders.push(empty_note(note, t));
        }
        let column =
            |title: &'static str, count: usize, id: &'static str, rows: Vec<AnyElement>| {
                div()
                    .debug_selector(move || id.into())
                    .when(!stacked, |d| d.flex_1().flex_basis(px(0.0)))
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(section_title(title, Some(count), t))
                    .children(rows)
            };
        let projects = column("Projects", shown.projects.len(), "home-projects", projects);
        let folders = column("Recent folders", shown.folders.len(), "home-folders", folders);
        div()
            .track_focus(&self.list.clone().tab_index(6))
            .flex()
            .when(stacked, |d| d.flex_col().gap(px(LIST_END)))
            .when(!stacked, |d| d.gap(px(COLUMNS_GAP)))
            .child(projects)
            .children(beside.then_some(folders))
    }

    /// A project's row: its name with the "open" (or a search's "hidden") tag and when
    /// it was opened, and below, the whole width for where it is. While the mouse is on the row its
    /// menu's button stands in place of the age.
    fn project_row(
        &self,
        ix: usize,
        r: &ProjectRow,
        age: Option<String>,
        (selected, keys): (bool, bool),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, menu_id, more_id) = (r.id.clone(), r.id.clone(), r.id.clone());
        let more = row_button(("home-project-more", ix), icons::MORE, t)
            .debug_selector(move || format!("home-project-more-{ix}"))
            .child(menu_anchor(Align::Right))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let items = this.project_menu(&more_id, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let more = Tip::new(("home-project-more-tip", ix), "More", more);
        let rest = div().children(age.map(|age| small(age, t.text_faint)));
        let tags = [("open", r.open, t.text), ("hidden", r.hidden && !r.open, t.text_faint)];
        let tags = tags.into_iter().filter(|(_, on, _)| *on).map(|(text, _, c)| small(text, c));
        let find = r.trouble.filter(|t| t.can_be_clicked());
        let first = div()
            .flex()
            .items_center()
            .h(px(BUTTON))
            .gap(px(tokens::SPACE_SM))
            .child(line(("home-project-name", ix), r.name.clone(), tokens::UI_FONT_MD, t.text))
            .children(tags)
            .child(div().flex_1())
            .children(find.map(|trouble| self.find_chip(ix, &r.id, trouble, t, cx)))
            .child(swap(BUTTON, rest, more));
        let row = item(("home-project", ix), selected, keys, r.trouble.is_some(), t)
            .when(selected, |d| d.child(picked_row(ix)))
            .debug_selector(move || format!("home-project-{ix}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_project(id.clone(), window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    let items = this.project_menu(&menu_id, cx);
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            .child(row_tile(r.picture.draw(&r.name)))
            .child(body(first, ("home-project-line", ix), r.line.clone(), t));
        let row = hovering(("home-project", ix), row, item_look(selected, t));
        // The texts say themselves whole where they are cut; the card has a word of its own only
        // for a folder that is not there.
        let tip = match r.trouble {
            None => return row.into_any_element(),
            Some(Trouble::NoServer) => trunkr_core::projects::NO_SERVER,
            Some(Trouble::NotThere) => "The folder is not on its server",
            Some(Trouble::Moved) => "The folder was renamed or moved",
            Some(_) => concat!("The folder is not on ", trunkr_core::here!()),
        };
        Tip::new(("home-project-tip", ix), tip, row).into_any_element()
    }

    fn folder_row(
        &self,
        ix: usize,
        f: &FolderRow,
        (selected, keys): (bool, bool),
        t: &ChromeTheme,
    ) -> AnyElement {
        let first = line(("home-folder-name", ix), f.label.clone(), tokens::UI_FONT_MD, t.text);
        let first = div().flex().items_center().h(px(BUTTON)).child(first);
        let row = item(("home-folder", ix), selected, keys, f.missing, t)
            .when(selected, |d| d.child(picked_row(OTHER_COLUMN + ix)))
            .on_click(ask(OpenFolder { path: f.path.clone() }))
            .child(row_tile(icon(icons::FOLDER, tokens::ICON).text_color(hsla(t.text_faint))))
            .child(body(first, ("home-folder-line", ix), f.short.clone(), t));
        let row = hovering(("home-folder", ix), row, item_look(selected, t));
        if !f.missing {
            return row.into_any_element();
        }
        let tip = Trouble::Missing.tip(&f.short, false);
        Tip::new(("home-folder-tip", ix), tip, row).into_any_element()
    }
}

/// A left-column action: an icon tile, the title and one hint line; a card under the pointer.
fn action_row(
    id: &'static str,
    glyph: &'static [u8],
    label: &'static str,
    sub: impl Into<SharedString>,
    main: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let (fg, bg) = if main { (t.text, t.button()) } else { (t.text_dim, t.text.mix(CLEAR, 0.05)) };
    div()
        .id(id)
        .debug_selector(move || format!("home-{id}"))
        .group(id)
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .min_w(px(0.0))
        .px(px(tokens::SPACE_SM))
        .py(px(tokens::SPACE_SM))
        .border_1()
        .border_color(hsla(CLEAR))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .child(
            div()
                .flex_none()
                .size(px(TILE))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(bg))
                .child(
                    icon(glyph, 16.0)
                        .text_color(hsla(fg))
                        .when(!main, |d| d.group_hover(id, |s| s.text_color(hsla(t.text)))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.0))
                .child(
                    trunkr_ui::cut_text((gpui::ElementId::from(id), "label"), label)
                        .text_size(px(tokens::UI_FONT_MD))
                        .text_color(hsla(t.text)),
                )
                .child(
                    trunkr_ui::cut_text((gpui::ElementId::from(id), "sub"), sub)
                        .text_size(px(tokens::UI_FONT_XS))
                        .text_color(hsla(t.text_faint)),
                ),
        )
}

/// A list row's box: the hover fill, the keyboard selection's fill and line, a ring round it while
/// the lists have the keyboard (`keys`), and set back while its folder is missing here (full
/// strength again under the pointer or the selection).
fn item(
    id: impl Into<ElementId>,
    selected: bool,
    keys: bool,
    missing: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .group(ROW)
        .relative()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .h(px(ROW_HEIGHT))
        .mb(px(ROW_GAP))
        .px(px(tokens::SPACE_SM))
        .bg(hsla(if selected { t.bg_active } else { t.bg_elev }))
        .border_1()
        .border_color(hsla(if selected { t.active_frame() } else { CLEAR }))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .when(selected && keys, |d| d.child(row_ring(tokens::RADIUS_SM, t)))
        .when(missing && !selected, |d| d.opacity(0.55).hover(|s| s.opacity(1.0)))
}

/// A list row's colours under the pointer (`.start-item:hover`), eased; none on the selected one.
fn item_look(selected: bool, t: &ChromeTheme) -> HoverLook {
    if selected { HoverLook::default() } else { HoverLook::bg(t.bg_elev, t.hover_on(t.bg_elev)) }
}

/// A left-column action under the pointer: the fill every row has there.
fn action_look(t: &ChromeTheme, cx: &App) -> HoverLook {
    HoverLook::bg(CLEAR, crate::ground::hover(t, cx))
}

/// A list row's folder, the names of both lists in one line behind it.
fn row_tile(on: impl IntoElement) -> Div {
    div().flex().flex_none().items_center().justify_center().size(px(TILE)).child(on)
}

/// A row's two lines: `first` with the name, and `sub` across the whole width, cut short with an
/// ellipsis.
fn body(first: Div, id: impl Into<ElementId>, sub: String, t: &ChromeTheme) -> Div {
    let body = div().flex_1().min_w(px(0.0)).flex().flex_col();
    body.child(first).child(line(id, sub, tokens::UI_FONT_XS, t.text_dim))
}

fn line(id: impl Into<ElementId>, text: impl Into<SharedString>, size: f32, colour: Rgba) -> Tip {
    cut_text(id, text).text_size(px(size)).text_color(hsla(colour))
}

/// A word beside a row's name: "open", "hidden", or when it was opened.
fn small(text: impl Into<SharedString>, colour: Rgba) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(colour))
        .child(text.into())
}

/// A section's heading, `HEADING` tall, with the count of what its column shows.
fn section_title(title: impl Into<SharedString>, count: Option<usize>, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(HEADING - tokens::SPACE_SM))
        .mb(px(tokens::SPACE_SM))
        .ml(px(2.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(title.into())
        .children(count.map(|n| div().ml(px(8.0)).opacity(0.8).child(n.to_string())))
}

/// The line that stands for the rows of a part that do not show, and folds them up again (`open`).
fn fold_line(
    id: &'static str,
    says: String,
    open: bool,
    height: f32,
    t: &ChromeTheme,
    cx: &App,
) -> Hovering {
    let chevron = icon(icons::CHEVRON, tokens::ICON).text_color(hsla(t.text_faint));
    let line = div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .h(px(height))
        .px(px(tokens::SPACE_SM))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(trunkr_ui::turn((id, 1usize), chevron, open, std::f32::consts::PI))
        .child(says);
    hovering(id, line, action_look(t, cx))
}

fn empty_note(text: &'static str, t: &ChromeTheme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .mb(px(ROW_GAP))
        .px(px(2.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Agents;
    use crate::workspace::projects::tests::{change, folders, repository, tab, window};
    use gpui::EntityInputHandler;
    use gpui::{ClipboardItem, Modifiers, TestAppContext, VisualTestContext, size};
    use serde_json::json;

    fn setup(cx: &mut TestAppContext) -> (Entity<Home>, &mut VisualTestContext) {
        cx.update(|cx| {
            trunkr_ui::init(cx);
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
            let mut file = trunkr_config::store::ConfigFile::detached(
                trunkr_config::repair::Platform::current(),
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
            let mut file = trunkr_config::store::ConfigFile::detached(
                trunkr_config::repair::Platform::current(),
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
    /// has no Resume once no tab is left.
    #[gpui::test]
    fn closing_a_tab_under_home_keeps_its_search(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::onboarding::bare_window(cx);
        // Without a folder of its own Home has nothing to search.
        cx.update(|_, cx| {
            cx.global_mut::<AppConfig>().0.config.insert("recents".into(), json!(["/lately"]));
        });
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        let home = cx.update(|_, cx| view.read(cx).home.clone());
        cx.update(|_, cx| {
            home.read(cx).search.clone().update(cx, |search, cx| search.set_text("api", cx));
        });
        draw(cx);
        assert!(cx.debug_bounds("home-resume").is_some());
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_tab_at(0, window, cx)));
        draw(cx);
        assert!(cx.debug_bounds("home-resume").is_none(), "Home still offers the closed tab");
        cx.update(|_, cx| {
            assert_eq!(home.read(cx).query(cx).as_ref(), "api", "the search was wiped");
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

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        }
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
        // A button that shows on hover is there once the mouse is.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        draw(cx);
        cx.simulate_click(at, Modifiers::none());
        draw(cx);
    }

    fn entry(id: &str, folder: &str, at: u64) -> Value {
        json!({"id": id, "name": id, "rootCwd": folder, "lastOpenedAt": at,
            "grid": {"rows": 1, "cols": 1}})
    }

    /// Home of a window on `entries` and `tabs`, `size` big, with a folder opened lately.
    fn home_of(
        entries: Value,
        tabs: Vec<trunkr_core::layout::Tab>,
        at: (f32, f32),
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, Entity<Home>, &mut VisualTestContext) {
        let (view, cx) = window(entries, tabs, cx);
        cx.update(|_, cx| {
            trunkr_ui::motion::set_os_reduced(cx, true);
            let config = &mut cx.global_mut::<AppConfig>().0.config;
            config.insert("recents".into(), json!(["/lately"]));
        });
        cx.simulate_resize(size(px(at.0), px(at.1)));
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        draw(cx);
        let home = cx.update(|_, cx| view.read(cx).home.clone());
        (view, home, cx)
    }

    /// The lists stand side by side where the page has the room beside the sidebar, else under each
    /// other.
    #[gpui::test]
    fn the_lists_stack_in_a_narrow_page(cx: &mut TestAppContext) {
        let tabs = vec![tab(1, "Notes", "/elsewhere", None)];
        let (_, home, cx) = home_of(json!([entry("shop", "/shop", 1)]), tabs, (1600.0, 700.0), cx);
        for (width, stacked) in [(1600.0, false), (900.0, true), (1600.0, false)] {
            cx.simulate_resize(size(px(width), px(700.0)));
            draw(cx);
            let [projects, folders] =
                ["home-projects", "home-folders"].map(|list| cx.debug_bounds(list).expect(list));
            assert!(projects.size.height > px(0.0) && folders.size.height > px(0.0));
            cx.update(|_, cx| {
                assert!(home.read(cx).width < width, "the page does not stand beside the sidebar");
            });
            if stacked {
                assert_eq!(projects.origin.x, folders.origin.x, "not stacked at {width}");
                assert!(folders.origin.y >= projects.bottom());
            } else {
                assert_eq!(projects.origin.y, folders.origin.y, "stacked at {width}");
                assert!(folders.origin.x >= projects.right());
            }
        }
    }

    /// The page scrolls as one under the search, and the row the arrows in the search pick comes into
    /// view.
    #[gpui::test]
    fn the_page_follows_the_row_the_search_picks(cx: &mut TestAppContext) {
        let entries: Vec<Value> =
            (1..=14).map(|n| entry(&format!("p{n}"), &format!("/p{n}"), n)).collect();
        let tabs = vec![tab(1, "Notes", "/elsewhere", None)];
        let (_, home, cx) = home_of(json!(entries), tabs, (900.0, 560.0), cx);
        let row = |cx: &mut VisualTestContext| cx.debug_bounds("home-project-13").expect("drawn");
        assert!(row(cx).top() > px(560.0), "the page is too short to scroll");
        for _ in 0..14 {
            cx.simulate_keystrokes("down");
        }
        for _ in 0..3 {
            draw(cx);
        }
        assert!(cx.update(|window, cx| home.read(cx).search.read(cx).is_focused(window)));
        assert!(row(cx).bottom() <= px(560.0), "the picked row is out of sight: {:?}", row(cx));
    }

    /// A project's row goes to where the user was in it last, in whichever of its worktrees; its
    /// "\u{2026}" opens the sidebar's menu and nothing else. One with nothing open is chosen.
    #[gpui::test]
    fn a_projects_row_leads_into_it(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix", "docs"]);
        repository(&all[..2], true, cx);
        let [shop, fix, docs] = &all;
        let entries = json!([entry("shop", shop, 2), entry("docs", docs, 1)]);
        let (view, home, cx) = home_of(entries, vec![tab(1, "1", fix, None)], (1400.0, 900.0), cx);
        cx.update(|_, cx| {
            let home = home.read(cx);
            assert_eq!(home.project_keys, ["shop", "docs"]);
            let rows = home.lists(cx).projects;
            assert!(rows[0].line.starts_with("2 worktrees"), "{}", rows[0].line);
            assert!(!rows[1].line.contains("worktree"), "{}", rows[1].line);
            assert_eq!([rows[0].open, rows[1].open], [true, false]);
        });

        // Its button is there while the mouse is on the row.
        draw(cx);
        let row = cx.debug_bounds("home-project-1").expect("the row").center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        click("home-project-more-1", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.on_home(), "the row took the click of its button");
            assert!(ws.overlay.read(cx).menu_open(), "no menu came up");
        });
        cx.simulate_keystrokes("escape");

        click("home-project-0", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_none());
            assert_eq!(ws.chosen_place().unwrap().folder, *fix);
        });
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        click("home-project-1", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_none() && ws.on_empty_place());
            assert_eq!(ws.chosen_place().unwrap().folder, *docs);
            assert_eq!(ws.tabs.count(), 1, "the click started something");
        });
    }

    /// One mark at a time: up and down stay in the column the keyboard is in, and Enter presses what
    /// is ringed there.
    #[gpui::test]
    fn the_arrows_move_the_one_mark_there_is(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let [shop, docs] = &folders(&root, ["shop", "docs"]);
        let entries = json!([entry("shop", shop, 2), entry("docs", docs, 1)]);
        let tabs = vec![tab(1, "1", shop, None)];
        let (view, home, cx) = home_of(entries, tabs, (1400.0, 900.0), cx);
        cx.update(|window, _| window.activate_window());
        let at = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let home = home.read(cx);
                (home.actions.contains_focused(window, cx), home.list.is_focused(window), home.sel)
            })
        };
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(keys);
            draw(cx);
        };
        let row = |index| Some(Selection { column: Column::Projects, index });
        press("tab down", cx);
        assert_eq!(at(cx), (true, false, None), "the arrow left the column with the ring");
        press("right", cx);
        assert_eq!(at(cx), (false, true, row(0)), "the ring did not go along into the list");
        press("down", cx);
        assert_eq!(at(cx), (false, true, row(1)));
        press("left", cx);
        assert_eq!(at(cx), (true, false, row(1)), "no way back to what can be started");
        press("right enter", cx);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).chosen_place().unwrap().folder, *docs, "not the ringed row")
        });
    }

    /// Before the first project Home is one step, which Enter takes too, with nothing to search;
    /// once a project is there, the page with its lists.
    #[gpui::test]
    fn without_a_project_home_is_one_step(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), Vec::new(), cx);
        cx.update(|_, cx| cx.set_global(Agents { looked_at: Some(0), ..Agents::default() }));
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        draw(cx);
        assert!(cx.debug_bounds("home-start").is_some());
        assert!(cx.debug_bounds("button:home-start-resume").is_none(), "nothing to resume");
        assert!(cx.debug_bounds("button:add-first-project").is_none(), "one step, not two");
        cx.simulate_input("api");
        cx.update(|_, cx| assert_eq!(view.read(cx).home.read(cx).query(cx).as_ref(), ""));
        cx.simulate_keystrokes("enter");
        draw(cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.page.is_none() && ws.tabs.count() == 1, "it did not just start");
            assert!(ws.draft_of_tab(0).is_some());
        });
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                next.insert("workspaces".into(), json!([entry("shop", "/shop", 1)]));
                next
            })
        });
        draw(cx);
        assert!(cx.debug_bounds("home-start").is_none());
        assert!(cx.debug_bounds("home-project-0").is_some());
    }

    /// WHEN the look for agents found none THEN Home has the way to one in place of the second button
    /// that starts a terminal, and beside projects in place of "New agent"; it leads to the agents'
    /// page, and goes by itself once one is found.
    #[gpui::test]
    fn who_has_no_agent_finds_the_way_to_one(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), Vec::new(), cx);
        let looked = |found: Vec<_>, looked_at, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.set_global(Agents { found, looked_at }));
            cx.run_until_parked();
            draw(cx);
            let names = ["button:home-start-terminal", "button:home-start-get-agent"];
            names.map(|name| cx.debug_bounds(name).is_some())
        };
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        assert_eq!(looked(Vec::new(), None, cx), [true, false], "the look still runs");
        assert_eq!(looked(Vec::new(), Some(0), cx), [false, true]);
        let get = cx.debug_bounds("button:home-start-get-agent").unwrap().center();
        cx.simulate_click(get, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("button:set-agents-look").is_some(),
            "the agents' page is not there"
        );
        change(&view, cx, |ws, window, cx| ws.show_home(window, cx));
        let claude = trunkr_core::agents::find("claude").unwrap();
        assert_eq!(looked(vec![(claude, "claude")], Some(0), cx), [true, false]);

        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                next.insert("workspaces".into(), json!([entry("shop", "/shop", 1)]));
                next
            })
        });
        looked(Vec::new(), Some(0), cx);
        assert!(cx.debug_bounds("home-get-agent").is_some());
        assert!(cx.debug_bounds("home-new-agent").is_none(), "a row that only flashes");
        looked(vec![(claude, "claude")], Some(0), cx);
        assert!(cx.debug_bounds("home-get-agent").is_none());

        // A project on a server starts the agent there.
        cx.update(|_, cx| {
            config::update(cx, |c| {
                let mut next = c.clone();
                next.insert("sshProfiles".into(), json!([{"id": "p1", "name": "Lindenhof", "host": "lindenhof"}]));
                let there = json!({"profile": "p1", "folder": "/srv/api"});
                let api = json!({"id": "api", "name": "API", "rootCwd": "", "server": there, "lastOpenedAt": 2});
                next.insert("workspaces".into(), json!([entry("shop", "/shop", 1), api]));
                next
            })
        });
        looked(Vec::new(), Some(0), cx);
        assert!(cx.debug_bounds("home-get-agent").is_none());
        assert!(cx.debug_bounds("home-new-agent").is_some());
    }

    /// The page under the boot screen shows as that fades: a click on it is one on the page.
    #[gpui::test]
    fn the_fading_boot_screen_takes_no_click(cx: &mut TestAppContext) {
        let (view, cx) = window(json!([]), Vec::new(), cx);
        let opened = |boot, cx: &mut VisualTestContext| {
            change(&view, cx, |ws, window, cx| {
                ws.boot = boot;
                ws.show_home(window, cx);
            });
            draw(cx);
            click("button:home-start-terminal", cx);
            cx.update(|_, cx| view.read(cx).tabs.count())
        };
        assert_eq!(opened(super::super::Boot::Showing, cx), 0, "nothing of the page shows yet");
        assert_eq!(opened(super::super::Boot::Fading, cx), 1);
    }
}
