//! What is installed here, one row each: what it is, how it does, who gets it where that is not
//! everybody, its switch, and Test and Remove under the mouse. A click opens its details. An empty
//! Library says what there is to have, with a few entries to begin with.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, MouseButton, MouseDownEvent,
    SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Item, Kind};
use trunkr_core::mcp_library::{Entry, Server};
use trunkr_core::mcp_probe::Verdict;
use trunkr_ui::{
    Button, ButtonVariant, HoverLook, MenuFamily, MenuItem, Pressed, Size, Switch, cut_text,
    hovering, hsla, open_menu,
};

use super::catalog::Offer;
use super::scope::{Place, narrower};
use super::{
    LibraryPage, Mine, Part, dialogs, dim, faint, heading, lacking, quiet_icon, server_of, tagged,
    tile, tile_with,
};
use crate::config::setting;
use crate::icons;
use crate::library_items::{self as lib, Lists};
use crate::mcp_library::{self as app, McpCatalog, McpTests};
use crate::workspace::settings::OpenToolsSettings;
use crate::workspace::sidebar::{ROW, swap};

/// A row's height, and its tile's side.
const ROW_HEIGHT: f32 = 52.0;
const TILE: f32 = 32.0;
/// What a search shows of the lists under what is installed.
const FOUND: usize = 9;
/// What an empty Library offers to begin with: each works at once or after a sign-in, and
/// together they show what a server, a skill and a plugin are.
const FIRST_SERVERS: [&str; 3] = ["playwright", "context7", "github"];
const FIRST_SKILLS: [&str; 2] = ["anthropics-frontend-design", "anthropics-pdf"];
const FIRST_PLUGINS: [&str; 1] = ["code-review"];

/// How an installed entry does: its line, and what that asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub(super) line: String,
    /// It does not work: in the warning's colour.
    pub(super) bad: bool,
    pub(super) wants: Option<Wants>,
}

/// The one button a row shows without the mouse on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wants {
    /// Its key again.
    Key,
    Test,
    /// Its files again.
    Install,
}

impl State {
    fn said(line: impl Into<String>) -> State {
        State { line: line.into(), bad: false, wants: None }
    }

    fn bad(line: impl Into<String>, wants: Option<Wants>) -> State {
        State { line: line.into(), bad: true, wants }
    }
}

