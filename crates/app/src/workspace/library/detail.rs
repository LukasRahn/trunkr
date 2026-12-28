//! One installed entry in place of the lists: what it is, how it does, what runs, where it is from,
//! each with the button that changes it, and which agents and which projects get it. Those are
//! changed here, at once.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontFeatures, FontWeight, SharedString, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Kind, github_page};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::{Run, Server, stored_variables};
use trunkr_core::mcp_probe::{Tools, Verdict};
use trunkr_ui::{
    Align, Button, ButtonVariant, InfoTip, MenuFamily, MenuItem, Pressed, Size, Switch, Tip,
    cut_text, flash_refused, hsla, info_tip, menu_anchor, mono_font, open_dropdown,
};

use super::catalog::whereabouts;
use super::installed::{
    FILE_TIP, SIGN_IN, State, Wants, key_of, listed, listed_server, newer, signs_in_again,
};
use super::items::said;
use super::scope::{Place, agents, any_local, not_there, project_choice, readers};
use super::{
    LibraryPage, Mine, dialogs, dim, faint, heading, installed_of, look_of, page_link, quiet_icon,
    server_of, set_scope, shown_page, tagged, tile_of,
};
use crate::agent_files::{self, Holds, Seen};
use crate::icons;
use crate::mcp_library::{self as app, McpTests};
use crate::mcp_sign_in;
use crate::shared_skills::{self, Copied};
use crate::workspace::sidebar::nav_button;

/// The names on the left of the rows.
const LABEL: f32 = 92.0;
const TILE: f32 = 44.0;

/// Why an agent that reads its own file does not get such a server ([`Shown::bare`]).
const BARE_TIP: &str =
    "An address that ends in /sse is of an older kind, which only these two speak to themselves.";

/// What a detail's rows are made of, of a server or of a skill or plugin.
struct Shown {
    name: String,
    about: Option<String>,
    /// The small line under the name.
    kind: SharedString,
    state: State,
    scope: Scope,
    /// A server's switch.
    on: Option<bool>,
    /// A server that the helper cannot stand for, which so is in no agent's own file.
    bare: bool,
    /// A skill with a copy for the agents that read the shared folder.
    shared: bool,
    rows: Vec<AnyElement>,
    from: Option<(String, Option<String>)>,
    /// When it was installed, in ms since the epoch.
    at: Option<u64>,
    /// Its list names something else for it by now.
    newer: bool,
}

