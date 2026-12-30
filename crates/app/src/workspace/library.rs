//! The Library (#629, #637, flag `MCP_LIBRARY`): the MCP servers, skills and Claude Code plugins of
//! this device on a page of its own beside the sidebar, over the strip, the panes and the panel, as
//! Home. "Installed" is what is here; Servers, Skills and Plugins are what there is to pick from.
//! One search serves all four. The rules are `trunkr_core`'s (`mcp_library`, `library_items`,
//! `library_scope`), the lists, the installs and the config `crate::mcp_library`'s and
//! `crate::library_items`'; this page draws them and asks.
//!
//! Every install and every update is the user's click on a dialog that shows what runs or where it
//! is from first.

mod catalog;
mod detail;
mod dialogs;
mod installed;
mod items;
mod marked;
mod restart;
mod scope;
mod sign_in;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui::{
    Action, AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontFeatures,
    FontWeight, KeyDownEvent, Point, ScrollHandle, SharedString, Subscription, Task, WeakEntity,
    Window, actions, div, prelude::*, px,
};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::home::NavKey;
use trunkr_core::library_items::{Installed, Item, Kind};
use trunkr_core::library_look::{Look, Topic, look};
use trunkr_core::library_scope::{ForProjects, Scope};
use trunkr_core::mcp_import::{merged, own_entries};
use trunkr_core::mcp_library::{Entry, Server};
use trunkr_core::mcp_registry;
use trunkr_ui::text_input_actions::{Down, Left, Right, Up};
use trunkr_ui::{
    Align, Button, ButtonVariant, FieldLook, HoverLook, MenuFamily, MenuItem, Pressed, ScrollArea,
    Size, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome, cut_text, hsla, menu_anchor,
    mono_font, open_dropdown, pressable, segmented, tabbing_in, ui_font,
};

pub(super) use self::items::size_of;
pub(super) use self::restart::Loads;
use self::restart::Stock;
use self::scope::Place;
use super::Workspace;
use crate::config::AppConfig;
use crate::helpers::Program;
use crate::icons::{self, icon};
use crate::library_items::{self as lib, Lists};
use crate::library_pictures::picture;
use crate::mcp_library::{self as app, McpCatalog, McpTests};
use crate::shared_skills::{self, Copied};

// The Library on the part left on, or on one of its parts, and its dialogs; for a script too.
actions!(library, [OpenLibrary, OpenServers, OpenSkills, OpenPlugins, ImportServers, AddServer]);

/// `--actions 'library::InstallServer={"id":"obsidian"}'`: the install dialog of that server of
/// the list, as a click on it opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = library)]
pub struct InstallServer {
    pub id: String,
}

/// `--actions 'library::InstallItem={"kind":"plugin","id":"hookify"}'`: the same of a skill or a
/// plugin.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = library)]
pub struct InstallItem {
    pub kind: String,
    pub id: String,
}

/// `--actions 'library::EditServer={"id":"obsidian"}'`: that installed server's Edit dialog.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = library)]
pub struct EditServer {
    pub id: String,
}

/// `--actions 'library::ProjectLibrary={"id":"w1"}'`: what is installed with a tick for all that
/// project gets, as "Library…" in its menu opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = library)]
pub struct ProjectLibrary {
    pub id: String,
}

/// The widest the page's column gets, and the room beside it.
const COLUMN: f32 = 1080.0;
/// The widest an entry's details get.
const DETAIL: f32 = 760.0;
const PAD: f32 = 28.0;
const PAD_NARROW: f32 = 16.0;
/// Below this width the search has a row of its own.
const NARROW: f32 = 660.0;
/// How many entries of a list are drawn at first, and how many more on a click (the skills are
/// some 380).
const SHOWN: usize = 40;
/// A search waits this long for the next key before it asks the registry.
const ASK_AFTER: Duration = Duration::from_millis(450);

/// A part of the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Part {
    #[default]
    Installed,
    Servers,
    Skills,
    Plugins,
}

impl Part {
    const ALL: [Part; 4] = [Part::Installed, Part::Servers, Part::Skills, Part::Plugins];

    fn label(self) -> &'static str {
        match self {
            Part::Installed => "Installed",
            Part::Servers => "MCP servers",
            Part::Skills => "Skills",
            Part::Plugins => "Plugins",
        }
    }

    /// The part a skill or a plugin is picked from.
    fn of(kind: Kind) -> Part {
        if kind == Kind::Plugin { Part::Plugins } else { Part::Skills }
    }
}

/// What a part's list shows while nothing is searched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shelf {
    /// Its topics, and a few entries to begin with.
    #[default]
    Start,
    /// All of it, or all of one publisher.
    All,
    Topic(Topic),
}

/// Something installed here.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Mine {
    Server(String),
    Item(Kind, String),
}

