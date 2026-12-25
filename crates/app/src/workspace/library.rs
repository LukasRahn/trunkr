//! The Library (#629, #637, flag `MCP_LIBRARY`): the MCP servers, skills and Claude Code plugins of
//! this device on a page of its own beside the sidebar, over the strip, the panes and the panel, as
//! Home. "Installed" is what is here; Servers, Skills and Plugins are what there is to pick from.
//! One search serves all four. The rules are `trunkr_core`'s (`mcp_library`, `library_items`,
//! `library_scope`), the lists, the installs and the config `crate::mcp_library`'s and
//! `crate::library_items`'; this page draws them and asks.
//!
//! Every install is the user's click on a dialog that shows what runs or where it is from first.

mod catalog;
mod detail;
mod dialogs;
mod installed;
mod items;
mod scope;

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    Action, AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, Point, ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window,
    actions, div, prelude::*, px,
};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::library_items::{Item, Kind};
use trunkr_core::mcp_library::{self as library, Entry, Server};
use trunkr_core::mcp_registry;
use trunkr_ui::{
    Align, Button, ButtonVariant, FieldLook, IconButton, IconKind, MenuFamily, MenuItem,
    ScrollArea, Size, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome, cut_text, hsla,
    info_tip, menu_anchor, mono_font, open_dropdown, segmented, ui_font,
};

pub(super) use self::items::size_of;
use self::scope::Place;
use super::Workspace;
use crate::config::{AppConfig, setting};
use crate::icons::icon;
use crate::library_items::{self as lib, Lists};
use crate::mcp_library::{self as app, McpCatalog, McpTests};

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

/// `--actions 'library::ProjectServers={"id":"w1"}'`: the dialog in which that project chooses its
/// servers (#631), as "MCP servers…" in its menu opens it.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = library)]
pub struct ProjectServers {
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
            Part::Servers => "Servers",
            Part::Skills => "Skills",
            Part::Plugins => "Plugins",
        }
    }

    /// The part a skill or a plugin is picked from.
    fn of(kind: Kind) -> Part {
        if kind == Kind::Plugin { Part::Plugins } else { Part::Skills }
    }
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

/// What agents load from the Library: the servers, the skills, the plugins and Trunkr's own
/// tools, and whether Codex's config is current.
type Loaded = (Vec<Option<serde_json::Value>>, bool);