impl LibraryPage {
    /// The details of `mine`; `None` once it is not installed any more.
    pub(super) fn render_detail(
        &self,
        mine: &Mine,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let shown = match mine {
            Mine::Server(id) => self.server_shown(server_of(id, cx)?, t, cx),
            Mine::Item(kind, id) => self.item_shown(installed_of(*kind, id, cx)?, t, cx),
        };
        let agents = self.agents_card(mine, &shown, t, cx);
        let projects = self.projects_card(mine, &shown.scope, t, cx);
        let back = div()
            .id("lib-back")
            .debug_selector(|| "lib-back".into())
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text_dim))
            .cursor_pointer()
            .hover(|s| s.text_color(hsla(t.text)))
            .on_click(cx.listener(|page, _: &ClickEvent, window, cx| {
                page.detail = None;
                window.focus(&gpui::Focusable::focus_handle(page.search.read(cx), cx), cx);
                cx.notify();
            }))
            .child(quiet_icon(icons::LEFT, 14.0, t))
            .child("Library");
        let switch = shown.on.map(|on| {
            let Mine::Server(id) = mine.clone() else { return div() };
            let switch = Switch::new("lib-detail-on", on);
            tagged("lib-detail-on", switch.on_toggle(move |on, _, cx| app::switch(cx, &id, *on)))
        });
        let menu_of = mine.clone();
        let more = nav_button("lib-detail-more", icons::MORE, t)
            .debug_selector(|| "lib-detail-more".into())
            .child(menu_anchor(Align::Right))
            .on_click(cx.listener(move |page, e: &ClickEvent, window, cx| {
                let items = page.menu_of(&menu_of, cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
            }));
        let title = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(
                cut_text("lib-detail-name", shown.name.clone())
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(faint(shown.kind, t));
        let head = div()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .child(tile_of(look_of(mine, cx).as_ref(), &shown.name, TILE, t))
            .child(title)
            .children(switch)
            .child(more);
        let status = self.status_row(mine, &shown.state, t, cx);
        let update = shown.newer.then(|| {
            let updated = mine.clone();
            let update = Button::new("lib-detail-update", "Update\u{2026}").size(Size::Compact);
            let update = update.on_press(cx.listener(move |page, _: &Pressed, window, cx| {
                page.give(Wants::Update, &updated, window, cx);
            }));
            let button = Some(tagged("lib-detail-update", update));
            setting_row("Update", words("There is a newer one", t).into_any_element(), button, t)
        });
        let date = shown.at.and_then(|at| i64::try_from(at).ok()).map(crate::account::date_label);
        let from = shown.from.map(|(text, page)| {
            let link = page_link("lib-detail-from".into(), text, page, t);
            let date = date.as_ref().map(|date| {
                faint(format!("\u{b7} installed {date}"), t).flex_none().whitespace_nowrap()
            });
            let link = div()
                .flex()
                .gap(px(6.0))
                .min_w(px(0.0))
                .text_size(px(tokens::UI_FONT_SM))
                .child(link)
                .children(date);
            setting_row("From", link.into_any_element(), None, t)
        });
        // One of the user's own is from nowhere.
        let from = from
            .or_else(|| Some(setting_row("Added", words(date?, t).into_any_element(), None, t)));
        let gone = mine.clone();
        let remove = Button::new("lib-detail-remove", "Remove\u{2026}")
            .size(Size::Compact)
            .variant(ButtonVariant::Ghost)
            .on_press(cx.listener(move |page, _: &Pressed, window, cx| {
                page.ask_remove(&gone, window, cx);
            }));
        let rows = div()
            .p(px(tokens::SPACE_LG))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .bg(hsla(t.bg_elev))
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .child(status)
            .children(update)
            .children(shown.rows)
            .children(from);
        let view = div()
            .debug_selector({
                let tag = format!("lib-detail-{}", key_of(mine));
                move || tag.clone()
            })
            .flex()
            .flex_col()
            .gap(px(tokens::SPACE_LG))
            .child(div().flex().child(back))
            .child(head)
            .children(shown.about.map(|about| dim(about, t)))
            .child(rows)
            .child(agents)
            .children(projects)
            .child(div().flex().child(tagged("lib-detail-remove", remove)));
        Some(view)
    }

    /// Which agents get it, each with its switch and what there is to say of it.
    fn agents_card(
        &self,
        mine: &Mine,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let scope = &shown.scope;
        let agents = agents(mine.kind(), scope, cx);
        let none = !agents.iter().any(|(id, _)| scope.for_agent(id));
        let rows: Vec<Div> = agents
            .into_iter()
            .map(|(id, name)| self.agent_row((id, name), mine, shown, t, cx))
            .collect();
        let copy = match mine {
            Mine::Item(Kind::Skill, id) => self.copy_row(id, shown, t, cx),
            _ => None,
        };
        let card = card(t).children(rows).children(copy);
        let none = none.then(|| {
            div()
                .debug_selector(|| "lib-agents-none".into())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
                .child("No agent gets it")
        });
        section("Agents", card.children(none.filter(|_| !shown.shared)), t)
    }

    fn agent_row(
        &self,
        (id, name): (&'static str, &'static str),
        mine: &Mine,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        // A skill or a plugin has no part in an agent's own file.
        let file = self.stock.files.iter().find(|f| f.agent == id && mine.kind().is_none());
        let server = match mine {
            Mine::Server(server) => server.as_str(),
            Mine::Item(..) => "",
        };
        let own = self.health.own.contains(&(server.to_owned(), id));
        let gets = shown.scope.for_agent(id);
        let says = agent_says(server, file, shown.bare, shown.on != Some(false), gets, own);
        let button = file.filter(|_| says.asks).map(|file| {
            let then = (!file.allowed).then(|| (mine.clone(), shown.scope.clone()));
            self.file_button(file, then, format!("lib-agent-file-{id}"), cx)
        });
        // Trunkr's entries go from the agent's file, and the yes to it with them.
        let more = file.filter(|file| file.allowed && !shown.bare).map(|_| {
            nav_button(SharedString::from(format!("lib-agent-more-{id}")), icons::MORE, t)
                .debug_selector(move || format!("lib-agent-more-{id}"))
                .child(menu_anchor(Align::Right))
                .on_click(cx.listener(move |page, e: &ClickEvent, window, cx| {
                    let items = page.file_menu(id, cx);
                    open_dropdown(window, cx, MenuFamily::Floating, e.position(), items);
                }))
        });
        let switch = says.switch.map(|usable| {
            let switch = Switch::new(SharedString::from(format!("lib-agent-{id}")), {
                gets && !(shown.bare && file.is_some())
            });
            let ask = file.filter(|file| !file.allowed).cloned();
            let (mine, was) = (mine.clone(), shown.scope.clone());
            let switch = switch.disabled(!usable).on_toggle(move |on, window, cx| {
                let mut next = was.clone();
                next.set_agent(id, *on);
                match ask.as_ref().filter(|_| *on) {
                    // Its file is not written before the user said yes to that.
                    Some(file) => {
                        dialogs::ask_allow(file, Some((mine.clone(), next)), window, cx);
                    }
                    None => set_scope(&mine, next, cx),
                }
            });
            tagged(format!("lib-agent-{id}"), switch)
        });
        let tip = file.map(|_| {
            let tip = if shown.bare { BARE_TIP } else { FILE_TIP };
            info_tip(SharedString::from(format!("lib-agent-tip-{id}")), tip)
        });
        let note = says.note.map(|note| agent_note(id, note, says.bad, t));
        let end = div().flex_none().flex().items_center().gap(px(tokens::SPACE_XS));
        agent_line(name, note, tip.into_iter(), t)
            .child(end.children(button).children(more).children(switch))
    }

    /// The menu of an agent whose own file Trunkr writes.
    fn file_menu(&self, id: &'static str, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let Some(file) = self.stock.files.iter().find(|file| file.agent == id) else {
            return Vec::new();
        };
        let page = cx.weak_entity();
        let label = format!("Remove from {}", file.name);
        let tip = format!("Takes every entry of Trunkr's out of {}", file.shown);
        let remove = MenuItem::item(label, move |window, cx| {
            if let Err(why) = agent_files::withdraw(cx, id) {
                flash_refused(window, cx, why);
            }
            let _ = page.update(cx, |page, cx| page.follow_stock(cx));
        });
        vec![remove.icon(icons::CLOSE).tip(tip)]
    }

    /// The other agents here, which read a skill from one folder of the user's in every project:
    /// a copy of it there, on the user's click.
    fn copy_row(
        &self,
        id: &str,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let readers = readers(cx);
        let copied = self.health.copied.get(id).copied().filter(|_| shown.shared);
        let on = shown.shared && copied != Some(Copied::Gone);
        if readers.is_empty() && !on {
            return None;
        }
        let names = match readers.is_empty() {
            true => "Other agents".to_owned(),
            false => readers.join(", "),
        };
        let said = self.copy_said.as_ref().filter(|(of, _)| of == id).map(|(_, said)| said.clone());
        let bad = said.is_some();
        let note = said.unwrap_or_else(|| match copied {
            Some(Copied::Changed) => "You changed the copy in ~/.agents/skills".into(),
            _ => "A copy in ~/.agents/skills, for every project".into(),
        });
        let (skill, name) = (id.to_owned(), shown.name.clone());
        let switch = Switch::new("lib-agent-copy", on).on_toggle(cx.listener(
            move |page, on: &bool, window, cx| {
                page.copy_said = None;
                cx.notify();
                let (page, skill, on) = (cx.weak_entity(), skill.clone(), *on);
                let act = move |cx: &mut App| {
                    let of = skill.clone();
                    shared_skills::share(cx, &skill, on, move |said, cx| {
                        let _ = page.update(cx, |page, cx| {
                            page.copy_said = said.map(|said| (of, said));
                            cx.notify();
                        });
                    });
                };
                if !on {
                    return act(cx);
                }
                let title = format!("Copy {name} to ~/.agents/skills?");
                let body = "Agents that read this folder get it in every project.";
                dialogs::ask(title, body, "Copy", window, cx, act);
            },
        ));
        let note = agent_note("copy", note, bad, t);
        let row = agent_line(names, Some(note), std::iter::empty(), t);
        Some(row.child(tagged("lib-agent-copy", switch)))
    }

    /// Which projects get it, where there is one.
    fn projects_card(
        &self,
        mine: &Mine,
        scope: &Scope,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let places = Place::to_choose(self.places(cx), scope);
        if places.is_empty() {
            return None;
        }
        if !any_local(&places) {
            return Some(section("Projects", card(t).children(not_there(&places, t)), t));
        }
        let mine = mine.clone();
        let set = move |scope: Scope, cx: &mut App| set_scope(&mine, scope, cx);
        Some(section("Projects", card(t).child(project_choice(scope, &places, None, t, set)), t))
    }

    fn server_shown(&self, server: Server, t: &ChromeTheme, cx: &mut Context<Self>) -> Shown {
        let entry = listed_server(&server, cx);
        let page = entry.and_then(|entry| entry.homepage.clone());
        let about = entry.map(|entry| entry.description.clone());
        let (label, url) = match &server.run {
            Run::Url { url, .. } => ("Address", Some(url.as_str())),
            Run::Program { .. } => ("Runs", None),
        };
        let place = whereabouts(url);
        let (first, rest) = place.split_at(1);
        let kind = format!("MCP server \u{b7} {}{rest}", first.to_lowercase()).into();
        let program = url.is_none();
        let edited = Mine::Server(server.id.clone());
        let edit = Button::new("lib-detail-edit", "Edit\u{2026}").size(Size::Compact);
        let edit = edit.on_press(cx.listener(move |page, _: &Pressed, window, cx| {
            page.give(Wants::Key, &edited, window, cx);
        }));
        let runs = div()
            .debug_selector(|| "lib-detail-runs".into())
            .min_w(px(0.0))
            .font_family(mono_font())
            .font_features(FontFeatures::disable_ligatures())
            .text_size(px(tokens::UI_FONT_XS))
            .child(server.line());
        let runs =
            setting_row(label, runs.into_any_element(), Some(tagged("lib-detail-edit", edit)), t);
        // Named, never shown.
        let keys = stored_variables(&server);
        let keys = (!keys.is_empty()).then(|| {
            let keys = keys.iter().map(|key| {
                div()
                    .flex()
                    .gap(px(tokens::SPACE_SM))
                    .font_family(mono_font())
                    .text_size(px(tokens::UI_FONT_XS))
                    .child(key.clone())
                    .child(div().text_color(hsla(t.text_faint)).child("\u{2022}\u{2022}\u{2022}"))
            });
            let keys = div().debug_selector(|| "lib-detail-keys".into()).children(keys);
            // As the dialog calls them.
            setting_lines(if program { "Variables" } else { "Headers" }, keys, t)
        });
        Shown {
            state: self.state_of(&server, cx),
            newer: newer(&server, cx).is_some(),
            bare: !server.has_launcher(),
            shared: false,
            at: server.at,
            about,
            kind,
            on: Some(server.on),
            rows: std::iter::once(runs).chain(keys).collect(),
            from: page.map(|page| (shown_page(&page), Some(page))),
            name: server.name,
            scope: server.scope,
        }
    }

    fn item_shown(&self, item: Installed, t: &ChromeTheme, cx: &App) -> Shown {
        let entry = listed(item.kind, &item.id, cx);
        let mut state = self.state_of_item(&item, cx);
        if !state.bad && state.line != "Installing\u{2026}" {
            // Its words stand over the rows already.
            state.line = "Installed".into();
        }
        // Of what is installed, not of the newer one an update would bring.
        let brings = item.brought(entry);
        let brings = (!brings.is_empty()).then(|| {
            let lines = brings.into_iter().enumerate();
            let lines = lines.map(|(at, line)| said(at, line, false));
            let lines = div().min_w(px(0.0)).text_size(px(tokens::UI_FONT_SM)).children(lines);
            setting_lines("Brings", lines, t)
        });
        let path = entry.map_or("", |entry| entry.path.as_str());
        Shown {
            about: entry.map(|entry| entry.description.clone()),
            kind: match item.kind {
                Kind::Plugin => "Plugin for Claude Code".into(),
                _ => "Skill for Claude Code".into(),
            },
            newer: state.wants == Some(Wants::Update),
            state,
            on: None,
            bare: false,
            shared: item.shared.is_some(),
            at: item.at,
            rows: brings.into_iter().collect(),
            from: Some((item.source(), github_page(&item.repo, &item.sha, path))),
            name: item.name,
            scope: item.scope,
        }
    }

    fn status_row(
        &self,
        mine: &Mine,
        state: &State,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut line = state.line.clone();
        let (mut tools, mut signed, mut again) = (None, None, false);
        if let Mine::Server(id) = mine {
            let server = server_of(id, cx);
            signed = server.as_ref().filter(|server| server.signed_in).map(|_| id.clone());
            let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(id));
            again = server.as_ref().is_some_and(|server| signs_in_again(server, test));
            if let Some(Some(Verdict::Works(works))) = test {
                tools = self.tools_line(works, t);
            }
            let on = server.as_ref().is_some_and(|server| server.on);
            match test {
                // What it runs has a row of its own.
                None if !state.bad => {
                    line = match (on, &signed) {
                        (false, _) => "Off",
                        (true, Some(_)) => "Signed in",
                        (true, None) => "Not tested yet",
                    }
                    .into();
                }
                Some(Some(_)) if !on => line = format!("Off \u{b7} {}", state.line),
                _ => {}
            }
        }
        let wants = match (state.wants, mine) {
            (Some(Wants::Install), _) => Some((Wants::Install, "Install again")),
            (Some(Wants::SignIn), _) => Some((Wants::SignIn, SIGN_IN)),
            // Its key is entered under Edit, a row below.
            (Some(Wants::Key), _) => None,
            (_, Mine::Server(_)) => Some((Wants::Test, "Test")),
            _ => None,
        };
        let button = wants.map(|(wants, label)| {
            let mine = mine.clone();
            let press = cx.listener(move |page, _: &Pressed, window, cx| {
                page.give(wants, &mine, window, cx);
            });
            let running = state.line == "Checking\u{2026}";
            let button = Button::new("lib-detail-act", label).size(Size::Compact).disabled(running);
            tagged("lib-detail-act", button.on_press(press))
        });
        let sign_out = signed.map(|id| {
            let out = Button::new("lib-detail-sign-out", "Sign out").size(Size::Compact);
            let out = out.on_press(move |_, _, cx| mcp_sign_in::sign_out(cx, &id));
            tagged("lib-detail-sign-out", out)
        });
        let get = match state.wants {
            Some(Wants::Get(needs)) => {
                let mine = mine.clone();
                let press = cx.listener(move |page, _: &Pressed, window, cx| {
                    page.give(Wants::Get(needs), &mine, window, cx);
                });
                let button = Button::new("lib-detail-get", format!("Get {needs}"));
                Some(tagged("lib-detail-get", button.size(Size::Compact).on_press(press)))
            }
            _ => None,
        };
        // Where that is not what it asks for already.
        let sign_in = (again && state.wants != Some(Wants::SignIn)).then(|| {
            let mine = mine.clone();
            let press = cx.listener(move |page, _: &Pressed, window, cx| {
                page.give(Wants::SignIn, &mine, window, cx);
            });
            let button = Button::new("lib-detail-sign-in", SIGN_IN).size(Size::Compact);
            tagged("lib-detail-sign-in", button.on_press(press))
        });
        let buttons = get.into_iter().chain(button).chain(sign_in).chain(sign_out);
        let buttons: Vec<Div> = buttons.collect();
        let buttons = (!buttons.is_empty())
            .then(|| div().flex().flex_none().gap(px(tokens::SPACE_SM)).children(buttons));
        let words = div()
            .debug_selector(|| "lib-detail-status".into())
            .min_w(px(0.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if state.bad { t.warning } else { t.text }))
            .child(SharedString::from(line));
        let words = match state.detail.clone() {
            Some(said) => Tip::new("lib-detail-said", said, words).into_any_element(),
            None => words.into_any_element(),
        };
        let words = div().min_w(px(0.0)).child(words).children(tools);
        setting_row("Status", words.into_any_element(), buttons, t)
    }

    /// The first names of a server's tools and how many there are besides; more of them on hover.
    fn tools_line(&self, tools: &Tools, t: &ChromeTheme) -> Option<Tip> {
        // What a character of it takes, and what stands beside the line.
        let room = ((self.width.min(super::DETAIL) - 270.0) / 6.0).max(16.0) as usize;
        let line = tools.named(room)?;
        let line = div()
            .debug_selector(|| "lib-detail-tools".into())
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(line);
        Some(Tip::new("lib-detail-tools-tip", tools.named(TOOLS_TIP)?, line).min_w(px(0.0)))
    }
}

