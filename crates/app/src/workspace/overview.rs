//! The overview: one key and the window steps back to a wall with every pane of every project
//! ([`wall::Wall`]), live and small, those that need the user in front. It is a page in the window's
//! body, so what shows under it stays as it is and the way back leads there: another page, a
//! document, a pane that has the window alone, with the keyboard where it was. Each pane goes from
//! its place in the one look to its place in the other (`flight`).
//!
//! Nothing can be answered there: a tile leads to its pane.

use std::rc::Rc;

use gpui::{
    AnyView, App, Context, Entity, Focusable as _, FutureExt as _, Task, WeakFocusHandle, Window,
    point, px,
};
use trunkr_core::doc_tabs::DocKind;
use trunkr_core::flight::{FLIGHT_MS, Turn};
use trunkr_core::layout::{PaneId, Toward};
use trunkr_core::overview::{TILE_HEAD, Words};
use trunkr_ui::{chrome, hsla, motion};

use super::Workspace;
use crate::flight::{self, Card, Places, Way};
use crate::window_chrome::TITLE_BAR_HEIGHT;

mod pages;
#[cfg(test)]
mod tests;
mod tile;
mod wall;

use wall::{Wall, key_of};

gpui::actions!(
    workspace,
    [
        /// The wall of all panes, or back from it.
        ShowOverview
    ]
);

/// What the window's body showed last, for the way to the next look.
#[derive(Clone, Default, PartialEq)]
enum Look {
    /// Anything else, which only fades.
    #[default]
    Other,
    Wall,
    Panes(Vec<PaneId>),
}

#[derive(Default)]
pub(super) struct Overview {
    look: Look,
    /// The one before it, which a flight that turns round goes back to.
    before: Look,
    /// The wall that shows, or did last: its tiles' places are asked for once it went.
    wall: Option<Entity<Wall>>,
    /// The cards that lie over the window's body, as drawn last.
    over: Vec<Card>,
    /// The body that came by a flight: it does not fade in on top.
    came: Option<(bool, usize)>,
    pictures: pages::Pictures,
    /// The step back waits for the picture of a page.
    opening: Option<Task<()>>,
}

/// Where the user was.
pub(super) struct Origin {
    page: Option<AnyView>,
    doc: Option<DocKind>,
    keys: Option<WeakFocusHandle>,
}

/// Whether the wall's things may move at all: in a test only where it is about that.
#[cfg(not(test))]
fn flies(_: &App) -> bool {
    true
}

#[cfg(test)]
fn flies(cx: &App) -> bool {
    cx.has_global::<tests::Flies>()
}

impl Workspace {
    fn wall(&self) -> Option<Entity<Wall>> {
        self.page.clone()?.downcast::<Wall>().ok()
    }

    pub(super) fn on_overview(&self) -> bool {
        self.wall().is_some()
    }

    /// Whether what the wall says of the panes is in sight: Settings lie over it.
    pub(super) fn overview_lists(&self) -> bool {
        self.on_overview() && self.open.settings.is_none()
    }