/// What of the installed entries does not work, as the last look found it.
#[derive(Default)]
struct Health {
    /// Servers with a key this device cannot read.
    locked: HashSet<String>,
    /// Skills and plugins whose files are gone.
    gone: HashSet<(Kind, String)>,
    /// Servers an agent (by its id) has in its own settings too.
    own: HashSet<(String, &'static str)>,
    /// How the copies of skills for the other agents are.
    copied: HashMap<String, Copied>,
}

/// The MCP Registry's answer to the search, as the page shows it.
#[derive(Default)]
struct Registry {
    /// What the answer below is to.
    asked: String,
    found: Vec<Entry>,
    /// A question is on its way.
    asking: bool,
    /// The last question got no answer.
    failed: bool,
}

/// What asks the registry: the address in, its answer's text out (nothing: no answer).
type Ask = fn(String) -> async_channel::Receiver<Option<String>>;

/// The page: made when it first shows, and shown again as it was left.
pub(super) struct LibraryPage {
    focus: FocusHandle,
    workspace: WeakEntity<Workspace>,
    part: Part,
    /// The installed entry whose details show in place of the lists.
    detail: Option<Mine>,
    /// The project, by all its entries' ids, whose entries "Installed" ticks in place of their
    /// switches.
    project: Option<Vec<String>>,
    search: Entity<TextField>,
    shelf: Shelf,
    /// The one publisher whose skills show.
    category: Option<String>,
    /// How many of its entries are drawn at most.
    limit: usize,
    /// How wide the page is beside the sidebar, as the window lays it out (`render_page_body`).
    pub(super) width: f32,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    /// What there is to load, for the agents that lack a change of it.
    stock: Stock,
    health: Health,
    /// How many servers the other apps here have, for an empty Library's import.
    elsewhere: usize,
    /// What came of the last click on a skill's copy for the other agents, by the skill's id.
    copy_said: Option<(String, String)>,
    /// The look for both; a newer one replaces it.
    _look: Task<()>,
    /// What the MCP Registry answered the search (#637), and what asks it.
    registry: Registry,
    ask: Ask,
    /// The question on its way: a newer search drops it.
    _asking: Option<Task<()>>,
    /// The registry's servers show: folded away until the user asks for them.
    registry_open: bool,
    /// What the arrows went to, by its box's name; without one Enter takes the first a search
    /// found.
    marked: Option<String>,
    /// The arrows moved the mark since something was typed: ←→ are the mark's then, not the caret's.
    moved: bool,
    /// The marked one is to scroll into view once it is drawn.
    reveal: bool,
    /// What is marked and why Trunkr's servers do not run, as the page is drawn now.
    lit: Option<String>,
    lost: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl LibraryPage {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        app::open(cx);
        lib::open(cx);
        crate::agent_files::first_look(cx);
        let search = cx.new(|cx| {
            let placeholder = "Search the Library".into();
            let opts = TextFieldOptions { placeholder, ..Default::default() };
            TextField::new(opts, cx).look(FieldLook::Find)
        });
        let focus = cx.focus_handle();
        let subscriptions = vec![
            // Back from an entry's details, or what had the keyboard is gone: on in the search.
            cx.on_focus(&focus, window, |page, window, cx| {
                window.focus(&page.focus_handle(cx), cx);
            }),
            cx.subscribe_in(&search, window, |page, _, e: &TextFieldEvent, window, cx| match e {
                TextFieldEvent::Changed => {
                    page.limit = SHOWN;
                    page.registry_open &= !page.query(cx).is_empty();
                    page.unmark();
                    page.scroll.set_offset(Point::default());
                    page.ask_registry(cx);
                    cx.notify();
                }
                TextFieldEvent::Submit => page.take_marked(window, cx),
            }),
            // An install, a removal, a switch; here or in another window.
            cx.observe_global::<AppConfig>(|page, cx| {
                page.follow_stock(cx);
                page.look(cx);
                cx.notify();
            }),
            // The lists arrived, or an install or a test began or ended.
            cx.observe_global::<Lists>(|_, cx| cx.notify()),
            cx.observe_global::<McpCatalog>(|_, cx| cx.notify()),
            cx.observe_global::<McpTests>(|_, cx| cx.notify()),
        ];
        LibraryPage {
            focus,
            workspace,
            part: Part::Installed,
            detail: None,
            project: None,
            search,
            shelf: Shelf::Start,
            category: None,
            limit: SHOWN,
            width: f32::from(window.viewport_size().width),
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            stock: Stock::now(cx),
            health: Health::default(),
            elsewhere: 0,
            copy_said: None,
            _look: Task::ready(()),
            registry: Registry::default(),
            ask: app::ask_registry,
            _asking: None,
            registry_open: false,
            marked: None,
            moved: false,
            reveal: false,
            lit: None,
            lost: None,
            _subscriptions: subscriptions,
        }
    }

