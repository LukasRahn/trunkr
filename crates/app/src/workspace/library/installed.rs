//! What is installed here, one row each: what it is, how it does, who gets it where that is not
//! everybody, its switch, and Test and Remove under the mouse. A click opens its details. For one
//! project ("Library…" in its menu) each row has a tick in place of the switch: whether that
//! project gets it. An empty Library says what there is to have, with a few entries to begin with.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, MouseButton, MouseDownEvent,
    SharedString, Window, div, prelude::*, px,
};
use trunkr_account::mcp_sign_in::ITSELF;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Item, Kind};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::{Entry, Run, Server, update_of};
use trunkr_core::mcp_probe::Verdict;
use trunkr_ui::{
    Button, ButtonVariant, Checkbox, HoverLook, MenuFamily, MenuItem, Pressed, Size, Switch, Tip,
    cut_text, hovering, hsla, info_tip, open_menu,
};

use super::catalog::Offer;
use super::marked::{drawn, look, row_tag};
use super::scope::{Place, here, narrower};
use super::{
    LibraryPage, Mine, Part, dialogs, dim, faint, heading, lacking, lacks_line, look_of,
    quiet_icon, server_of, set_scope, sign_in, tagged, tile_of, tile_with,
};
use crate::agent_files::{self, Holds, Seen};
use crate::config::setting;
use crate::icons;
use crate::library_items::{self as lib, Lists};
use crate::mcp_library::{self as app, McpCatalog, McpTests};
use crate::mcp_sign_in;
use crate::workspace::settings::OpenToolsSettings;
use crate::workspace::sidebar::{ROW, swap};

/// A row's height, and its tile's side.
const ROW_HEIGHT: f32 = 52.0;
const TILE: f32 = 32.0;
/// What a search shows of the lists under what is installed.
pub(super) const FOUND: usize = 9;
/// What an empty Library offers to begin with: each works at once or after a sign-in, and
/// together they show what a server, a skill and a plugin are.
const FIRST_SERVERS: [&str; 3] = ["playwright", "context7", "github"];
const FIRST_SKILLS: [&str; 2] = ["anthropics-frontend-design", "anthropics-pdf"];
const FIRST_PLUGINS: [&str; 1] = ["code-review"];

/// How an installed entry does: its line, and what that asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub(super) line: String,
    /// The system's own words for it, on hover.
    pub(super) detail: Option<String>,
    /// It does not work: in the warning's colour.
    pub(super) bad: bool,
    pub(super) wants: Option<Wants>,
}

/// The one button a row shows without the mouse on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wants {
    /// A sign-in.
    SignIn,
    /// Its key again.
    Key,
    Test,
    /// The program it runs with, from its own site.
    Get(&'static str),
    /// Its files again.
    Install,
    /// What its list has for it by now.
    Update,
}

impl State {
    fn said(line: impl Into<String>) -> State {
        State { line: line.into(), detail: None, bad: false, wants: None }
    }

    fn bad(line: impl Into<String>, wants: Option<Wants>) -> State {
        State { line: line.into(), detail: None, bad: true, wants }
    }

