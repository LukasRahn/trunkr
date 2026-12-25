//! One installed entry in place of the lists: what it is, how it does, what runs, where it is from,
//! each with the button that changes it, and which agents and which projects get it. Those are
//! changed here, at once.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, SharedString, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Kind, github_page};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::{Run, Server, stored_variables};
use trunkr_core::mcp_probe::{Tools, Verdict};
use trunkr_ui::{
    Align, Button, ButtonVariant, MenuFamily, Pressed, Size, Switch, Tip, cut_text, hsla, info_tip,
    menu_anchor, mono_font, open_dropdown,
};

use super::installed::{CODEX_TIP, State, Wants, key_of, listed, listed_server, newer};
use super::scope::{Place, agents, project_choice};
use super::{
    LibraryPage, Mine, dim, faint, heading, installed_of, page_link, quiet_icon, server_of,
    set_scope, shown_page, tagged, tile,
};
use crate::icons;
use crate::mcp_library::{self as app, McpTests};
use crate::workspace::sidebar::nav_button;

/// The names on the left of the rows.
const LABEL: f32 = 92.0;
const TILE: f32 = 44.0;

/// What a detail's rows are made of, of a server or of a skill or plugin.
struct Shown {
    name: String,
    about: Option<String>,
    /// The small line under the name.
    kind: &'static str,
    state: State,
    scope: Scope,
    /// A server's switch.
    on: Option<bool>,
    /// A server at an address, which Codex's own file does not take.
    online: bool,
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
            .child(tile(&shown.name, TILE, t))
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

    /// Which agents get it, each with its switch.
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
        let rows = agents.into_iter().map(|(id, name)| {
            // Not written into Codex's file, whatever its switch says.
            let never = id == "codex" && shown.online;
            let gets = scope.for_agent(id) && shown.on != Some(false);
            let (mine, was) = (mine.clone(), scope.clone());
            let switch = Switch::new(SharedString::from(format!("lib-agent-{id}")), {
                scope.for_agent(id) && !never
            });
            let switch = switch.disabled(never || shown.on == Some(false));
            let switch = switch.on_toggle(move |on, _, cx| {
                let mut next = was.clone();
                next.set_agent(id, *on);
                set_scope(&mine, next, cx);
            });
            let codex = id == "codex";
            let note = match (never, self.stock.codex) {
                _ if !codex => None,
                (true, _) => Some("Not for a server at an address"),
                (false, false) => Some("Its config.toml is not up to date"),
                (false, true) => gets.then_some("In its config.toml"),
            };
            let note = note.map(|note| {
                let tag = format!("lib-agent-note-{id}");
                cut_text(SharedString::from(tag.clone()), note)
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_faint))
            });
            let old = codex && !never && !self.stock.codex;
            let update = old.then(|| {
                let update = Button::new("lib-detail-codex", "Update Codex").size(Size::Compact);
                let press =
                    cx.listener(|page, _: &Pressed, window, cx| page.update_codex(window, cx));
                tagged("lib-detail-codex", update.on_press(press))
            });
            let name = div().flex_none().text_size(px(tokens::UI_FONT_SM)).child(name);
            let tip = codex.then(|| info_tip("lib-agent-tip-codex", CODEX_TIP));
            div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_MD))
                .min_h(px(tokens::CTL_H_SM))
                .child(name)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .gap(px(tokens::SPACE_XS))
                        .children(note)
                        .children(tip),
                )
                .children(update)
                .child(tagged(format!("lib-agent-{id}"), switch))
        });
        let card = card(t).children(rows);
        let none = none.then(|| {
            div()
                .debug_selector(|| "lib-agents-none".into())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
                .child("No agent gets it")
        });
        section("Agents", card.children(none), t)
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
        let mine = mine.clone();
        let set = move |scope: Scope, cx: &mut App| set_scope(&mine, scope, cx);
        Some(section("Projects", card(t).child(project_choice(scope, &places, None, t, set)), t))
    }

    fn server_shown(&self, server: Server, t: &ChromeTheme, cx: &mut Context<Self>) -> Shown {
        let entry = listed_server(&server, cx);
        let page = entry.and_then(|entry| entry.homepage.clone());
        let about = entry.map(|entry| entry.description.clone());
        let (label, program) = match &server.run {
            Run::Url(_) => ("Address", false),
            Run::Program { .. } => ("Runs", true),
        };
        let edited = Mine::Server(server.id.clone());
        let edit = Button::new("lib-detail-edit", "Edit\u{2026}").size(Size::Compact);
        let edit = edit.on_press(cx.listener(move |page, _: &Pressed, window, cx| {
            page.give(Wants::Key, &edited, window, cx);
        }));
        let runs = div()
            .debug_selector(|| "lib-detail-runs".into())
            .min_w(px(0.0))
            .font_family(mono_font())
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
            setting_lines("Keys", keys, t)
        });
        Shown {
            state: self.state_of(&server, cx),
            newer: newer(&server, cx).is_some(),
            online: !program,
            at: server.at,
            about,
            kind: if program {
                "Server \u{b7} runs on this computer"
            } else {
                "Server \u{b7} online"
            },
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
            let lines = brings.into_iter().map(|line| div().child(line));
            let lines = div().min_w(px(0.0)).text_size(px(tokens::UI_FONT_SM)).children(lines);
            setting_lines("Brings", lines, t)
        });
        let path = entry.map_or("", |entry| entry.path.as_str());
        Shown {
            about: entry.map(|entry| entry.description.clone()),
            kind: match item.kind {
                Kind::Plugin => "Plugin for Claude Code",
                _ => "Skill for Claude Code",
            },
            newer: state.wants == Some(Wants::Update),
            state,
            on: None,
            online: false,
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
        let mut tools = None;
        if let Mine::Server(id) = mine {
            let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(id));
            if let Some(Some(Verdict::Works(works))) = test {
                tools = self.tools_line(works, t);
            }
            let on = server_of(id, cx).is_some_and(|server| server.on);
            match test {
                // What it runs has a row of its own.
                None if !state.bad => line = if on { "Not tested yet" } else { "Off" }.into(),
                Some(Some(verdict)) if !on => line = format!("Off \u{b7} {}", verdict.line()),
                _ => {}
            }
        }
        let wants = match (state.wants, mine) {
            (Some(Wants::Install), _) => Some((Wants::Install, "Install again")),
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
        let words = div()
            .debug_selector(|| "lib-detail-status".into())
            .min_w(px(0.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if state.bad { t.warning } else { t.text }))
            .child(SharedString::from(line));
        let words = div().min_w(px(0.0)).child(words).children(tools);
        setting_row("Status", words.into_any_element(), button, t)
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