    /// The page comes up, on `part` or on the one it was left on, with the keyboard in its search.
    fn show(&mut self, part: Option<Part>, window: &mut Window, cx: &mut Context<Self>) {
        crate::agents::look_if_old(cx);
        self.project = None;
        if let Some(part) = part {
            self.go(part, cx);
        }
        self.follow_stock(cx);
        app::look_for_runners(cx);
        self.look(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    /// Shows `part`; the search keeps its text.
    fn go(&mut self, part: Part, cx: &mut Context<Self>) {
        if self.part != part {
            self.part = part;
            self.registry_open = false;
            self.turn_shelf(Shelf::Start, cx);
        }
        self.unmark();
        self.detail = None;
        self.ask_registry(cx);
        cx.notify();
    }

    /// A click on `part`: it shows, and the keyboard is in the search, wherever the click was.
    /// The one that shows goes back to its topics.
    fn turn_to(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        if self.part == part {
            self.turn_shelf(Shelf::Start, cx);
        }
        self.go(part, cx);
        window.focus(&self.search.focus_handle(cx), cx);
    }

    /// "Library…" of a project: what is installed, with a tick for all it gets.
    fn show_project(&mut self, project: Vec<String>, cx: &mut Context<Self>) {
        self.go(Part::Installed, cx);
        self.project = Some(project);
        cx.notify();
    }

    fn open(&mut self, mine: Mine, cx: &mut Context<Self>) {
        self.detail = Some(mine);
        self.copy_said = None;
        self.detail_scroll.set_offset(Point::default());
        self.look(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).text(cx).trim().to_owned()
    }

    /// The window's projects, for who gets an entry.
    fn places(&self, cx: &App) -> Vec<Place> {
        self.workspace.upgrade().map_or_else(Vec::new, |ws| scope::places(ws.read(cx)))
    }

    /// What of the installed entries does not work, and what other apps have, for an empty Library
    /// and beside a server's details: read off the window's thread. The addresses are asked once
    /// per run.
    fn look(&mut self, cx: &mut Context<Self>) {
        app::ask_addresses(cx);
        let (locked, gone) = (app::locked(cx), lib::gone(cx));
        let copied = shared_skills::look(cx);
        let wanted = self.installed_count(cx) == 0 || matches!(self.detail, Some(Mine::Server(_)));
        let servers = app::servers(cx);
        let elsewhere = cx.background_executor().spawn(async move {
            let apps = if wanted { app::found_elsewhere() } else { Vec::new() };
            let count = merged(&apps).iter().map(|group| group.found.len()).sum::<usize>();
            (count, own_entries(&apps, &servers).into_iter().collect())
        });
        self._look = cx.spawn(async move |page, cx| {
            let (elsewhere, own) = elsewhere.await;
            let (locked, gone) = (locked.await, gone.await);
            let health = Health { locked, gone, own, copied: copied.await };
            let _ = page.update(cx, |page, cx| {
                (page.health, page.elsewhere) = (health, elsewhere);
                cx.notify();
            });
        });
    }

    fn installed_count(&self, cx: &App) -> usize {
        let items = [Kind::Skill, Kind::Plugin].map(|kind| lib::installed(cx, kind).len());
        app::servers(cx).len() + items.iter().sum::<usize>()
    }

    /// The search changed (#637): the MCP Registry is asked for it, once nothing more is typed
    /// for a moment, while the servers show. A search too short to ask shows nothing of the
    /// registry; an answer to a search that is no longer the field's is dropped.
    fn ask_registry(&mut self, cx: &mut Context<Self>) {
        let ask = self.ask;
        let query = self.query(cx);
        self._asking = None;
        let url = mcp_registry::search_url(&query).filter(|_| self.part == Part::Servers);
        let Some(url) = url else {
            self.registry = Registry::default();
            return;
        };
        if query == self.registry.asked && !self.registry.failed {
            // Back to what was answered: the question for what was typed between is dropped.
            self.registry.asking = false;
            return;
        }
        self.registry.asking = true;
        self._asking = Some(cx.spawn(async move |page, cx| {
            cx.background_executor().timer(ASK_AFTER).await;
            let answer = ask(url).recv().await.ok().flatten();
            let _ = page.update(cx, |page, cx| {
                let found = answer.as_deref().map(|a| mcp_registry::entries(a, &query));
                page.registry = Registry {
                    asked: query,
                    failed: found.is_none(),
                    found: found.unwrap_or_default(),
                    asking: false,
                };
                cx.notify();
            });
        }));
    }

    /// Esc: back from an entry's details, else the search empties, else a list goes back to the
    /// topics, else the page goes. What is typed
    /// goes into the search, wherever on the page the keyboard is.
    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key != "escape" || e.keystroke.modifiers.modified() {
            let search = self.search.focus_handle(cx);
            if self.detail.is_none()
                && !search.is_focused(window)
                && let Some(text) = super::home::typed(e)
            {
                let text = format!("{}{text}", self.search.read(cx).text(cx));
                self.search.update(cx, |search, cx| search.set_text(&text, cx));
                window.focus(&search, cx);
                cx.stop_propagation();
            }
            return;
        }
        cx.stop_propagation();
        if self.detail.take().is_some() {
            window.focus(&self.search.focus_handle(cx), cx);
            cx.notify();
        } else if !self.query(cx).is_empty() {
            self.search.update(cx, |search, cx| search.set_text("", cx));
        } else if self.part != Part::Installed && !self.at_start(cx) {
            self.turn_shelf(Shelf::Start, cx);
        } else {
            // Later: what comes back may be this page's own window at work.
            let workspace = self.workspace.clone();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.leave_library(window, cx));
            });
        }
    }

    // What a click asks for, wherever it is.

    fn ask_server(&self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        dialogs::ask_install(entry, self.start_scope(cx), self.places(cx), window, cx);
    }

    fn ask_item(&self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let had = installed_of(item.kind, &item.id, cx);
        if let Some(had) = had.as_ref().filter(|had| had.has_update(&item)) {
            return items::ask_update(item, had.clone(), window, cx);
        }
        // Installed already (its files are gone): it stays for whom it was.
        let scope = had.map_or_else(|| self.start_scope(cx), |i| i.scope);
        items::ask_install(item, scope, self.places(cx), window, cx);
    }

    /// "Update…" of `mine`: what its list names for it by now, beside what it is.
    fn ask_update(&self, mine: &Mine, window: &mut Window, cx: &mut Context<Self>) {
        match mine {
            Mine::Server(id) => {
                let update = server_of(id, cx).and_then(|server| {
                    let entry = installed::newer(&server, cx)?.clone();
                    Some((entry, server))
                });
                if let Some((entry, server)) = update {
                    dialogs::ask_update(entry, server, window, cx);
                }
            }
            Mine::Item(kind, id) => {
                if let Some(item) = installed::listed(*kind, id, cx).cloned() {
                    self.ask_item(item, window, cx);
                }
            }
        }
    }

    fn ask_custom(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (scope, places) = (self.start_scope(cx), self.places(cx));
        dialogs::ask_custom(scope, places, Self::show_added(cx), window, cx);
    }

    fn ask_import(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (scope, places) = (self.start_scope(cx), self.places(cx));
        dialogs::ask_import(scope, places, Self::show_added(cx), window, cx);
    }

    /// A server that is in no list has only its row here, which says whether it works.
    fn show_added(cx: &Context<Self>) -> impl FnOnce(&mut App) + 'static {
        let page = cx.weak_entity();
        move |cx| {
            let _ = page.update(cx, |page, cx| {
                page.search.update(cx, |search, cx| search.set_text("", cx));
                page.go(Part::Installed, cx);
            });
        }
    }

    fn ask_remove(&self, mine: &Mine, window: &mut Window, cx: &mut Context<Self>) {
        match mine {
            Mine::Server(id) => {
                if let Some(server) = server_of(id, cx) {
                    dialogs::ask_remove(server, window, cx);
                }
            }
            Mine::Item(kind, id) => {
                if let Some(item) = installed_of(*kind, id, cx) {
                    items::ask_remove(*kind, item.id, item.name, window, cx);
                }
            }
        }
    }

    /// Whom an install is for to begin with: the project the Library was opened for, else everybody.
    fn start_scope(&self, cx: &App) -> Scope {
        let project = self.project_place(cx);
        let only = |place: Place| ForProjects::Only(place.ids.into_iter().collect());
        Scope { projects: project.map_or_else(Default::default, only), ..Scope::default() }
    }

    /// The project the entries are ticked for, while it is there.
    fn project_place(&self, cx: &App) -> Option<Place> {
        let ids = self.project.as_ref()?;
        let own = |place: &Place| !place.on_server && place.ids.iter().any(|id| ids.contains(id));
        self.places(cx).into_iter().find(own)
    }

    /// The menu of the "Add" button.
    fn add_menu(&self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        let custom = MenuItem::item("Custom MCP server\u{2026}", move |window, cx| {
            let _ = page.update(cx, |page, cx| page.ask_custom(window, cx));
        });
        let page = cx.weak_entity();
        let import = MenuItem::item("Import MCP servers\u{2026}", move |window, cx| {
            let _ = page.update(cx, |page, cx| page.ask_import(window, cx));
        });
        let items = vec![
            custom.icon(icons::PLUG).tip("A command or an address of your own"),
            import
                .icon(icons::FETCH)
                .tip("What other apps have here: Claude Code, Codex, Cursor and more"),
        ];
        open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
    }
}

