//! Where a web page opens that a link of a terminal or a chat leads to, once it is to open in here:
//! one of this computer beside its pane, any other in a tab of its own. A page that is open already
//! is used again, and so is the one the last link opened, as long as the user went nowhere from
//! there: links do not pile up tabs. A server's own page comes through a forward made for it
//! ([`crate::port_forward::page`]).

use gpui::{App, Context, Window};
use serde_json::json;
use trunkr_core::browser_pane::{is_here, stored_url};
use trunkr_core::layout::{Dir, PaneId};
use trunkr_core::link_ways::same_address;
use trunkr_core::page_asks::origin_of;
use trunkr_core::page_forward;
use trunkr_core::shell::PaneLaunch;
use trunkr_core::ssh::SshRef;

use super::Workspace;
use crate::port_forward::page;

/// A browser pane that a link opened.
pub(super) struct FromLink {
    /// The pane of the link.
    from: PaneId,
    /// Where the page came to rest, a redirect followed; `None` until then.
    at: Option<String>,
}

impl Workspace {
    /// The server pane `id` runs on, if `url` is an address of its own there.
    pub(super) fn servers_own(&self, id: PaneId, url: &str) -> Option<SshRef> {
        SshRef::from_json(self.panes.get(&id)?.launch.ssh.as_ref()?).filter(|_| is_here(url))
    }