/// The page: made when it first shows, and shown again as it was left.
pub(super) struct LibraryPage {
    focus: FocusHandle,
    workspace: WeakEntity<Workspace>,
    part: Part,
    /// The installed entry whose details show in place of the lists.
    detail: Option<Mine>,
    search: Entity<TextField>,
    /// The one category of the part's list that shows.
    category: Option<String>,
    /// How many of its entries are drawn at most.
    limit: usize,
    /// How wide the page is beside the sidebar, as the window lays it out (`render_page_body`).
    pub(super) width: f32,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    /// Codex's config has what a click on Update would write (#631).
    codex: bool,
    /// What the agents that run now have loaded, or what there was when their notice was put
    /// away.
    baseline: Loaded,
    health: Health,
    /// How many servers the other apps here have, for an empty Library's import.
    elsewhere: usize,
    /// The look for both; a newer one replaces it.
    _look: Task<()>,
    /// What the MCP Registry answered the search (#637), and what asks it.
    registry: Registry,
    ask: Ask,
    /// The question on its way: a newer search drops it.
    _asking: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Whether Codex's config is as a click on its Update would leave it: Trunkr's own tools while
/// they are on, and the servers.
fn codex_current(cx: &App) -> bool {
    let tools = !setting(cx, "agentTools", true) || crate::agent_tools::codex_has_tools();
    tools && crate::agent_tools::codex_has_library(&app::servers(cx))
}

fn loaded(codex: bool, cx: &App) -> Loaded {
    let settings = crate::config::settings(cx);
    let keys = [library::KEY, Kind::Skill.key(), Kind::Plugin.key(), "agentTools"];
    (keys.iter().map(|key| settings.and_then(|s| s.get(*key)).cloned()).collect(), codex)
}

impl LibraryPage {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        app::open(cx);
        lib::open(cx);
        let search = cx.new(|cx| {
            let placeholder = "Search the Library".into();
            let opts = TextFieldOptions { placeholder, ..Default::default() };
            TextField::new(opts, cx).look(FieldLook::Find)
        });
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |page, _, e: &TextFieldEvent, window, cx| match e {
                TextFieldEvent::Changed => {
                    page.limit = SHOWN;
                    page.scroll.set_offset(Point::default());
                    page.ask_registry(cx);
                    cx.notify();
                }
                TextFieldEvent::Submit => page.take_first(window, cx),
            }),
            // An install, a removal, a switch; here or in another window.
            cx.observe_global::<AppConfig>(|page, cx| {
                page.codex = codex_current(cx);
                // With no agent running there is none that lacks the change.
                if !page.agents_run(cx) {
                    page.baseline = loaded(page.codex, cx);
                }
                page.look(cx);
                cx.notify();
            }),
            // The lists arrived, or an install or a test began or ended.
            cx.observe_global::<Lists>(|_, cx| cx.notify()),
            cx.observe_global::<McpCatalog>(|_, cx| cx.notify()),
            cx.observe_global::<McpTests>(|_, cx| cx.notify()),
            // A control that had the keys is gone with its part: they come back to the page, or
            // Esc and typing would reach nobody.
            cx.on_focus_lost(window, |page, window, cx| {
                if let Some(to) = window.focus_lost_restore_target(cx)
                    && page.focus.contains(&to, window)
                {
                    window.focus(&to, cx);
                }
            }),
        ];
        let codex = codex_current(cx);
        LibraryPage {
            focus: cx.focus_handle(),
            workspace,
            part: Part::Installed,
            detail: None,
            search,
            category: None,
            limit: SHOWN,
            width: f32::from(window.viewport_size().width),
            scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            codex,
            baseline: loaded(codex, cx),
            health: Health::default(),
            elsewhere: 0,
            _look: Task::ready(()),
            registry: Registry::default(),
            ask: app::ask_registry,
            _asking: None,
            _subscriptions: subscriptions,
        }
    }

    /// The page comes up, on `part` or on the one it was left on, with the keyboard in its search.
    fn show(&mut self, part: Option<Part>, window: &mut Window, cx: &mut Context<Self>) {
        crate::agents::look_if_old(cx);
        if let Some(part) = part {
            self.go(part, cx);
        }
        self.codex = codex_current(cx);
        self.look(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    /// Shows `part`; the search keeps its text.
    fn go(&mut self, part: Part, cx: &mut Context<Self>) {
        if self.part != part {
            (self.part, self.category, self.limit) = (part, None, SHOWN);
            self.scroll.set_offset(Point::default());
        }
        self.detail = None;
        self.ask_registry(cx);
        cx.notify();
    }

    fn open(&mut self, mine: Mine, cx: &mut Context<Self>) {
        self.detail = Some(mine);
        self.detail_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).text(cx).trim().to_owned()
    }

    /// The window's projects, for who gets an entry.
    fn places(&self, cx: &App) -> Vec<Place> {
        self.workspace.upgrade().map_or_else(Vec::new, |ws| scope::places(ws.read(cx)))
    }

    /// Whether an agent runs in this window that loads servers, skills or plugins as it starts.
    fn agents_run(&self, cx: &App) -> bool {
        let Some(workspace) = self.workspace.upgrade() else { return false };
        let ws = workspace.read(cx);
        ws.panes.keys().any(|&pane| ws.runs_agent(pane, cx))
    }

    /// What of the installed entries does not work, and what other apps have for an empty
    /// Library: read off the window's thread.
    fn look(&mut self, cx: &mut Context<Self>) {
        let (locked, gone) = (app::locked(cx), lib::gone(cx));
        let empty = self.installed_count(cx) == 0;
        let elsewhere = cx.background_executor().spawn(async move {
            let apps = if empty { app::found_elsewhere() } else { Vec::new() };
            apps.iter().map(|app| app.import.found.len()).sum::<usize>()
        });
        self._look = cx.spawn(async move |page, cx| {
            let health = Health { locked: locked.await, gone: gone.await };
            let elsewhere = elsewhere.await;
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

    /// Enter in the search: the first entry it found, as a click on it.
    fn take_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query(cx).is_empty() {
            return;
        }
        if self.part == Part::Installed
            && let Some(first) = self.installed_found(cx).into_iter().next()
        {
            return self.open(first, cx);
        }
        if let Some(first) = self.offers(1, cx).into_iter().next() {
            self.take(&first, window, cx);
        }
    }

    /// Esc: back from an entry's details, else the search empties, else the page goes.
    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key != "escape" || e.keystroke.modifiers.modified() {
            return;
        }
        cx.stop_propagation();
        if self.detail.take().is_some() {
            window.focus(&self.search.focus_handle(cx), cx);
            cx.notify();
        } else if !self.query(cx).is_empty() {
            self.search.update(cx, |search, cx| search.set_text("", cx));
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
        dialogs::ask_install(entry, self.places(cx), window, cx);
    }

    fn ask_item(&self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        // Installed already (its files are gone): it stays for whom it was.
        let had = lib::installed(cx, item.kind).into_iter().find(|i| i.id == item.id);
        let scope = had.map(|i| i.scope).unwrap_or_default();
        items::ask_install(item, scope, self.places(cx), window, cx);
    }

    fn ask_custom(&self, window: &mut Window, cx: &mut Context<Self>) {
        dialogs::ask_custom(self.places(cx), window, cx);
    }

    fn ask_remove(&self, mine: &Mine, window: &mut Window, cx: &mut Context<Self>) {
        match mine {
            Mine::Server(id) => {
                if let Some(server) = server_of(id, cx) {
                    dialogs::ask_remove(server.id, server.name, window, cx);
                }
            }
            Mine::Item(kind, id) => {
                if let Some(item) = lib::installed(cx, *kind).into_iter().find(|i| i.id == *id) {
                    items::ask_remove(*kind, item.id, item.name, window, cx);
                }
            }
        }
    }

    /// Who gets `mine`, asked in a dialog.
    fn ask_scope(&self, mine: &Mine, window: &mut Window, cx: &mut Context<Self>) {
        let places = self.places(cx);
        let id = match mine {
            Mine::Server(id) | Mine::Item(_, id) => id.clone(),
        };
        match mine {
            Mine::Server(_) => {
                let Some(server) = server_of(&id, cx) else { return };
                let keep = move |scope, cx: &mut App| app::set_scope(cx, &id, scope);
                dialogs::ask_scope(&server.name, None, server.scope, places, keep, window, cx);
            }
            Mine::Item(kind, _) => {
                let kind = *kind;
                let item = lib::installed(cx, kind).into_iter().find(|i| i.id == id);
                let Some(item) = item else { return };
                let keep = move |scope, cx: &mut App| lib::set_scope(cx, kind, &id, scope);
                dialogs::ask_scope(&item.name, Some(kind), item.scope, places, keep, window, cx);
            }
        }
    }

    /// The menu of the "Add" button.
    fn add_menu(&self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        let custom = MenuItem::item("Custom server\u{2026}", move |window, cx| {
            let _ = page.update(cx, |page, cx| page.ask_custom(window, cx));
        });
        let import = MenuItem::item("Import\u{2026}", dialogs::ask_import);
        let items = vec![
            custom.tip("A command or an address of your own"),
            import.tip("The servers Claude Code, Claude Desktop, Cursor and Codex have here"),
        ];
        open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), items);
    }
}

