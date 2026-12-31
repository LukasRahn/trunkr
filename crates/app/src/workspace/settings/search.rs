//! Settings' search: what a query finds, in the nav, and the way to the row it found.

use std::time::Duration;

use gpui::{AnyElement, App, Context, SharedString, Window, div, point, prelude::*, px};
use trunkr_account::AuthStatus;
use trunkr_account::copy::address_unconfirmed;
use trunkr_core::chat_keys::chat_keys;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::{Action as KeyAction, Group, actions_for};
use trunkr_core::picker::{Entry, Target};
use trunkr_core::settings_index as index;
use trunkr_ui::{HoverLook, hovering, hsla};

use super::appearance::theme_rows;
use super::help::notices_file;
use super::keys::MAC;
use super::rows::Spots;
use super::theme_tiles::{Unit, units};
use super::{Cat, SettingsEvent, SettingsPanel, agents, tools};
use crate::workspace::{ShowSetting, Workspace, settings_sync};

/// Whether indexed row `id` is on its page now: some show only signed in or out, under a flag,
/// or with release notes bundled. Search lists only what is there.
pub(super) fn row_shown(id: &str, cx: &App) -> bool {
    let signed_in = crate::account::state(cx).status != AuthStatus::LoggedOut;
    match id {
        "set-account-confirm" => address_unconfirmed(&crate::account::state(cx)),
        "set-account-signedout" => !signed_in,
        "set-account-username-change"
        | "set-account-methods"
        | "set-account-devices"
        | "set-account-leaderboard"
        | "set-totp"
        | "set-account-logout"
        | "set-account-delete" => signed_in,
        "set-keep-terminals" => super::terminal::keeps_terminals(cx),
        "set-end-terminals" => crate::holders::of(cx).is_some(),
        "set-whats-new" => !trunkr_core::onboarding::CHANGELOG.is_empty(),
        "set-notices" => notices_file().is_some(),
        "set-account-premium" => crate::account::state(cx).premium.is_some(),
        "set-motion-speed" => trunkr_ui::motion::moving(cx),
        "set-cat" => Flags::this_build().title_bar_cat,
        "set-keys-reset" => super::keys::has_own_chords(cx),
        "set-library" => Flags::this_build().mcp_library,
        "set-pf-restore" => Flags::this_build().port_forwards,
        id if id.starts_with("set-sync-") => settings_sync::row_shown(id, cx),
        _ => agents::row_shown(id, cx),
    }
}

/// A search result (#581): the page (none: the Library, which is no page of Settings), the row
/// (none for the page itself), its label and where it sits.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Hit {
    pub(super) cat: Option<Cat>,
    pub(super) row: Option<&'static str>,
    pub(super) label: SharedString,
    pub(super) place: String,
}

fn page(cat: Cat) -> Hit {
    Hit { cat: Some(cat), row: None, label: cat.label().into(), place: cat.description().into() }
}