fn server_of(id: &str, cx: &App) -> Option<Server> {
    app::servers(cx).into_iter().find(|s| s.id == id)
}

fn installed_of(kind: Kind, id: &str, cx: &App) -> Option<Installed> {
    lib::installed(cx, kind).into_iter().find(|i| i.id == id)
}

/// `mine` is for who `scope` says from now on.
fn set_scope(mine: &Mine, scope: Scope, cx: &mut App) {
    match mine {
        Mine::Server(id) => app::set_scope(cx, id, scope),
        Mine::Item(kind, id) => lib::set_scope(cx, *kind, id, scope),
    }
}

impl Focusable for LibraryPage {
    /// The search, which an entry's details have none of.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.detail.is_some() { self.focus.clone() } else { self.search.focus_handle(cx) }
    }
}

impl Render for LibraryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (narrow, inner) = (self.width < NARROW, self.inner());
        // Enter is the search's: with the keyboard on a button nothing else is marked.
        let typing = self.search.focus_handle(cx).is_focused(window);
        self.lit = self.mark(cx).filter(|_| typing);
        self.lost = Program::Tools.not_working(cx);
        if self.project.is_some() && self.project_place(cx).is_none() {
            self.project = None;
        }
        let detail = self.detail.clone().and_then(|mine| self.render_detail(&mine, &t, cx));
        if detail.is_none() {
            // It was removed meanwhile.
            self.detail = None;
        }
        let page = tabbing_in(div(), "Library", &self.focus)
            .track_focus(&self.focus)
            // A press leaves the keyboard where it is: in the search.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_key_down(cx.listener(Self::key_down))
            .capture_action(cx.listener(|page, _: &Up, _, cx| page.arrow(NavKey::Up, cx)))
            .capture_action(cx.listener(|page, _: &Down, _, cx| page.arrow(NavKey::Down, cx)))
            .capture_action(cx.listener(|page, _: &Left, _, cx| page.arrow(NavKey::Left, cx)))
            .capture_action(cx.listener(|page, _: &Right, _, cx| page.arrow(NavKey::Right, cx)))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(crate::ground::of_page(&t, cx))
            .font_family(ui_font())
            .text_color(hsla(t.text));
        // One column, in the middle of a wide window; where it starts does not move with the
        // scroll bar.
        let side = ((self.width - inner) / 2.0).max(0.0);
        let column = |el: Div| div().flex().pl(px(side)).child(el.w(px(inner)).flex_none());
        // Under the list, not over it: a row would move away from the mouse that just switched it.
        let restart = self.render_restart(&t, cx);
        let restart = |most: f32| {
            restart.map(|bar| {
                let bar = div().max_w(px(most)).py(px(tokens::SPACE_MD)).child(bar);
                column(bar).flex_none()
            })
        };
        if let Some(detail) = detail {
            // What a row says and its button stay together.
            let detail = column(detail.max_w(px(DETAIL))).pt(px(tokens::SPACE_XL));
            let area = ScrollArea::new("library-detail", &self.detail_scroll);
            let area = area.padding(0.0, tokens::SPACE_XL).child(detail);
            let page = page.child(div().flex_1().min_h(px(0.0)).child(area));
            return page.children(restart(DETAIL));
        }
        let head = column(self.render_head(narrow, &t, cx)).flex_none();
        let body = match self.part {
            Part::Installed => self.render_installed(inner, &t, cx),
            _ => self.render_catalog(inner, &t, cx),
        };
        let body = column(body);
        let area = ScrollArea::new("library", &self.scroll).padding(0.0, tokens::SPACE_XL);
        let body = div().flex_1().min_h(px(0.0)).child(area.child(body));
        page.child(head).child(body).children(restart(inner))
    }
}

