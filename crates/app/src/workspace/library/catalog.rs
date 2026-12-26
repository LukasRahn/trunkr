//! The lists to pick from: the servers, the skills and the plugins, each entry on a card that says
//! what it does, where it is from and what a click on it needs, under the search and the
//! categories. Under the servers' own list a search shows what the MCP Registry has (#637).

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Focusable, FontWeight, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_core::browser_pane::is_local_url;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::library_items::{Item, Kind, github_page, rank};
use trunkr_core::mcp_library::{Entry, EntryRun};
use trunkr_core::mcp_registry;
use trunkr_ui::{
    Button, ButtonVariant, MenuFamily, MenuItem, Size, Tip, cut_text, hovering, hsla, info_tip,
    open_dropdown,
};

use super::marked::{card_tag, drawn, look};
use super::{
    LibraryPage, Mine, Part, SHOWN, dim, faint, heading, installed_of, lacking, lacks_line,
    page_link, quiet_icon, server_of, shown_page, tagged, tile,
};
use crate::icons;
use crate::library_items::{self as lib, Lists};
use crate::mcp_library::{self as app, McpCatalog, McpTests};

/// Between two cards, and the least width of one.
const GAP: f32 = tokens::SPACE_MD;
const CARD_MIN: f32 = 290.0;
const CARD_PAD: f32 = 14.0;
const TILE: f32 = 36.0;

const SERVERS: &str = "They speak MCP, the Model Context Protocol. The list ships with Trunkr, each \
                       package at one version, and an install shows what it runs first. A search \
                       also asks the MCP Registry with what you type. On this device only, never \
                       synced.";
const SKILLS: &str = "Skills from their publishers' repositories on GitHub, each at the commit the \
                      list names. The list ships with Trunkr, and every file is checked against it.";
const PLUGINS: &str = "The plugins of the official Claude Code marketplace, each at the commit the \
                       list names. The list ships with Trunkr, and every file is checked against it.";
const REGISTRY: &str = "The official list of MCP servers, which anyone publishes to: far more than \
                        Trunkr's own list, and not reviewed by Trunkr. A search asks \
                        registry.modelcontextprotocol.io with what you typed.";

/// An entry of a list, to install.
#[derive(Clone)]
pub(super) enum Offer {
    Server(Entry),
    Item(Item),
}

/// The same, still in its list.
#[derive(Clone, Copy)]
pub(super) enum Listed<'a> {
    Server(&'a Entry),
    Item(&'a Item),
}

impl Listed<'_> {
    fn name(&self) -> &str {
        match self {
            Listed::Server(entry) => &entry.name,
            Listed::Item(item) => &item.name,
        }
    }

    pub(super) fn category(&self) -> &str {
        match self {
            Listed::Server(entry) => &entry.category,
            Listed::Item(item) => &item.category,
        }
    }

    fn matches(&self, query: &str) -> bool {
        match self {
            Listed::Server(entry) => entry.matches(query),
            Listed::Item(item) => item.matches(query),
        }
    }

    fn offer(&self) -> Offer {
        match *self {
            Listed::Server(entry) => Offer::Server(entry.clone()),
            Listed::Item(item) => Offer::Item(item.clone()),
        }
    }
}

impl Offer {
    /// `server-github`, `skill-anthropics-pdf`: what its card goes by.
    pub(super) fn key(&self) -> String {
        match self {
            Offer::Server(entry) => format!("server-{}", entry.id),
            Offer::Item(item) => format!("{}-{}", item.kind.word(), item.id),
        }
    }

    /// The entry installed from it.
    pub(super) fn mine(&self, cx: &App) -> Option<Mine> {
        match self {
            Offer::Server(entry) => {
                let servers = app::servers(cx);
                let mine = servers.into_iter().find(|s| s.catalog.as_ref() == Some(&entry.id))?;
                Some(Mine::Server(mine.id))
            }
            Offer::Item(item) => {
                let mine = lib::installed(cx, item.kind).into_iter().find(|i| i.id == item.id)?;
                Some(Mine::Item(mine.kind, mine.id))
            }
        }
    }

    /// One of the MCP Registry's, which nobody here has looked at.
    fn unreviewed(&self) -> bool {
        matches!(self, Offer::Server(entry) if entry.category == mcp_registry::CATEGORY)
    }