/// What an agent's row says of a server.
#[derive(Debug, Default, PartialEq, Eq)]
struct Says {
    note: Option<String>,
    /// Something is wrong.
    bad: bool,
    /// The agent's own file wants a click: the yes to it, or a new writing.
    asks: bool,
    /// Its switch, and whether that can be used.
    switch: Option<bool>,
}

/// What agent `file.name` has of `server`. `file`: its own file, where it reads one; `bare`: the
/// helper cannot stand for the server; `on`: it is switched on; `gets`: it is for this agent; `own`:
/// the agent has the same server in its own settings.
fn agent_says(
    server: &str,
    file: Option<&Seen>,
    bare: bool,
    on: bool,
    gets: bool,
    own: bool,
) -> Says {
    let twice = own.then(|| match gets && on {
        true => "Has its own entry too".to_owned(),
        false => "Has its own entry".to_owned(),
    });
    let plain = |note: Option<String>| Says { note, switch: Some(on), ..Says::default() };
    let Some(file) = file else { return plain(twice) };
    if bare {
        // Nothing in the file would say later that it is Trunkr's.
        let note = Some("Only for Claude Code and OpenCode".to_owned());
        return Says { note, switch: Some(false), ..Says::default() };
    }
    if !on || !file.allowed && !gets {
        return plain(twice);
    }
    if !file.allowed {
        let note = Some("Needs your OK once".to_owned());
        return Says { note, asks: true, ..Says::default() };
    }
    let wrong = |note: String| Says { note: Some(note), bad: true, asks: true, switch: Some(true) };
    match &file.holds {
        // The row begins with the agent's name.
        Holds::Unread(why) => {
            let own = format!("{}'s ", file.name);
            wrong(why.strip_prefix(&own).unwrap_or(why).to_owned())
        }
        Holds::Old { .. } => wrong("Not up to date".into()),
        Holds::All { .. } if gets && file.has_another(server) => {
            plain(Some(format!("Has its own MCP server named {server}")))
        }
        Holds::All { .. } if gets => {
            plain(twice.or_else(|| Some(format!("Written to {}", file.shown))))
        }
        Holds::All { .. } => plain(twice),
    }
}

