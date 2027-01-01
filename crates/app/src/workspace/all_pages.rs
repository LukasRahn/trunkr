//! "Pages…": every page the agents wrote, of one project or of all, as tiles in a card over the
//! window ([`card::PagesCard`]), and where a pick there leads: beside the pane the user is in, to the
//! answer it is from, out of the app. What becomes of a page is kept by [`crate::page_store`].

mod card;

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Action, App, AppContext as _, Context, Entity, Window};
use schemars::JsonSchema;
use serde::Deserialize;
use trunkr_chat::model::Phase;
use trunkr_chat::pages::Page;
use trunkr_core::agents::find;
use trunkr_core::clock::epoch_now_ms;
use trunkr_core::flags::Flags;
use trunkr_core::home::age;
use trunkr_core::layout::{PaneId, leaf_id};
use trunkr_core::page_files::{HtmlFile, html_file, url_of};
use trunkr_core::picker::{Entry, Target};
use trunkr_core::projects::{Project, TabFacts, place_of};
use trunkr_core::sftp::visible_name;
use trunkr_pulse::agent_session::Thread;
use trunkr_pulse::earlier::{logs, read};
use trunkr_ui::{MenuItem, flash_refused};

pub(super) use card::PagesCard;
use card::{CardEvent, Goes};

use super::Workspace;
use super::earlier::{READABLE, made_for};
use super::messages::Message;
use super::sidebar::menus::item;
use crate::browser_pane::looks_own;
use crate::icons;
use crate::page_store::{dress, known, store};
use crate::page_tiles;
use crate::pane::PageWay;

pub(crate) const NAME: &str = "Pages\u{2026}";
/// Somebody deleted its file.
pub(super) const NO_PAGE: &str = "The page is not there any more";
/// Its answer went with the conversation, or with a part of it.
const NO_ANSWER: &str = "Its answer is not there any more";
/// How often is looked whether a conversation that was opened is read, and how many times at most.
const LOOK: Duration = Duration::from_millis(100);
const LOOKS: usize = 600;

/// The list of all pages: of the project saved entry `project` leads, else of the one the user is
/// in, and of all where that is none.
#[derive(Clone, Default, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct AllPages {
    #[serde(default)]
    pub project: Option<String>,
}

/// Opens the page with this id beside the pane the user is in.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = workspace)]
pub struct OpenPage {
    pub id: String,
}

/// What Ctrl+K finds among the pages for `query`: those whose name has every word of it. Under it
/// stands which of `projects` it was made in, or by whom where that is none of them.
pub(crate) fn found_pages(query: &str, projects: &[Project], cx: &App) -> Vec<Entry> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let Some(store) = known(cx).filter(|_| !words.is_empty()) else { return Vec::new() };
    let (now, home) = (epoch_now_ms(), trunkr_config::paths::home_dir().unwrap_or_default());
    let home = home.to_string_lossy();
    let project = |folder: &str| {
        let at = TabFacts { entry: None, place: None, folder: Some(folder) };
        let its = place_of(&at, projects, &home, cfg!(windows)).map(|(at, _)| &projects[at]);
        Some(visible_name(&its.or_else(|| made_for(folder, projects))?.name))
    };
    let entry = |page: &Page| {
        let agent = || find(&page.agent).map(|def| def.name.to_owned());
        let from = project(&page.folder).or_else(agent);
        let detail = from.into_iter().chain(age(page.newest().at, now));
        Entry {
            key: format!("page:{}", page.id),
            label: visible_name(page.name()),
            detail: detail.collect::<Vec<_>>().join(" \u{b7} "),
            target: Target::Page { id: page.id.clone() },
        }
    };
    let has = |page: &&Page| {
        let name = page.name().to_lowercase();
        words.iter().all(|word| name.contains(word))
    };
    store.pages().all().into_iter().filter(has).map(entry).collect()
}

/// The address of the page in `file`, as a pane that shows it says it.
pub(super) fn address_of(file: &Path) -> Option<String> {
    html_file(file, &[]).ok().as_ref().map(HtmlFile::url).or_else(|| url_of(file))
}