impl LibraryPage {
    /// How wide the column in the middle is.
    fn inner(&self) -> f32 {
        let pad = if self.width < NARROW { PAD_NARROW } else { PAD };
        self.width.min(COLUMN + 2.0 * pad) - 2.0 * pad
    }

    /// What stays at the top: the name, the search, Add, and the parts.
    fn render_head(&self, narrow: bool, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let title = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Library"),
            )
            .child(
                cut_text("library-about", "What you add here, your agents can use.")
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            );
        let add = Button::new("library-add", "Add")
            .menu(true)
            .on_press(cx.listener(|page, _, window, cx| page.add_menu(window, cx)));
        let add = tagged("library-add", add).relative().child(menu_anchor(Align::Right));
        let search = div()
            .debug_selector(|| "library-search".into())
            .min_w(px(0.0))
            .when(narrow, |d| d.w_full())
            .when(!narrow, |d| d.w(px(280.0)))
            .child(self.search.clone());
        let top = div().flex().items_center().gap(px(tokens::SPACE_SM)).child(title);
        let top = match narrow {
            false => div().child(top.child(search).child(add)),
            true => div()
                .flex()
                .flex_col()
                .gap(px(tokens::SPACE_MD))
                .child(top.child(add))
                .child(search),
        };
        div()
            .pt(px(tokens::SPACE_XL))
            .pb(px(tokens::SPACE_MD))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .child(top)
            .child(self.render_parts(t, cx))
    }

    /// The parts: Installed with how many there are, the others with how many of theirs a search
    /// found, and of the registry's beside them. The skills' publishers stand beside them, and the
    /// project whose entries are ticked and which an install is for.
    fn render_parts(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let query = self.query(cx);
        let count = |part: Part| match (part, query.as_str()) {
            (Part::Installed, _) => {
                Some(self.installed_count(cx)).filter(|n| *n > 0).map(|n| n.to_string())
            }
            (_, "") => None,
            _ => {
                let own = self.matching(part, cx).len();
                let theirs = (part == Part::Servers).then(|| self.registry_offers(cx).len());
                Some(match theirs.filter(|n| *n > 0) {
                    Some(theirs) => format!("{own} + {theirs}"),
                    None => own.to_string(),
                })
            }
        };
        let label = |part: Part| match count(part) {
            Some(n) => format!("{} {n}", part.label()),
            None => part.label().to_owned(),
        };
        let options = Part::ALL.map(|part| (label(part), part == self.part));
        let page = cx.weak_entity();
        let parts = segmented("library-part", &options, t, move |i, window, cx| {
            let _ = page.update(cx, |page, cx| page.turn_to(Part::ALL[i], window, cx));
        });
        let publishers = (self.part == Part::Skills && query.is_empty()).then(|| {
            let label = self.category.clone().unwrap_or_else(|| catalog::EVERYBODY.to_owned());
            let button = Button::new("library-publisher", label)
                .menu(true)
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(cx.listener(|page, _, window, cx| page.publisher_menu(window, cx)));
            tagged("library-publisher", button).relative().child(menu_anchor(Align::Right))
        });
        let project = self.project_place(cx);
        let project = project.map(|place| self.project_chip(&place.name, t, cx));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex().child(parts))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w(px(0.0))
                    .gap(px(tokens::SPACE_SM))
                    .children(publishers)
                    .children(project),
            )
    }

    /// Whose entries are ticked: a click shows every entry's switch again.
    fn project_chip(&self, name: &str, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (text, hover) = (t.text, t.button_hover());
        let chip = div()
            .id("library-project")
            .debug_selector(|| "library-project".into())
            .max_w_full()
            .flex()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(3.0))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
            .bg(hsla(t.button()))
            .hover(move |s| s.bg(hsla(hover)).text_color(hsla(text)))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(cut_text("library-project-name", format!("Project: {name}")))
            .child(div().flex_none().child("\u{d7}"));
        let every = cx.listener(|page, _: &Pressed, _, cx| {
            page.project = None;
            cx.notify();
        });
        let chip = pressable("library-project", chip, tokens::RADIUS_XS, every);
        div().min_w(px(0.0)).max_w(px(320.0)).child(chip)
    }
}

