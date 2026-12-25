//! Settings' search: what a query finds, in the nav, and the way to the row it found.

use std::time::Duration;

use gpui::{AnyElement, App, ClickEvent, Context, Window, div, point, prelude::*, px};
use trunkr_account::AuthStatus;
use trunkr_account::copy::address_unconfirmed;
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::keybindings::{Group, actions_for};
use trunkr_core::settings_index as index;
use trunkr_ui::{HoverLook, hovering, hsla};

use super::help::notices_file;
use super::keys::MAC;
use super::rows::Spots;
use super::{Cat, SettingsEvent, SettingsPanel, agents};
use crate::workspace::settings_sync;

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
        "set-keep-terminals" | "set-end-terminals" => crate::holders::of(cx).is_some(),
        "set-whats-new" => !trunkr_core::onboarding::CHANGELOG.is_empty(),
        "set-notices" => notices_file().is_some(),
        "set-account-premium" => crate::account::state(cx).premium.is_some(),
        "set-cat" | "set-cat-sound" => Flags::this_build().title_bar_cat,
        "set-library" => Flags::this_build().mcp_library,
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
    pub(super) label: &'static str,
    pub(super) place: String,
}

/// What `query` finds among the pages listed now: pages by name and line, then rows by label,
/// line and ⓘ, then shortcuts by name.
pub(super) fn hits(query: &str, cx: &App) -> Vec<Hit> {
    let cats = SettingsPanel::cats(cx);
    let listed = |page: &str| cats.iter().copied().find(|c| c.label() == page);
    let mut hits: Vec<Hit> = cats
        .iter()
        .filter(|c| index::matches(query, &[c.label(), c.description()]))
        .map(|&cat| Hit {
            cat: Some(cat),
            row: None,
            label: cat.label(),
            place: cat.group().into(),
        })
        .collect();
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
            _ if cat.is_none() => "Servers, skills, plugins".to_owned(),
            "" => r.page.to_owned(),
            section => format!("{} \u{b7} {section}", r.page),
        };
        hits.push(Hit { cat, row: Some(r.id), label: r.label, place });
    }
    if cats.contains(&Cat::Keys) {
        let keys = actions_for(MAC, crate::global_key::SUPPORTED)
            .filter(|d| index::matches(query, &[d.name]));
        hits.extend(keys.map(|d| Hit {
            cat: Some(Cat::Keys),
            row: Some(d.id),
            label: d.name,
            place: format!(
                "Keyboard \u{b7} {}",
                if d.group == Group::App { "App" } else { "Panes" }
            ),
        }));
    }
    hits
}

impl SettingsPanel {
    /// A search result picked (#581): the search empties, its page shows, and once drawn its
    /// row scrolls into view and lights up for a moment.
    pub(super) fn go(&mut self, hit: Hit, cx: &mut Context<Self>) {
        self.search.update(cx, |f, cx| f.set_text("", cx));
        let Some(cat) = hit.cat else { return self.leave(SettingsEvent::Library, cx) };
        self.show_cat(cat, cx);
        self.reveal = hit.row;
    }

    /// Row `id` was drawn on the page now shown: into view, with what it belongs to above it, lit
    /// for a moment.
    pub(super) fn reveal_row(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = cx.global::<Spots>().at.borrow().get(id).copied() else { return };
        let view = self.scroll.bounds();
        let offset = self.scroll.offset();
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
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child("No results");
            return vec![none.into_any_element()];
        }
        found
            .into_iter()
            .enumerate()
            .map(|(i, hit)| {
                let (label, place) = (hit.label, hit.place.clone());
                let item = div()
                    .id(("set-hit", i))
                    .debug_selector(move || format!("set-hit-{i}"))
                    .flex()
                    .flex_col()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(trunkr_ui::rpx(6.0))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.go(hit.clone(), cx)),
                    )
                    .child(div().text_size(px(tokens::UI_FONT_SM)).child(label))
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint))
                            .child(place),
                    );
                let look = HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text);
                hovering(("set-hit-look", i), item, look).into_any_element()
            })
            .collect()
    }
}
