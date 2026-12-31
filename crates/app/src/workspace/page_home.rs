//! A pane with a page an agent wrote, and the conversation that is from: which pane has that, what of
//! the page's goes there by the user's click, and the way back where the page has the whole tab. It goes
//! there and nowhere else, as text that waits for the user's Enter.

use gpui::{Context, Window};
use trunkr_chat::pages::Page;
use trunkr_core::layout::{self, Dir, PaneId, rects};
use trunkr_core::sftp::visible_name;
use trunkr_core::shell::PaneLaunch;

use super::Workspace;
use crate::browser_pane::{Back, Home, Words};
use crate::page_store::{known, store};

/// A page has the whole tab where the half beside its chat would be narrower.
const NARROW: f32 = 420.0;
/// What the user hears where its words have nowhere to go.
const CLOSED: &str = "Its agent is closed";
const UNKNOWN: &str = "Its agent is not known";

impl Workspace {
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
            let page = view.read(cx).own_page().and_then(|(_, page)| page).cloned();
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

    /// The conversation in the tab of pane `id` whose page `file` is: the same words may stand in two.
    fn talk_beside(&self, id: PaneId, file: &str, cx: &gpui::App) -> Option<String> {
        let pages = known(cx)?.pages();
        let tab = self.tab_index_of_pane(id)?;
        self.panes_in_tab(tab).into_iter().find_map(|id| {
            let talk = self.chats.get(&id)?.read(cx).talk_id()?;
            let page = pages.with_file(file, Some(talk))?;
            (page.conversation.as_deref() == Some(talk)).then(|| talk.to_owned())
        })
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

    /// The user clicked on the page in pane `id` for its conversation's sake: `words` go there, and
    /// wait. Whether they are there.
    pub(super) fn words_from_page(
        &mut self,
        id: PaneId,
        page: &Page,
        words: &Words,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(home) = self.home_of_page(page, cx) else {
            let known = page.conversation.is_some();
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
        page: &str,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.back_to_chat(id, keep, window, cx);
        self.go_to_answer(page, Some(id), window, cx);
    }

    /// The page with this id, as the list has it now.
    pub(super) fn page_with_id(&self, id: &str, cx: &mut Context<Self>) -> Option<Page> {
        store(cx).read(cx).pages().page(id).cloned()
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{AppContext as _, Entity, TestAppContext, px, size};
    use trunkr_chat::pages::{Writer, Written};
    use trunkr_core::page_files::url_of;

    use super::super::all_pages::tests::{page, window};
    use super::super::earlier::tests::claude as conversation;
    use super::super::failover::tests::{Cx, SID, Two, until};
    use super::super::pulse::tests::draw;
    use super::*;
    use crate::browser_pane::BrowserPane;
    use crate::chat_pane::ChatView;
    use crate::page_store::FOLDER;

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
            let page = page("Checkout", self.cx).unwrap();
            let file = self._data.path().join(FOLDER).join(&page.newest().file);
            self.with(|ws, window, cx| ws.page_beside(1, &file, window, cx));
            self.draws();
            let new = self.with(|ws, _, _| {
                ws.panes_in_tab(0).into_iter().find(|id| ws.browser_view_of(*id).is_some())
            });
            let new = new.expect("no pane beside");
            let view = self.with(|ws, _, _| ws.browser_view_of(new).unwrap());
            (new, view)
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
        let page = page("Checkout", t.cx).unwrap().id;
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
        let press = |t: &mut Beside, what: &'static str| {
            let at = t.cx.debug_bounds(what).unwrap_or_else(|| panic!("no {what}"));
            t.cx.simulate_click(at.center(), gpui::Modifiers::none());
            t.draws();
        };
        let line = |t: &mut Beside| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            t.draws();
            let (all, line) =
                (t.cx.debug_bounds("own-compare"), t.cx.debug_bounds("own-compare-line"));
            let (all, line) = (all.expect("nothing over the page"), line.expect("no line"));
            ((line.center().x - all.left()) / all.size.width * 100.0).round()
        };
        press(&mut t, "own-before-button");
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
        press(&mut t, "button:own-compare-on");
        assert_eq!(t.field(), "Go on from version 1 of the page \"Checkout\".");
        t.nothing_is_sent();
        assert!(t.cx.debug_bounds("own-compare").is_none());
        press(&mut t, "own-before-button");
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
        let picks = |name: &str| {
            serde_json::json!({"tag": "button", "name": name, "text": name, "selector": "#a",
                "path": ["div.card"], "rect": [10, 10, 90, 30], "view": [700, 600],
                "spot": [0.5, 0.5]})
            .to_string()
        };
        let point = |t: &mut Beside, name: &str, words: &str| {
            t.cx.update(|window, cx| {
                pane.update(cx, |pane, cx| {
                    let pins = r#"[{"id":1,"sign":"x","here":true,"at":[55,25]},
                        {"id":2,"sign":"y","here":true,"at":[155,325]}]"#;
                    pane.page_answers("pins", pins);
                    pane.page_answers("pick", &picks(name));
                    if pane.points() {
                        pane.toggle_point_for_test(window, cx);
                    }
                    pane.toggle_point_for_test(window, cx);
                });
            });
            t.draws();
            let card = t.cx.debug_bounds("own-note-card").expect("no field at the spot");
            assert!(card.size.width > px(200.0));
            t.cx.simulate_input(words);
            t.cx.simulate_keystrokes("enter");
            t.draws();
        };
        point(&mut t, "Pay now", "Make it louder");
        point(&mut t, "Go back", "Smaller");
        point(&mut t, "Nothing said", "");
        // A newer version waits for the notes to go.
        t.writes("<h1>Pay</h1> louder", 6);
        assert_eq!(t.shown(&pane).1, Some(((2, 3), true)));
        t.nothing_is_sent();
        let add = t.cx.debug_bounds("button:own-notes-add").expect("no way into the message");
        t.cx.simulate_click(add.center(), gpui::Modifiers::none());
        t.draws();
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
