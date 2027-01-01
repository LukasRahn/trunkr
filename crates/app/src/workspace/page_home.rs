//! A pane with a page an agent wrote, and the conversation that is from: which pane has that, what of
//! the page's goes there by the user's click, and the way back where the page has the whole tab. It goes
//! there and nowhere else, as text that waits for the user's Enter.

use gpui::{Context, Entity, Window};
use trunkr_chat::pages::Page;
use trunkr_core::layout::{self, Dir, PaneId, leaf_id, rects};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;

use super::Workspace;
use crate::browser_pane::{Back, BrowserPane, Home, Words, own_file};
use crate::page_store::known;

/// A page has the whole tab where the half beside its chat would be narrower.
const NARROW: f32 = 420.0;
/// What the user hears where its words have nowhere to go.
const CLOSED: &str = "Its agent is closed";
const UNKNOWN: &str = "Its agent is not known";

/// Where a page of an agent's goes that is opened from a pane.
pub(super) enum Seat {
    /// In the place of the one in this browser pane.
    In(PaneId, Entity<BrowserPane>),
    /// In a new pane beside this one.
    Beside(PaneId),
    /// In a tab of its own.
    Alone,
}

impl Workspace {
    /// Where a page opened from pane `id` goes: in the place of the one in its tab, where `takes` says
    /// that it may. One the user wrote or chose something on, or has notes on, stays: the page goes
    /// beside that, where both have room.
    pub(super) fn seat_of_page(
        &self,
        id: PaneId,
        takes: impl Fn(PaneId) -> bool,
        cx: &gpui::App,
    ) -> Seat {
        // In a window of its own it has nothing beside it.
        let Some(tab) = self.tabs.tab_of(id) else { return Seat::Alone };
        let page = |pane| {
            let view = self.browser_view_of(pane)?;
            view.read(cx).own_page().is_some().then_some((pane, view))
        };
        let pages: Vec<_> = self.panes_in_tab(tab).into_iter().filter_map(page).collect();
        let free = |(pane, view): &&(PaneId, Entity<BrowserPane>)| {
            takes(*pane) && !view.read(cx).is_in_use()
        };
        if let Some((pane, view)) = pages.iter().find(free) {
            return Seat::In(*pane, view.clone());
        }
        let roomy = |pane: &PaneId| self.width_in_tab(*pane).is_none_or(|w| w >= 2.0 * NARROW);
        match pages.iter().map(|(pane, _)| *pane).find(roomy) {
            Some(pane) => Seat::Beside(pane),
            None if pages.is_empty() => Seat::Beside(id),
            None => Seat::Alone,
        }
    }

    /// The page at `url`, which pane `id` leads to, in a tab of its own: the one that has it, else the
    /// one the last such page is in, unless that is in use. `behind`: the user stays where they are.
    pub(super) fn page_alone(
        &mut self,
        id: PaneId,
        url: &str,
        behind: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let own = own_file(url, cx).is_some();
        let all = (0..self.tabs.count()).map(|tab| self.panes_in_tab(tab)).collect::<Vec<_>>();
        let pages = || all.iter().flatten().copied().filter(|pane| self.is_browser(*pane));
        let last = |pane: &PaneId| {
            let free = self.browser_view_of(*pane).is_some_and(|view| {
                let view = view.read(cx);
                view.own_page().is_some() && !view.is_in_use()
            });
            own && free && all.contains(&vec![*pane]) && self.opener_of(*pane) == Some(id)
        };
        let has = |pane: &PaneId| self.page_address(*pane, cx) == url;
        let Some(there) = pages().find(has).or_else(|| pages().find(last)) else {
            return self.open_browser_tab(url, behind, id, window, cx);
        };
        if let Some(view) = self.browser_view_of(there) {
            view.update(cx, |view, cx| view.be_on(url, window, cx));
        }
        if !behind {
            self.show_pane_of(&leaf_id(there), window, cx);
        }
        there
    }

