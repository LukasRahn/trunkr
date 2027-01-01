//! Browser panes in the workspace: a leaf that carries `browser` shows a web page
//! ([`BrowserPane`]) instead of a terminal. It never gets a shell, in any build; where this build
//! cannot show the page, the pane says so in its place.
//!
//! A pane is made the first time its leaf is drawn and goes with its leaf, however that leaves (a
//! close, its tab closing). How many have their page loaded is counted here, across every tab: a
//! page that is shown is always there, and beyond [`MAX_LIVE_PAGES`] the one hidden longest goes
//! to sleep for it, until its pane is shown again.
//!
//! [`MAX_LIVE_PAGES`]: trunkr_core::browser_pane::MAX_LIVE_PAGES

use std::collections::{BTreeMap, HashMap};

use gpui::{
    App, Bounds, Context, Div, Entity, FocusHandle, Pixels, SharedString, Subscription, Window,
    WindowBackgroundAppearance, actions, div, prelude::*, px,
};
use serde_json::json;
use trunkr_core::browser_pane::{
    LeafState, LivePage, Store, is_browser_leaf, printed_ports, sleeps, stored_url,
};
use trunkr_core::flags::Flags;
use trunkr_core::folder_move::Moves;
use trunkr_core::layout::{self, Dir, PaneId};
use trunkr_core::page_downloads::State;
use trunkr_core::page_forward::OnServer;
use trunkr_core::projects::Place;
use trunkr_core::shell::PaneLaunch;

use super::{Boot, Message, Workspace};
use crate::browser_pane::{self, BrowserEvent, BrowserPane, Holes};
use crate::icons;
use crate::port_forward::page;

// The picker's "Browser pane" and the pane menu's "Browser beside": one beside the active pane.
actions!(workspace, [SplitBrowser]);

/// How many of a terminal's last lines are looked through for the address of a server.
const NAMED_IN: usize = 300;

/// The window's browser panes, and the holes their pages leave in its ground.
#[derive(Default)]
pub(super) struct Browsers {
    panes: HashMap<PaneId, Browser>,
    pub(super) holes: Holes,
    /// The window lets show what it does not paint: a page is up.
    pub(super) see_through: bool,
    /// The whole address an agent's `open_url` gave a pane not made yet: its leaf keeps none of
    /// its secrets ([`trunkr_core::browser_pane::stored_url`]).
    pub(super) first_url: HashMap<PaneId, String>,
    /// The panes opened by an agent's `open_url` and that agent's pane, the last one last; and
    /// whether the user clicked for one not made yet.
    pub(super) by_agent: BTreeMap<PaneId, (PaneId, bool)>,
    /// The browser panes a link of a terminal or a chat opened ([`super::link_ways`]).
    pub(super) links: HashMap<PaneId, super::link_ways::FromLink>,
    /// The pages with the whole tab, for want of room beside the pane each was opened from.
    pub(super) whole: HashMap<PaneId, PaneId>,
    /// The answers of pages in the prompts of terminals.
    pub(super) answers: HashMap<PaneId, super::page_says::Answer>,
    /// The stores the user has emptied, until they are: no page is made in one meanwhile.
    clearing: Vec<Store>,
}

struct Browser {
    view: Entity<BrowserPane>,
    /// Its slot, from 1, which no other pane has.
    slot: usize,
    /// The pane whose page, link or answer opened it in a tab of its own.
    opener: Option<PaneId>,
    _events: Subscription,
}

impl Workspace {
    /// Whether `pane` is a browser pane.
    pub(super) fn is_browser(&self, pane: PaneId) -> bool {
        self.tabs.leaf(pane).is_some_and(is_browser_leaf)
    }