impl Workspace {
    /// The Library over the strip, the panes and the panel, on `part` or on the part it was left
    /// on; false in a build without it.
    pub(super) fn show_library(
        &mut self,
        part: Option<Part>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !Flags::this_build().mcp_library {
            return false;
        }
        let page = self.library.take().unwrap_or_else(|| {
            let workspace = cx.weak_entity();
            cx.new(|cx| LibraryPage::new(workspace, window, cx))
        });
        self.leave_page();
        self.page = Some(page.clone().into());
        self.library = Some(page.clone());
        // Later: the page reads the window's panes and projects.
        window.defer(cx, move |window, cx| {
            page.update(cx, |page, cx| page.show(part, window, cx));
        });
        cx.notify();
        true
    }

    /// Whether the Library is the page that shows.
    pub(super) fn on_library(&self) -> bool {
        let library = self.library.as_ref().map(Entity::entity_id);
        library.is_some() && self.page.as_ref().map(gpui::AnyView::entity_id) == library
    }

    /// Back from the Library to what it covered, or to Home where there is nothing.
    fn leave_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.on_library() {
            return;
        }
        match self.tabs.count() == 0 && self.projects.chosen.is_none() {
            true => self.show_home(window, cx),
            false => self.resume(window, cx),
        }
    }

    /// The Library on `part`, and `act` on it once it is up.
    fn in_library(
        &mut self,
        part: Option<Part>,
        act: impl FnOnce(&mut LibraryPage, &mut Window, &mut Context<LibraryPage>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.show_library(part, window, cx) {
            return;
        }
        let Some(page) = self.library.clone() else { return };
        window.defer(cx, move |window, cx| page.update(cx, |page, cx| act(page, window, cx)));
    }

    /// "Library…" of the project saved entry `id` is one of: all that is installed, with a tick for
    /// what that project gets. Nothing without the Library, or for a project that is gone.
    pub(super) fn show_project_library(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.projects.built.iter().find(|p| p.entries.iter().any(|e| e == id));
        if let Some(ids) = project.map(|p| p.entries.clone()) {
            self.in_library(None, move |page, _, cx| page.show_project(ids, cx), window, cx);
        }
    }

    /// How many of the installed entries the project of all the entries `project` gets, where that
    /// is not every one.
    pub(super) fn project_entries(&self, project: &[String], cx: &App) -> Option<usize> {
        let items = [Kind::Skill, Kind::Plugin].into_iter().flat_map(|k| lib::installed(cx, k));
        let scopes = app::servers(cx).into_iter().map(|s| s.scope).chain(items.map(|i| i.scope));
        let gets: Vec<bool> = scopes.map(|scope| scope.in_project(project)).collect();
        let has = gets.iter().filter(|gets| **gets).count();
        (has < gets.len()).then_some(has)
    }

    /// The Library's actions.
    pub(super) fn with_library(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.on_action(cx.listener(|ws, _: &OpenLibrary, window, cx| {
            ws.show_library(None, window, cx);
        }))
        .on_action(cx.listener(|ws, _: &OpenServers, window, cx| {
            ws.show_library(Some(Part::Servers), window, cx);
        }))
        .on_action(cx.listener(|ws, _: &OpenSkills, window, cx| {
            ws.show_library(Some(Part::Skills), window, cx);
        }))
        .on_action(cx.listener(|ws, _: &OpenPlugins, window, cx| {
            ws.show_library(Some(Part::Plugins), window, cx);
        }))
        .on_action(cx.listener(|ws, _: &ImportServers, window, cx| {
            ws.in_library(None, |page, window, cx| page.ask_import(window, cx), window, cx);
        }))
        .on_action(cx.listener(|ws, _: &AddServer, window, cx| {
            ws.in_library(None, |page, window, cx| page.ask_custom(window, cx), window, cx);
        }))
        .on_action(cx.listener(|ws, e: &InstallServer, window, cx| {
            let id = e.id.clone();
            let ask = move |page: &mut LibraryPage, window: &mut Window, cx: &mut Context<_>| {
                let listed = &cx.global::<McpCatalog>().catalog.entries;
                if let Some(entry) = listed.iter().find(|entry| entry.id == id).cloned() {
                    page.ask_server(entry, window, cx);
                }
            };
            ws.in_library(Some(Part::Servers), ask, window, cx);
        }))
        .on_action(cx.listener(|ws, e: &InstallItem, window, cx| {
            let kind = if e.kind == "plugin" { Kind::Plugin } else { Kind::Skill };
            let id = e.id.clone();
            let ask = move |page: &mut LibraryPage, window: &mut Window, cx: &mut Context<_>| {
                let listed = &cx.global::<Lists>().of(kind).items;
                if let Some(item) = listed.iter().find(|item| item.id == id).cloned() {
                    page.ask_item(item, window, cx);
                }
            };
            ws.in_library(Some(Part::of(kind)), ask, window, cx);
        }))
        .on_action(cx.listener(|ws, e: &EditServer, window, cx| {
            let id = e.id.clone();
            let ask = move |_: &mut LibraryPage, window: &mut Window, cx: &mut Context<_>| {
                if let Some(server) = server_of(&id, cx) {
                    dialogs::ask_edit(server, window, cx);
                }
            };
            ws.in_library(Some(Part::Installed), ask, window, cx);
        }))
        .on_action(cx.listener(|ws, e: &ProjectLibrary, window, cx| {
            ws.show_project_library(&e.id, window, cx);
        }))
    }
}