fn server_of(id: &str, cx: &App) -> Option<Server> {
    app::servers(cx).into_iter().find(|s| s.id == id)
}

impl Focusable for LibraryPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LibraryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let narrow = self.width < NARROW;
        let pad = if narrow { PAD_NARROW } else { PAD };
        let inner = self.width.min(COLUMN + 2.0 * pad) - 2.0 * pad;
        let detail = self.detail.clone().and_then(|mine| self.render_detail(&mine, &t, cx));
        if detail.is_none() {
            // It was removed meanwhile.
            self.detail = None;
        }
        let page = div()
            .track_focus(&self.focus)
            .key_context("Library")
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.ground))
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
        let add = Button::new("library-add", "Add \u{25be}")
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

    /// The parts, each with how many of its entries the search found; without one Installed says
    /// how many there are. A list's categories stand beside them.
    fn render_parts(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let query = self.query(cx);
        let count = |part: Part| match (part, query.as_str()) {
            (Part::Installed, "") => Some(self.installed_count(cx)).filter(|n| *n > 0),
            (Part::Installed, _) => Some(self.installed_found(cx).len()),
            (_, "") => None,
            _ => Some(self.matching(part, cx).len()),
        };
        let label = |part: Part| match count(part) {
            Some(n) => format!("{} {n}", part.label()),
            None => part.label().to_owned(),
        };
        let options = Part::ALL.map(|part| (label(part), part == self.part));
        let page = cx.weak_entity();
        let parts = segmented("library-part", &options, t, move |i, _, cx| {
            let _ = page.update(cx, |page, cx| page.go(Part::ALL[i], cx));
        });
        let categories = (self.part != Part::Installed && query.is_empty()).then(|| {
            let all = catalog::everything(self.part);
            let label = self.category.as_deref().map_or(all.to_owned(), catalog::caption);
            let button = Button::new("library-category", format!("{label} \u{25be}"))
                .size(Size::Compact)
                .variant(ButtonVariant::Ghost)
                .on_press(cx.listener(|page, _, window, cx| page.category_menu(window, cx)));
            tagged("library-category", button).relative().child(menu_anchor(Align::Right))
        });
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(tokens::SPACE_SM))
            .child(div().flex().child(parts))
            .children(categories)
    }

    /// Asks to restart the agents that run, once something they load changed; ✕ puts it away.
    fn render_restart(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        if loaded(self.codex, cx) == self.baseline || !self.agents_run(cx) {
            return None;
        }
        let close = IconButton::new("library-restart-close", IconKind::Nav, "\u{d7}");
        let close = close.on_press(cx.listener(|page, _, _, cx| {
            page.baseline = loaded(page.codex, cx);
            cx.notify();
        }));
        let text = cut_text("library-restart-text", "Restart running agents to load the change");
        let bar = div()
            .debug_selector(|| "library-restart".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .h(px(36.0))
            .pl(px(tokens::SPACE_MD))
            .pr(px(tokens::SPACE_XS))
            .bg(hsla(t.bg_active))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .text_size(px(tokens::UI_FONT_SM))
            .child(text)
            .child(info_tip("library-restart-tip", RESTART_TIP))
            .child(div().flex_1())
            .child(tagged("library-restart-close", close));
        Some(bar)
    }
}

