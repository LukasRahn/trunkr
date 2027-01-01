//! A page of a program on a server: its address is one of this computer, as it comes through a port
//! forward ([`crate::port_forward::page`]), and the page is still the server's. So it has a store
//! per server and a zone of its own, and the pane knows whose program it is, after a restart too.
//! Without a way to the server nothing loads, as another program may have that port by then: the
//! pane says where the page is and offers to connect.

use trunkr_core::browser_pane::near_origin;
use trunkr_core::page_forward::OnServer;

use super::*;
use crate::port_forward::page as ways;

impl BrowserPane {
    /// The program on a server that the page is of.
    pub fn server(&self) -> Option<&OnServer> {
        self.state.server.as_ref()
    }

    /// Whose program the page at `url` is of.
    pub(super) fn server_of(&self, url: &str) -> Option<&OnServer> {
        self.server().filter(|on| on.has(url))
    }

    /// The server that a page at `url` is kept with: its own, or a site elsewhere that one of its pages
    /// led to, which may send the page back. Only the user leaves a server ([`Self::go`]).
    pub(super) fn kept_with(&self, url: &str) -> Option<&OnServer> {
        let elsewhere = url.starts_with("http") && near_origin(url).is_none();
        self.server().filter(|on| elsewhere || on.has(url))
    }

    /// The user wants `url`: whether that is another program than before, of a server or of none.
    pub(super) fn find_server(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        let server = ways::behind(url, cx).or_else(|| self.server_of(url).cloned());
        if server == self.state.server {
            return false;
        }
        self.state.server = server;
        // Where the pane was before says nothing about where the pages of this one may go.
        self.known = Default::default();
        cx.emit(BrowserEvent::Save(self.state.to_json()));
        true
    }

    /// The same for an address that the pane has: whose it was, its page still is.
    pub(super) fn keep_server(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        self.kept_with(url).is_none() && self.find_server(url, cx)
    }

    /// The zone of a page at `url` that is no file's.
    pub(super) fn web_zone(&self, url: &str, cx: &App) -> Zone {
        let Some(on) = self.kept_with(url) else { return Zone::Web };
        let others = ways::ports_to(&on.ssh, cx).into_iter().filter(|port| *port != on.here);
        Zone::server(std::iter::once(on.here).chain(others))
    }

    /// Whether the page was loaded for other ways to its server than there are now.
    pub(super) fn has_old_zone(&self, cx: &App) -> bool {
        self.files.is_none() && self.zone != self.web_zone(self.page_url(), cx)
    }

    /// Whether `url` is a page of a server that there is no way to now.
    pub(super) fn is_away(&self, url: &str, cx: &App) -> bool {
        self.server_of(url).is_some_and(|on| ways::port_to(on, cx) != Some(on.here))
    }

    /// There is a way to the server of the page that is away again, maybe at another port here.
    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn come_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failed = self.shown.error.as_ref().filter(|failed| failed.why == Why::Away);
        let Some(url) = failed.filter(|_| self.asked.is_none()).map(|failed| &failed.url) else {
            return;
        };
        let port = self.server().and_then(|on| ways::port_to(on, cx));
        let here = port.and_then(|port| trunkr_core::page_forward::here(url, port));
        if let Some(url) = here {
            self.go(url, None, window, cx);
        }
    }

    /// Why the page that is away is not there, and what the user can do about it.
    pub(super) fn away(&self, cx: &App) -> (SharedString, String, Vec<(String, Remedy)>) {
        let Some(on) = self.server() else { return Default::default() };
        let title = format!("This page is on {}", ways::name(&on.ssh, cx)).into();
        match ways::is_on_its_way(on, cx) {
            true => (title, "Connecting\u{2026}".into(), Vec::new()),
            false => (title, on.place(), vec![("Connect".into(), Remedy::Connect)]),
        }
    }

    /// Asks for the way to the server of the page that is away.
    pub(super) fn connect(&mut self, cx: &mut Context<Self>) {
        let (Some(on), Some(failed)) = (self.server().cloned(), &self.shown.error) else { return };
        cx.emit(BrowserEvent::Connect { on, url: failed.url.clone() });
    }
}