    /// What of the wall takes the keyboard.
    pub(super) fn overview_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        Some(self.wall()?.focus_handle(cx))
    }

    /// The keys that go from pane to pane go from tile to tile there. `false`: it does not show.
    pub(super) fn overview_arrow(&mut self, toward: Toward, cx: &mut Context<Self>) -> bool {
        let wall = self.wall();
        wall.inspect(|wall| wall.update(cx, |wall, cx| wall.arrow(toward, cx))).is_some()
    }

    /// The same of those to the next one and the one before.
    pub(super) fn overview_step(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        let wall = self.wall();
        wall.inspect(|wall| wall.update(cx, |wall, cx| wall.step(back, cx))).is_some()
    }

    /// The pane the keyboard is on there, if it shows.
    pub(super) fn overview_chosen(&self, cx: &App) -> Option<PaneId> {
        self.wall()?.read(cx).chosen.filter(|pane| self.leaf(*pane).is_some())
    }

    /// The menu of the pane the keyboard is on there, under its tile's head. `false`: there is none.
    pub(super) fn overview_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((wall, pane)) = self.wall().zip(self.overview_chosen(cx)) else { return false };
        let spots = wall.read(cx).spots();
        let at = spots.borrow().iter().find(|(key, _)| *key == key_of(pane)).map(|(_, at)| *at);
        let Some(at) = at.map(|at| at.origin + point(px(TILE_HEAD), px(TILE_HEAD))) else {
            return false;
        };
        let items = self.row_menu_items(pane, at, cx);
        trunkr_ui::open_menu(window, cx, trunkr_ui::MenuFamily::Context, at, items);
        true
    }

    /// The key, and its rows in the menus: to the wall, and from it back to where the user was.
    pub(super) fn toggle_overview(
        &mut self,
        _: &ShowOverview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Pressed twice: the step back is not begun.
        if self.overview.opening.take().is_some() {
            return;
        }
        if self.on_overview() && self.open.settings.is_none() {
            return self.leave_overview(window, cx);
        }
        // The introduction has the whole window, with nothing there to go to.
        if self.on_first_steps() {
            return;
        }
        if (0..self.tabs.count()).all(|index| self.panes_in_tab(index).is_empty()) {
            return trunkr_ui::flash(window, cx, "No panes open");
        }
        // Its card hangs off the sidebar, which is not there.
        self.close_plans(window, cx);
        self.leave_settings(cx);
        self.end_tour(window, cx);
        if self.on_overview() {
            return cx.notify();
        }
        // A page lies under the window: what it shows can only go along as a picture.
        let takes = self.take_pages(cx);
        if takes.is_empty() {
            return self.open_overview(window, cx);
        }
        let mut all = cx.foreground_executor().spawn(async move {
            for take in takes {
                take.await;
            }
        });
        self.overview.opening = Some(cx.spawn_in(window, async move |this, cx| {
            let taken = (&mut all).with_timeout(pages::PATIENCE, cx.background_executor()).await;
            if taken.is_err() {
                // It is there later, for the tile.
                all.detach();
            }
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.overview.opening = None;
                ws.open_overview(window, cx);
            });
        }));
    }

    fn open_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = Origin {
            page: self.page.clone(),
            doc: self.side.front(),
            keys: window.focused(cx).map(|keys| keys.downgrade()),
        };
        self.stand_in_pages(cx);
        let wall = Wall::new(self, from, window, cx);
        let keys = wall.focus_handle(cx);
        self.overview.wall = Some(wall.clone());
        // Not `leave_page`: what is begun on the page under it is there on the way back.
        self.page = Some(wall.into());
        if !self.overlay.update(cx, |o, cx| o.focus_after_dialogs(&keys, cx)) {
            window.focus(&keys, cx);
        }
        cx.notify();
    }

    /// Back to where the user was: the page, the document, the panes, with the keyboard where it
    /// was.
    pub(super) fn leave_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wall) = self.wall() else { return };
        let Some(Origin { page, doc, keys }) = wall.update(cx, |wall, _| wall.from.take()) else {
            return;
        };
        self.page = page;
        if self.page.is_none() {
            if self.projects.chosen.is_none() && self.tabs.count() > 0 {
                // The pane it shows is looked at from now on, as after any way to it.
                self.activate_in_tab(window, cx);
            }
            if let Some(doc) = doc.filter(|_| self.side.front() != doc) {
                self.show_doc(doc, window, cx);
            }
        }
        // A pane that closed meanwhile has none to give back.
        let there = self.leaf(self.active).is_some();
        match keys.and_then(|keys| keys.upgrade()).filter(|_| there) {
            Some(keys) => window.focus(&keys, cx),
            None => self.keys_home(window, cx),
        }
        cx.notify();
    }

    /// Into pane `pane`, wherever it is: to the card it asks on, if it does.
    fn go_into(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaf(pane).is_none() {
            return;
        }
        if self.detached.panes.contains_key(&pane) {
            // It has a window of its own: this one is back at what it showed.
            self.leave_overview(window, cx);
            self.focus_detached(pane, cx);
            return;
        }
        self.leave_settings(cx);
        self.select_tab_of(pane, window, cx);
        if self.maximized_in_tab().is_some_and(|alone| alone != pane) {
            self.restore();
        }
        self.activate(pane, window, cx);
        self.go_to_card(pane, window, cx);
    }

    /// Before what is done to the active pane: on the wall that is the one with the ring, which comes
    /// into view for it. `false`: there is none, or it has a window of its own.
    pub(super) fn enter_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.on_overview() {
            return true;
        }
        let chosen = self.overview_chosen(cx);
        let chosen = chosen.filter(|pane| !self.detached.panes.contains_key(pane));
        chosen.inspect(|pane| self.go_into(*pane, window, cx)).is_some()
    }

    /// What pane `pane` is found by.
    fn overview_words(&self, pane: PaneId, cx: &App) -> Words {
        let state = self.state_shown(pane, cx).map(|state| state.word().to_owned());
        let agent = self.agent_of(pane, cx).map(|agent| agent.name.to_owned());
        let tab = self.tab_index_of_pane(pane).map(|index| self.tab_label(index, cx).to_string());
        let page = self.is_browser(pane).then(|| self.page_address(pane, cx));
        let about = [Some(self.place_label(pane, cx)), tab, agent, page, state];
        let doing = self.pane_doing(pane, cx);
        let about = about.into_iter().chain([doing]).flatten().filter(|word| !word.is_empty());
        Words { name: self.pane_label(pane, cx).to_string(), about: about.collect() }
    }

    /// What it shows, as text.
    fn overview_shows(&self, pane: PaneId, cx: &App) -> String {
        let Some(view) = self.panes.get(&pane).map(|pane| pane.view.read(cx)) else {
            return String::new();
        };
        match view.chat() {
            Some(chat) => chat.read(cx).last_words(),
            None => view.small().map(|screen| screen.text()).unwrap_or_default(),
        }
    }

    /// The checkout of pane `pane`, where its project has more than one.
    fn branch_beside(&self, pane: PaneId) -> Option<String> {
        let (project, checkout) = self.spot_of_tab(self.tab_index_of_pane(pane)?)?;
        let project = self.projects.built.get(project)?;
        let checkout = project.checkouts.get(checkout).filter(|_| project.checkouts.len() > 1)?;
        trunkr_core::projects::checkout_name(checkout, checkout.main)
    }

    /// The window shows its body (`body`: which one, `panes`: those it has) in this frame. Whether
    /// it comes by a flight from what showed before, and so does not fade in.
    pub(super) fn fly(
        &mut self,
        body: (bool, usize),
        panes: &[PaneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let look = if let Some(wall) = self.wall() {
            // A round led away from it, and back.
            self.overview.wall = Some(wall);
            Look::Wall
        } else if self.page.is_none() && !panes.is_empty() {
            Look::Panes(panes.to_vec())
        } else {
            Look::Other
        };
        let was = std::mem::replace(&mut self.overview.look, look.clone());
        let cards = self.cards_lying(cx);
        let over = std::mem::replace(&mut self.overview.over, cards);
        let turn = match (&was, &look) {
            (Look::Wall, Look::Wall) => None,
            (_, Look::Wall) => Some(Turn::Out),
            (Look::Wall, _) => Some(Turn::In),
            _ => None,
        };
        let Some(turn) = turn else {
            if self.overview.came != Some(body) {
                self.overview.came = None;
            }
            // What the wall held on to goes with it.
            if look != Look::Wall && was != Look::Wall {
                self.overview.wall = None;
            }
            return self.overview.came.is_some();
        };
        let before = std::mem::replace(&mut self.overview.before, was.clone());
        let begins =
            flies(cx) && self.take_off((turn, before == look), (&was, &look), &over, window, cx);
        self.overview.came = begins.then_some(body);
        begins
    }

    /// The cards that lie over the window's body and are nobody's but the window's: the messages, the
    /// update's, the questions that have no room at their pane, the side panel where it lies over the
    /// panes.
    fn cards_lying(&self, cx: &App) -> Vec<Card> {
        let messages = Some(self.messages.at.clone());
        let update = self.update_notice_at(cx).and(Some(self.update_notice.at.clone()));
        let asks = (self.asks_stacked() > 0).then(|| self.asks_at.clone());
        messages.into_iter().chain(update).chain(asks).chain(self.side.lies_over()).collect()
    }

    fn take_off(
        &mut self,
        (turn, back): (Turn, bool),
        (was, look): (&Look, &Look),
        over: &[Card],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        type At = Rc<dyn Fn() -> Places>;
        let mut places = |look: &Look| -> At {
            match look {
                Look::Other => Rc::new(Places::new),
                Look::Wall => {
                    let spots = self.overview.wall.as_ref().map(|wall| wall.read(cx).spots());
                    Rc::new(move || {
                        spots.as_ref().map_or_else(Vec::new, |spots| spots.borrow().clone())
                    })
                }
                Look::Panes(panes) => {
                    let spots: Vec<_> = panes
                        .iter()
                        .map(|&pane| {
                            (pane, self.drags.pane_bounds.entry(pane).or_default().clone())
                        })
                        .collect();
                    Rc::new(move || {
                        spots
                            .iter()
                            .map(|(pane, spot)| (key_of(*pane), spot.bounds.get()))
                            .collect()
                    })
                }
            }
        };
        let (from, goes) = (places(was)(), places(look));
        let holes = match look {
            Look::Panes(panes) => panes.iter().filter(|pane| self.is_browser(**pane)).collect(),
            _ => Vec::new(),
        };
        let holes = holes.into_iter().map(|pane| key_of(*pane)).collect();
        let way = Way {
            turn,
            was: from,
            goes: Box::new(move || goes()),
            follows: Some(key_of(self.active)),
            back,
            holes,
            over: over.iter().map(|card| card.get()).collect(),
            over_next: self.overview.over.clone(),
            ground: hsla(chrome(cx).ground),
            top: TITLE_BAR_HEIGHT,
            ms: motion::ms(cx, FLIGHT_MS),
        };
        flight::begin(way, window, cx)
    }
}