/// What `query` finds among the pages listed now: pages by their name, then rows by label, line and
/// ⓘ, then shortcuts by name and agent tools by either name and what they do. Last the pages that
/// only say it under their name: the setting itself is what was looked for.
pub(super) fn hits(query: &str, cx: &App) -> Vec<Hit> {
    let cats = SettingsPanel::cats(cx);
    let listed = |page: &str| cats.iter().copied().find(|c| c.label() == page);
    let (named, others): (Vec<Cat>, Vec<Cat>) =
        cats.iter().partition(|cat| index::matches(query, &[cat.label()]));
    let mut hits: Vec<Hit> = named.into_iter().map(page).collect();
    for r in index::search(query) {
        if !row_shown(r.id, cx) {
            continue;
        }
        let cat = listed(r.page);
        if cat.is_none() && r.page != index::LIBRARY {
            continue;
        }
        let place = match r.section {
            // The page's own name again would say nothing.
            _ if cat.is_none() => "MCP servers, skills, plugins".to_owned(),
            "" => r.page.to_owned(),
            section => format!("{} \u{b7} {section}", r.page),
        };
        hits.push(Hit { cat, row: Some(r.id), label: r.label.into(), place });
    }
    // The themes by their names, the user's files too, then by their colours: "purple".
    let (rows, _) = theme_rows(cx);
    let themes = units(&rows, cx);
    let named = |unit: &&Unit| {
        let sides = rows[unit.rows.clone()].iter().map(|(name, _)| name.as_ref());
        let names: Vec<&str> = sides.chain([unit.title.as_ref()]).collect();
        index::matches(query, &names)
    };
    let coloured = |unit: &&Unit| !named(unit) && index::matches(query, &[unit.words]);
    let found = themes.iter().filter(named).chain(themes.iter().filter(coloured));
    hits.extend(found.map(|unit| Hit {
        cat: Some(Cat::Appearance),
        row: Some(THEME_ROW),
        label: unit.title.clone(),
        place: THEME_PLACE.into(),
    }));
    if cats.contains(&Cat::Keys) {
        let keys = actions_for(MAC, crate::global_key::SUPPORTED)
            .filter(|d| index::matches(query, &[d.name]));
        hits.extend(keys.map(|d| Hit {
            cat: Some(Cat::Keys),
            row: Some(d.id),
            label: d.name.into(),
            place: format!(
                "Keyboard \u{b7} {}",
                if d.group == Group::App { "App" } else { "Panes" }
            ),
        }));
        let keys = chat_keys(MAC).into_iter().filter(|key| index::matches(query, &[key.name]));
        hits.extend(keys.map(|key| Hit {
            cat: Some(Cat::Keys),
            row: Some(key.name),
            label: key.name.into(),
            place: "Keyboard \u{b7} Chat".into(),
        }));
    }
    if cats.contains(&Cat::Tools) {
        let found = |(tool, name, line): &&tools::Tool| {
            tools::tool_listed(tool) && index::matches(query, &[name, line, tool])
        };
        hits.extend(tools::tools().filter(found).map(|&(tool, name, _)| Hit {
            cat: Some(Cat::Tools),
            row: Some(tool),
            label: name.into(),
            place: "Agent tools".into(),
        }));
    }
    let says =
        |cat: &Cat| index::matches(query, &[cat.description(), index::page_words(cat.label())]);
    hits.extend(others.into_iter().filter(says).map(page));
    hits
}

/// The row the themes are in, and what stands under a theme's name where a search found it.
const THEME_ROW: &str = "set-theme";
const THEME_PLACE: &str = "Appearance \u{b7} Themes";

/// How many of Settings' own finds Ctrl+K lists.
const IN_PICKER: usize = 8;

/// What Ctrl+K finds in Settings for `query`: as Settings' own search, but for the Library and the
/// shortcuts, which are actions there. The word itself finds the pages, and beside another one
/// nothing more.
pub(crate) fn found_settings(query: &str, cx: &App) -> Vec<Entry> {
    let is_word = |word: &str| word.len() >= 4 && "settings".starts_with(&word.to_lowercase());
    let (word, rest): (Vec<&str>, Vec<&str>) =
        query.split_whitespace().partition(|word| is_word(word));
    let query = &rest.join(" ");
    let hits = match rest.is_empty() && !word.is_empty() {
        true => SettingsPanel::cats(cx).into_iter().map(page).collect(),
        false => hits(query, cx),
    };
    let shortcut = |hit: &Hit| hit.row.is_some_and(|id| KeyAction::from_id(id).is_some());
    let found = hits.into_iter().filter(|hit| !shortcut(hit)).filter_map(|hit| {
        let page = hit.cat?.label();
        let row = hit.row.unwrap_or_default();
        // One row holds all the themes.
        let theme = (hit.place == THEME_PLACE).then(|| format!("/{}", hit.label));
        let key = format!("setting:{page}/{row}{}", theme.unwrap_or_default());
        // They stand under the heading "Settings": a page has no more to say.
        let detail = hit.row.map(|_| hit.place).unwrap_or_default();
        let target = Target::Setting { page, row: hit.row };
        Some(Entry { key, label: hit.label.to_string(), detail, target })
    });
    let (named, said): (Vec<_>, Vec<_>) =
        found.partition(|entry| rest.is_empty() || index::matches(query, &[&entry.label]));
    named.into_iter().chain(said).take(IN_PICKER).collect()
}

impl Workspace {
    /// What Ctrl+K found in Settings, as a click on it in Settings' own search shows it.
    pub(in crate::workspace) fn show_setting(
        &mut self,
        action: &ShowSetting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cat) = SettingsPanel::cats(cx).into_iter().find(|c| c.label() == action.page)
        else {
            return;
        };
        self.open_settings_on(cat, window, cx);
        let label = action.name.clone().into();
        let hit = Hit { cat: Some(cat), row: action.row, label, place: action.place.clone() };
        if let Some((panel, _)) = &self.open.settings {
            panel.update(cx, |panel, cx| panel.go(hit, cx));
        }
    }
}