    /// Before the panes are drawn: each page of an agent's among them hears where it is from.
    pub(super) fn tell_page_homes(
        &mut self,
        drawn: &[PaneId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let maximized = &self.maximized;
        self.browsers.whole.retain(|id, _| maximized.contains(id));
        for &id in drawn {
            let Some(view) = self.browser_view_of(id) else { continue };
            let Some(file) = view.read(cx).own_page().map(|(file, _)| file.to_owned()) else {
                continue;
            };
            let talk = self.talk_beside(id, &file, cx);
            view.update(cx, |view, cx| view.is_from(talk, window, cx));
            let its = |view: &BrowserPane| view.own_page().and_then(|(_, page)| page).cloned();
            let page = its(view.read(cx)).or_else(|| {
                // The user took it out of the list and opened it from its answer.
                let page = self.page_of_answer(id, &file, cx)?;
                view.update(cx, |view, cx| view.is_unlisted(page.clone(), cx));
                Some(page)
            });
            let pane = page.as_ref().and_then(|page| self.home_of_page(page, cx));
            let home = match (pane, &page) {
                (Some(pane), _) => {
                    let name = visible_name(&self.pane_label(pane, cx)).into();
                    Home::There { name, mark: self.pane_mark(pane, cx) }
                }
                (None, Some(page)) if page.conversation.is_some() => {
                    Home::Closed { opens: self.has_page_answer(page, cx) }
                }
                _ => Home::Unknown,
            };
            let text = pane.and_then(|pane| self.panes.get(&pane));
            let text = text.map_or(self.font_size, |pane| pane.view.read(cx).font_size());
            let back = self.browsers.whole.get(&id).map(|to| self.back_from_page(*to, pane, cx));
            view.update(cx, |view, _| view.set_home(home, text, back));
        }
    }

    /// The way back to pane `to` from a page that is from the one in `home`: another pane is called by
    /// its name.
    fn back_from_page(&self, to: PaneId, home: Option<PaneId>, cx: &gpui::App) -> Back {
        let (label, tip) = match home == Some(to) {
            true if self.chat_in(to, cx).is_some() => ("Back to the chat", None),
            true => ("Back to its agent", None),
            false => {
                let name = visible_name(&self.pane_label(to, cx));
                ("Back", Some(format!("Back to {name}")))
            }
        };
        Back { label, tip: tip.map_or(label.into(), Into::into) }
    }

    /// The panes in the tab of pane `id`, and the one it was opened from in a tab of its own.
    fn panes_near(&self, id: PaneId) -> impl Iterator<Item = PaneId> + use<> {
        let tab = self.tab_index_of_pane(id).map(|tab| self.panes_in_tab(tab));
        tab.unwrap_or_default().into_iter().chain(self.opener_of(id))
    }

    /// The conversation beside pane `id` whose page `file` is: the same words may stand in two.
    fn talk_beside(&self, id: PaneId, file: &str, cx: &gpui::App) -> Option<String> {
        let pages = known(cx)?.pages();
        self.panes_near(id).find_map(|id| {
            let talk = self.chats.get(&id)?.read(cx).talk_id()?;
            let page = pages.with_file(file, Some(talk))?;
            (page.conversation.as_deref() == Some(talk)).then(|| talk.to_owned())
        })
    }

    /// The page in `file` as an answer beside pane `id` has it.
    fn page_of_answer(&self, id: PaneId, file: &str, cx: &gpui::App) -> Option<Page> {
        self.panes_near(id).find_map(|id| self.chat_in(id, cx)?.read(cx).page_of_answer(file))
    }

    /// The page in pane `new` was opened from pane `from`: where half the tab is not enough for it, it
    /// has all of it, and the keys.
    pub(super) fn whole_if_narrow(
        &mut self,
        new: PaneId,
        from: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another page in its place leads back to where the one before did.
        let from = if new == from { self.browsers.whole.get(&new).copied() } else { Some(from) };
        let Some(from) = from else { return };
        if self.width_in_tab(new).is_some_and(|wide| wide < NARROW) {
            self.maximized.insert(new);
            self.browsers.whole.insert(new, from);
            self.activate(new, window, cx);
        }
    }

    /// How wide pane `id` is among those of its tab; `None` until the window was drawn.
    fn width_in_tab(&self, id: PaneId) -> Option<f32> {
        let area = self.side.panes_at.get().size;
        let area = layout::Rect { x: 0.0, y: 0.0, w: area.width.into(), h: area.height.into() };
        let tab = self.tabs.tab(self.tabs.tab_of(id)?).filter(|_| area.w > 0.0)?;
        rects(&tab.tree, area).into_iter().find(|(its, _)| *its == id).map(|(_, its)| its.w)
    }

    /// The conversation the page in pane `page` is from goes on in the new pane `id`: on the left of
    /// the page, as where that was opened from it, if both have room there and it belongs to that
    /// tab's checkout. Whether it does.
    pub(super) fn opens_beside_page(
        &mut self,
        page: PaneId,
        id: PaneId,
        launch: &PaneLaunch,
    ) -> bool {
        let elsewhere = launch.cwd.as_ref().is_some_and(|its| self.elsewhere(page, its).is_some());
        let shows = self.tabs.tab_of(page) == Some(self.tabs.active_index());
        let roomy = self.width_in_tab(page).is_some_and(|wide| wide >= 2.0 * NARROW);
        let title = self.tabs.tab_of(page).filter(|_| self.given_name(page).is_none());
        let title = title.and_then(|index| self.tabs.given_title(index)).map(str::to_owned);
        if elsewhere || !shows || !roomy || !self.tabs.split_beside(page, Dir::Row, id, launch) {
            return false;
        }
        // The page went by the tab's title, being alone there. That is the chat's word again.
        if title.is_some() && self.tabs.unname(page) {
            title.iter().for_each(|title| _ = self.tabs.rename(id, title));
        }
        self.tabs.swap(page, id);
        self.unmaximize_tab_of(page);
        true
    }

    /// From a page with the whole tab back to where it was opened. `keep`: something of the user's is
    /// on it, so it stays behind the chat.
    pub(super) fn back_to_chat(
        &mut self,
        id: PaneId,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.browsers.whole.remove(&id) else { return };
        self.maximized.remove(&id);
        if self.tab_index_of_pane(chat) != self.tab_index_of_pane(id) {
            return cx.notify();
        }
        match keep {
            true => _ = self.maximized.insert(chat),
            false => self.close_pane(id, window, cx),
        }
        self.activate(chat, window, cx);
    }

    /// The user clicked on `page` in pane `id` for its conversation's sake: `words` go there, and
    /// wait. Whether they are there. `None`: nobody knows which page that is.
    pub(super) fn words_from_page(
        &mut self,
        id: PaneId,
        page: Option<&Page>,
        words: &Words,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let home = page.and_then(|page| Some((page, self.home_of_page(page, cx)?)));
        let Some((page, home)) = home else {
            let known = page.is_some_and(|page| page.conversation.is_some());
            trunkr_ui::flash_refused(window, cx, if known { CLOSED } else { UNKNOWN });
            return false;
        };
        let there = match self.chat_in(home, cx) {
            Some(chat) => {
                chat.update(cx, |chat, cx| match words {
                    Words::Answer { text, .. } => chat.answer_from_page(&page.id, text, cx),
                    Words::GoOn(text) => chat.words_from_page(text, cx),
                    Words::Notes(notes) => chat.notes_from_page(notes.clone(), cx),
                });
                true
            }
            None => self.page_words_into_prompt(home, words, window, cx),
        };
        if !there {
            return false;
        }
        // With what is said the page is done with: the user goes on where it stands.
        let done = !matches!(words, Words::Answer { .. });
        if done && self.browsers.whole.get(&id) == Some(&home) {
            if let Some(view) = self.browser_view_of(id) {
                view.update(cx, |view, cx| view.back_to_chat(cx));
            }
            return true;
        }
        let shows = self.window_of(home) == window.window_handle()
            && self.tab_index_of_pane(home) == self.tab_index_of_pane(id)
            && !self.browsers.whole.contains_key(&id);
        match shows {
            // The user reads it there and sends it, or goes on on the page.
            true if words.by_mouse() => self.activate(home, window, cx),
            true => {}
            false => trunkr_ui::flash(window, cx, "In the message to its agent"),
        }
        true
    }

    /// To the answer the page in pane `id` stands in.
    pub(super) fn answer_of_page(
        &mut self,
        id: PaneId,
        page: &Page,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.back_to_chat(id, keep, window, cx);
        self.go_to_answer(page.clone(), Some(id), window, cx);
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{AppContext as _, TestAppContext, px, size};
    use trunkr_chat::pages::{Writer, Written};
    use trunkr_core::page_files::url_of;

    use super::super::all_pages::tests::{page, window};
    use super::super::earlier::tests::claude as conversation;
    use super::super::failover::tests::{Cx, SID, Two, until};
    use super::super::pulse::tests::draw;
    use super::*;
    use crate::chat_pane::ChatView;
    use crate::page_files_out::SaveAs;
    use crate::page_store::{FOLDER, store};
    use crate::pane::PageWay;

    struct Beside<'a> {
        view: Entity<Workspace>,
        cx: &'a mut Cx,
        chat: Entity<ChatView>,
        _two: Two,
        _data: tempfile::TempDir,
    }

    /// The window of the pages' list, wide enough for two halves, where pane 1 is a chat with the
    /// conversation the page "Checkout" is from, in two versions.
    fn beside(cx: &mut TestAppContext) -> Beside<'_> {
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let (view, cx, two, data) = window(cx);
        cx.simulate_resize(size(px(1600.0), px(900.0)));
        let claude = trunkr_core::agents::find("claude").unwrap();
        let chat = cx.update(|_, cx| {
            let work = two.work.clone();
            let chat = cx.new(|cx| {
                let mut chat = ChatView::new(claude, work, None, 13.0, cx);
                chat.is_talk(SID);
                chat
            });
            let pane = view.read(cx).panes[&1].view.clone();
            pane.update(cx, |pane, cx| pane.show_chat(chat.clone(), cx));
            chat
        });
        cx.run_until_parked();
        let mut beside = Beside { view, cx, chat, _two: two, _data: data };
        beside.with(|ws, window, cx| {
            let other = ws.panes_in_tab(0).into_iter().find(|id| *id != 1);
            other.into_iter().for_each(|id| ws.close_pane(id, window, cx));
            ws.activate(1, window, cx);
        });
        beside.draws();
        beside
    }