const RESTART_TIP: &str = "Agents load their servers, skills and plugins when they start: a new \
                           one has the change at once, one that runs already after a restart.";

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

    /// "MCP servers…" of saved tab `id`'s project (#631): which of the installed servers its
    /// agents get. Nothing without the Library, or for a project that is gone.
    pub(super) fn ask_project_servers(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.projects.built.iter().find(|p| p.entries.iter().any(|e| e == id));
        if let Some(project) = project.filter(|_| Flags::this_build().mcp_library) {
            let (ids, name) = (project.entries.clone(), project.name.clone());
            dialogs::ask_project_servers(ids, &name, window, cx);
        }
    }

    /// How many of the installed servers the project of all the entries `project` gets, where
    /// that is not every one.
    pub(super) fn project_servers(&self, project: &[String], cx: &App) -> Option<usize> {
        let servers = app::servers(cx);
        let gets = servers.iter().filter(|s| s.scope.in_project(project)).count();
        (gets < servers.len()).then_some(gets)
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
            ws.in_library(None, |_, window, cx| dialogs::ask_import(window, cx), window, cx);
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
        .on_action(cx.listener(|ws, e: &ProjectServers, window, cx| {
            ws.ask_project_servers(&e.id, window, cx);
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

/// An entry's picture: the letter its name begins with.
fn tile(name: &str, side: f32, t: &ChromeTheme) -> Div {
    let letter = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let letter: String = letter.to_uppercase().collect();
    tile_with(side, t)
        .text_size(px(side * 0.46))
        .line_height(px(side))
        .text_color(hsla(t.text_dim))
        .child(letter)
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

/// "Needs Node.js" where this computer has none.
fn lacking(needs: Option<&'static str>, missing: &[&'static str]) -> Option<String> {
    let needs = needs.filter(|n| missing.contains(n))?;
    Some(format!("Needs {needs}, not found here"))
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

/// What runs, shown before the user agrees: the command or the address, whole, wrapped.
fn shown_command(caption: &'static str, line: String, t: &ChromeTheme) -> Div {
    div().child(field_label(caption, t)).child(
        div()
            .debug_selector(|| "mcp-command".into())
            .px(px(10.0))
            .py(px(8.0))
            .bg(hsla(t.bg))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
            .font_family(mono_font())
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text))
            .child(line),
    )
}

/// The search's and an empty list's icon.
fn quiet_icon(glyph: &'static [u8], size: f32, t: &ChromeTheme) -> gpui::Svg {
    icon(glyph, size).text_color(hsla(t.text_faint))
}

#[cfg(test)]
mod tests;