/// How `server` does: the first of these that holds. `test`: its test of this run, `None` in it
/// while that runs; `locked`: a key of it does not open here; `missing`: what this computer lacks.
/// `about`: what its list says it does; one of the user's own says what it runs.
pub(super) fn server_state(
    server: &Server,
    about: Option<&str>,
    test: Option<&Option<Verdict>>,
    locked: bool,
    missing: &[&'static str],
) -> State {
    match test {
        Some(None) => State::said("Checking\u{2026}"),
        _ if locked => State::bad("Key can't be read on this device", Some(Wants::Key)),
        Some(Some(verdict)) if verdict.ok() => State::said(verdict.line()),
        Some(Some(verdict)) => State::bad(verdict.line(), Some(Wants::Test)),
        None => match lacking(server.needs(), missing) {
            Some(lacks) => State::bad(lacks, None),
            None if !server.on => State::said("Off"),
            None => State::said(about.map_or_else(|| server.line(), str::to_owned)),
        },
    }
}

/// How an installed skill or plugin does. `listed`: its entry in the list, whose words say what it
/// is; `gone`: its files are not there; `install`: how a new install of it goes.
pub(super) fn item_state(
    item: &Installed,
    listed: Option<&Item>,
    gone: bool,
    install: Option<&Option<String>>,
) -> State {
    match install {
        Some(None) => State::said("Installing\u{2026}"),
        Some(Some(why)) => State::bad(why.clone(), listed.map(|_| Wants::Install)),
        None if gone => State::bad("Files are missing", listed.map(|_| Wants::Install)),
        None => State::said(listed.map_or_else(|| item.source(), Item::about)),
    }
}

/// A row, before it is drawn.
struct Row {
    mine: Mine,
    name: String,
    state: State,
    /// Who gets it, where that is not everybody.
    scope: Option<String>,
    /// A server's switch.
    on: Option<bool>,
}

impl LibraryPage {
    pub(super) fn state_of(&self, server: &Server, cx: &App) -> State {
        let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(&server.id));
        let missing = cx.try_global::<McpCatalog>().map_or(&[][..], |state| &state.missing);
        let about = listed_server(server, cx).map(|entry| entry.description.as_str());
        server_state(server, about, test, self.health.locked.contains(&server.id), missing)
    }

    pub(super) fn state_of_item(&self, item: &Installed, cx: &App) -> State {
        let lists = cx.try_global::<Lists>();
        let gone = self.health.gone.contains(&(item.kind, item.id.clone()));
        let install = lists.and_then(|lists| lists.install_of(item.kind, &item.id));
        item_state(item, listed(item.kind, &item.id, cx), gone, install)
    }

    fn server_rows(&self, query: &str, places: &[Place], cx: &App) -> Vec<Row> {
        let servers = app::servers(cx).into_iter().filter(|server| finds(query, server, cx));
        let row = |server: Server| Row {
            state: self.state_of(&server, cx),
            scope: narrower(&server.scope, places, cx),
            on: Some(server.on),
            mine: Mine::Server(server.id),
            name: server.name,
        };
        servers.map(row).collect()
    }

    fn item_rows(&self, kind: Kind, query: &str, places: &[Place], cx: &App) -> Vec<Row> {
        let items = lib::installed(cx, kind).into_iter();
        let items = items.filter(|item| finds_item(query, item, cx));
        let row = |item: Installed| Row {
            state: self.state_of_item(&item, cx),
            // An agent it is not for is no news: they are Claude Code's.
            scope: narrower(&item.scope, places, cx),
            on: None,
            mine: Mine::Item(item.kind, item.id),
            name: item.name,
        };
        items.map(row).collect()
    }

    /// What of the installed the search finds, in the page's order.
    pub(super) fn installed_found(&self, cx: &App) -> Vec<Mine> {
        let query = self.query(cx);
        let servers = app::servers(cx).into_iter().filter(|s| finds(&query, s, cx));
        let mut found: Vec<Mine> = servers.map(|s| Mine::Server(s.id)).collect();
        for kind in [Kind::Skill, Kind::Plugin] {
            let items = lib::installed(cx, kind).into_iter().filter(|i| finds_item(&query, i, cx));
            found.extend(items.map(|i| Mine::Item(kind, i.id)));
        }
        found
    }

    pub(super) fn render_installed(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let query = self.query(cx);
        if query.is_empty() && self.installed_count(cx) == 0 {
            return self.render_empty(width, t, cx);
        }
        let places = self.places(cx);
        let servers = self.server_rows(&query, &places, cx);
        let skills = self.item_rows(Kind::Skill, &query, &places, cx);
        let plugins = self.item_rows(Kind::Plugin, &query, &places, cx);
        let none = servers.is_empty() && skills.is_empty() && plugins.is_empty();
        let mut page = div();
        let mut first = true;
        for (title, rows) in [("Servers", servers), ("Skills", skills), ("Plugins", plugins)] {
            if rows.is_empty() {
                continue;
            }
            let rows = rows.into_iter().map(|row| self.row(row, t, cx)).collect();
            let title = heading(title, t).when(first, |d| d.pt(px(tokens::SPACE_XS)));
            page = page.child(title).child(group(rows, t));
            first = false;
        }
        if query.is_empty() {
            return page
                .children(self.render_codex(t, cx))
                .child(heading("Built in", t))
                .child(group(vec![self.tools_row(t, cx)], t));
        }
        // What it does not have, it may want.
        let offers = self.offers(FOUND, cx);
        let nothing = (none && offers.is_empty())
            .then(|| faint("Nothing matches", t).debug_selector(|| "library-none".into()));
        let more = (!offers.is_empty()).then(|| {
            div()
                .debug_selector(|| "library-found".into())
                .child(heading("Not installed yet", t))
                .child(self.cards(offers, width, t, cx))
        });
        page.children(nothing).children(more)
    }

    fn row(&self, row: Row, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let Row { mine, name, state, scope, on } = row;
        let key = key_of(&mine);
        let tag = format!("lib-mine-{key}");
        let button = |what: &str, label: &'static str| {
            Button::new(SharedString::from(format!("lib-{what}-{key}")), label)
        };
        let wants = state.wants.map(|wants| {
            let (what, label) = match wants {
                Wants::Key => ("key", "Edit\u{2026}"),
                Wants::Test => ("retest", "Test"),
                Wants::Install => ("again", "Install again"),
            };
            let mine = mine.clone();
            let press = cx.listener(move |page, _: &Pressed, window, cx| {
                cx.stop_propagation();
                page.give(wants, &mine, window, cx);
            });
            tagged(
                format!("lib-{what}-{key}"),
                button(what, label).size(Size::Compact).on_press(press),
            )
        });
        // Under the mouse, in the place of who gets it.
        let test = match &mine {
            Mine::Server(_) if state.wants.is_none() => {
                let id = mine.clone();
                let press = cx.listener(move |page, _: &Pressed, window, cx| {
                    cx.stop_propagation();
                    page.give(Wants::Test, &id, window, cx);
                });
                let test = button("test", "Test").variant(ButtonVariant::Text);
                Some(tagged(format!("lib-test-{key}"), test.on_press(press)))
            }
            _ => None,
        };
        let gone = mine.clone();
        let remove = button("remove", "Remove").variant(ButtonVariant::Text);
        let remove = remove.on_press(cx.listener(move |page, _: &Pressed, window, cx| {
            cx.stop_propagation();
            page.ask_remove(&gone, window, cx);
        }));
        let remove = tagged(format!("lib-remove-{key}"), remove);
        let acts = div().flex().items_center().children(test).child(remove);
        let room = if on.is_some() && state.wants.is_none() { 116.0 } else { 70.0 };
        let rest = div()
            .flex()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .children(scope);
        let switch = on.map(|on| {
            let Mine::Server(id) = mine.clone() else { return div() };
            let switch = Switch::new(SharedString::from(format!("lib-on-{key}")), on);
            let switch = switch.on_toggle(move |on, _, cx| {
                cx.stop_propagation();
                app::switch(cx, &id, *on);
            });
            tagged(format!("lib-on-{key}"), switch)
        });
        let text = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(
                cut_text(SharedString::from(format!("{tag}-name")), name.clone())
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                cut_text(SharedString::from(format!("{tag}-line")), state.line)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(if state.bad { t.warning } else { t.text_dim })),
            );
        let (opened, menu_of) = (mine.clone(), mine);
        let line = line(&tag)
            .on_click(cx.listener(move |page, _: &ClickEvent, _, cx| page.open(opened.clone(), cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |page, e: &MouseDownEvent, window, cx| {
                    let items = page.menu_of(&menu_of, cx);
                    open_menu(window, cx, MenuFamily::Context, e.position, items);
                }),
            )
            .child(tile(&name, TILE, t).when(on == Some(false), |d| d.opacity(0.5)))
            .child(text)
            .child(swap(room, rest, acts))
            .children(wants)
            .children(switch);
        hovering(SharedString::from(tag), line, HoverLook::bg(t.bg_elev, over(t)))
            .into_any_element()
    }

    /// The button a row or an entry's details show for what is up with it.
    pub(super) fn give(
        &mut self,
        wants: Wants,
        mine: &Mine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (wants, mine) {
            (Wants::Key, Mine::Server(id)) => {
                if let Some(server) = server_of(id, cx) {
                    dialogs::ask_edit(server, window, cx);
                }
            }
            (Wants::Test, Mine::Server(id)) => {
                if let Some(server) = server_of(id, cx) {
                    app::test(cx, &server);
                }
            }
            (Wants::Install, Mine::Item(kind, id)) => {
                if let Some(item) = listed(*kind, id, cx).cloned() {
                    self.ask_item(item, window, cx);
                }
            }
            _ => {}
        }
    }

    /// The menu of an installed entry: a right click on its row, "…" in its details.
    pub(super) fn menu_of(&self, mine: &Mine, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let item =
            |label: &'static str,
             act: fn(&mut LibraryPage, &Mine, &mut Window, &mut Context<LibraryPage>)| {
                let (page, mine) = (cx.weak_entity(), mine.clone());
                MenuItem::item(label, move |window, cx| {
                    let _ = page.update(cx, |page, cx| act(page, &mine, window, cx));
                })
            };
        let scope =
            item("Who gets it\u{2026}", |page, mine, window, cx| page.ask_scope(mine, window, cx));
        let remove =
            item("Remove\u{2026}", |page, mine, window, cx| page.ask_remove(mine, window, cx));
        let end = [MenuItem::Separator, remove.danger()];
        match mine {
            Mine::Server(id) => {
                let on = server_of(id, cx).is_some_and(|server| server.on);
                let test =
                    item("Test", |page, mine, window, cx| page.give(Wants::Test, mine, window, cx));
                let edit = item("Edit\u{2026}", |page, mine, window, cx| {
                    page.give(Wants::Key, mine, window, cx)
                });
                let id = id.clone();
                let switch = if on { "Switch off" } else { "Switch on" };
                let switch = MenuItem::item(switch, move |_, cx| app::switch(cx, &id, !on));
                [test, edit, scope, switch].into_iter().chain(end).collect()
            }
            // The skills are in one folder, which every project gets.
            Mine::Item(Kind::Plugin, _) => std::iter::once(scope).chain(end).collect(),
            Mine::Item(..) => end.into_iter().skip(1).collect(),
        }
    }

    /// Trunkr's own tools: every agent has them, and Settings has their switch.
    fn tools_row(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let on = setting(cx, "agentTools", true);
        let open = |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            window.dispatch_action(Box::new(OpenToolsSettings), cx);
        };
        let settings = Button::new("lib-tools-settings", "Settings")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(|_, window, cx| {
                cx.stop_propagation();
                window.dispatch_action(Box::new(OpenToolsSettings), cx);
            });
        let text = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Trunkr's tools"),
            )
            .child(
                cut_text("lib-tools-line", "Names panes, opens files, runs commands you allow")
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim)),
            );
        let line = line("lib-mine-tools")
            .on_click(open)
            .child(tile_with(TILE, t).child(icons::mark(16.0)))
            .child(text)
            .child(dim(if on { "On" } else { "Off" }, t).text_size(px(tokens::UI_FONT_XS)))
            .child(tagged("lib-tools-settings", settings));
        let look = HoverLook::bg(t.bg_elev, over(t));
        hovering("lib-mine-tools", line, look).into_any_element()
    }

    /// Codex reads servers only from its own file, which is written on a click: said while it is
    /// installed and the file is not up to date.
    fn render_codex(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let here = crate::agents::found(cx).iter().any(|(def, _)| def.id == "codex");
        if self.codex || !here {
            return None;
        }
        let update = Button::new("lib-codex-update", "Update Codex").size(Size::Compact).on_press(
            cx.listener(|page, _, window, cx| {
                crate::workspace::agent_asks::add_to_codex(window, cx);
                page.codex = super::codex_current(cx);
                cx.notify();
            }),
        );
        let text = cut_text("lib-codex-text", "Codex does not have these servers yet");
        let line = div()
            .debug_selector(|| "library-codex".into())
            .pt(px(tokens::SPACE_MD))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .child(text)
            .child(trunkr_ui::info_tip("lib-codex-tip", CODEX_TIP))
            .child(tagged("lib-codex-update", update));
        Some(line)
    }

    /// Nothing is installed: what a server, a skill and a plugin are, a few to begin with, and
    /// what the other apps here have already.
    fn render_empty(&self, width: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let lead = div()
            .debug_selector(|| "library-empty".into())
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Nothing installed yet"),
            )
            .child(dim("Pick one, click Install, and the next agent you start has it.", t));
        let servers = Button::new("lib-browse-servers", "Browse servers")
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|page, _, _, cx| page.go(Part::Servers, cx)));
        let import = (self.elsewhere > 0).then(|| {
            let label = match self.elsewhere {
                1 => "Import 1 server\u{2026}".to_owned(),
                n => format!("Import {n} servers\u{2026}"),
            };
            let import = Button::new("lib-import-found", label);
            tagged(
                "lib-import-found",
                import.on_press(|_, window, cx| {
                    dialogs::ask_import(window, cx);
                }),
            )
        });
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(tokens::SPACE_SM))
            .child(tagged("lib-browse-servers", servers))
            .children(import);
        let top = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(tokens::SPACE_MD))
            .child(lead)
            .child(buttons);
        let kinds = [
            (
                Part::Servers,
                icons::PLUG,
                "Connect your agents to an app or to data: GitHub, a browser, a database.",
            ),
            (
                Part::Skills,
                icons::NOTE,
                "Teach Claude Code to do one kind of work well: a PDF, a web page, a review.",
            ),
            (
                Part::Plugins,
                icons::PIECE,
                "Several things for Claude Code at once: commands, skills and servers.",
            ),
        ];
        // Three side by side, the count alone where its words have no room, else one under the other.
        let (narrow, short) = (width < 560.0, width < 780.0);
        let kinds = kinds.map(|(part, glyph, about)| {
            let label = part.label();
            let tag = format!("lib-kind-{}", label.to_lowercase());
            let count = self.matching(part, cx).len();
            let count = match short && !narrow {
                true => count.to_string(),
                false => format!("{count} to choose from"),
            };
            let card = div()
                .id(SharedString::from(tag.clone()))
                .debug_selector({
                    let tag = tag.clone();
                    move || tag.clone()
                })
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(tokens::SPACE_SM))
                .p(px(tokens::SPACE_LG))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
                .cursor_pointer()
                .on_click(cx.listener(move |page, _: &ClickEvent, _, cx| page.go(part, cx)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_SM))
                        .child(quiet_icon(glyph, tokens::ICON, t))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(tokens::UI_FONT_MD))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .child(faint(count, t).flex_none()),
                )
                .child(dim(about, t));
            hovering(SharedString::from(tag), card, HoverLook::bg(t.bg_elev, over(t)))
        });
        let kinds = div()
            .pt(px(tokens::SPACE_LG))
            .grid()
            .grid_cols(if narrow { 1 } else { 3 })
            .gap(px(tokens::SPACE_MD))
            .children(kinds);
        let first = first_offers(cx);
        div()
            .child(top)
            .child(kinds)
            .child(heading("Good to begin with", t))
            .child(self.cards(first, width, t, cx))
            .child(heading("Built in", t))
            .child(group(vec![self.tools_row(t, cx)], t))
    }
}