#[cfg(all(test, page))]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::{Value, json};
    use trunkr_core::browser_pane::{Move, request_allowed, top_move};
    use trunkr_core::ssh::SshRef;

    use super::*;

    const PAGE: &str = "http://localhost:5173/";

    fn on_server(here: u16) -> OnServer {
        let ssh = SshRef::ConfigHost { host: "lindenhof".into() };
        OnServer { ssh, to: ("localhost".into(), 5173), here }
    }

    fn pane(raw: Value, cx: &mut TestAppContext) -> (Entity<BrowserPane>, &mut VisualTestContext) {
        cx.update(trunkr_ui::init);
        cx.update(|cx| cx.set_global(look::TestEngine));
        cx.add_window_view(|window, cx| {
            let mut pane = BrowserPane::new(&raw, 1, Holes::default(), window, cx);
            pane.wake(window, cx);
            pane
        })
    }

    fn with<R>(
        pane: &Entity<BrowserPane>,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut BrowserPane, &mut Window, &mut Context<BrowserPane>) -> R,
    ) -> R {
        let got = cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)));
        cx.run_until_parked();
        got
    }

    /// WHEN a page comes from a server through a forward THEN it has the store of that server, may
    /// ask nothing on this computer but that forward, and its address has the server's name; a page
    /// of this computer in the same pane has all of its own again.
    #[gpui::test]
    fn a_servers_page_is_kept_apart_from_this_computers(cx: &mut TestAppContext) {
        cx.update(|cx| ways::up_for_test(&on_server(5173), cx));
        let (pane, cx) = pane(json!({"url": PAGE}), cx);
        let named = |pane: &BrowserPane, url: &str, cx: &App| pane.tag(url, cx).unwrap().word;
        let server = Store::server(&on_server(5173).ssh);
        with(&pane, cx, |pane, _, cx| {
            assert_eq!(pane.server(), Some(&on_server(5173)));
            assert_eq!(pane.store(), Some(&server));
            assert_eq!(named(pane, PAGE, cx), "lindenhof");
            let zone = pane.web_zone(PAGE, cx);
            assert!(request_allowed(zone, PAGE, "http://localhost:5173/api"));
            assert!(!request_allowed(zone, PAGE, "http://localhost:3000/"), "this computer's own");
        });
        let own = "http://localhost:3000/";
        with(&pane, cx, |pane, window, cx| {
            pane.go(own.into(), None, window, cx);
            pane.wake(window, cx);
        });
        with(&pane, cx, |pane, _, cx| {
            assert_eq!((pane.server(), pane.store()), (None, Some(&Store::Shared)));
            assert_eq!((named(pane, own, cx), pane.web_zone(own, cx)), ("Local".into(), Zone::Web));
        });
    }

    /// WHEN a page of a server led to a site elsewhere, and that is loaded again after an error or a
    /// sleep, THEN the pane is still the server's, with its store and its zone. Who goes to that site
    /// by its address has left the server: the way back asks first.
    #[gpui::test]
    fn a_site_that_a_servers_page_led_to_stays_with_the_server(cx: &mut TestAppContext) {
        const SITE: &str = "https://sign-in.example/";
        cx.update(|cx| ways::up_for_test(&on_server(5173), cx));
        let (pane, cx) = pane(json!({"url": PAGE}), cx);
        let server = Store::server(&on_server(5173).ssh);
        with(&pane, cx, |pane, window, cx| {
            pane.known.borrow_mut().extend(near_origin(PAGE));
            pane.ask(SITE.into(), None, false, window, cx);
            pane.wake(window, cx);
            assert_eq!(pane.server(), Some(&on_server(5173)), "after Try again");
            assert_eq!(pane.zone, pane.web_zone(PAGE, cx));
            assert!(!request_allowed(pane.zone, SITE, PAGE));
            pane.sleep(window, cx);
            pane.wake(window, cx);
            assert_eq!((pane.server(), pane.store()), (Some(&on_server(5173)), Some(&server)));
        });
        with(&pane, cx, |pane, window, cx| {
            pane.go(SITE.into(), None, window, cx);
            pane.wake(window, cx);
        });
        with(&pane, cx, |pane, _, cx| {
            assert_eq!((pane.server(), pane.store()), (None, Some(&Store::Shared)));
            let zone = pane.web_zone(SITE, cx);
            assert_eq!(zone, Zone::Web);
            assert_eq!(top_move(zone, Some(SITE), PAGE, &pane.known.borrow()), Move::Ask);
        });
    }

    /// WHEN another port of its server is there after the page was loaded THEN Reload lets the page
    /// ask that one too.
    #[gpui::test]
    fn a_reload_knows_every_way_to_the_server_there_is_now(cx: &mut TestAppContext) {
        cx.update(|cx| ways::up_for_test(&on_server(5173), cx));
        let (pane, cx) = pane(json!({"url": PAGE}), cx);
        let api = "http://localhost:3000/";
        with(&pane, cx, |pane, window, cx| {
            pane.zone = pane.web_zone(PAGE, cx);
            assert!(!pane.has_old_zone(cx) && !request_allowed(pane.zone, PAGE, api));
            let other = OnServer { to: ("localhost".into(), 3000), ..on_server(3000) };
            ways::also_up_for_test(&other, cx);
            pane.asked = None;
            pane.reload(window, cx);
            assert!(!pane.has_old_zone(cx) && request_allowed(pane.zone, PAGE, api));
        });
    }

    /// WHEN the app is started anew and nothing leads to the server of a page THEN the address is not
    /// loaded, as another program may have that port: the pane names the server and offers to connect.
    /// Connected, its page is there, at another port too.
    #[gpui::test]
    fn a_servers_page_waits_for_its_server(cx: &mut TestAppContext) {
        let raw = json!({"url": PAGE, "server": on_server(5173).to_json()});
        let (pane, cx) = pane(raw, cx);
        let asks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = asks.clone();
        cx.update(|_, cx| {
            let keep = cx.subscribe(&pane, move |_, event: &BrowserEvent, _| {
                if let BrowserEvent::Connect { on, url } = event {
                    heard.borrow_mut().push((on.clone(), url.clone()));
                }
            });
            keep.detach();
        });
        let says = |pane: &BrowserPane, cx: &App| {
            let (title, line, buttons) = pane.away(cx);
            (title.to_string(), line, buttons.into_iter().map(|(name, _)| name).collect::<Vec<_>>())
        };
        with(&pane, cx, |pane, window, cx| {
            assert!(!pane.has_page(), "it loaded what may be another's");
            assert!(pane.shown.error.as_ref().is_some_and(|failed| failed.why == Why::Away));
            let (title, line, buttons) = says(pane, cx);
            assert_eq!((&*title, &*line), ("This page is on lindenhof", "localhost:5173"));
            assert_eq!(buttons, ["Connect"]);
            // Nor does the look at what answers here load it.
            pane.heard(Some(vec![5173]), true, window, cx);
            assert!(!pane.has_page());
            pane.reload(window, cx);
            pane.wake(window, cx);
            assert!(!pane.has_page());
            pane.connect(cx);
        });
        assert_eq!(*asks.borrow(), [(on_server(5173), PAGE.to_owned())]);
        cx.update(|_, cx| ways::up_for_test(&on_server(5174), cx));
        with(&pane, cx, |pane, window, cx| {
            pane.heard(None, false, window, cx);
            pane.wake(window, cx);
        });
        with(&pane, cx, |pane, _, _| {
            assert!(pane.has_page() && pane.shown.error.is_none());
            assert_eq!(pane.server(), Some(&on_server(5174)));
            assert_eq!(pane.page_url(), "http://localhost:5174/");
        });
    }
}