    /// What it needs, before anybody clicks: only a server says so.
    fn needs(&self) -> Option<String> {
        let Offer::Server(entry) = self else { return None };
        let place = whereabouts(match &entry.run {
            EntryRun::Url(url) => Some(url),
            EntryRun::Program { .. } => None,
        });
        let key = entry.inputs.iter().any(|input| input.secret && input.required);
        Some(if key { format!("{place} \u{b7} needs a key") } else { place.to_owned() })
    }

    /// Whom it is from, and the page that says more.
    fn from(&self) -> (String, Option<String>) {
        match self {
            Offer::Server(entry) if entry.category == mcp_registry::CATEGORY => {
                let publisher = entry.publisher.as_deref().unwrap_or("unnamed publisher");
                (publisher.to_owned(), entry.homepage.clone())
            }
            Offer::Server(entry) => {
                let page = entry.homepage.clone();
                (page.as_deref().map(shown_page).unwrap_or_default(), page)
            }
            Offer::Item(item) => {
                (item.repo.clone(), github_page(&item.repo, &item.sha, &item.path))
            }
        }
    }
}

/// Where an MCP server is: at `url`, or a program of this computer.
pub(super) fn whereabouts(url: Option<&str>) -> &'static str {
    match url {
        None => concat!("Runs on ", trunkr_core::here!()),
        Some(url) if is_local_url(url) => concat!("An address on ", trunkr_core::here!()),
        Some(_) => "On the internet",
    }
}

/// A category as it reads: the marketplace writes its own in lowercase ("security").
pub(super) fn caption(category: &str) -> String {
    let mut chars = category.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The categories of `list` in its order, the one for the rest last.
fn categories(list: &[Listed]) -> Vec<String> {
    let mut categories: Vec<String> = Vec::new();
    for entry in list {
        if !categories.iter().any(|c| c == entry.category()) {
            categories.push(entry.category().to_owned());
        }
    }
    categories.sort_by_key(|c| c.eq_ignore_ascii_case("other"));
    categories
}

/// The category menu's first row: the skills are sorted by who made them.
pub(super) fn everything(part: Part) -> &'static str {
    if part == Part::Skills { "All publishers" } else { "All categories" }
}

/// How many cards stand side by side in a page `width` wide.
pub(super) fn columns(width: f32) -> u16 {
    ((width + GAP) / (CARD_MIN + GAP)).floor().clamp(1.0, 3.0) as u16
}