    /// The sign of browser pane `pane`: the web's, or that of a page an agent wrote.
    pub(super) fn browser_glyph(&self, pane: PaneId) -> &'static [u8] {
        match self.tabs.leaf(pane).is_some_and(crate::browser_pane::looks_own) {
            true => icons::PAGES,
            false => icons::GLOBE,
        }
    }

    /// The ports the terminals on this computer name as a server's: a dev server says there where
    /// it listens. One in an SSH pane listens on its server.
    fn named_ports(&self, cx: &App) -> Vec<u16> {
        let here = self.panes.iter().filter(|(_, pane)| pane.launch.ssh.is_none());
        let mut here: Vec<_> = here.collect();
        // The newest pane's first.
        here.sort_by_key(|(id, _)| std::cmp::Reverse(**id));
        printed_ports(here.into_iter().map(|(_, pane)| pane.view.read(cx).tail_text(NAMED_IN)))
    }

    /// Whether `pane` gets no shell: a browser pane, or a block's (#940).
    pub(super) fn no_shell(&self, pane: PaneId) -> bool {
        self.is_browser(pane) || self.is_block(pane)
    }

    /// What takes the keys when browser pane `pane` becomes the active one: its own pick, else
    /// the workspace (a pane without a page takes none).
    pub(super) fn browser_focus(&self, pane: PaneId, cx: &App) -> FocusHandle {
        let pane = self.browsers.panes.get(&pane);
        let target = pane.and_then(|b| b.view.read(cx).focus_target(cx));
        target.unwrap_or_else(|| self.focus.clone())
    }

    /// What the page of browser pane `pane` is called: its title, which can be its address, else
    /// where it is.
    pub(super) fn page_name(&self, pane: PaneId, cx: &App) -> SharedString {
        let title = self.browsers.panes.get(&pane).and_then(|b| b.view.read(cx).title());
        title.unwrap_or_else(|| browser_pane::place_of(&self.page_address(pane, cx)))
    }

    /// The address of the page in browser pane `pane`, also while that has not been on screen since
    /// the start; empty without one.
    pub(super) fn page_address(&self, pane: PaneId, cx: &App) -> String {
        if let Some(page) = self.browsers.panes.get(&pane) {
            return page.view.read(cx).bar_url().to_owned();
        }
        let saved = self.leaf(pane).and_then(|leaf| LeafState::parse(leaf.get("browser")?));
        saved.map(|page| page.url).unwrap_or_default()
    }

    /// The program on a server that browser pane `pane` shows a page of.
    pub(super) fn page_server(&self, pane: PaneId, cx: &App) -> Option<OnServer> {
        let server = match self.browsers.panes.get(&pane) {
            Some(page) => page.view.read(cx).server().cloned(),
            None => LeafState::parse(self.leaf(pane)?.get("browser")?)?.server,
        };
        server.filter(|on| on.has(&self.page_address(pane, cx)))
    }

    /// Pane `pane` is as after a start: its page was not on screen yet.
    #[cfg(all(test, page))]
    pub(super) fn was_not_seen(&mut self, pane: PaneId) {
        self.browsers.panes.remove(&pane);
    }

    /// What its card shows under the header.
    pub(super) fn render_browser_body(&self, pane: PaneId) -> Div {
        let view = self.browsers.panes.get(&pane).map(|b| b.view.clone());
        div().flex_1().min_h(px(0.0)).relative().children(view)
    }

    /// Before the panes are drawn: a pane for each browser leaf drawn now, with its page and told
    /// whether anything of the app lies over it; every other page hides, and the pane of a leaf
    /// that left goes.
    pub(super) fn prepare_browsers(
        &mut self,
        drawn: &[PaneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browsers.holes.borrow_mut().clear();
        let tabs = &self.tabs;
        self.browsers.panes.retain(|id, _| tabs.leaf(*id).is_some_and(is_browser_leaf));
        self.browsers.by_agent.retain(|id, _| tabs.leaf(*id).is_some_and(is_browser_leaf));
        self.browsers.links.retain(|id, _| tabs.leaf(*id).is_some_and(is_browser_leaf));
        self.prune_pages(cx);
        let is_new = |ws: &Self, id| ws.is_browser(id) && !ws.browsers.panes.contains_key(&id);
        let new: Vec<PaneId> = drawn.iter().copied().filter(|id| is_new(self, *id)).collect();
        for &id in &new {
            self.make_browser(id, window, cx);
        }
        self.tell_page_homes(drawn, window, cx);
        let covered = self.browsers_covered(cx);
        let cards = self.cards_over(cx);
        let follow = crate::config::setting(cx, crate::browser_pane::FOLLOW_AGENT, true);
        for (id, b) in &self.browsers.panes {
            let shown = drawn.contains(id);
            let working = self.agent_working_beside(*id, cx);
            let agents = b.view.read(cx).wants_agents().then(|| self.pick_targets(*id, cx));
            let project = self.browser_project(*id, cx);
            b.view.update(cx, |pane, cx| {
                pane.set_project(project, window, cx);
                if let Some((agents, first)) = agents {
                    pane.set_agents(agents, first);
                }
                pane.set_covered(covered, cards.clone(), window, cx);
                pane.set_hidden(!shown);
                if follow {
                    pane.set_agent_working(working);
                } else {
                    pane.forget_agents();
                }
            });
        }
        // Once every other one is known to be hidden: one of those may have to go for it.
        for &id in drawn {
            self.wake_browser(id, window, cx);
        }
        // A new pane opens with its address bar taking the keys.
        if new.contains(&self.active) {
            let target = self.browser_view_of(self.active);
            if let Some(target) = target.and_then(|view| view.read(cx).focus_target(cx)) {
                window.focus(&target, cx);
            }
        }
        let see_through = self.browsers.panes.values().any(|b| b.view.read(cx).has_page());
        // Opaque is where a window starts: asked only once something else was.
        if std::mem::replace(&mut self.browsers.see_through, see_through) != see_through {
            window.set_background_appearance(if see_through {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            });
        }
    }

    /// The project of browser pane `pane`'s tab.
    fn browser_project(&self, pane: PaneId, cx: &App) -> Option<browser_pane::Project> {
        let place = self.place_of_pane(pane)?;
        Some(browser_pane::Project::of(place.project, cx))
    }

    /// How high the head of the page in pane `pane` is; `None`: no page.
    pub(super) fn page_head(&self, pane: PaneId, cx: &App) -> Option<f32> {
        self.browsers.panes.get(&pane).map(|b| b.view.read(cx).head_h())
    }

    /// The browser panes whose page is loaded.
    fn live_pages(&self, cx: &App) -> Vec<LivePage> {
        let page =
            |(id, b): (&PaneId, &Browser)| b.view.read(cx).live(*id, self.asks_for_page(*id));
        self.browsers.panes.iter().filter_map(page).collect()
    }

    /// Loads the page of browser pane `id` if it sleeps. Where that is one too many, another goes
    /// to sleep.
    fn wake_browser(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.browser_view_of(id).filter(|view| view.read(cx).sleeps()) else {
            return;
        };
        if self.browsers.clearing.iter().any(|store| view.read(cx).goes_into(store)) {
            return;
        }
        while let Some(longest) = sleeps(&self.live_pages(cx)) {
            let Some(longest) = self.browser_view_of(longest) else { break };
            longest.update(cx, |pane, cx| pane.sleep(window, cx));
        }
        view.update(cx, |pane, cx| pane.wake(window, cx));
    }

    /// Empties `store`, which the user agreed to in browser pane `from`. Its pages are closed for
    /// that, and those on screen come back once it is done.
    fn clear_browsing(
        &mut self,
        store: &Store,
        from: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there = self.browser_view_of(from).filter(|view| view.read(cx).is_in(store));
        let Some(asked) = there else {
            return trunkr_ui::flash_refused(window, cx, "Not cleared: the page is gone");
        };
        for b in self.browsers.panes.values().filter(|b| b.view != asked) {
            if b.view.read(cx).is_in(store) {
                b.view.update(cx, |pane, cx| pane.sleep(window, cx));
            }
        }
        let cleared = asked.update(cx, |pane, cx| pane.clear_store(window, cx));
        browser_pane::forget(store, cx);
        self.browsers.clearing.push(store.clone());
        let store = store.clone();
        cx.spawn(async move |this, cx| {
            let cleared = cleared.await;
            let _ = this.update(cx, |this, cx| {
                this.browsers.clearing.retain(|clearing| *clearing != store);
                if !cleared {
                    let message = Message::failed("Browsing data", "Not all of it was cleared");
                    this.say(message.pane(from), cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Whether an agent in `pane`'s tab is at work (#513).
    fn agent_working_beside(&self, pane: PaneId, cx: &App) -> bool {
        let Some(tab) = self.tab_index_of_pane(pane) else { return false };
        self.panes_in_tab(tab).into_iter().any(|id| {
            let pulse = self.panes.get(&id).and_then(|p| p.view.read(cx).pulse());
            pulse.is_some_and(|info| info.status == trunkr_pulse::Status::Working)
        })
    }

    /// The click on a stopped feed's card.
    #[cfg(test)]
    pub(super) fn play_browser_on(&self, pane: PaneId, cx: &mut App) {
        self.browsers.panes[&pane].view.update(cx, |p, _| p.set_paused(false));
    }

    /// Whether browser pane `pane` stopped its feed.
    #[cfg(test)]
    pub(super) fn browser_paused(&self, pane: PaneId, cx: &App) -> bool {
        self.browsers.panes[&pane].view.read(cx).feed_paused()
    }

    /// Whether something of the app lies over the panes: their pages would take its mouse.
    fn browsers_covered(&self, cx: &App) -> bool {
        let overlay = self.overlay.read(cx);
        overlay.menu_open()
            || overlay.dialog_count() > 0
            || self.open.list()
            || self.open.settings.is_some()
            || self.plans.is_open()
            || self.side.front().is_some()
            || self.boot != Boot::Gone
            || self.tour_shows(cx)
            // A header or a tab in flight lands on the cards, not in a page.
            || self.drags.header.is_some()
            || self.drags.tab
    }

    /// Where the cards lie that stay up for long: the messages (#394), the update card (#685),
    /// the agents' questions, the side panel while it has no room beside the panes. They take only
    /// their own part of a page. All the last frame's: a card that moved asks for one more frame.
    fn cards_over(&self, cx: &App) -> Vec<Bounds<Pixels>> {
        let messages = !self.messages.stack.visible().is_empty();
        let messages = messages.then(|| self.messages.at.get());
        let asks = self.asks_at_panes().chain(self.asks_stack_at());
        let cards = messages.into_iter().chain(self.update_notice_at(cx)).chain(asks);
        cards.chain(self.side.over_at()).collect()
    }

    /// Where the page that has the keyboard lies, if one has it.
    pub(crate) fn typed_page(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let mut views = self.browsers.panes.values().map(|b| b.view.read(cx));
        let page = views.find(|v| !v.hidden && v.page_has_keys())?.page_at.get();
        (!page.is_empty()).then_some(page)
    }

    /// The pane of browser leaf `id`, which sleeps.
    fn make_browser(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let mut raw =
            self.tabs.leaf(id).and_then(|l| l.get("browser")).cloned().unwrap_or_default();
        let first = self.browsers.first_url.remove(&id);
        if let (Some(url), Some(state)) = (&first, raw.as_object_mut()) {
            state.insert("url".into(), url.as_str().into());
        }
        let taken: Vec<usize> = self.browsers.panes.values().map(|b| b.slot).collect();
        let slot = (1..).find(|slot| !taken.contains(slot)).unwrap_or_default();
        let holes = self.browsers.holes.clone();
        let view = cx.new(|cx| BrowserPane::new(&raw, slot, holes, window, cx));
        let ws = cx.weak_entity();
        view.update(cx, |pane, _| {
            pane.ports_from(move |cx| {
                ws.upgrade().map(|ws| ws.read(cx).named_ports(cx)).unwrap_or_default()
            });
        });
        let clicked = self.browsers.by_agent.get_mut(&id).map(|(_, clicked)| clicked);
        if clicked.is_some_and(std::mem::take)
            && let Some(url) = first
        {
            view.update(cx, |pane, _| pane.opened_for_agent(&url));
        }
        let events =
            cx.subscribe_in(&view, window, move |this, view, event, window, cx| match event {
                BrowserEvent::Save(state) => {
                    this.tabs.set_browser(id, state.clone());
                    cx.notify();
                }
                BrowserEvent::Activate => {
                    // The press was the page's: none of the window's own sees it.
                    this.close_over(window, cx);
                    this.activate(id, window, cx)
                }
                BrowserEvent::OpenTab { url, background } => {
                    this.open_browser_tab(url, *background, id, window, cx);
                }
                BrowserEvent::Downloaded { name, state } => {
                    let message = match state {
                        State::Done => Message::news("Downloaded", name).sign(crate::icons::DOWN),
                        State::Failed(_) => Message::failed("Download failed", name),
                        _ => Message::news("Keep this file?", name).sign(crate::icons::DOWN),
                    };
                    this.say(message.pane(id), cx);
                }
                BrowserEvent::OnlyDownload => this.only_downloads(id, window, cx),
                BrowserEvent::Pick { to, text, picture } => {
                    match this.add_pick(*to, text, picture.clone(), window, cx) {
                        Ok(()) => view.update(cx, |pane, cx| pane.pick_is_added(cx)),
                        Err(why) => trunkr_ui::flash_refused(window, cx, why),
                    }
                }
                BrowserEvent::Clear(store) => this.clear_browsing(store, id, window, cx),
                BrowserEvent::Connect { on, url } => page::connect(id, url, on.clone(), cx),
                BrowserEvent::Words { page, words } => {
                    if this.words_from_page(id, page.as_deref(), words, window, cx) {
                        view.update(cx, |pane, cx| pane.words_are_there(words, cx));
                    }
                }
                BrowserEvent::ToAnswer { page, keep } => {
                    this.answer_of_page(id, page, *keep, window, cx);
                }
                BrowserEvent::BackToChat { keep } => this.back_to_chat(id, *keep, window, cx),
                BrowserEvent::Way(file, way) => this.open_page_way(id, file, *way, window, cx),
            });
        // The rows, the chips and the window's title say what the page is called.
        let mut named = None;
        let follow = move |this: &mut Self, _: Entity<BrowserPane>, cx: &mut Context<Self>| {
            this.link_landed(id, cx);
            let name = Some(this.page_name(id, cx));
            if name != named {
                named = name;
                cx.notify();
            }
        };
        cx.observe(&view, follow).detach();
        cx.observe(&view, move |this, _, cx| this.page_changed(id, cx)).detach();
        self.browsers.panes.insert(id, Browser { view, slot, opener: None, _events: events });
    }

    /// The page of browser pane `beside` opens `url` in a tab of its own, of the same place, whose
    /// pane this returns. With `background` the tab that shows stays, and the page loads behind it.
    pub(super) fn open_browser_tab(
        &mut self,
        url: &str,
        background: bool,
        beside: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let tab = self.tab_index_of_pane(beside);
        let place = tab.and_then(|tab| self.place_of_tab(tab));
        let was = self.tabs.active_index();
        let id = self.browser_tab(url, place, cx);
        self.make_browser(id, window, cx);
        if let Some(browser) = self.browsers.panes.get_mut(&id) {
            browser.opener = Some(beside);
        }
        if !background {
            // Its page is made as it is drawn.
            self.activate(id, window, cx);
            return id;
        }
        self.tabs.select(was);
        let project = self.browser_project(id, cx);
        if let Some(view) = self.browser_view_of(id) {
            view.update(cx, |pane, cx| {
                pane.set_project(project, window, cx);
                pane.set_hidden(true);
            });
        }
        self.wake_browser(id, window, cx);
        cx.notify();
        id
    }

    /// Browser pane `id` has a download and no page. One that a link opened for that goes, and
    /// its download goes on where the link was.
    fn only_downloads(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = self.browsers.panes.get(&id) else { return };
        let (from, opener) = (browser.view.clone(), browser.opener);
        let Some(to) = opener.and_then(|opener| self.browser_view_of(opener)) else { return };
        to.update(cx, |to, cx| to.take_downloads(&from, window, cx));
        let was_front = self.active == id;
        self.close_pane(id, window, cx);
        if let Some(opener) = opener.filter(|_| was_front) {
            self.activate(opener, window, cx);
        }
    }

    /// "Browser pane": a browser pane beside the active pane, asking for nothing; its address bar
    /// has the keys. Refused without the flag and without a pane.
    pub(super) fn split_browser(
        &mut self,
        _: &SplitBrowser,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Flags::this_build().browser_pane {
            return;
        }
        // Beside no pane: a tab of its own.
        if self.on_empty_place() {
            return self.browser_tab_in(self.chosen_place(), window, cx);
        }
        if layout::panes(self.tabs.active()).is_empty() {
            return;
        }
        self.restore();
        let id = self.tabs.next_pane_id();
        if !self.tabs.split(self.active, Dir::Row, id, &PaneLaunch::default()) {
            return trunkr_ui::flash_refused(window, cx, super::NO_ROOM);
        }
        self.tabs.set_browser(id, json!({"url": ""}));
        self.activate(id, window, cx);
    }

    /// A browser pane in a tab of its own, which belongs to `place`.
    pub(super) fn browser_tab_in(
        &mut self,
        place: Option<Place>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.browser_tab("", place, cx);
        self.activate(id, window, cx);
    }

    /// The same with a page at `url` in it, once it is shown. Its tab is the one that shows.
    pub(super) fn browser_tab(
        &mut self,
        url: &str,
        place: Option<Place>,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let id = self.tabs.next_pane_id();
        self.tabs.open_tab(id, &PaneLaunch::default());
        self.tabs.set_browser(id, json!({"url": stored_url(url)}));
        if !url.is_empty() {
            self.browsers.first_url.insert(id, url.to_owned());
        }
        self.tabs.set_place(self.tabs.active_index(), place);
        self.refresh_projects(cx);
        id
    }

    /// The folders have the names `moves` gives them: the pages of files in them follow.
    pub(super) fn move_pages(&self, moves: &Moves, window: &mut Window, cx: &mut Context<Self>) {
        for browser in self.browsers.panes.values() {
            browser.view.update(cx, |pane, cx| pane.move_folders(moves, window, cx));
        }
    }

    /// Browser pane `pane`'s view.
    #[cfg(test)]
    pub(super) fn browser_view(&self, pane: PaneId) -> Entity<BrowserPane> {
        self.browsers.panes[&pane].view.clone()
    }

    /// The browser panes the agent in `pane` opened, the last one last.
    pub(super) fn pages_opened_by(&self, pane: PaneId) -> impl Iterator<Item = PaneId> + '_ {
        let by = self.browsers.by_agent.iter().filter(move |(_, (by, _))| *by == pane);
        by.map(|(id, _)| *id).filter(|id| self.is_browser(*id))
    }

    /// The pane that opened browser pane `pane` in a tab of its own.
    pub(super) fn opener_of(&self, pane: PaneId) -> Option<PaneId> {
        self.browsers.panes.get(&pane)?.opener
    }

    /// Browser pane `pane`'s view, once it was drawn.
    pub(super) fn browser_view_of(&self, pane: PaneId) -> Option<Entity<BrowserPane>> {
        self.browsers.panes.get(&pane).map(|b| b.view.clone())
    }

    /// The views of all browser panes of this window.
    pub(super) fn browser_views(&self) -> impl Iterator<Item = &Entity<BrowserPane>> {
        self.browsers.panes.values().map(|b| &b.view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_core::browser_pane::Device;
    use trunkr_core::layout::Tabs;
    use trunkr_core::session::Tab;

    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        setup_tabs(cx, 1)
    }

    /// `count` tabs, each holding one browser pane (`pane-1`, `pane-2`, ...); the first shown.
    fn setup_tabs(
        cx: &mut TestAppContext,
        count: usize,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let url = "http://localhost:5173/";
        let tabs = (1..=count)
            .map(|n| {
                let id = layout::leaf_id(n as PaneId);
                let tree = json!({"type": "leaf", "id": id, "browser": {"url": url}});
                Tab { title: "Web".into(), tree, workspace_id: None, open_root: None, place: None }
            })
            .collect();
        let tabs = Tabs::from_session(tabs, 0).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn a_browser_leaf_never_gets_a_shell_and_keeps_its_state(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let browser = json!({"url": "http://localhost:5173/"});
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.panes.is_empty());
            // No shell will print, so nothing holds the boot screen up.
            assert!(ws.boot != Boot::Showing);
            assert!(ws.is_browser(1));
            assert_eq!(ws.active, 1);
            assert_eq!(ws.session_state().0["tabs"][0]["tree"]["browser"], browser);
        });
        // Closed and brought back (Alt+T), it starts as a browser pane again: still no shell.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.close_tab_at(0, window, cx);
                ws.reopen_tab(&super::super::ReopenTab, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.panes.is_empty());
            assert_eq!(ws.tabs.count(), 1);
            let reopened = layout::panes(ws.tabs.active());
            assert_eq!(reopened, [ws.active]);
            assert!(ws.is_browser(ws.active));
            assert_eq!(ws.session_state().0["tabs"][0]["tree"]["browser"], browser);
        });
    }

    /// WHEN the user clicks into the address of an empty browser pane beside the active pane THEN
    /// that pane is the active one, and its address has the keys.
    #[gpui::test]
    fn a_click_into_an_address_makes_its_pane_the_active_one(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        view.update_in(cx, |ws, window, cx| {
            assert!(ws.tabs.split(1, Dir::Row, 2, &PaneLaunch::default()));
            ws.tabs.set_browser(2, json!({"url": ""}));
            ws.activate(2, window, cx);
        });
        cx.run_until_parked();
        let pane = view.update(cx, |ws, _| ws.browsers.panes[&2].view.clone());
        pane.update(cx, |pane, cx| pane.loads_for_test(cx));
        view.update_in(cx, |ws, window, cx| ws.activate(1, window, cx));
        cx.run_until_parked();
        assert_eq!(view.update(cx, |ws, _| ws.active), 1);
        // The one that has a page to come, which is the new pane's.
        let at = cx.debug_bounds("bp-address-box").expect("no address").center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(view.update(cx, |ws, _| ws.active), 2);
        assert!(cx.update(|window, cx| pane.read(cx).has_keys(window, cx)));
    }

    /// Where a page goes is the leaf's new address, without what could be a secret (#509); a
    /// feed's next video is not (#310).
    #[gpui::test]
    fn a_page_takes_its_leafs_address_along(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let pane = cx.update(|_, cx| view.read(cx).browsers.panes[&1].view.clone());
        let goes = |to: &str, cx: &mut VisualTestContext| {
            pane.update(cx, |pane, cx| pane.page_went(to.into(), cx));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let tree = &view.read(cx).session_state().0["tabs"][0]["tree"];
                tree["browser"]["url"].as_str().unwrap().to_owned()
            })
        };
        let site = "https://example.com/docs?page=2";
        assert_eq!(goes(site, cx), site);
        assert_eq!(goes("http://localhost:5173/next", cx), "http://localhost:5173/next");
        let token = "http://localhost:8888/lab?token=abc#cell";
        assert_eq!(goes(token, cx), "http://localhost:8888/lab");
        assert_eq!(cx.update(|_, cx| pane.read(cx).url().to_owned()), token);
        assert_eq!(goes("https://example.com/in?code=abc", cx), "https://example.com/in");
        let feed = "https://www.youtube.com/shorts/abc";
        assert_eq!(goes(feed, cx), feed);
        assert_eq!(goes("https://www.youtube.com/shorts/next", cx), feed);
    }

    /// A link's tab is of its opener's place and keeps no code of its address. One behind loads
    /// there, and what was shown stays.
    #[gpui::test]
    fn a_link_opens_a_tab_in_front_or_behind(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let link = "https://example.com/in?code=abc";
        view.update_in(cx, |ws, window, cx| ws.open_browser_tab(link, true, 1, window, cx));
        cx.run_until_parked();
        view.update_in(cx, |ws, window, cx| {
            assert_eq!((ws.tabs.count(), ws.tabs.active_index(), ws.active), (2, 0, 1));
            let made = ws.browser_view_of(2).expect("its page loads already");
            assert_eq!(made.read(cx).url(), link);
            assert_eq!(ws.tabs.leaf(2).unwrap()["browser"]["url"], "https://example.com/in");
            ws.open_browser_tab(link, false, 1, window, cx);
        });
        cx.run_until_parked();
        view.update(cx, |ws, _| {
            assert_eq!((ws.tabs.active_index(), ws.active), (2, 3));
            assert_eq!(ws.browsers.panes[&3].opener, Some(1));
        });
    }

    /// WHEN the user opens a page of an answer beside the chat THEN it has a pane of its own, the
    /// next one takes its place there, and the keyboard stays in the chat.
    #[cfg(page)]
    #[gpui::test]
    fn the_pages_of_answers_share_a_pane_beside(cx: &mut TestAppContext) {
        use crate::pane::PageWay::Beside;
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let data = tempfile::tempdir().unwrap();
        let (view, cx) = setup(cx);
        // macOS has a link on the way to it, and Windows' `\\?\` is the spelling of a device.
        let real = data.path().canonicalize().unwrap();
        let real = std::path::PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
        let folder = real.join(crate::page_store::FOLDER);
        let write = |title| crate::page_store::write_page(&folder, "a{}\n", title, "<p>Hi");
        let [one, two] = ["One", "Two"].map(|title| write(title).unwrap());
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(data.path()))));
        for page in [&one, &one, &two] {
            view.update_in(cx, |ws, window, cx| ws.open_page_way(1, page, Beside, window, cx));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let ws = view.read(cx);
                assert_eq!((ws.tabs.count(), ws.active), (1, 1));
                assert_eq!(ws.panes_in_tab(0), [1, 2]);
                let shown = ws.browser_view(2).read(cx).url().to_owned();
                assert_eq!(Some(shown), trunkr_core::page_files::url_of(page));
                assert_ne!(ws.browser_view(1).read(cx).url(), ws.browser_view(2).read(cx).url());
                assert_eq!(ws.pages_opened_by(1).count(), 0, "the agent has it without asking");
            });
        }
        // One that went meanwhile is not gone to.
        std::fs::remove_file(&one).unwrap();
        view.update_in(cx, |ws, window, cx| ws.open_page_way(1, &one, Beside, window, cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let shown = ws.browser_view(2).read(cx).url().to_owned();
            assert_eq!(Some(shown), trunkr_core::page_files::url_of(&two));
            assert_eq!(ws.panes_in_tab(0), [1, 2]);
        });
    }

    /// A link to a file opens no page: its tab goes again, and the download goes on where the
    /// link was. One that ends out of sight is told, with a way to its pane.
    #[cfg(page)]
    #[gpui::test]
    fn a_tab_that_is_only_a_file_goes_again(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        view.update_in(cx, |ws, window, cx| {
            ws.open_browser_tab("https://example.com/a.zip", false, 1, window, cx);
        });
        cx.run_until_parked();
        let tab = view.update(cx, |ws, _| ws.browser_view(2));
        let file = tab.update(cx, |p, _| p.loads("a.zip"));
        drop(tab);
        cx.run_until_parked();
        let opener = view.update(cx, |ws, _| {
            assert_eq!((ws.tabs.count(), ws.active), (1, 1));
            ws.browser_view(1)
        });
        assert!(!file.ended.get(), "it goes on");
        let told = |cx: &mut VisualTestContext| opener.update(cx, |p, _| p.told_of_loads());
        assert_eq!(told(cx).len(), 1);

        opener.update(cx, |p, _| p.hidden = true);
        file.state.set(State::Done);
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        assert_eq!(told(cx), ["a.zip Downloaded"]);
        view.update(cx, |ws, _| {
            let said = ws.messages.stack.visible();
            assert_eq!((said[0].title.as_str(), said[0].line.as_str()), ("Downloaded", "a.zip"));
            assert_eq!(ws.open_pane_of(&layout::leaf_id(1)), Some(1));
        });
    }

    /// #513: a local page is what the agent built, so the agents finishing never stops it.
    #[gpui::test]
    fn a_local_page_is_never_stopped(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let pane = cx.update(|_, cx| view.read(cx).browsers.panes[&1].view.clone());
        pane.update(cx, |pane, _| {
            pane.set_agent_working(true);
            pane.set_agent_working(false);
        });
        cx.update(|_, cx| assert!(!view.read(cx).browser_paused(1, cx)));
    }

    /// A page goes by its title, without one by where it is; a name somebody gave the pane stands
    /// over both.
    #[gpui::test]
    fn a_page_is_called_by_its_title_until_somebody_names_the_pane(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let title = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).pane_label(1, cx).to_string())
        };
        assert_eq!(title(cx), "Web", "its tab has a name, and it is alone there");
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.untitle(0)));
        assert_eq!(title(cx), "localhost:5173");
        let rename = |name: &str, by: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, _| assert!(ws.tabs.rename_by(1, name, by, None)));
            });
        };
        let pane = cx.update(|_, cx| view.read(cx).browsers.panes[&1].view.clone());
        pane.update(cx, |pane, _| pane.set_title_for_test("Port forwards"));
        assert_eq!(title(cx), "Port forwards");
        rename("Vega", "agent", cx);
        assert_eq!(title(cx), "Vega");
        rename("Docs", "user", cx);
        assert_eq!(title(cx), "Docs");
    }

    /// The browser panes whose page is loaded.
    #[cfg(page)]
    fn loaded(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<PaneId> {
        view.update(cx, |ws, cx| {
            let mut loaded: Vec<_> = ws.live_pages(cx).into_iter().map(|page| page.pane).collect();
            loaded.sort_unstable();
            loaded
        })
    }

    #[cfg(page)]
    fn show_tab(view: &Entity<Workspace>, index: usize, cx: &mut VisualTestContext) {
        view.update(cx, |ws, cx| {
            ws.tabs.select(index);
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// Eight pages are loaded at once: a ninth puts the one hidden longest to sleep, which keeps
    /// its title and its address and loads again as it is shown. One that downloads stays.
    #[cfg(page)]
    #[gpui::test]
    fn a_ninth_page_puts_the_one_hidden_longest_to_sleep(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let (view, cx) = setup_tabs(cx, 10);
        for index in 1..8 {
            show_tab(&view, index, cx);
        }
        assert_eq!(loaded(&view, cx), [1, 2, 3, 4, 5, 6, 7, 8]);
        let (first, second) = view.update(cx, |ws, _| (ws.browser_view(1), ws.browser_view(2)));
        let token = "http://localhost:5173/a?token=1";
        first.update(cx, |p, cx| p.page_went(token.into(), cx));
        let _running = second.update(cx, |p, _| p.loads("a.zip"));
        cx.run_until_parked();

        show_tab(&view, 8, cx);
        assert_eq!(loaded(&view, cx), [2, 3, 4, 5, 6, 7, 8, 9]);
        first.update(cx, |p, _| {
            assert!(p.sleeps());
            assert_eq!((p.title().as_deref(), p.url()), (Some("Shop"), token));
        });
        show_tab(&view, 9, cx);
        assert_eq!(loaded(&view, cx), [2, 4, 5, 6, 7, 8, 9, 10], "the second one downloads");

        show_tab(&view, 0, cx);
        assert_eq!(loaded(&view, cx), [1, 2, 5, 6, 7, 8, 9, 10]);
        first.update(cx, |p, _| assert_eq!((p.sleeps(), p.url()), (false, token)));
    }

    /// The page of a file whose folder gets another name is opened anew where the file is now, one that
    /// sleeps once it is shown. A page of the net stays as it is.
    #[cfg(page)]
    #[gpui::test]
    fn a_files_page_goes_along_with_its_folder(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let code = if cfg!(windows) { "C:/code" } else { "/code" };
        let page = |name: &str| format!("file:///{}/{name}/a.html", code.trim_start_matches('/'));
        let (view, cx) = setup_tabs(cx, 3);
        for tab in [1, 2] {
            show_tab(&view, tab, cx);
        }
        let views = view.update(cx, |ws, _| [1, 2, 3].map(|pane| ws.browser_view(pane)));
        cx.update(|window, cx| {
            for view in &views[..2] {
                view.update(cx, |pane, cx| pane.come_to(&page("shop"), window, cx));
            }
        });
        show_tab(&view, 0, cx);
        assert_eq!(loaded(&view, cx), [1, 3], "nobody looked at the second one's file yet");
        let moves = Moves::rename(&format!("{code}/shop"), "store", true, cfg!(windows));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.move_pages(&moves, window, cx)));
        cx.run_until_parked();
        let at = views.each_ref().map(|view| view.update(cx, |pane, _| pane.bar_url().to_owned()));
        assert_eq!(at, [page("store"), page("store"), "http://localhost:5173/".to_owned()]);
        assert_eq!(loaded(&view, cx), [1, 3]);
        show_tab(&view, 1, cx);
        assert_eq!(loaded(&view, cx), [1, 2, 3]);
    }

    /// Pages on the screen are all loaded, however many; the next that is hidden goes.
    #[cfg(page)]
    #[gpui::test]
    fn pages_on_the_screen_never_sleep(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let (view, cx) = setup_tabs(cx, 2);
        view.update(cx, |ws, cx| {
            ws.tabs.select(1);
            let mut last = 2;
            for _ in 0..9 {
                let id = ws.tabs.next_pane_id();
                ws.tabs.split(last, Dir::Row, id, &PaneLaunch::default());
                ws.tabs.set_browser(id, json!({"url": "http://localhost:5173/"}));
                last = id;
            }
            cx.notify();
        });
        cx.run_until_parked();
        let shown = view.update(cx, |ws, _| layout::panes(ws.tabs.active()));
        assert!(shown.len() > 8, "{shown:?}");
        assert_eq!(loaded(&view, cx), shown);
    }

    /// Two projects' tabs and a loose one, a browser pane in each.
    #[cfg(page)]
    fn in_projects(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        use super::super::projects::tests::{tab, window};
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let entry = |id: &str, folder: &str| json!({"id": id, "name": id, "rootCwd": folder});
        let page = |pane, folder: &str, entry| {
            let mut tab = tab(pane, "Web", folder, entry);
            tab.tree["browser"] = json!({"url": "https://example.com/in"});
            tab
        };
        let tabs = vec![
            page(1, "/shop", Some("shop")),
            page(2, "/docs", Some("docs")),
            page(3, "/elsewhere", None),
        ];
        let (view, cx) = window(json!([entry("shop", "/shop"), entry("docs", "/docs")]), tabs, cx);
        for index in [1, 2, 0] {
            show_tab(&view, index, cx);
        }
        (view, cx)
    }

    /// WHEN a page is split THEN the terminal beside it starts where the page's tab is.
    #[cfg(page)]
    #[gpui::test]
    fn a_terminal_beside_a_page_starts_in_its_folder(cx: &mut TestAppContext) {
        use super::super::projects::tests::{tab, window};
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let shop = tempfile::tempdir().unwrap();
        let folder = shop.path().to_str().unwrap();
        let entry = json!({"id": "shop", "name": "shop", "rootCwd": folder});
        let (view, cx) = window(json!([entry]), vec![tab(1, "Shop", folder, Some("shop"))], cx);
        let page = cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let place = ws.place_of_tab(0);
                ws.browser_tab_in(place, window, cx);
                ws.active
            })
        });
        cx.dispatch_action(crate::workspace::SplitRight);
        cx.run_until_parked();
        let cwd = cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.is_browser(page) && ws.active != page, "nothing was split");
            ws.panes[&ws.active].launch.cwd.clone()
        });
        assert_eq!(cwd.as_deref(), Some(shop.path()));
    }

    #[cfg(page)]
    fn is_in(
        view: &Entity<Workspace>,
        pane: PaneId,
        store: &Store,
        cx: &mut VisualTestContext,
    ) -> bool {
        view.update(cx, |ws, cx| ws.browser_view(pane).read(cx).is_in(store))
    }

    /// A project with its own data has its pages in its own store, each at its address; the
    /// others stay where they are.
    #[cfg(page)]
    #[gpui::test]
    fn a_projects_own_data_moves_its_pages_alone(cx: &mut TestAppContext) {
        use trunkr_core::browser_pane::{OWN_DATA_KEY, with_own_data};
        let (view, cx) = in_projects(cx);
        assert!([1, 2, 3].iter().all(|pane| is_in(&view, *pane, &Store::Shared, cx)));
        let switch = |on, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let kept = with_own_data(None, "/shop/", on, cfg!(windows));
                crate::config::set_setting(cx, OWN_DATA_KEY, kept);
                cx.refresh_windows();
            });
            cx.run_until_parked();
        };
        switch(true, cx);
        let own = Store::of("https://example.com/", 1, Some("/shop"));
        assert!(is_in(&view, 1, &own, cx));
        assert!([2, 3].iter().all(|pane| is_in(&view, *pane, &Store::Shared, cx)));
        view.update(cx, |ws, cx| {
            assert_eq!(ws.browser_view(1).read(cx).url(), "https://example.com/in");
        });
        // So has a tab that comes to it from another project, or from none.
        view.update(cx, |ws, cx| {
            let shop = ws.place_of_tab(0);
            ws.tabs.set_place(2, shop);
            ws.refresh_projects(cx);
            cx.notify();
        });
        cx.run_until_parked();
        show_tab(&view, 2, cx);
        let own = |pane, cx: &mut VisualTestContext| {
            let store = Store::of("https://example.com/", 1, Some("/shop"));
            is_in(&view, pane, &store, cx)
        };
        assert!(own(1, cx) && own(3, cx) && !own(2, cx));
        show_tab(&view, 0, cx);
        switch(false, cx);
        assert!(is_in(&view, 1, &Store::Shared, cx));
        show_tab(&view, 2, cx);
        assert!(is_in(&view, 3, &Store::Shared, cx));
        assert_eq!(loaded(&view, cx), [1, 2, 3]);
    }

    /// Clearing closes every page of the store and no other's; meanwhile none is made there. What
    /// shows comes back once it is empty, the rest as it is shown.
    #[cfg(page)]
    #[gpui::test]
    fn clearing_makes_the_pages_of_one_store_anew(cx: &mut TestAppContext) {
        use trunkr_core::browser_pane::{OWN_DATA_KEY, with_own_data};
        let (view, cx) = in_projects(cx);
        cx.update(|_, cx| {
            let kept = with_own_data(None, "/docs", true, cfg!(windows));
            crate::config::set_setting(cx, OWN_DATA_KEY, kept);
            cx.refresh_windows();
        });
        show_tab(&view, 1, cx);
        show_tab(&view, 0, cx);
        assert_eq!(loaded(&view, cx), [1, 2, 3]);
        view.update_in(cx, |ws, window, cx| {
            ws.clear_browsing(&Store::Shared, 1, window, cx);
            // Nor does a frame that comes meanwhile make one.
            ws.prepare_browsers(&[1], window, cx);
            let asleep = |pane| ws.browser_view(pane).read(cx).sleeps();
            assert_eq!([1, 2, 3].map(asleep), [true, false, true]);
        });
        cx.run_until_parked();
        assert_eq!(loaded(&view, cx), [1, 2]);
        show_tab(&view, 2, cx);
        assert_eq!(loaded(&view, cx), [1, 2, 3]);
        view.update(cx, |ws, cx| {
            assert_eq!(ws.browser_view(3).read(cx).url(), "https://example.com/in");
            assert!(ws.browsers.clearing.is_empty() && ws.messages.stack.visible().is_empty());
        });
    }

    #[gpui::test]
    fn browser_panes_open_beside_the_active_one(cx: &mut TestAppContext) {
        // Off Windows no way in opens one (#487).
        if !Flags::this_build().browser_pane {
            return;
        }
        let (view, cx) = setup(cx);
        for _ in 0..3 {
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.split_browser(&SplitBrowser, window, cx))
            });
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            let panes = layout::panes(ws.tabs.active());
            assert_eq!(panes.len(), 4);
            assert!(panes.iter().all(|p| ws.is_browser(*p)));
            assert_eq!(ws.active, panes[3]);
            assert_eq!(ws.tabs.leaf(ws.active).unwrap()["browser"], json!({"url": ""}));
            // Each has its pane (no page in a test: no data folder), none a shell.
            assert_eq!(ws.browsers.panes.len(), 4);
            assert!(ws.panes.is_empty());
            assert!(!ws.browsers.see_through);
        });
        // A new preview size is the leaf's.
        let last = cx.update(|_, cx| view.read(cx).active);
        cx.update(|_, cx| {
            let pane = view.read(cx).browsers.panes[&last].view.clone();
            pane.update(cx, |p, cx| p.set_preview(Device::Phone, true, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let leaf = view.read(cx).tabs.leaf(last).unwrap().clone();
            assert_eq!(leaf["browser"], json!({"url": "", "device": "phone", "rotated": true}));
        });
        // A closed pane's view goes with its leaf.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(last, window, cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).browsers.panes.len(), 3));
    }

    /// #394: a notice can stay up for long, so it takes only its own part of a page: of the one at
    /// the right (#688: the notices' top right), not of the one beside it. Only the frames the app
    /// asks for itself are drawn: a card that moved asks for the next.
    #[gpui::test]
    fn a_notice_covers_only_the_page_under_it(cx: &mut TestAppContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let url = "http://localhost:5173/";
        let leaf = |id: &str| json!({"type": "leaf", "id": id, "browser": {"url": url}});
        let tree = json!({"type": "split", "id": "split-1", "direction": "row",
            "sizes": [0.5, 0.5], "children": [leaf("pane-1"), leaf("pane-2")]});
        let tab =
            Tab { title: "Web".into(), tree, workspace_id: None, open_root: None, place: None };
        let tabs = Tabs::from_session(vec![tab], 0).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::new(tabs, vec![], launcher, false, window, cx);
            ws.boot = Boot::Gone;
            ws
        });
        // The frames the app asks for (the cards' way in too), at most a second of them.
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..50 {
                cx.run_until_parked();
                if cx.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            cx.run_until_parked();
        };
        let change = |cx: &mut VisualTestContext,
                      f: &dyn Fn(&mut Workspace, &mut Context<Workspace>)| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    f(ws, cx);
                    cx.notify();
                })
            });
            settle(cx);
        };
        // Whether a card lies over pane `id`'s page; nothing covers it as a whole.
        let reached = |id: PaneId, cx: &mut VisualTestContext| {
            assert_eq!(told(&view, id, cx), (false, false), "page {id} takes no clicks");
            cx.update(|_, cx| {
                let pane = view.read(cx).browsers.panes[&id].view.read(cx);
                pane.over.iter().any(|card| card.intersects(&pane.page_at.get()))
            })
        };
        settle(cx);
        assert_eq!((reached(1, cx), reached(2, cx)), (false, false));
        change(cx, &|ws, cx| ws.say(Message::failed("Settings", "Not saved"), cx));
        assert_eq!((reached(1, cx), reached(2, cx)), (false, true));
        change(cx, &|ws, _| assert!(ws.tabs.swap(1, 2)));
        assert_eq!((reached(1, cx), reached(2, cx)), (true, false));
        change(cx, &|ws, _| ws.messages = Default::default());
        assert_eq!((reached(1, cx), reached(2, cx)), (false, false));
    }

    /// What the workspace told pane `id` as it drew last: (covered, hidden).
    fn told(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) -> (bool, bool) {
        cx.update(|_, cx| {
            let pane = view.read(cx).browsers.panes[&id].view.read(cx);
            (pane.covered, pane.hidden)
        })
    }

    #[gpui::test]
    fn each_overlay_covers_the_page_and_its_tab_hides_it(cx: &mut TestAppContext) {
        let (view, cx) = setup_tabs(cx, 2);
        // The boot screen's fade is over.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.boot = Boot::Gone;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, false));
        // A pane without a page (no data folder here) takes no keys: the workspace keeps them.
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.browser_focus(1, cx) == ws.focus);
        });
        // Its tab goes out of view, and comes back.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.next_tab(&super::super::NextTab, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, true));
        assert_eq!(told(&view, 2, cx), (false, false));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.prev_tab(&super::super::PrevTab, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, false));
        assert_eq!(told(&view, 2, cx), (false, true));

        // A menu.
        cx.update(|window, cx| {
            let items = vec![trunkr_ui::MenuItem::item("Item", |_, _| {})];
            let at = gpui::point(px(10.0), px(10.0));
            trunkr_ui::open_menu(window, cx, trunkr_ui::MenuFamily::Floating, at, items);
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (true, false));
        cx.update(|window, cx| {
            let host = trunkr_ui::OverlayHost::for_window(window, cx).unwrap();
            host.update(cx, |h, cx| h.close_menu(cx));
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, false));

        // The boot screen.
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.boot = Boot::Showing;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (true, false));
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.boot = Boot::Gone;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, false));

        // The tour of the window.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.start_tour(window, cx)));
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (true, false));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.end_tour(window, cx)));
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (false, false));

        // A dialog.
        cx.update(|window, cx| {
            trunkr_ui::confirm(window, cx, "Close?", "Body", "Close", "Cancel", |_, _, _| {});
        });
        cx.run_until_parked();
        assert_eq!(told(&view, 1, cx), (true, false));
    }
}