impl Workspace {
    /// Opens the list, or closes it again.
    pub(super) fn open_pages(
        &mut self,
        action: &AllPages,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((card, _)) = &self.open.pages {
            let card = card.clone();
            return self.pages_closed(&card, &CardEvent::Closed(None), window, cx);
        }
        // One card over the window at a time: the keys go back where the last one took them from.
        let picker = self.open.picker.take().map(|(card, _)| card.read(cx).focus_before());
        let prompts = self.open.prompts.take().map(|(card, _)| card.read(cx).focus_before());
        let earlier = self.open.earlier.take().map(|(card, _)| card.read(cx).focus_before());
        if let Some(back) = picker.or(prompts).or(earlier).flatten() {
            window.focus(&back, cx);
        }
        let asked = action.project.is_some();
        let project = action.project.clone().or_else(|| self.chosen_project());
        let of = project.and_then(|id| self.project_of_entry(&id));
        let of = of.map(|p| card::Of { id: p.id.clone(), name: visible_name(&p.name), asked });
        let this = cx.entity();
        let card = cx.new(|cx| PagesCard::new(&this, of, window, cx));
        let events = cx.subscribe_in(&card, window, Self::pages_closed);
        self.open.pages = Some((card, events));
        cx.notify();
    }

    /// Another card takes the place of the list: the keys go back where the list took them from.
    pub(super) fn leave_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((card, _)) = self.open.pages.take() else { return };
        if let Some(back) = card.read(cx).focus_before() {
            window.focus(&back, cx);
        }
        let gone = card.update(cx, |card, _| card.take_removed());
        self.say_removed(gone, cx);
    }

    /// The list is done; a pick leads on.
    fn pages_closed(
        &mut self,
        card: &Entity<PagesCard>,
        event: &CardEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let CardEvent::Closed(goes) = event;
        let gone = card.update(cx, |card, _| card.take_removed());
        let (card, root) = (card.clone(), self.focus.clone());
        let back = move |window: &Window, cx: &App| {
            let card = card.read(cx);
            card.has_focus(window, cx).then(|| card.focus_before().unwrap_or(root))
        };
        self.open.pages = None;
        self.card_closed(back, None, window, cx);
        self.say_removed(gone, cx);
        match goes {
            None => {}
            Some(Goes::Opens(id)) => self.open_page(&OpenPage { id: id.clone() }, window, cx),
            Some(Goes::ToAnswer(id)) => {
                let page = store(cx).read(cx).pages().page(id).cloned();
                if let Some(page) = page {
                    self.go_to_answer(page, None, window, cx);
                }
            }
            Some(Goes::Way(file, way)) => self.open_page_way(self.active, file, *way, window, cx),
        }
    }

    /// The list closed, and `gone` were removed in it: Undo brings them back.
    fn say_removed(&mut self, gone: Vec<Page>, cx: &mut Context<Self>) {
        let title = match gone.as_slice() {
            [] => return,
            [one] => visible_name(one.name()),
            more => format!("{} pages", more.len()),
        };
        let undo = move |_: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            let gone = gone.clone();
            store(cx).update(cx, |store, cx| {
                gone.into_iter().for_each(|page| store.put_back(page, cx));
            });
        };
        let said = Message::news(title, "Removed").sign(crate::icons::TRASH);
        self.say(said.action("Undo", undo), cx);
    }

    /// The newest version of a page, in the pane that has it open. Else beside its agent or the one
    /// pane the user is in; where neither is in front, in a tab of its own.
    pub(super) fn open_page(
        &mut self,
        OpenPage { id }: &OpenPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = store(cx).read(cx);
        let page = list.pages().page(id).cloned();
        let file = page.as_ref().and_then(|page| list.path_of(&page.newest().file));
        let Some((page, file)) = page.zip(file) else {
            return flash_refused(window, cx, NO_PAGE);
        };
        let css = page_tiles::css(cx);
        let its = file.clone();
        // No chat drew it since the theme changed, perhaps: it opens in the one that shows.
        let ready = cx.background_spawn(async move { dress(&its, &css) });
        cx.spawn_in(window, async move |this, cx| {
            let ready = ready.await;
            let _ = this.update_in(cx, |ws, window, cx| match ready {
                Err(e) => {
                    log::warn!("a page: {e}");
                    store(cx).read(cx).is_missed();
                    flash_refused(window, cx, NO_PAGE);
                }
                Ok(()) if !Flags::this_build().browser_pane => {
                    ws.open_page_way(ws.active, &file, PageWay::Browser, window, cx);
                }
                Ok(()) => match ws.pane_with_page(&page, cx) {
                    Some(pane) => ws.go_to_page(pane, &file, window, cx),
                    None => match ws.goes_beside(&page, cx) {
                        Some(pane) => {
                            ws.open_page_way(pane, &file, PageWay::Beside, window, cx);
                        }
                        None => ws.page_in_a_tab(&page, &file, window, cx),
                    },
                },
            });
        })
        .detach();
    }

    /// To pane `pane`, which has a page open, with the version in `file`; where the user left something
    /// on the one that shows that stays.
    fn go_to_page(
        &mut self,
        pane: PaneId,
        file: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (from, tab) = (self.active, self.tabs.active_index());
        let in_sight = self.panes_in_front() && self.tabs.tab_of(pane) == Some(tab);
        // It may be another version that shows, or none yet since the start.
        if let Some(url) = address_of(file) {
            match self.browser_view_of(pane) {
                Some(view) => view.update(cx, |view, cx| match view.url() == url {
                    _ if view.has_failed() => view.come_to(&url, window, cx),
                    true => {}
                    false if view.is_in_use() => view.stays_on_version(cx),
                    false => view.come_to(&url, window, cx),
                }),
                None => _ = self.browsers.first_url.insert(pane, url),
            }
        }
        if !in_sight {
            return self.show_pane_of(&leaf_id(pane), window, cx);
        }
        if from != pane {
            self.unmaximize_tab_of(pane);
            self.whole_if_narrow(pane, from, window, cx);
        }
        cx.notify();
    }

    /// The pane in front `page` opens beside: its agent's, else the one the user is in if that is alone
    /// in its tab or has a page beside it already. Several that have nothing to do with the page keep
    /// their room.
    fn goes_beside(&self, page: &Page, cx: &App) -> Option<PaneId> {
        if !self.panes_in_front() || self.tabs.count() == 0 {
            return None;
        }
        let panes = self.panes_in_tab(self.tabs.active_index());
        let home = self.home_of_page(page, cx).filter(|home| panes.contains(home));
        let has_page = |pane: &PaneId| self.tabs.leaf(*pane).is_some_and(looks_own);
        let roomy = panes.len() == 1 || panes.iter().any(has_page);
        home.or_else(|| roomy.then_some(self.active))
    }

    /// The page in `file` in a tab of its own: where the user is, else where its agent worked.
    fn page_in_a_tab(
        &mut self,
        page: &Page,
        file: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(url) = address_of(file) else { return };
        let here = self.chosen_place().filter(|_| self.page.is_none());
        let its = || self.place_at(self.spot_of_folder(&page.folder)?);
        let place = here.or_else(its);
        let id = self.browser_tab(&url, place, cx);
        self.activate(id, window, cx);
    }

    /// What a page's rows do besides opening it.
    pub(super) fn do_with_page(
        &mut self,
        pane: PaneId,
        file: &Path,
        way: PageWay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        // The same words may stand in two conversations: it is that of the pane.
        let chat = self.chat_in(pane, cx);
        let talk = chat.as_ref().and_then(|chat| chat.read(cx).talk_id());
        let page = known(cx).and_then(|store| store.pages().with_file(name, talk)).cloned();
        match way {
            PageWay::Keep(kept) => {
                if let Some(page) = page {
                    store(cx).update(cx, |store, cx| store.keep(&page.id, kept, cx));
                }
            }
            PageWay::All => {
                let its = page.as_ref().map(|page| self.where_is(&page.folder, true).project);
                let project = match its {
                    Some(project) => project.map(|(id, _)| id),
                    None => {
                        let place = self.tab_index_of_pane(pane).and_then(|t| self.tabs.place(t));
                        place.and_then(|at| self.project_of_place(at)).map(str::to_owned)
                    }
                };
                self.in_main(window, cx, move |ws, window, cx| {
                    ws.open_pages(&AllPages { project }, window, cx);
                    if let Some(((card, _), page)) = ws.open.pages.as_ref().zip(page) {
                        card.update(cx, |card, _| card.begin_at(page.id));
                    }
                });
            }
            _ => {}
        }
    }

    /// Whether there is a way to the answer `page` is from: a pane has its conversation, or that can
    /// be opened again.
    pub(super) fn has_page_answer(&self, page: &Page, cx: &App) -> bool {
        let talk = page.conversation.as_deref().and_then(|id| Thread::recorded(&page.agent, id));
        talk.is_some_and(|thread| READABLE.contains(&thread.agent))
            || self.home_of_page(page, cx).is_some()
    }

    /// Shows the answer `page` is from: in the pane that has its conversation, else that is opened again
    /// as from the earlier ones: beside `beside`, which shows the page, where that leaves room.
    pub(super) fn go_to_answer(
        &mut self,
        page: Page,
        beside: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let talk = page.conversation.as_deref().and_then(|id| Thread::recorded(&page.agent, id));
        if let Some(pane) = self.home_of_page(&page, cx) {
            match talk.and_then(|thread| self.pane_in_talk(&thread)) {
                // It may only wait there.
                Some(its) if its == pane => self.go_to_talk(pane, window, cx),
                _ => self.show_pane_of(&leaf_id(pane), window, cx),
            }
            return self.answer_shows(page, cx);
        }
        let Some(thread) = talk.filter(|thread| READABLE.contains(&thread.agent)) else {
            return flash_refused(window, cx, NO_ANSWER);
        };
        let homes = self.conversation_homes();
        let look = cx.background_spawn(async move {
            let log = logs(&homes, None).into_iter().find(|log| log.thread == thread)?;
            let talk = read(&log)?;
            let there = PathBuf::from(&talk.folder).is_dir();
            Some((talk, there))
        });
        let main = self.main_window;
        cx.spawn(async move |this, cx| {
            let found = look.await;
            let _ = main.update(cx, |_, window, cx| {
                this.update(cx, |ws, cx| match found {
                    None => flash_refused(window, cx, NO_ANSWER),
                    Some((talk, there)) => {
                        let at = ws.where_is(&talk.folder, there);
                        ws.goes_on_with(&talk, &at, None, beside, window, cx);
                        ws.answer_shows(page, cx);
                    }
                })
            });
        })
        .detach();
    }

    /// Brings the answer `page` is from into view, once its conversation is there and read.
    fn answer_shows(&mut self, page: Page, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..LOOKS {
                let done = this.update(cx, |ws, cx| ws.answer_shown(&page, cx));
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor().timer(LOOK).await;
            }
        })
        .detach();
    }

    /// Whether there is nothing more to wait for.
    fn answer_shown(&mut self, page: &Page, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.home_of_page(page, cx) else { return false };
        // In a terminal it is wherever its agent wrote it.
        let Some(chat) = self.chat_in(pane, cx) else { return true };
        if chat.read(cx).chat().phase == Phase::Starting {
            return false;
        }
        // Of a page that was changed the user may mean any answer: the last one that is there.
        let there = chat.update(cx, |chat, cx| {
            page.versions().iter().rev().any(|version| chat.reveal_page(&version.file, cx))
        });
        if !there {
            self.hint(pane, NO_ANSWER, true, cx);
        }
        true
    }

    /// The menu's row that opens the list of the project saved entry `project` leads.
    pub(super) fn pages_item(&self, project: &str, cx: &Context<Self>) -> MenuItem {
        let open = AllPages { project: Some(project.to_owned()) };
        let act = Box::new(move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            ws.open_pages(&open, window, cx)
        });
        item(NAME, act, cx).icon(icons::PAGES)
    }
}

#[cfg(test)]
pub(super) mod tests;