// What the page and its dialogs are drawn from.

fn dim(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text.into())
}

fn faint(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_faint)).child(text.into())
}

/// `el` under a name a test finds it by.
fn tagged(name: impl Into<String>, el: impl IntoElement) -> Div {
    let name = name.into();
    div().flex_none().debug_selector(move || name.clone()).child(el)
}

/// The words over a group of entries.
fn heading(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .pt(px(tokens::SPACE_LG))
        .pb(px(tokens::SPACE_SM))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(text.into())
}

/// An entry's picture: the letter its name begins with, in the name's own colour.
fn tile(name: &str, side: f32, t: &ChromeTheme) -> Div {
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let letter: String = letter.to_uppercase().collect();
    let (ground, colour) = t.tile(name);
    tile_with(side, t)
        .bg(hsla(ground))
        .text_size(px(tokens::UI_FONT_LG))
        .font_weight(FontWeight::SEMIBOLD)
        .line_height(px(side))
        .text_color(hsla(colour))
        .child(letter)
}

/// The picture of an entry that shows as `look`; without one, its letter.
fn tile_of(look: Option<&Look>, name: &str, side: f32, t: &ChromeTheme) -> Div {
    look.map_or_else(|| tile(name, side, t), |look| picture(look, side, t))
}

/// How installed `mine` shows, where it is from a list this build knows: one the user added, or
/// of the MCP Registry, has its letter.
fn look_of(mine: &Mine, cx: &App) -> Option<Look> {
    let look = match mine {
        Mine::Server(id) => look("server", &server_of(id, cx)?.catalog?, ""),
        Mine::Item(kind, id) => look(kind.word(), id, ""),
    };
    look.words.is_some().then_some(look)
}