    impl Beside<'_> {
        fn with<T>(
            &mut self,
            f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> T,
        ) -> T {
            let view = self.view.clone();
            let it = self.cx.update(|window, cx| view.update(cx, |ws, cx| f(ws, window, cx)));
            self.cx.run_until_parked();
            it
        }

        fn draws(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                draw(self.cx);
            }
        }

        /// The address of version `number` of the page.
        fn url(&mut self, number: usize) -> String {
            let page = page("Checkout", self.cx).unwrap();
            let file = page.versions()[number - 1].file.clone();
            url_of(&self._data.path().join(FOLDER).join(file)).unwrap()
        }

        /// The page opens beside the chat as a click on its picture opens it.
        fn opens(&mut self) -> (PaneId, Entity<BrowserPane>) {
            self.opens_page("Checkout");
            let new = self.with(|ws, _, _| {
                ws.panes_in_tab(0).into_iter().find(|id| ws.browser_view_of(*id).is_some())
            });
            let new = new.expect("no pane beside");
            let view = self.with(|ws, _, _| ws.browser_view_of(new).unwrap());
            (new, view)
        }

        /// The page called `name` is opened from the chat.
        fn opens_page(&mut self, name: &str) {
            let page = page(name, self.cx).unwrap();
            let file = self._data.path().join(FOLDER).join(&page.newest().file);
            self.opens_file(&file);
        }

        fn opens_file(&mut self, file: &std::path::Path) {
            self.with(|ws, window, cx| ws.page_beside(1, file, window, cx));
            self.draws();
        }

        /// The tab of the chat shows again.
        fn shows_chat(&mut self) {
            self.with(|ws, window, cx| ws.select_tab_of(1, window, cx));
            self.draws();
        }

        /// The names of the pages in each tab, and where a pane shows none, its number.
        fn tabs(&mut self) -> Vec<Vec<String>> {
            self.with(|ws, _, cx| {
                let name = |id: PaneId| {
                    let page = ws.browser_view_of(id);
                    let page = page.and_then(|v| Some(v.read(cx).own_page()?.1?.name().to_owned()));
                    page.unwrap_or_else(|| id.to_string())
                };
                let tabs = 0..ws.tabs.count();
                tabs.map(|tab| ws.panes_in_tab(tab).into_iter().map(name).collect()).collect()
            })
        }

        fn writes(&mut self, html: &str, at: u64) {
            let (agent, talk) = ("claude".into(), Some(SID.into()));
            let folder = self._two.work.to_string_lossy().into_owned();
            let writer = Writer { agent, conversation: talk, folder };
            let page = Written {
                block: 0,
                title: "Checkout".into(),
                nth: 0,
                html: html.into(),
                at: Some(at * 1000),
            };
            self.cx.update(|_, cx| {
                store(cx).read(cx).note(writer, vec![page], "a{}\n".into());
            });
            until(self.cx, "the version", |cx| {
                page_at(cx).is_some_and(|page| page.newest().at == at * 1000)
            });
            self.draws();
        }

        fn shown(&mut self, pane: &Entity<BrowserPane>) -> Shown {
            self.cx
                .update(|_, cx| (pane.read(cx).bar_url().to_owned(), pane.read(cx).version_shown()))
        }

        /// The user does on the page what the script tells.
        fn hears(&mut self, pane: &Entity<BrowserPane>, json: &str) {
            self.cx
                .update(|window, cx| pane.update(cx, |pane, cx| pane.page_hears(json, window, cx)));
            self.draws();
        }

        fn field(&mut self) -> String {
            let chat = self.chat.clone();
            self.cx.update(|_, cx| chat.read(cx).unsent(cx).draft.text)
        }

        fn presses(&mut self, what: &'static str) {
            let at = self.cx.debug_bounds(what).unwrap_or_else(|| panic!("no {what}"));
            self.cx.simulate_click(at.center(), gpui::Modifiers::none());
            self.draws();
        }

        /// The user points at the button called `name` on the page and writes `words` to it.
        fn points_at(&mut self, pane: &Entity<BrowserPane>, name: &str, words: &str) {
            let pick = serde_json::json!({"tag": "button", "name": name, "text": name,
                "selector": "#a", "path": ["div.card"], "rect": [10, 10, 90, 30],
                "view": [700, 600], "spot": [0.5, 0.5]});
            self.cx.update(|window, cx| {
                pane.update(cx, |pane, cx| {
                    let pins = r#"[{"id":1,"sign":"x","here":true,"at":[55,25]},
                        {"id":2,"sign":"y","here":true,"at":[155,325]}]"#;
                    pane.page_answers("pins", pins);
                    pane.page_answers("pick", &pick.to_string());
                    if pane.points() {
                        pane.toggle_point_for_test(window, cx);
                    }
                    pane.toggle_point_for_test(window, cx);
                });
            });
            self.draws();
            let card = self.cx.debug_bounds("own-note-card").expect("no field at the spot");
            assert!(card.size.width > px(200.0));
            self.cx.simulate_input(words);
            self.cx.simulate_keystrokes("enter");
            self.draws();
        }

        /// Nothing went to the agent, and nothing waits to.
        fn nothing_is_sent(&mut self) {
            let chat = self.chat.clone();
            self.cx.update(|_, cx| assert!(!chat.read(cx).has_queue(), "something waits"));
        }

        fn said(&mut self) -> Option<String> {
            self.cx.update(|window, cx| {
                let host = trunkr_ui::OverlayHost::for_window(window, cx)?;
                host.read(cx).last_flash().map(|said| said.to_string())
            })
        }
    }

    /// The address, the version and of how many, and whether a newer one waits.
    type Shown = (String, Option<((usize, usize), bool)>);

    fn page_at(cx: &mut Cx) -> Option<Page> {
        page("Checkout", cx)
    }

    /// WHEN a page is opened beside its chat THEN the keyboard stays there, and the pane has the
    /// page's name and goes on to each new version; not once the user went back to an older one, or
    /// wrote something on it: then it says that one is there.
    #[gpui::test]
    fn a_page_beside_follows_its_chat(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        let second = t.url(2);
        assert_eq!(t.shown(&pane), (second, Some(((2, 2), false))));
        assert_eq!(t.with(|ws, _, _| ws.active), 1, "the keyboard stays");
        assert_eq!(t.cx.update(|_, cx| pane.read(cx).title()).as_deref(), Some("Checkout"));
        t.writes("<h1>Pay</h1> louder", 6);
        let third = t.url(3);
        assert_eq!(t.shown(&pane), (third, Some(((3, 3), false))));

        let back = |t: &mut Beside, by| {
            let pane = pane.clone();
            t.cx.update(|_, cx| pane.read(cx).page_was_asked());
            t.cx.update(|window, cx| pane.update(cx, |p, cx| p.steps_version(by, window, cx)));
            t.draws();
            // Each is loaded, not only named.
            let asked = t.cx.update(|_, cx| pane.read(cx).page_was_asked());
            let shown = t.shown(&pane).0;
            let loads = |(act, file): &(&str, serde_json::Value)| {
                *act == "load" && file.as_str().is_some_and(|file| shown.ends_with(file))
            };
            assert!(asked.iter().any(loads), "{shown} is not loaded: {asked:?}");
        };
        back(&mut t, -1);
        t.writes("<h1>Pay</h1> louder still", 7);
        assert_eq!(t.shown(&pane).1, Some(((2, 4), true)), "it stays where the user went");
        // The second of two quick ones goes on from where the first leads.
        for _ in 0..2 {
            t.cx.update(|window, cx| pane.update(cx, |p, cx| p.steps_version(1, window, cx)));
        }
        t.draws();
        assert_eq!(t.shown(&pane).1, Some(((4, 4), false)));
        t.cx.update(|_, cx| pane.read(cx).page_answers("now", r#"{"place":[0,9],"wrote":true}"#));
        t.writes("<h1>Pay</h1> as it was", 8);
        assert_eq!(t.shown(&pane).1, Some(((4, 5), true)), "what they wrote is on it");
    }

    /// WHEN the file of an older version is gone THEN the pane says so and leads to the newest one.
    #[gpui::test]
    fn a_version_that_is_gone_leads_to_the_newest(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        let first = page("Checkout", t.cx).unwrap().versions()[0].file.clone();
        std::fs::remove_file(t._data.path().join(FOLDER).join(first)).unwrap();
        t.cx.update(|window, cx| pane.update(cx, |p, cx| p.steps_version(-1, window, cx)));
        until(t.cx, "a word about it", |cx| {
            draw(cx);
            cx.debug_bounds("bp-error").is_some()
        });
        assert_eq!(t.shown(&pane).1, Some(((1, 2), false)));
        t.cx.update(|_, cx| pane.read(cx).page_was_asked());
        let way = t.cx.debug_bounds("button:bp-remedy-0").expect("no way on");
        t.cx.simulate_click(way.center(), gpui::Modifiers::none());
        t.draws();
        assert_eq!(t.shown(&pane).1, Some(((2, 2), false)));
        let newest = page("Checkout", t.cx).unwrap().newest().file.clone();
        let asked = t.cx.update(|_, cx| pane.read(cx).page_was_asked());
        assert!(asked.contains(&("load", newest.into())), "{asked:?}");
    }

    /// WHEN half the tab is too narrow for a page THEN it has the whole tab, and Esc leads back to the
    /// chat; with something of the user's on it, it stays behind that.
    #[gpui::test]
    fn a_page_without_room_has_the_whole_tab(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        t.cx.simulate_resize(size(px(900.0), px(700.0)));
        t.draws();
        let (id, pane) = t.opens();
        assert!(t.with(|ws, _, _| ws.maximized.contains(&id) && ws.active == id));
        t.hears(&pane, r#"{"escape":true}"#);
        assert_eq!(
            t.with(|ws, _, _| (ws.active, ws.panes_in_tab(0), ws.maximized.len())),
            (1, vec![1], 0)
        );

        let (id, pane) = t.opens();
        t.cx.update(|_, cx| pane.read(cx).page_answers("now", r#"{"place":[0,0],"wrote":true}"#));
        t.hears(&pane, r#"{"escape":true}"#);
        let there = t.with(|ws, _, _| (ws.active, ws.panes_in_tab(0), ws.maximized.contains(&1)));
        assert_eq!(there, (1, vec![1, id], true));
        t.with(|ws, window, cx| ws.close_pane(id, window, cx));
        t.cx.simulate_resize(size(px(1600.0), px(900.0)));
        t.draws();
        let (id, pane) = t.opens();
        t.hears(&pane, r#"{"escape":true}"#);
        assert!(t.with(|ws, _, _| ws.panes_in_tab(0) == [1, id]), "beside there is no way back");
    }

    /// WHEN the user clicks on an answer of a page THEN it stands in the message of the page's chat, in
    /// the place of the one before, and is not sent; with that chat closed nobody gets it.
    #[gpui::test]
    fn an_answer_goes_to_the_pages_own_chat(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (id, pane) = t.opens();
        let say = |what: &str, mouse: bool| {
            format!(r#"{{"say":"{what}","fields":[["size","M"]],"button":3,"mouse":{mouse}}}"#)
        };
        t.with(|ws, window, cx| ws.activate(id, window, cx));
        t.hears(&pane, &say("Take A", false));
        assert_eq!(t.field(), "Checkout: Take A (size: M)");
        assert_eq!(t.with(|ws, _, _| ws.active), id, "a held Enter would send it");
        let asked = t.cx.update(|_, cx| pane.read(cx).page_was_asked());
        assert!(asked.contains(&("took", 3.into())), "{asked:?}");
        t.hears(&pane, &say("Take B", true));
        assert_eq!(
            (t.field().as_str(), t.with(|ws, _, _| ws.active)),
            ("Checkout: Take B (size: M)", 1)
        );
        t.cx.simulate_input("!");
        t.hears(&pane, &say("Take C", true));
        let both = "Checkout: Take B (size: M)!\nCheckout: Take C (size: M)";
        assert_eq!(t.field(), both, "what the user changed is theirs");
        t.nothing_is_sent();

        // Another conversation is in the chat's pane since.
        let chat = t.chat.clone();
        t.cx.update(|_, cx| chat.update(cx, |chat, _| chat.is_talk("another")));
        t.draws();
        t.hears(&pane, &say("Take D", true));
        assert_eq!((t.field().as_str(), t.said().as_deref()), (both, Some(CLOSED)));
    }

    /// WHEN a page calls itself another one, or the user follows a link within it, THEN the pane still
    /// has the page that was loaded, and what is clicked on it goes to that one's chat.
    #[gpui::test]
    fn a_page_is_the_one_that_was_loaded(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        let was = t.shown(&pane);
        let file = was.0.rsplit('/').next().unwrap().to_owned();
        let other = page("Guide", t.cx).unwrap().newest().file.clone();
        for name in [other, format!("{file}#end"), format!("{file}?tab=2"), "x.html".into()] {
            t.cx.update(|window, cx| {
                pane.update(cx, |pane, cx| pane.page_names_itself(&name, window, cx));
            });
            t.draws();
            assert_eq!(t.shown(&pane), was, "{name}");
        }
        t.hears(&pane, r#"{"say":"Take A","fields":[],"button":1,"mouse":true}"#);
        assert_eq!(t.field(), "Checkout: Take A");
    }

    /// WHEN the user wrote or chose something on a page THEN it keeps its pane as another page is opened
    /// from its chat: that is beside it, or in a tab of its own where the two have no room. One they only
    /// read makes room. Its own newer version waits, also where the user asks the list for the page.
    #[gpui::test]
    fn a_page_in_use_keeps_its_pane(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        t.opens_page("Sales");
        assert_eq!(t.tabs(), [["1", "Sales"]], "it was only read");
        t.opens_page("Checkout");
        t.hears(&pane, r#"{"used":true}"#);
        for name in ["Guide", "Sales"] {
            t.shows_chat();
            t.opens_page(name);
            assert_eq!(t.tabs(), [vec!["1", "Checkout"], vec![name]], "no room beside");
            assert_eq!(t.with(|ws, _, _| ws.tabs.active_index()), 1, "the user sees it");
        }
        t.cx.simulate_resize(size(px(2400.0), px(900.0)));
        t.shows_chat();
        t.opens_page("Guide");
        assert_eq!(t.tabs(), [vec!["1", "Checkout", "Guide"], vec!["Sales"]]);

        t.writes("<h1>Pay</h1> louder", 6);
        assert_eq!(t.shown(&pane).1, Some(((2, 3), true)));
        // Without panes for pages the list opens it in the browser.
        if !trunkr_core::flags::Flags::this_build().browser_pane {
            return;
        }
        let checkout = page("Checkout", t.cx).unwrap().id;
        let open = crate::workspace::OpenPage { id: checkout };
        t.with(|ws, window, cx| ws.open_page(&open, window, cx));
        t.draws();
        assert_eq!(t.shown(&pane).1, Some(((2, 3), true)), "what they wrote is on it");
        // What they wrote went along with an answer.
        t.hears(&pane, r#"{"used":false}"#);
        t.with(|ws, window, cx| ws.open_page(&open, window, cx));
        t.draws();
        assert_eq!(t.shown(&pane).1, Some(((3, 3), false)));
    }

    /// WHEN a page goes on to its next version THEN that gets the tabs the user had chosen, as it gets
    /// the place they had scrolled to.
    #[gpui::test]
    fn the_chosen_tabs_go_along_to_the_next_version(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        for (place, at) in [([0.0, 9.0], 6), ([0.0, 0.0], 7)] {
            let now = serde_json::json!({"place": place, "tabs": ["Week", ""], "wrote": false});
            t.cx.update(|_, cx| pane.read(cx).page_answers("now", &now.to_string()));
            t.writes(&format!("<h1>Pay</h1> {at}"), at);
            t.cx.update(|_, cx| pane.read(cx).page_was_asked());
            t.cx.update(|window, cx| pane.update(cx, |pane, cx| pane.page_is_there(window, cx)));
            let asked = t.cx.update(|_, cx| pane.read(cx).page_was_asked());
            let to = serde_json::json!({"place": place, "tabs": ["Week", ""]});
            assert!(asked.contains(&("place", to)), "{asked:?}");
        }
    }

    /// WHEN a page is not in the list, as the user took it out, THEN what they click on it still goes to
    /// its chat while it is open, and once it was opened from its answer again. Where nobody knows whose
    /// it is, that is said.
    #[gpui::test]
    fn a_page_out_of_the_list_still_has_its_chat(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let answer = "Look:\n```html page Checkout\n<h1>Pay</h1> with a voucher\n```\n";
        let chat = t.chat.clone();
        t.cx.update(|_, cx| chat.update(cx, |chat, cx| chat.has_answered(answer, cx)));
        t.draws();
        let removed = |t: &mut Beside, name: &str| {
            let page = page(name, t.cx).unwrap();
            t.cx.update(|_, cx| store(cx).update(cx, |store, cx| store.remove(&page.id, cx)));
            t.draws();
            t._data.path().join(FOLDER).join(&page.newest().file)
        };
        let take =
            |what: &str| format!(r#"{{"say":"{what}","fields":[],"button":1,"mouse":true}}"#);
        let (id, pane) = t.opens();
        let checkout = removed(&mut t, "Checkout");
        assert!(page("Checkout", t.cx).is_none());
        t.hears(&pane, &take("Take A"));
        assert_eq!(t.field(), "Checkout: Take A");

        t.with(|ws, window, cx| ws.close_pane(id, window, cx));
        t.opens_file(&checkout);
        assert_eq!(t.tabs(), [["1", "Checkout"]]);
        let pane = t.with(|ws, _, _| ws.browser_view_of(ws.panes_in_tab(0)[1]).unwrap());
        t.hears(&pane, &take("Take B"));
        assert_eq!(t.field(), "Checkout: Take B");

        let sales = removed(&mut t, "Sales");
        t.opens_file(&sales);
        t.hears(&pane, &take("Take C"));
        assert_eq!((t.field().as_str(), t.said().as_deref()), ("Checkout: Take B", Some(UNKNOWN)));
    }

    /// WHEN a page is opened from a chat that is out in a window of its own THEN it is in a tab of the
    /// main window, and what is clicked on it still goes to that chat.
    #[gpui::test]
    fn a_page_of_a_chat_in_its_own_window_has_a_tab(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        super::super::tearoff::tests::tear_off(&t.view, 1, t.cx);
        for name in ["Sales", "Checkout"] {
            let page = page(name, t.cx).unwrap();
            let file = t._data.path().join(FOLDER).join(&page.newest().file);
            let (view, own) = (t.view.clone(), t.with(|ws, _, _| ws.window_of(1)));
            let opens = |_, window: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |ws, cx| ws.page_beside(1, &file, window, cx));
            };
            own.update(t.cx, opens).unwrap();
            t.draws();
            let tabs = t.tabs();
            let pages: Vec<_> =
                tabs.iter().filter(|tab| tab.len() == 1 && tab[0] == name).collect();
            assert_eq!(pages.len(), 1, "{tabs:?}");
            assert!(
                !tabs.iter().flatten().any(|its| its == "Sales" && name != "Sales"),
                "{tabs:?}"
            );
        }
        let id = t.with(|ws, _, _| ws.active);
        let pane = t.with(|ws, _, _| ws.browser_view_of(id).expect("it is not in front"));
        t.hears(&pane, r#"{"say":"Take A","fields":[],"button":1,"mouse":true}"#);
        assert_eq!(t.field(), "Checkout: Take A");
    }

    /// WHEN an agent wrote a version once more as it had been THEN the user's words name each as the
    /// agent counts them, which is not as the list does.
    #[gpui::test]
    fn a_version_has_the_name_its_agent_knows(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        t.cx.update(|_, cx| {
            cx.set_global(crate::browser_pane::shot::tests::Fake {
                high: 900.0,
                ..Default::default()
            });
        });
        t.writes("<h1>Pay</h1> with a card", 6);
        let (_, pane) = t.opens();
        assert_eq!(t.shown(&pane).1, Some(((2, 2), false)));
        t.presses("own-before-button");
        t.presses("button:own-compare-on");
        let before = "Go on from the one before your last version of the page \"Checkout\".";
        assert_eq!(t.field(), before);
        t.points_at(&pane, "Pay now", "Louder");
        t.presses("button:own-notes-add");
        let chat = t.chat.clone();
        let pasted = t.cx.update(|_, cx| chat.read(cx).unsent(cx).draft.pasted);
        let notes = "Notes on the page \"Checkout\", your last version:\n\
            1. button \"Pay now\" in div.card: Louder";
        assert_eq!(pasted, [notes]);
    }

    /// WHEN a page the user wrote or chose something on is saved from its pane THEN a PDF has it as it
    /// stands there, and of what has not that is said.
    #[gpui::test]
    fn a_pdf_has_what_the_user_left_on_the_page(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (id, pane) = t.opens();
        let checkout = page("Checkout", t.cx).unwrap();
        let file = t._data.path().join(FOLDER).join(&checkout.newest().file);
        let to = tempfile::tempdir().unwrap();
        let save = |t: &mut Beside, kind: SaveAs, name: &str| {
            let way = PageWay::Save(kind);
            t.with(|ws, window, cx| ws.take_page(id, file.clone(), true, way, window, cx));
            t.cx.simulate_new_path_selection(|_| Some(to.path().join(name)));
            t.cx.run_until_parked();
            (
                String::from_utf8_lossy(&std::fs::read(to.path().join(name)).unwrap()).into(),
                t.said(),
            )
        };
        let as_written = |more: &str| Some(format!("Saved as the agent wrote it{more}"));
        assert_eq!(save(&mut t, SaveAs::Pdf, "a.pdf"), (String::from("%PDF-1"), None));
        t.hears(&pane, r#"{"used":true}"#);
        t.cx.update(|_, cx| pane.read(cx).page_answers("pdf", "%PDF of the pane"));
        assert_eq!(save(&mut t, SaveAs::Pdf, "b.pdf"), ("%PDF of the pane".into(), None));
        let (_, said) = save(&mut t, SaveAs::Png, "b.png");
        assert_eq!(said, as_written(", a PDF has it as you left it"));
        // The engine could not print the one in the pane.
        assert_eq!(save(&mut t, SaveAs::Pdf, "c.pdf"), ("%PDF-1".into(), as_written("")));
    }

    /// WHEN the chat of a page is closed and the user opens it from there THEN it goes on on the left of
    /// the page, as before; in a tab of its own where the two have no room.
    #[gpui::test]
    fn a_closed_chat_opens_beside_its_page(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let folder = t._two.work.to_string_lossy().into_owned();
        t.cx.update(|_, cx| {
            let claude = trunkr_core::agents::find("claude").unwrap();
            let found = vec![(claude, claude.commands[0])];
            cx.set_global(crate::agents::Agents { found, looked_at: Some(trunkr_ui::mono_ms()) });
        });
        t.with(|ws, _, _| {
            conversation(ws, None, &folder, SID, "Fix the checkout", 100);
            ws.tabs.rename_tab(0, "Season");
        });
        let (id, _) = t.opens();
        let page = page("Checkout", t.cx).unwrap();
        let opens = |t: &mut Beside| {
            let had = t.with(|ws, window, cx| {
                let its = ws.panes.keys().copied().filter(|pane| *pane != id).collect::<Vec<_>>();
                its.into_iter().for_each(|pane| ws.close_pane(pane, window, cx));
                ws.panes.len()
            });
            t.draws();
            t.with(|ws, window, cx| ws.answer_of_page(id, &page, false, window, cx));
            let (view, starts) = (t.view.clone(), t._two.starts.clone());
            until(t.cx, "the chat", |cx| {
                let there = cx.update(|_, cx| view.read(cx).panes.len()) > had;
                there && !starts.lock().unwrap().is_empty()
            });
            t.draws();
            let line = starts.lock().unwrap().remove(0).lines.pop().unwrap();
            assert!(line.contains(&format!("--resume {SID}")), "{line}");
        };
        opens(&mut t);
        let chat = t.with(|ws, _, _| ws.active);
        assert_eq!(t.with(|ws, _, _| (ws.tabs.count(), ws.panes_in_tab(0))), (1, vec![chat, id]));
        let names = t.with(|ws, _, cx| [chat, id].map(|pane| ws.pane_label(pane, cx)));
        assert_eq!(names.each_ref().map(|name| name.as_ref()), ["Season", "Checkout"]);
        t.cx.simulate_resize(size(px(1000.0), px(700.0)));
        t.draws();
        opens(&mut t);
        let there = t.with(|ws, _, _| (ws.tabs.count(), ws.panes_in_tab(0)));
        assert_eq!(there, (2, vec![id]), "they have no room");
    }

    /// WHEN the user compares THEN the version before lies over the one that shows, up to a line that the
    /// arrows and the mouse move, Tab takes an older one, and "Go on" writes that into the field; Esc
    /// ends it.
    #[gpui::test]
    fn two_versions_lie_over_each_other(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        t.cx.update(|_, cx| {
            cx.set_global(crate::browser_pane::shot::tests::Fake {
                high: 900.0,
                ..Default::default()
            });
        });
        t.writes("<h1>Pay</h1> louder", 6);
        let (_, pane) = t.opens();
        let line = |t: &mut Beside| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            t.draws();
            let (all, line) =
                (t.cx.debug_bounds("own-compare"), t.cx.debug_bounds("own-compare-line"));
            let (all, line) = (all.expect("nothing over the page"), line.expect("no line"));
            ((line.center().x - all.left()) / all.size.width * 100.0).round()
        };
        t.presses("own-before-button");
        assert_eq!(line(&mut t), 50.0);
        assert_eq!(t.cx.update(|_, cx| pane.read(cx).compared()), Some([2, 3]));
        t.cx.simulate_keystrokes("left left shift-right");
        assert_eq!(line(&mut t), 41.0);
        t.cx.simulate_keystrokes("tab");
        t.draws();
        assert_eq!(t.cx.update(|_, cx| pane.read(cx).compared()), Some([1, 3]));
        let all = t.cx.debug_bounds("own-compare").unwrap();
        let at = |part: f32| all.origin + gpui::point(all.size.width * part, px(100.0));
        let none = gpui::Modifiers::none();
        t.cx.simulate_mouse_down(at(0.4), gpui::MouseButton::Left, none);
        t.cx.simulate_mouse_move(at(0.8), Some(gpui::MouseButton::Left), none);
        t.cx.simulate_mouse_up(at(0.8), gpui::MouseButton::Left, none);
        t.cx.simulate_mouse_move(at(0.2), None, none);
        assert_eq!(line(&mut t), 80.0, "it is let go");
        t.presses("button:own-compare-on");
        assert_eq!(t.field(), "Go on from version 1 of the page \"Checkout\".");
        t.nothing_is_sent();
        assert!(t.cx.debug_bounds("own-compare").is_none());
        t.presses("own-before-button");
        t.cx.simulate_keystrokes("escape");
        t.draws();
        assert!(t.cx.debug_bounds("own-compare").is_none(), "Esc ends it");
    }

    /// WHEN the user sets notes on a page THEN each gets a field at its place, they wait on the page,
    /// and "Add to message" puts them over the field as one card, unsent.
    #[gpui::test]
    fn notes_go_into_the_message_as_one_card(cx: &mut TestAppContext) {
        let mut t = beside(cx);
        let (_, pane) = t.opens();
        t.points_at(&pane, "Pay now", "Make it louder");
        t.points_at(&pane, "Go back", "Smaller");
        t.points_at(&pane, "Nothing said", "");
        // A newer version waits for the notes to go, and another page has a place of its own.
        t.writes("<h1>Pay</h1> louder", 6);
        assert_eq!(t.shown(&pane).1, Some(((2, 3), true)));
        t.opens_page("Guide");
        assert_eq!(t.tabs(), [vec!["1", "Checkout"], vec!["Guide"]]);
        t.shows_chat();
        t.nothing_is_sent();
        t.presses("button:own-notes-add");
        let chat = t.chat.clone();
        let draft = t.cx.update(|_, cx| chat.read(cx).unsent(cx).draft);
        let notes = "Notes on the page \"Checkout\", version 2:\n\
            1. button \"Pay now\" in div.card: Make it louder\n\
            2. button \"Go back\" in div.card: Smaller";
        assert_eq!((draft.text.as_str(), draft.pasted), ("", vec![notes.to_owned()]));
        t.nothing_is_sent();
        assert!(t.cx.debug_bounds("own-notes").is_none(), "they are still on the page");
        // There they can be read and changed.
        let card = t.cx.debug_bounds("chat-notes").expect("no card over the field");
        t.cx.simulate_click(card.center(), gpui::Modifiers::none());
        t.draws();
        t.cx.simulate_keystrokes("end");
        t.cx.simulate_input(", please");
        t.cx.simulate_keystrokes("escape");
        t.draws();
        let draft = t.cx.update(|_, cx| chat.read(cx).unsent(cx).draft);
        assert!(draft.pasted[0].contains("Make it louder, please\n2. "), "{:?}", draft.pasted);
    }
}