/// The words beside an agent's name.
fn agent_note(id: &str, note: String, bad: bool, t: &ChromeTheme) -> Tip {
    cut_text(SharedString::from(format!("lib-agent-note-{id}")), note)
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if bad { t.warning } else { t.text_faint }))
}

/// A row of the agents: the name, what there is to say, and room for what stands at its end.
fn agent_line(
    name: impl Into<SharedString>,
    note: Option<impl IntoElement>,
    tip: impl Iterator<Item = InfoTip>,
    t: &ChromeTheme,
) -> Div {
    let name = div()
        .flex_none()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(name.into());
    let says = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .children(note)
        .children(tip);
    let row = div().flex().items_center().gap(px(tokens::SPACE_MD)).min_h(px(tokens::CTL_H_SM));
    row.child(name).child(says)
}

/// How much of the tools' names shows on hover.
const TOOLS_TIP: usize = 900;

/// A card of an entry's details.
fn card(t: &ChromeTheme) -> Div {
    div()
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_MD))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .bg(hsla(t.bg_elev))
        .flex()
        .flex_col()
        .gap(px(tokens::SPACE_SM))
}

fn section(title: &'static str, card: Div, t: &ChromeTheme) -> Div {
    div().child(heading(title, t).pt(px(0.0))).child(card)
}