    /// The page `url` that a link of pane `id` names, in a browser pane.
    pub(super) fn open_link_here(
        &mut self,
        id: PaneId,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(server) = self.servers_own(id, url) {
            return page::open(id, url, server, cx);
        }
        if window.window_handle() == self.main_window {
            self.page_of_link(id, url, window, cx);
            return;
        }
        // From a window of its own: the pages are in the main one.
        let (workspace, url) = (cx.entity(), url.to_owned());
        let _ = self.main_window.update(cx, move |_, window, cx| {
            window.activate_window();
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |ws, cx| ws.page_of_link(id, &url, window, cx));
            });
        });
    }

    /// [`Self::open_link_here`] in the main window; the browser pane it is in. `None`: pane `id` is
    /// gone.
    pub(crate) fn page_of_link(
        &mut self,
        id: PaneId,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let tab = self.tab_index_of_pane(id)?;
        // A page that asked for the way to its server.
        if let Some(view) = self.browser_view_of(id) {
            view.update(cx, |view, cx| view.come_to(url, window, cx));
            return Some(id);
        }
        let here = is_here(url);
        // Two programs, one of them a server's, may have had one address here after each other.
        let server = page::behind(url, cx);
        let same = |pane: PaneId| match (&server, self.page_server(pane, cx)) {
            (Some(server), Some(other)) => server.is(&other),
            (server, other) => server.is_none() && other.is_none(),
        };
        let beside: Vec<_> =
            self.panes_in_tab(tab).into_iter().filter(|p| self.is_browser(*p)).collect();
        let is_there =
            |pane: &PaneId| same_address(&self.page_address(*pane, cx), url) && same(*pane);
        // In its own tab first, which shows it already.
        let there = beside.iter().copied().find(&is_there);
        let there = there.or_else(|| self.pages_near(tab).into_iter().find(is_there));
        if let Some(there) = there {
            self.unmaximize_tab_of(there);
            let at = self.page_address(there, cx);
            if let Some(view) = self.browser_view_of(there) {
                view.update(cx, |view, cx| view.be_on(&at, window, cx));
            }
            if !(here && beside.contains(&there)) {
                self.activate(there, window, cx);
            }
            cx.notify();
            return Some(there);
        }
        if here {
            // A server's program may come through another port here than before.
            let origin = |p: PaneId| origin_of(&self.page_address(p, cx)) == origin_of(url);
            let ours = |p: &&PaneId| same(**p) && (server.is_some() || origin(**p));
            // Else the page of a server that ended: this may be the same one on another port.
            let ended = |p: &&PaneId| {
                let failed =
                    self.browser_view_of(**p).is_some_and(|view| view.read(cx).has_failed());
                let there = self.page_server(**p, cx).map(|other| other.ssh);
                failed
                    && is_here(&self.page_address(**p, cx))
                    && there == server.as_ref().map(|server| server.ssh.clone())
            };
            let known = beside.iter().find(ours).or_else(|| beside.iter().find(ended)).copied();
            if let Some(view) = known.and_then(|known| self.browser_view_of(known)) {
                self.unmaximize_tab_of(id);
                view.update(cx, |view, cx| view.come_to(url, window, cx));
                return known;
            }
            if let Some(new) = self.split_page(id, url, cx) {
                return Some(new);
            }
        } else if let Some(last) = self.untouched_page_of(id, cx)
            && let Some(view) = self.browser_view_of(last)
        {
            view.update(cx, |view, cx| view.come_to(url, window, cx));
            self.browsers.links.insert(last, FromLink { from: id, at: None });
            self.unmaximize_tab_of(last);
            self.activate(last, window, cx);
            return Some(last);
        }
        let new = self.open_browser_tab(url, false, id, window, cx);
        self.browsers.links.insert(new, FromLink { from: id, at: None });
        Some(new)
    }

    /// A browser pane with `url` beside pane `id`, which keeps the keyboard; `None`: no room.
    pub(super) fn split_page(
        &mut self,
        id: PaneId,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Option<PaneId> {
        let new = self.tabs.next_pane_id();
        if !self.tabs.split_beside(id, Dir::Row, new, &PaneLaunch::default()) {
            return None;
        }
        self.unmaximize_tab_of(id);
        self.tabs.set_browser(new, json!({"url": stored_url(url)}));
        self.browsers.first_url.insert(new, url.to_owned());
        cx.notify();
        Some(new)
    }

    /// The browser panes in the tabs of the checkout that tab `tab` is of.
    fn pages_near(&self, tab: usize) -> Vec<PaneId> {
        let Some(place) = self.place_of_tab(tab) else { return Vec::new() };
        self.panes_of(&place).filter(|pane| self.is_browser(*pane)).collect()
    }

    /// The page the last link of pane `id` opened, if it still is where that link led.
    fn untouched_page_of(&self, id: PaneId, cx: &App) -> Option<PaneId> {
        let mut pages = self.browsers.links.iter().filter(|(_, link)| link.from == id);
        let stays = |pane: PaneId, link: &FromLink| {
            let rests = link.at.as_deref().is_some_and(|at| self.page_address(pane, cx) == at);
            rests && self.is_browser(pane)
        };
        let newest = pages.by_ref().map(|(pane, _)| *pane).max()?;
        self.browsers.links.get(&newest).is_some_and(|link| stays(newest, link)).then_some(newest)
    }

    /// The page in browser pane `pane` said something new: whether that is where its link led.
    pub(super) fn link_landed(&mut self, pane: PaneId, cx: &App) {
        let Some(link) = self.browsers.links.get(&pane).filter(|link| link.at.is_none()) else {
            return;
        };
        let from = link.from;
        let rests = |view: gpui::Entity<_>| {
            let view: &crate::browser_pane::BrowserPane = view.read(cx);
            view.rests_at().map(str::to_owned)
        };
        if let Some(at) = self.browser_view_of(pane).and_then(rests) {
            self.browsers.links.insert(pane, FromLink { from, at: Some(at) });
        }
    }

    /// Whether a forward to `port` here still has its page: one of the browser panes in `pages`, or
    /// another that shows what is behind it.
    pub(crate) fn page_lives(&self, pages: &[PaneId], port: u16, cx: &App) -> bool {
        (0..self.tabs.count()).flat_map(|tab| self.panes_in_tab(tab)).any(|pane| {
            self.is_browser(pane)
                && (pages.contains(&pane)
                    || page_forward::is_behind(&self.page_address(pane, cx), port))
        })
    }

    /// Says in pane `id` that the way to the server is being made, or no more of it.
    pub(crate) fn page_on_its_way(&mut self, id: PaneId, on: bool, cx: &mut Context<Self>) {
        // A page that waits for it says so itself.
        if let Some(view) = self.browser_view_of(id) {
            return view.update(cx, |_, cx| cx.notify());
        }
        match on {
            true => self.hint_while(id, "Opening the page\u{2026}", cx),
            false => self.drop_hint(id, cx),
        }
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use trunkr_core::layout::{Tabs, leaf_id};
    use trunkr_core::session::Tab;

    use super::*;
    use crate::config::AppConfig;

    /// Two tabs of one terminal each, panes 1 and 2, which run nothing.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        cx.update(|cx| cx.set_global(crate::browser_pane::look::TestEngine));
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        let tabs = (1..=2).map(|n| {
            let tree = json!({"type": "leaf", "id": leaf_id(n)});
            Tab { title: "Shell".into(), tree, workspace_id: None, open_root: None, place: None }
        });
        let tabs = Tabs::from_session(tabs.collect(), 0).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| {
            Workspace::new(tabs, vec![], launcher, false, window, cx)
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// The browser pane a link of pane `id` to `url` opens, and how many tabs there are then.
    fn follow(
        view: &Entity<Workspace>,
        (id, url): (PaneId, &str),
        cx: &mut VisualTestContext,
    ) -> (PaneId, usize) {
        let page = cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.page_of_link(id, url, window, cx).expect("a page"))
        });
        cx.run_until_parked();
        cx.update(|_, cx| (page, view.read(cx).tabs.count()))
    }

    #[gpui::test]
    fn a_page_of_this_computer_opens_beside_and_stays_one(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let before = cx.update(|_, cx| view.read(cx).active);
        let (page, tabs) = follow(&view, (1, "http://localhost:5173/"), cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((tabs, ws.tab_index_of_pane(page), ws.active), (2, Some(0), before));
        });
        assert_eq!(follow(&view, (1, "http://localhost:5173/a"), cx), (page, 2), "the same server");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).page_address(page, cx), "http://localhost:5173/a");
        });
        let (other, tabs) = follow(&view, (1, "http://localhost:3000/"), cx);
        assert!(other != page && tabs == 2, "another server");
        let forwarded =
            |ws: &Workspace, cx: &App| (ws.page_lives(&[], 3000, cx), ws.page_lives(&[], 3001, cx));
        cx.update(|_, cx| assert_eq!(forwarded(view.read(cx), cx), (true, false)));
        // That server ended, and the next one listens elsewhere: its page takes the failed one's place.
        cx.update(|window, cx| {
            let failed = view.read(cx).browser_view_of(other).unwrap();
            failed.update(cx, |p, cx| p.refuse(window, cx));
        });
        assert_eq!(follow(&view, (1, "http://localhost:3001/"), cx), (other, 2), "its next port");
        assert!(
            follow(&view, (1, "http://localhost:3002/"), cx).0 != other,
            "a page on its way stays"
        );
    }

    /// WHEN a page of a server and one of this computer had the same address after each other THEN a
    /// link to the one is not followed in the pane of the other; the server's page is found again at
    /// another port here.
    #[gpui::test]
    fn a_servers_page_is_no_page_of_this_computer(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let on = |here: u16| page_forward::OnServer {
            ssh: SshRef::ConfigHost { host: "lindenhof".into() },
            to: ("localhost".into(), 5173),
            here,
        };
        let of = |id: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).page_server(id, cx))
        };
        cx.update(|_, cx| page::up_for_test(&on(5173), cx));
        let (servers, tabs) = follow(&view, (1, "http://localhost:5173/"), cx);
        assert_eq!((of(servers, cx), tabs), (Some(on(5173)), 2));
        assert_eq!(follow(&view, (1, "http://localhost:5173/a"), cx).0, servers, "the same page");
        cx.update(|_, cx| page::none_for_test(cx));
        let (own, _) = follow(&view, (1, "http://localhost:5173/"), cx);
        assert!(own != servers, "the server's pane shows a page of this computer");
        assert_eq!((of(own, cx), of(servers, cx)), (None, Some(on(5173))));
        cx.update(|_, cx| page::up_for_test(&on(40123), cx));
        assert_eq!(follow(&view, (1, "http://localhost:40123/"), cx).0, servers, "a second pane");
        assert_eq!(of(servers, cx), Some(on(40123)));
    }

    #[gpui::test]
    fn a_page_of_the_web_uses_the_last_links_tab_again(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let (page, tabs) = follow(&view, (1, "https://a.example/"), cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!((tabs, ws.active), (3, page));
        });
        // The link's page is there and nobody went on from it: the next link takes its place.
        let land = |page: PaneId, at: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, _| {
                    ws.browsers.links.get_mut(&page).unwrap().at = Some(at.to_owned());
                })
            })
        };
        land(page, "https://a.example/", cx);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.page_address(page, cx), "https://a.example/");
            assert_eq!(ws.untouched_page_of(1, cx), Some(page));
        });
        assert_eq!(follow(&view, (1, "https://b.example/"), cx), (page, 3));
        // The user went on from there: it is theirs.
        land(page, "https://b.example/start", cx);
        let (second, tabs) = follow(&view, (1, "https://c.example/"), cx);
        assert!(second != page && tabs == 4);
        // Another terminal's links have a page of their own.
        land(second, "https://c.example/", cx);
        assert_eq!(follow(&view, (2, "https://d.example/"), cx).1, 5);
    }
}