/// The square an entry's letter or an icon stands in.
fn tile_with(side: f32, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .bg(hsla(t.button()))
}

/// The page something is from: a link that opens in the browser, the whole address on hover. Only
/// an https page is a link (the lists' rules allow nothing else).
fn page_link(tag: String, text: String, page: Option<String>, t: &ChromeTheme) -> AnyElement {
    let Some(page) = page.filter(|p| p.starts_with("https://")) else {
        return cut_text(SharedString::from(tag), text).into_any_element();
    };
    let (opened, lit) = (page.clone(), hsla(t.text));
    let tip = SharedString::from(format!("{tag}-tip"));
    let link = div()
        .id(SharedString::from(tag.clone()))
        .debug_selector(move || tag.clone())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .cursor_pointer()
        .hover(move |s| s.text_color(lit))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.open_url(&opened);
        })
        .child(format!("{text} \u{2197}"));
    Tip::new(tip, page, link).min_w(px(0.0)).into_any_element()
}

/// A page as it reads: without its scheme and a slash at the end; a repository on GitHub by its
/// owner and name, as the lists name one.
fn shown_page(page: &str) -> String {
    let page = page.trim_start_matches("https://").trim_start_matches("www.");
    let page = page.trim_end_matches('/');
    let Some(at) = page.strip_prefix("github.com/") else { return page.to_owned() };
    at.split('/').take(2).collect::<Vec<_>>().join("/")
}

/// The program an entry `needs`, where this computer has none.
fn lacking(needs: Option<&'static str>, missing: &[&'static str]) -> Option<&'static str> {
    needs.filter(|n| missing.contains(n))
}

/// What a row and a card say of that.
fn lacks_line(needs: &str) -> String {
    format!("Needs {needs}, which is not on {}", trunkr_core::here!())
}

/// "Get uv": to its own site.
fn get_link(tag: &str, needs: &str, t: &ChromeTheme) -> Option<AnyElement> {
    let site = trunkr_core::mcp_library::site_of(needs)?;
    Some(page_link(tag.to_owned(), format!("Get {needs}"), Some(site.to_owned()), t))
}

fn field_label(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .mb(px(6.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(text.into())
}

fn error_line(error: Option<SharedString>, t: &ChromeTheme) -> Option<Div> {
    error.map(|e| div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.danger)).child(e))
}

/// What runs, shown before the user agrees: the command whole, wrapped, or the address on a line.
fn shown_command(caption: &'static str, line: String, t: &ChromeTheme) -> Div {
    let shown = code_box(t).debug_selector(|| "mcp-command".into());
    let shown = match address_parts(&line) {
        None => shown.child(line),
        Some((scheme, host, path)) => {
            let scheme = div().flex_none().text_color(hsla(t.text_dim)).child(scheme.to_owned());
            // A host too long for the line goes on in the next, and the path begins one of its own.
            let long = host.len() > LONGEST;
            let place = div().font_weight(FontWeight::BOLD).child(host.to_owned());
            let place = if long { place.flex_1().min_w(px(0.0)) } else { place.flex_none() };
            let path = (path != "/").then(|| cut_text("mcp-address-path", path.to_owned()));
            let row = div().flex().child(scheme).child(place);
            match long {
                true => shown.child(row).children(path),
                false => shown.child(row.whitespace_nowrap().children(path)),
            }
        }
    };
    div().child(field_label(caption, t)).child(shown)
}

/// How many letters a host may have for a line of the dialog, and for one of the wider dialog that
/// a longer host gets, each with room for the beginning of the path.
const HOST: usize = 40;
const LONGEST: usize = 60;

/// An address as its scheme, its host and the rest; `None`: it is a command.
fn address_parts(line: &str) -> Option<(&str, &str, &str)> {
    let scheme = ["https://", "http://"].into_iter().find(|scheme| line.starts_with(scheme))?;
    let rest = &line[scheme.len()..];
    let (host, path) = rest.split_at(rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len()));
    (!line.contains(char::is_whitespace)).then_some((scheme, host, path))
}

/// The box around what is run or fetched: letter by letter, no two drawn as one.
fn code_box(t: &ChromeTheme) -> Div {
    div()
        .px(px(10.0))
        .py(px(8.0))
        .bg(hsla(t.bg))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .font_family(mono_font())
        .font_features(FontFeatures::disable_ligatures())
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text))
}

/// The search's and an empty list's icon.
fn quiet_icon(glyph: &'static [u8], size: f32, t: &ChromeTheme) -> gpui::Svg {
    icon(glyph, size).text_color(hsla(t.text_faint))
}

#[cfg(test)]
mod tests;