fn words(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div()
        .min_w(px(0.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(text.into())
}

/// A row of the details that has a line or more: its name stands beside the first.
fn setting_lines(label: &'static str, lines: Div, t: &ChromeTheme) -> AnyElement {
    div()
        .flex()
        .gap(px(tokens::SPACE_MD))
        .py(px(tokens::SPACE_XS))
        .child(setting_label(label, t))
        .child(lines.flex_1().min_w(px(0.0)))
        .into_any_element()
}

fn setting_label(label: &'static str, t: &ChromeTheme) -> Div {
    div()
        .flex_none()
        .w(px(LABEL))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(label)
}

/// A row of the details: its name, what it says, and its button.
fn setting_row(
    label: &'static str,
    what: AnyElement,
    button: Option<Div>,
    t: &ChromeTheme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .min_h(px(tokens::CTL_H_SM))
        .child(setting_label(label, t))
        .child(div().flex_1().min_w(px(0.0)).child(what))
        .children(button)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a row says of an agent that reads its servers from a file of its own.
    #[test]
    fn an_agents_row_says_what_its_file_has() {
        let file = |allowed: bool, holds: Holds| Seen {
            agent: "codex",
            name: "Codex",
            shown: "~/.codex/config.toml".into(),
            allowed,
            wanted: true,
            holds,
        };
        let all = |taken: &[&str]| Holds::All { taken: taken.iter().map(|&t| t.into()).collect() };
        let says = |file: &Seen, gets: bool, own: bool| {
            let says = agent_says("git", Some(file), false, true, gets, own);
            (says.note.unwrap_or_default(), says.bad, says.asks, says.switch)
        };
        let row = |note: &str, bad, asks, switch| (note.to_owned(), bad, asks, switch);
        let new = file(false, all(&[]));
        assert_eq!(says(&new, true, false), row("Needs your OK once", false, true, None));
        assert_eq!(says(&new, false, true), row("Has its own entry", false, false, Some(true)));
        let good = file(true, all(&[]));
        let written = "Written to ~/.codex/config.toml";
        assert_eq!(says(&good, true, false), row(written, false, false, Some(true)));
        assert_eq!(says(&good, false, false), row("", false, false, Some(true)));
        assert_eq!(says(&good, true, true), row("Has its own entry too", false, false, Some(true)));
        let named = "Has its own MCP server named git";
        assert_eq!(
            says(&file(true, all(&["git"])), true, false),
            row(named, false, false, Some(true))
        );
        let old = file(true, Holds::Old { taken: Vec::new() });
        assert_eq!(says(&old, true, false), row("Not up to date", true, true, Some(true)));
        let why = "Codex's config.toml could not be read: left as it is";
        let unread = file(true, Holds::Unread(why.into()));
        let short = "config.toml could not be read: left as it is";
        assert_eq!(says(&unread, false, false), row(short, true, true, Some(true)));
        // One the helper does not speak to, and one switched off: nothing to do at the row.
        let bare = agent_says("git", Some(&good), true, true, true, false);
        assert_eq!((bare.asks, bare.switch), (false, Some(false)));
        let off = agent_says("git", Some(&new), false, false, true, false);
        assert_eq!(off, Says { switch: Some(false), ..Says::default() });
        let claude = agent_says("git", None, false, true, true, true);
        assert_eq!(claude.note.as_deref(), Some("Has its own entry too"));
    }
}