impl SettingsPanel {
    /// A search result picked (#581): the search empties, its page shows, and once drawn its
    /// row scrolls into view and lights up for a moment.
    pub(super) fn go(&mut self, hit: Hit, cx: &mut Context<Self>) {
        self.search.update(cx, |f, cx| f.set_text("", cx));
        let Some(cat) = hit.cat else { return self.leave(SettingsEvent::Library, cx) };
        // What is folded away is unfolded with it: a sign-in method, a synced area.
        let area = hit.row.is_some_and(|id| {
            index::ROWS.iter().any(|r| r.id == id && r.section == index::SYNC_AREAS_IN)
        });
        self.sync_open |= area;
        // A theme that was looked for can be one of many.
        let theme = hit.row == Some(THEME_ROW) && hit.place == THEME_PLACE;
        let theme = theme.then(|| self.found_theme(&hit.label, cx)).flatten();
        self.show_at(cat, theme.or(hit.row), cx);
    }

    /// The hit Enter goes to: the first, or the one the arrows went to.
    pub(super) fn marked_hit(&self, cx: &App) -> Option<Hit> {
        let mut found = hits(&self.search.read(cx).text(cx), cx);
        (self.hit < found.len()).then(|| found.swap_remove(self.hit))
    }

    /// The arrows in the search move the mark among what it found.
    pub(super) fn mark_hit(&mut self, down: bool, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text(cx);
        if query.trim().is_empty() {
            return;
        }
        cx.stop_propagation();
        let last = hits(&query, cx).len().saturating_sub(1);
        self.hit = if down { (self.hit + 1).min(last) } else { self.hit.saturating_sub(1) };
        // The search stands before them.
        self.nav_scroll.scroll_to_item(self.hit + 1);
        cx.notify();
    }

    /// Something is searched for, and nothing here is called so.
    pub(super) fn finds_nothing(&self, cx: &App) -> bool {
        let query = self.search.read(cx).text(cx);
        !query.trim().is_empty() && hits(&query, cx).is_empty()
    }

    /// Row `id` was drawn on the page now shown: into view, with what it belongs to above it, lit for a
    /// moment. A section's heading (`sec-…`) goes to the page's top, unlit.
    pub(super) fn reveal_row(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = cx.global::<Spots>().at.borrow().get(id).copied() else { return };
        let view = self.scroll.bounds();
        let offset = self.scroll.offset();
        if id.starts_with("sec-") {
            let y = offset.y - (row.top() - view.top());
            self.scroll.set_offset(point(offset.x, y.min(px(0.0))));
            return cx.notify();
        }
        if row.top() < view.top() || row.bottom() > view.bottom() {
            let y = offset.y - (row.top() - view.top()) + view.size.height * 0.4;
            self.scroll.set_offset(point(offset.x, y.min(px(0.0))));
        }
        cx.global::<Spots>().lit.set(Some(id));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1600)).await;
            let _ = this.update(cx, |_, cx| {
                let spots = cx.global::<Spots>();
                if spots.lit.get() == Some(id) {
                    spots.lit.set(None);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What the search finds, in the nav: each result's label over its page and section; a
    /// click goes there.
    pub(super) fn render_hits(
        &self,
        query: &str,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let found = hits(query, cx);
        if found.is_empty() {
            let none = div()
                .p(px(tokens::SPACE_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child("No results");
            return vec![none.into_any_element()];
        }
        found
            .into_iter()
            .enumerate()
            .map(|(i, hit)| {
                let (label, place) = (hit.label.clone(), hit.place.clone());
                let marked = i == self.hit;
                let item = div()
                    .id(("set-hit", i))
                    .debug_selector(move || format!("set-hit-{i}"))
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(2.0))
                    .p(px(tokens::SPACE_SM))
                    .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                    // Marked as the page that is open is.
                    .when(marked, |d| d.bg(hsla(t.bg_active)))
                    .child(
                        trunkr_ui::cut_text(("set-hit-name", i), label)
                            .text_size(px(tokens::UI_FONT_MD))
                            .text_color(hsla(t.text)),
                    )
                    .child(
                        trunkr_ui::cut_text(("set-hit-place", i), place)
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_dim)),
                    );
                let look = match marked {
                    true => HoverLook::default(),
                    false => HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text),
                };
                let go = cx.listener(move |this, _, _, cx| this.go(hit.clone(), cx));
                hovering(("set-hit-look", i), item, look)
                    .on_press(tokens::RADIUS_SM, go)
                    .into_any_element()
            })
            .collect()
    }
}