    /// With the offer of its update, where nothing worse asks for something.
    fn newer(mut self, update: bool) -> State {
        if update && self.wants.is_none() {
            self.wants = Some(Wants::Update);
        }
        self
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
    match (test, lacking(server.needs(), missing)) {
        (Some(None), _) => State::said("Checking\u{2026}"),
        (Some(Some(Verdict::SignIn)), _) => match (server.signs_in(), server.signed_in) {
            // Whom Trunkr cannot sign in to: no button would help.
            (false, _) => State::said(ITSELF),
            (true, true) => State::bad("Sign in again", Some(Wants::SignIn)),
            (true, false) => {
                State { wants: Some(Wants::SignIn), ..State::said(Verdict::SignIn.line()) }
            }
        },
        _ if locked => State::bad("Key can't be read on this device", Some(Wants::Key)),
        (Some(Some(verdict)), _) if verdict.ok() => State::said(good(server, verdict)),
        // However its start failed: that is why.
        (_, Some(needs)) => State::bad(lacks_line(needs), Some(Wants::Get(needs))),
        (Some(Some(verdict)), None) => State {
            detail: verdict.detail().map(str::to_owned),
            ..State::bad(verdict.line(), Some(Wants::Test))
        },
        (None, None) if !server.on => State::said("Off"),
        (None, None) => State::said(about.map_or_else(|| server.line(), str::to_owned)),
    }
}

/// A state's line, cut where it does not fit; on hover whole, and with the system's own words for
/// what went wrong.
pub(super) fn said(id: impl Into<ElementId>, state: &State) -> Tip {
    let Some(detail) = &state.detail else { return cut_text(id, state.line.clone()) };
    let line = div().truncate().child(state.line.clone());
    Tip::new(id, format!("{}\n{detail}", state.line), line).min_w(px(0.0))
}

/// Whether signing in anew may mend `server`: it is signed in to, and did not work when it was last
/// asked, as when its sign-in has moved.
pub(super) fn signs_in_again(server: &Server, test: Option<&Option<Verdict>>) -> bool {
    let bad = |verdict: &Verdict| !verdict.ok() || *verdict == Verdict::SignIn;
    server.signed_in && test.and_then(Option::as_ref).is_some_and(bad)
}

/// The line of `server` after a good test: with a sign-in, that comes first ("Signed in \u{b7} 23
/// tools").
pub(super) fn good(server: &Server, verdict: &Verdict) -> String {
    match verdict {
        Verdict::Works(_) if server.signed_in => verdict.line().replacen("Works", "Signed in", 1),
        Verdict::Answers if server.signed_in => "Signed in".into(),
        _ => verdict.line(),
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
    scope: Scope,
    /// A server's switch.
    on: Option<bool>,
}

impl Mine {
    /// A skill or a plugin; `None`: a server.
    pub(super) fn kind(&self) -> Option<Kind> {
        match self {
            Mine::Server(_) => None,
            Mine::Item(kind, _) => Some(*kind),
        }
    }
}

impl LibraryPage {
    pub(super) fn state_of(&self, server: &Server, cx: &App) -> State {
        // Without Trunkr's helper none of these starts, whatever an older test said.
        let helped = matches!(server.run, Run::Program { .. }) || server.signed_in;
        if let Some(lost) = self.lost.as_ref().filter(|_| server.on && helped) {
            return State::bad(lost.to_string(), None);
        }
        let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(&server.id));
        let missing = cx.try_global::<McpCatalog>().map_or(&[][..], |state| &state.missing);
        let about = listed_server(server, cx).map(|entry| entry.description.as_str());
        let locked = self.health.locked.contains(&server.id);
        server_state(server, about, test, locked, missing).newer(newer(server, cx).is_some())
    }

    pub(super) fn state_of_item(&self, item: &Installed, cx: &App) -> State {
        let lists = cx.try_global::<Lists>();
        let gone = self.health.gone.contains(&(item.kind, item.id.clone()));
        let install = lists.and_then(|lists| lists.install_of(item.kind, &item.id));
        let listed = listed(item.kind, &item.id, cx);
        // Not while it installs: that is the update.
        let update = install != Some(&None) && listed.is_some_and(|new| item.has_update(new));
        item_state(item, listed, gone, install).newer(update)
    }

    fn server_rows(&self, query: &str, cx: &App) -> Vec<Row> {
        let servers = app::servers(cx).into_iter().filter(|server| finds(query, server, cx));
        let row = |server: Server| Row {
            state: self.state_of(&server, cx),
            scope: server.scope,
            on: Some(server.on),
            mine: Mine::Server(server.id),
            name: server.name,
        };
        servers.map(row).collect()
    }

    fn item_rows(&self, kind: Kind, query: &str, cx: &App) -> Vec<Row> {
        let items = lib::installed(cx, kind).into_iter();
        let items = items.filter(|item| finds_item(query, item, cx));
        let row = |item: Installed| Row {
            state: self.state_of_item(&item, cx),
            scope: item.scope,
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
        let project = self.project_place(cx);
        let servers = self.server_rows(&query, cx);
        let skills = self.item_rows(Kind::Skill, &query, cx);
        let plugins = self.item_rows(Kind::Plugin, &query, cx);
        let none = servers.is_empty() && skills.is_empty() && plugins.is_empty();
        let has_servers = !servers.is_empty();
        let mut page = div();
        let mut first = true;
        for (part, rows) in
            [(Part::Servers, servers), (Part::Skills, skills), (Part::Plugins, plugins)]
        {
            if rows.is_empty() {
                continue;
            }
            let rows = rows.into_iter();
            let rows = rows.map(|row| self.row(row, &places, project.as_ref(), t, cx)).collect();
            let title = heading(part.label(), t).when(first, |d| d.pt(px(tokens::SPACE_XS)));
            page = page.child(title).child(group(rows, t));
            // What an agent lacks of the servers stands under them.
            if part == Part::Servers && project.is_none() && query.is_empty() {
                page = page.children(self.render_files(t, cx));
            }
            first = false;
        }
        if let Some(project) = project.as_ref().filter(|_| query.is_empty()) {
            let text = format!("Agents in {} get what is ticked when they start.", project.name);
            let text = faint(text, t).pt(px(tokens::SPACE_MD));
            return page.child(text.debug_selector(|| "library-project-note".into()));
        }
        if query.is_empty() {
            let page = page.when(!has_servers, |page| page.children(self.render_files(t, cx)));
            return page.child(heading("Built in", t)).child(group(vec![self.tools_row(t, cx)], t));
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

    /// `project`: the one whose entries are ticked, in place of the switches.
    fn row(
        &self,
        row: Row,
        places: &[Place],
        project: Option<&Place>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Row { mine, name, state, scope, on } = row;
        let key = key_of(&mine);
        let tag = row_tag(&mine);
        let button = |what: &str, label: String| {
            Button::new(SharedString::from(format!("lib-{what}-{key}")), label)
        };
        let wants = state.wants.map(|wants| {
            let (what, label) = match wants {
                Wants::SignIn => ("sign-in", SIGN_IN.into()),
                Wants::Key => ("key", "Edit\u{2026}".into()),
                Wants::Test => ("retest", "Test".into()),
                Wants::Get(needs) => ("get", format!("Get {needs}")),
                Wants::Install => ("again", "Install again".into()),
                Wants::Update => ("update", "Update\u{2026}".into()),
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
            Mine::Server(_)
                if matches!(state.wants, None | Some(Wants::Update | Wants::Get(_))) =>
            {
                let id = mine.clone();
                let press = cx.listener(move |page, _: &Pressed, window, cx| {
                    cx.stop_propagation();
                    page.give(Wants::Test, &id, window, cx);
                });
                let test = button("test", "Test".into()).variant(ButtonVariant::Text);
                Some(tagged(format!("lib-test-{key}"), test.on_press(press)))
            }
            _ => None,
        };
        let gone = mine.clone();
        let remove = button("remove", "Remove".into()).variant(ButtonVariant::Text);
        let remove = remove.on_press(cx.listener(move |page, _: &Pressed, window, cx| {
            cx.stop_propagation();
            page.ask_remove(&gone, window, cx);
        }));
        let remove = tagged(format!("lib-remove-{key}"), remove);
        let room = if test.is_some() { 116.0 } else { 70.0 };
        let acts = div().flex().items_center().children(test).child(remove);
        let rest = div()
            .flex()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .children(narrower(mine.kind(), &scope, places, cx));
        let tick = project.map(|project| {
            let on = scope.in_project(&project.ids);
            let (mine, scope, ids) = (mine.clone(), scope.clone(), project.ids.clone());
            let tick = Checkbox::new(SharedString::from(format!("lib-tick-{key}")), on).dense();
            let tick = tick.on_toggle(move |on, _, cx| {
                cx.stop_propagation();
                let mut next = scope.clone();
                next.set_project(&ids, *on);
                set_scope(&mine, next, cx);
            });
            // Its own width: a checkbox keeps room for a title.
            tagged(format!("lib-tick-{key}"), tick).w(px(15.0))
        });
        let switch = on.filter(|_| project.is_none()).map(|on| {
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
                said(SharedString::from(format!("{tag}-line")), &state)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(if state.bad { t.warning } else { t.text_dim })),
            );
        let shown = look_of(&mine, cx);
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
            .children(tick)
            .child(
                tile_of(shown.as_ref(), &name, TILE, t).when(on == Some(false), |d| d.opacity(0.5)),
            )
            .child(text)
            .child(swap(room, rest, acts))
            .children(wants)
            .children(switch)
            .children(self.show_mark(&tag, cx));
        let lit = self.is_lit(&tag);
        hovering(SharedString::from(tag), drawn(line, lit, t), look(lit, t).2).into_any_element()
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
            (Wants::SignIn, Mine::Server(id)) => {
                if let Some(server) = server_of(id, cx) {
                    sign_in::ask(server, window, cx);
                }
            }
            (Wants::Test, Mine::Server(id)) => {
                if let Some(server) = server_of(id, cx) {
                    app::test(cx, &server);
                }
            }
            (Wants::Get(needs), _) => {
                if let Some(site) = trunkr_core::mcp_library::site_of(needs) {
                    cx.open_url(site);
                }
            }
            (Wants::Update, mine) => self.ask_update(mine, window, cx),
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
        let remove =
            item("Remove\u{2026}", |page, mine, window, cx| page.ask_remove(mine, window, cx))
                .icon(icons::TRASH);
        let update = match mine {
            Mine::Server(id) => server_of(id, cx).is_some_and(|s| newer(&s, cx).is_some()),
            Mine::Item(kind, id) => super::installed_of(*kind, id, cx)
                .zip(listed(*kind, id, cx))
                .is_some_and(|(had, new)| had.has_update(new)),
        };
        let update = update.then(|| {
            item("Update\u{2026}", |page, mine, window, cx| page.ask_update(mine, window, cx))
                .icon(icons::FETCH)
        });
        let act = match mine {
            Mine::Server(id) => {
                let server = server_of(id, cx);
                let on = server.as_ref().is_some_and(|server| server.on);
                let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(id));
                let signs = server.filter(Server::signs_in);
                let signs_in =
                    signs.as_ref().is_some_and(|s| !s.signed_in || signs_in_again(s, test));
                let sign_in = signs_in.then(|| {
                    item(SIGN_IN, |page, mine, window, cx| {
                        page.give(Wants::SignIn, mine, window, cx);
                    })
                    .icon(icons::SIGN_IN)
                });
                let sign_out = signs.filter(|server| server.signed_in).map(|_| {
                    let id = id.clone();
                    MenuItem::item("Sign out", move |_, cx| mcp_sign_in::sign_out(cx, &id))
                        .icon(icons::SIGN_OUT)
                });
                let test =
                    item("Test", |page, mine, window, cx| page.give(Wants::Test, mine, window, cx))
                        .icon(icons::PLAY);
                let edit = item("Edit\u{2026}", |page, mine, window, cx| {
                    page.give(Wants::Key, mine, window, cx)
                })
                .icon(icons::PENCIL);
                let id = id.clone();
                let switch = if on { "Switch off" } else { "Switch on" };
                let switch = MenuItem::item(switch, move |_, cx| app::switch(cx, &id, !on))
                    .icon(icons::POWER);
                let sign = sign_in.into_iter().chain(sign_out);
                [test, edit].into_iter().chain(sign).chain([switch]).collect()
            }
            Mine::Item(..) => Vec::new(),
        };
        let mut items: Vec<MenuItem> = act.into_iter().chain(update).collect();
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        // Red, as the question that follows.
        items.push(remove.danger());
        items
    }

    /// Trunkr's own tools: every agent has them, and Settings has their switch.
    fn tools_row(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let on = setting(cx, "agentTools", true);
        let lost = self.lost.clone().filter(|_| on);
        let what = match lost.clone() {
            // What is gone, and what to do about it.
            Some(lost) => div()
                .debug_selector(|| "lib-tools-lost".into())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
                .children(
                    lost.lines()
                        .enumerate()
                        .map(|(i, line)| cut_text(("lib-tools-line", i), line.to_owned())),
                )
                .into_any_element(),
            None => {
                let line = "Trunkr's own: they name panes, open files and run commands you allow";
                cut_text("lib-tools-line", line)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .into_any_element()
            }
        };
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
                    .child("Agent tools"),
            )
            .child(what);
        let line =
            line("lib-mine-tools")
                .on_click(open)
                .child(tile_with(TILE, t).child(icons::mark(16.0)))
                .child(text)
                .children(lost.is_none().then(|| {
                    dim(if on { "On" } else { "Off" }, t).text_size(px(tokens::UI_FONT_XS))
                }))
                .child(tagged("lib-tools-settings", settings));
        hovering("lib-mine-tools", line, HoverLook::bg(t.bg_elev, over(t))).into_any_element()
    }

    /// The agents here that read their servers from a file of their own and lack some: one line for
    /// each, with the click that writes it.
    fn render_files(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let lacks =
            |file: &&Seen| here(file.agent, cx) && !file.current() && (file.allowed || file.wanted);
        let files: Vec<Seen> = self.stock.files.iter().filter(lacks).cloned().collect();
        let lines: Vec<Div> = files
            .into_iter()
            .map(|file| {
                let says = match &file.holds {
                    _ if !file.allowed => {
                        format!("{} does not have these MCP servers yet", file.name)
                    }
                    Holds::Unread(why) => why.clone(),
                    _ => format!("{} is not up to date", file.shown),
                };
                let key = file.agent;
                let button = self.file_button(&file, None, format!("lib-file-{key}"), cx);
                div()
                    .debug_selector(move || format!("library-file-{key}"))
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim))
                    .child(cut_text(SharedString::from(format!("lib-file-text-{key}")), says))
                    .child(info_tip(SharedString::from(format!("lib-file-tip-{key}")), FILE_TIP))
                    .child(button)
            })
            .collect();
        let column = div().pt(px(tokens::SPACE_MD)).flex().flex_col().gap(px(tokens::SPACE_XS));
        (!lines.is_empty()).then(|| column.children(lines))
    }

    /// The button for an agent's own file: the question whether it may be written, or the writing
    /// of what it lacks. `then`: a server that is for the agent from the user's yes on.
    pub(super) fn file_button(
        &self,
        file: &Seen,
        then: Option<(Mine, Scope)>,
        tag: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let label = match &file.holds {
            _ if !file.allowed => "Allow\u{2026}",
            // The user puts the file right first.
            Holds::Unread(_) => "Try again",
            _ => "Write again",
        };
        let file = file.clone();
        let button = Button::new(SharedString::from(tag.clone()), label).size(Size::Compact);
        let press = cx.listener(move |page, _: &Pressed, window, cx| {
            if !file.allowed {
                return dialogs::ask_allow(&file, then.clone(), window, cx);
            }
            agent_files::write_again(cx, file.agent);
            page.follow_stock(cx);
            cx.notify();
        });
        tagged(tag, button.on_press(press))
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
            .child(dim("Click one to install it: the next agent you start has it.", t));
        let servers = Button::new("lib-browse-servers", "Browse MCP servers")
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|page, _, window, cx| page.turn_to(Part::Servers, window, cx)));
        let import = (self.elsewhere > 0).then(|| {
            let label = match self.elsewhere {
                1 => "Import 1 MCP server\u{2026}".to_owned(),
                n => format!("Import {n} MCP servers\u{2026}"),
            };
            let import = Button::new("lib-import-found", label);
            tagged(
                "lib-import-found",
                import.on_press(cx.listener(|page, _, window, cx| page.ask_import(window, cx))),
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
                "servers",
                icons::PLUG,
                "Connect your agents to an app or to data: GitHub, a browser, a database.",
            ),
            (
                Part::Skills,
                "skills",
                icons::NOTE,
                "Teach Claude Code to do one kind of work well: a PDF, a web page, a review.",
            ),
            (
                Part::Plugins,
                "plugins",
                icons::PIECE,
                "Several things for Claude Code at once: commands, skills and MCP servers.",
            ),
        ];
        // Three side by side, the count alone where its words have no room, else one under the other.
        let (narrow, short) = (width < 560.0, width < 780.0);
        let kinds = kinds.map(|(part, tag, glyph, about)| {
            let (label, tag) = (part.label(), format!("lib-kind-{tag}"));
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
                .on_click(cx.listener(move |page, _: &ClickEvent, window, cx| {
                    page.turn_to(part, window, cx)
                }))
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

pub(super) const SIGN_IN: &str = "Sign in\u{2026}";

/// Of an agent that reads its servers from a file of its own.
pub(super) const FILE_TIP: &str = "It reads servers only from this file of its own. Trunkr writes an \
                                   entry for each server that is on for it and takes out the \
                                   ones that left. Your own entries stay as they are.";

/// The entries an empty Library offers, where the lists have them.
pub(super) fn first_offers(cx: &App) -> Vec<Offer> {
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

/// The list's entry of installed `server`, where that names something else by now: its update.
pub(super) fn newer<'a>(server: &Server, cx: &'a App) -> Option<&'a Entry> {
    update_of(&cx.try_global::<McpCatalog>()?.catalog, server)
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