const CODEX_TIP: &str = "Codex reads servers only from its own config.toml. Update writes an entry \
                         for every program that is switched on and removes the ones that left; only \
                         entries that are Trunkr's are touched. A server at an address is not \
                         written there.";

/// The entries an empty Library offers, where the lists have them.
fn first_offers(cx: &App) -> Vec<Offer> {
    let catalog = cx.try_global::<McpCatalog>();
    let entry = |id: &str| -> Option<Entry> {
        catalog?.catalog.entries.iter().find(|entry| entry.id == id).cloned()
    };
    let servers = FIRST_SERVERS.iter().filter_map(|id| entry(id)).map(Offer::Server);
    let of = |kind, ids: &[&str]| -> Vec<Offer> {
        ids.iter().filter_map(|id| listed(kind, id, cx).cloned()).map(Offer::Item).collect()
    };
    let items = of(Kind::Skill, &FIRST_SKILLS).into_iter().chain(of(Kind::Plugin, &FIRST_PLUGINS));
    servers.chain(items).collect()
}

/// The list's entry `id` of `kind`.
pub(super) fn listed<'a>(kind: Kind, id: &str, cx: &'a App) -> Option<&'a Item> {
    cx.try_global::<Lists>()?.of(kind).items.iter().find(|item| item.id == id)
}