impl LibraryPage {
    /// All of a part's list, in its order.
    fn all_of<'a>(part: Part, cx: &'a App) -> Vec<Listed<'a>> {
        let items = |kind| {
            let lists = cx.try_global::<Lists>();
            lists.map_or(&[][..], |lists| &lists.of(kind).items).iter().map(Listed::Item)
        };
        match part {
            Part::Installed => Vec::new(),
            Part::Servers => {
                let state = cx.try_global::<McpCatalog>();
                let entries = state.map_or(&[][..], |state| &state.catalog.entries);
                entries.iter().map(Listed::Server).collect()
            }
            Part::Skills => items(Kind::Skill).collect(),
            Part::Plugins => items(Kind::Plugin).collect(),
        }
    }

    /// The entries of `part`'s list that show: the ones the search finds, those whose name begins
    /// with it first; without one, the chosen category's.
    pub(super) fn matching<'a>(&self, part: Part, cx: &'a App) -> Vec<Listed<'a>> {
        let query = self.query(cx);
        let mut list = Self::all_of(part, cx);
        if query.is_empty() {
            let of = self.category.as_deref().filter(|_| part == self.part);
            list.retain(|e| of.is_none_or(|category| e.category() == category));
            // Each category in one piece, as the list has them, what fits none last.
            let categories = categories(&list);
            list.sort_by_key(|e| categories.iter().position(|c| c == e.category()));
        } else {
            list.retain(|e| e.matches(&query));
            list.sort_by_key(|e| rank(&query, e.name()));
        }
        list
    }

    /// The first `most` entries to install that show on this part.
    pub(super) fn offers(&self, most: usize, cx: &App) -> Vec<Offer> {
        if self.part != Part::Installed {
            let listed = self.matching(self.part, cx).into_iter().take(most);
            return listed.map(|e| e.offer()).collect();
        }
        // From all three lists, the best by name first.
        let query = self.query(cx);
        let parts = [Part::Servers, Part::Skills, Part::Plugins];
        let mut all: Vec<Listed> =
            parts.into_iter().flat_map(|part| self.matching(part, cx)).collect();
        all.sort_by_key(|e| rank(&query, e.name()));
        let new = all.into_iter().map(|e| e.offer()).filter(|offer| offer.mine(cx).is_none());
        new.take(most).collect()
    }

    /// What of the part's list shows, under its categories, or, found by a search, the best first.
    pub(super) fn groups(&self, cx: &App) -> Vec<(Option<String>, Vec<Offer>)> {
        let searching = !self.query(cx).is_empty();
        let mut groups: Vec<(Option<String>, Vec<Offer>)> = Vec::new();
        for entry in self.matching(self.part, cx).iter().take(self.limit) {
            let of = (!searching).then(|| entry.category().to_owned());
            match groups.last_mut() {
                Some((last, offers)) if *last == of => offers.push(entry.offer()),
                _ => groups.push((of, vec![entry.offer()])),
            }
        }
        groups
    }

    /// What the MCP Registry has for the search, without what the list has already.
    pub(super) fn registry_offers(&self, cx: &App) -> Vec<Offer> {
        let listed = Self::all_of(Part::Servers, cx);
        let has = |id: &str| listed.iter().any(|e| matches!(e, Listed::Server(s) if s.id == id));
        let theirs = self.registry.found.iter().filter(|e| !has(&e.id));
        theirs.cloned().map(Offer::Server).collect()
    }

    /// A click on an entry's card: its details once it is installed, else its install dialog.
    pub(super) fn take(&mut self, offer: &Offer, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mine) = offer.mine(cx) {
            return self.open(mine, cx);
        }
        match offer.clone() {
            Offer::Server(entry) => self.ask_server(entry, window, cx),
            Offer::Item(item) => {
                let lists = cx.global::<Lists>();
                if lists.install_of(item.kind, &item.id) != Some(&None) {
                    self.ask_item(item, window, cx);
                }
            }
        }
    }

    pub(super) fn category_menu(&self, window: &mut Window, cx: &mut Context<Self>) {
        let categories = categories(&Self::all_of(self.part, cx));
        let row = |category: Option<String>| {
            let label = category.as_deref().map_or(everything(self.part).to_owned(), caption);
            let current = category == self.category;
            let page = cx.weak_entity();
            let pick = move |_: &mut Window, cx: &mut App| {
                let _ = page.update(cx, |page, cx| {
                    (page.category, page.limit) = (category.clone(), SHOWN);
                    page.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                });
            };
            MenuItem::item(label, pick).current(current)
        };
        let rows = std::iter::once(None).chain(categories.into_iter().map(Some)).map(row);
        let rows: Vec<MenuItem> = rows.collect();
        open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), rows);
    }

    /// The list of the part that shows, `width` wide.
    pub(super) fn render_catalog(
        &self,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let searching = !self.query(cx).is_empty();
        let total = self.matching(self.part, cx).len();
        let (one, none, about, tip) = match self.part {
            Part::Skills => (
                "skill",
                "No skill matches",
                "A skill teaches Claude Code to do one kind of work well: a PDF, a web page, a review.",
                SKILLS,
            ),
            Part::Plugins => (
                "plugin",
                "No plugin matches",
                "A plugin gives Claude Code several things at once: commands, skills, MCP servers.",
                PLUGINS,
            ),
            Part::Installed | Part::Servers => (
                "server",
                // The registry's stand under this.
                "None in Trunkr's own list",
                "An MCP server connects your agents to an app or to data: GitHub, a browser, a database.",
                SERVERS,
            ),
        };
        let about = (!searching).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_dim))
                .child(cut_text("library-part-about", about))
                .child(info_tip("library-part-tip", tip))
        });
        let groups: Vec<Div> = self
            .groups(cx)
            .into_iter()
            .map(|(category, offers)| {
                let title = category.map(|category| match self.part {
                    Part::Skills => format!("From {}", caption(&category)),
                    _ => caption(&category),
                });
                let title = title.map(|title| heading(title, t));
                div().children(title).child(self.cards(offers, width, t, cx))
            })
            .collect();
        let none = (total == 0).then(|| {
            let tag = format!("library-none-{one}");
            faint(none, t).debug_selector(move || tag.clone())
        });
        let more = total.saturating_sub(self.limit);
        let more = (more > 0).then(|| {
            let button = Button::new("library-more", format!("Show {} more", more.min(SHOWN)))
                .size(Size::Compact)
                .on_press(cx.listener(|page, _, _, cx| {
                    page.limit += SHOWN;
                    cx.notify();
                }));
            div()
                .pt(px(tokens::SPACE_LG))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(tokens::SPACE_MD))
                .child(tagged("library-more", button))
                .child(faint(format!("{} of {total}", self.limit), t))
        });
        div()
            .children(about)
            .when(searching, |d| d.pt(px(tokens::SPACE_XS)))
            .children(groups)
            .children(none)
            .children(more)
            .children(self.render_registry(width, t, cx))
    }

    /// What the MCP Registry has for the search (#637), under the list's own and folded away until
    /// the user asks for it. Its entries are their publishers': each card says so, and the install
    /// dialog again.
    fn render_registry(&self, width: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        mcp_registry::search_url(&self.query(cx)).filter(|_| self.part == Part::Servers)?;
        let offers = self.registry_offers(cx);
        let state = match (self.registry.asking, self.registry.failed, offers.is_empty()) {
            (true, ..) => Some(("asking", "Searching the MCP Registry\u{2026}")),
            (false, true, _) => Some(("failed", "The MCP Registry did not answer")),
            (false, false, true) => Some(("none", "Nothing in the MCP Registry")),
            (false, false, false) => None,
        };
        let page = div().debug_selector(|| "library-registry".into());
        let line = || div().flex().items_center().gap(px(6.0)).pt(px(tokens::SPACE_LG));
        let tip = info_tip("library-registry-tip", REGISTRY);
        if let Some((tag, text)) = state {
            let text = faint(text, t).debug_selector(move || format!("library-registry-{tag}"));
            return Some(page.child(line().child(text)));
        }
        if self.registry_open {
            let title = heading("From the MCP Registry \u{b7} not reviewed", t).child(tip);
            return Some(page.child(title).child(self.cards(offers, width, t, cx)));
        }
        let label = format!("Show {} from the MCP Registry", offers.len());
        let show = Button::new("library-registry-open", label)
            .size(Size::Compact)
            .variant(ButtonVariant::Text)
            .fold(false)
            .on_press(cx.listener(|page, _, window, cx| {
                page.registry_open = true;
                // The button goes, and the keyboard is not to go with it.
                window.focus(&page.search.focus_handle(cx), cx);
                cx.notify();
            }));
        let show = tagged("library-registry-open", show).ml(px(-8.0));
        Some(page.child(line().child(show).child(tip)))
    }

    /// `offers` as cards, as many side by side as `width` holds.
    pub(super) fn cards(
        &self,
        offers: Vec<Offer>,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let columns = columns(width);
        let room = (width - GAP * f32::from(columns - 1)) / f32::from(columns) - 2.0 * CARD_PAD;
        let cards: Vec<AnyElement> =
            offers.into_iter().map(|offer| self.card(offer, room, t, cx)).collect();
        div().grid().grid_cols(columns).gap(px(GAP)).children(cards)
    }

    /// What the card of an installed one says of how it does, in the words of its row under
    /// Installed, and whether that is bad: where it does not work, and of a server that was tested
    /// in this run.
    pub(super) fn how_it_does(&self, mine: Option<&Mine>, cx: &App) -> Option<(String, bool)> {
        let (says, state) = match mine? {
            Mine::Server(id) => {
                let state = self.state_of(&server_of(id, cx)?, cx);
                let tests = cx.try_global::<McpTests>();
                (state.bad || tests.is_some_and(|tests| tests.of(id).is_some()), state)
            }
            // Not a failed update: what it had still works.
            Mine::Item(kind, id) => (
                self.health.gone.contains(&(*kind, id.clone())),
                self.state_of_item(&installed_of(*kind, id, cx)?, cx),
            ),
        };
        says.then_some((state.line, state.bad))
    }

    /// An entry's card: its name and whom it is from, Install or how that goes, and what it does
    /// in two lines (`room` wide), all of it on hover.
    fn card(&self, offer: Offer, room: f32, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let key = offer.key();
        let mine = offer.mine(cx);
        let (installed, unreviewed) = (mine.is_some(), offer.unreviewed());
        let (name, about, whole) = match &offer {
            Offer::Server(entry) => {
                (entry.name.clone(), entry.description.clone(), entry.description.clone())
            }
            Offer::Item(item) => (item.name.clone(), item.about(), item.description.clone()),
        };
        let install = match &offer {
            Offer::Server(_) => None,
            Offer::Item(item) => cx
                .try_global::<Lists>()
                .and_then(|lists| lists.install_of(item.kind, &item.id).cloned()),
        };
        let does = self.how_it_does(mine.as_ref(), cx);
        let broken = does.as_ref().is_some_and(|(_, bad)| *bad);
        let action = match &install {
            Some(None) => Button::new(SharedString::from(format!("lib-busy-{key}")), "Installing")
                .size(Size::Compact)
                .busy(true)
                .into_any_element(),
            _ if broken => div()
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.warning))
                .child("Not working")
                .into_any_element(),
            _ if installed => div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_XS))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_dim))
                .child(quiet_icon(icons::CHECK, 12.0, t))
                .child("Installed")
                .into_any_element(),
            _ => {
                let taken = offer.clone();
                let (label, variant) = match unreviewed {
                    true => ("Look\u{2026}", ButtonVariant::Ghost),
                    false => ("Install", ButtonVariant::Standard),
                };
                Button::new(SharedString::from(format!("lib-install-{key}")), label)
                    .size(Size::Compact)
                    .variant(variant)
                    .on_press(cx.listener(move |page, _, window, cx| {
                        cx.stop_propagation();
                        page.take(&taken, window, cx);
                    }))
                    .into_any_element()
            }
        };
        let action = tagged(format!("lib-install-{key}"), action);
        let (from, page) = offer.from();
        let small = || {
            let line = div().flex().min_w(px(0.0)).text_size(px(tokens::UI_FONT_XS));
            line.text_color(hsla(t.text_faint))
        };
        let from = page_link(format!("lib-from-{key}"), from, page, t);
        // Whose an unreviewed one is has a line of its own under the rest, so that it shows whole.
        let (from, whose) = match unreviewed {
            false => (from, None),
            true => {
                let needs = SharedString::from(format!("lib-needs-{key}"));
                let needs = cut_text(needs, offer.needs().unwrap_or_default()).into_any_element();
                (needs, Some(from))
            }
        };
        let from = small().child(from);
        let title = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .child(
                cut_text(SharedString::from(format!("lib-name-{key}")), name.clone())
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(from);
        // Why its last install failed; else what it lacks here, or needs.
        let missing = cx.try_global::<McpCatalog>().map(|state| state.missing.clone());
        let lacks = match &offer {
            Offer::Server(entry) => lacking(entry.needs(), &missing.unwrap_or_default()),
            Offer::Item(_) => None,
        };
        let lacks = lacks.filter(|_| !installed).map(lacks_line);
        let warning = install.flatten().or(lacks).map(|why| (why, true));
        let needs = offer.needs().filter(|_| !unreviewed).map(|needs| (needs, false));
        let note = does.or(warning).or(needs);
        let note = note.map(|(text, bad)| {
            cut_text(SharedString::from(format!("lib-note-{key}")), text)
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(if bad { t.warning } else { t.text_faint }))
        });
        let whose = whose.map(|whose| {
            let not = div().flex_none().text_color(hsla(t.warning)).child("Not reviewed");
            small().gap(px(4.0)).child(not).child("\u{b7}").child(whose)
        });
        // Two lines hold about this many letters: with more, the tooltip has all of them.
        let cut = about != whole || about.chars().count() as f32 * 6.0 > 2.0 * room;
        let about = dim(about, t).line_clamp(2).text_ellipsis();
        let about = match cut {
            true => Tip::new(SharedString::from(format!("lib-about-{key}")), whole, about)
                .into_any_element(),
            false => about.into_any_element(),
        };
        let (tag, clicked) = (card_tag(&offer), offer);
        let lit = self.is_lit(&tag);
        let card = div()
            .id(SharedString::from(tag.clone()))
            .debug_selector({
                let tag = tag.clone();
                move || tag.clone()
            })
            .relative()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(CARD_PAD))
            .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
            .cursor_pointer()
            .on_click(cx.listener(move |page, _: &ClickEvent, window, cx| {
                page.take(&clicked, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM + 2.0))
                    .child(tile(&name, TILE, t))
                    .child(title)
                    .child(action),
            )
            .child(div().flex_1().child(about))
            .children(note)
            .children(whose)
            .children(self.show_mark(&tag, cx));
        let card = drawn(card, lit, t);
        hovering(SharedString::from(tag), card, look(lit, t).2).into_any_element()
    }
}
