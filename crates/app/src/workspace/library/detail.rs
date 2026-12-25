//! One installed entry in place of the lists: what it is, how it does, what runs, who gets it and
//! where it is from, each with the button that changes it.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, SharedString, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Installed, Kind, github_page};
use trunkr_core::library_scope::Scope;
use trunkr_core::mcp_library::{Run, Server, stored_variables};
use trunkr_ui::{
    Align, Button, ButtonVariant, MenuFamily, Pressed, Size, Switch, cut_text, hsla, menu_anchor,
    mono_font, open_dropdown,
};

use super::installed::{State, Wants, key_of, listed, listed_server};
use super::scope::narrower;
use super::{
    LibraryPage, Mine, dim, faint, page_link, quiet_icon, server_of, shown_page, tagged, tile,
};
use crate::icons;
use crate::library_items as lib;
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
    rows: Vec<AnyElement>,
    from: Option<(String, Option<String>)>,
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
            Mine::Item(kind, id) => {
                let item = lib::installed(cx, *kind).into_iter().find(|i| i.id == *id)?;
                self.item_shown(item, t, cx)
            }
        };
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
        let who = narrower(&shown.scope, &self.places(cx), cx);
        let who = who.unwrap_or_else(|| match mine {
            Mine::Server(_) => "All agents \u{b7} All projects".to_owned(),
            Mine::Item(..) => "Claude Code \u{b7} All projects".to_owned(),
        });
        let changed = mine.clone();
        // The skills are in one folder, which every project gets.
        let change = !matches!(mine, Mine::Item(Kind::Skill, _));
        let change = change.then(|| {
            let ask = cx.listener(move |page, _: &Pressed, window, cx| {
                page.ask_scope(&changed, window, cx);
            });
            let change = Button::new("lib-detail-scope", "Change\u{2026}").size(Size::Compact);
            tagged("lib-detail-scope", change.on_press(ask))
        });
        let who = setting_row("For", words(who, t).into_any_element(), change, t);
        let from = shown.from.map(|(text, page)| {
            let link = page_link("lib-detail-from".into(), text, page, t);
            let link = div().flex().min_w(px(0.0)).text_size(px(tokens::UI_FONT_SM)).child(link);
            setting_row("From", link.into_any_element(), None, t)
        });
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
            .children(shown.rows)
            .child(who)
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
            .child(div().flex().child(tagged("lib-detail-remove", remove)));
        Some(view)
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
            setting_row("Keys", keys.into_any_element(), None, t)
        });
        Shown {
            state: self.state_of(&server, cx),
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
        if state.wants.is_none() && !state.bad && state.line != "Installing\u{2026}" {
            // Its words stand over the rows already.
            state.line = "Installed".into();
        }
        let brings = entry.map(|entry| entry.brings()).unwrap_or_default();
        let brings = (!brings.is_empty()).then(|| {
            let lines = brings.into_iter().map(|line| div().child(line));
            let lines = div().min_w(px(0.0)).text_size(px(tokens::UI_FONT_SM)).children(lines);
            setting_row("Brings", lines.into_any_element(), None, t)
        });
        let path = entry.map_or("", |entry| entry.path.as_str());
        Shown {
            about: entry.map(|entry| entry.description.clone()),
            kind: match item.kind {
                Kind::Plugin => "Plugin for Claude Code",
                _ => "Skill for Claude Code",
            },
            state,
            on: None,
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
        if let Mine::Server(id) = mine {
            let test = cx.try_global::<McpTests>().and_then(|tests| tests.of(id));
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
        setting_row("Status", words.into_any_element(), button, t)
    }
}

fn words(text: String, t: &ChromeTheme) -> Div {
    div().min_w(px(0.0)).text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text)).child(text)
}

/// A row of the details: its name, what it says, and its button.
fn setting_row(
    label: &'static str,
    what: AnyElement,
    button: Option<Div>,
    t: &ChromeTheme,
) -> AnyElement {
    let label = div()
        .flex_none()
        .w(px(LABEL))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .child(label);
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_MD))
        .min_h(px(tokens::CTL_H_SM))
        .child(label)
        .child(div().flex_1().min_w(px(0.0)).child(what))
        .children(button)
        .into_any_element()
}