/// The list's entry `server` was installed from.
pub(super) fn listed_server<'a>(server: &Server, cx: &'a App) -> Option<&'a Entry> {
    let id = server.catalog.as_ref()?;
    cx.try_global::<McpCatalog>()?.catalog.entries.iter().find(|entry| entry.id == *id)
}

/// Whether a search for `query` finds installed `server`: by its name or what it runs, or as its
/// list's entry would be.
fn finds(query: &str, server: &Server, cx: &App) -> bool {
    let own = format!("{} {} {}", server.name, server.id, server.line()).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| own.contains(word))
        || listed_server(server, cx).is_some_and(|entry| entry.matches(query))
}

fn finds_item(query: &str, item: &Installed, cx: &App) -> bool {
    let own = format!("{} {}", item.name, item.repo).to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| own.contains(word))
        || listed(item.kind, &item.id, cx).is_some_and(|listed| listed.matches(query))
}

/// What an installed entry's row goes by: `server-github`, `skill-anthropics-pdf`.
pub(super) fn key_of(mine: &Mine) -> String {
    match mine {
        Mine::Server(id) => format!("server-{id}"),
        Mine::Item(kind, id) => format!("{}-{id}", kind.word()),
    }
}

/// A row's ground under the mouse.
fn over(t: &ChromeTheme) -> trunkr_core::chrome::Rgba {
    crate::workspace::sidebar::hover_on(Some(t.bg_elev), t)
}

/// A row's box.
fn line(tag: &str) -> gpui::Stateful<Div> {
    let name = tag.to_owned();
    div()
        .id(SharedString::from(name.clone()))
        .group(ROW)
        .debug_selector(move || name.clone())
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .h(px(ROW_HEIGHT))
        .px(px(tokens::SPACE_SM))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
}

/// Rows on one card.
fn group(rows: Vec<AnyElement>, t: &ChromeTheme) -> Div {
    div()
        .p(px(tokens::SPACE_XS))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .bg(hsla(t.bg_elev))
        .flex()
        .flex_col()
        .children(rows)
}
