//! A page's own window ([`trunkr_core::browser_pane::new_window`]): a second page in the pane, on
//! the stage in the place of the one that opened it, which waits hidden behind it. It is the only
//! kind of new window that can answer its opener, as a sign-in does. In the place of the bar stands
//! whose page it is, and no way to go elsewhere. And the strip for one that was blocked.

use super::strips::strip;
use super::*;

#[derive(Default)]
pub(super) struct Popup {
    /// Counts the pane's: what an earlier one still says is not heard.
    #[cfg(page)]
    pub id: usize,
    /// `None` in a test.
    #[cfg(page)]
    pub page: Option<Rc<page::Page>>,
    /// Its `url` is empty until it has a page of its own: the empty one is its opener's.
    pub shown: Shown,
    pub under_way: Option<String>,
    /// No load is under way, so the engine's address is that of the page shown.
    settled: bool,
}

/// The window the page wanted last and did not get.
#[derive(Default)]
pub(super) struct Refused {
    /// Its address, while the strip shows.
    url: Option<String>,
    /// The page has had its strip.
    told: bool,
}

/// What a page is called where only its name has room: its file, or its host.
pub(super) fn name_of(url: &str) -> String {
    file_page_parts(url).map_or_else(|| host_of(url), |(name, _)| name)
}

impl BrowserPane {
    /// What the page in front says of itself: the pop-up's, while there is one.
    pub(super) fn front_shown(&self) -> &Shown {
        self.popup.as_ref().map_or(&self.shown, |popup| &popup.shown)
    }

    /// The address of the page in front. A pop-up without one of its own is its opener's, which
    /// writes what it shows.
    pub(super) fn front_url(&self) -> &str {
        match &self.popup {
            Some(popup) if !popup.shown.url.is_empty() => &popup.shown.url,
            Some(_) => self.page_url(),
            None => self.bar_url(),
        }
    }

    /// The page in front: the pop-up's, while there is one.
    #[cfg(page)]
    pub(super) fn front_page(&self) -> Option<&Rc<page::Page>> {
        match &self.popup {
            Some(popup) => popup.page.as_ref(),
            None => self.page.as_ref(),
        }
    }

    /// The page behind a pop-up.
    #[cfg(page)]
    pub(super) fn page_behind(&self) -> Option<&Rc<page::Page>> {
        self.page.as_ref().filter(|_| self.popup.is_some())
    }

    #[cfg(page)]
    pub(super) fn each_page(&self, f: impl Fn(&page::Page)) {
        let popup = self.popup.as_ref().and_then(|popup| popup.page.as_ref());
        self.page.iter().chain(popup).for_each(|page| f(page));
    }

    /// The address a page's `url` has outside of this pane. An HTML file's own (#691), never its
    /// server's: that holds a token.
    pub(super) fn address_outside(&self, url: &str) -> Option<String> {
        let allowed = allowed_url(url)?;
        let served = |s: &&FileServer| {
            s.zone().file_base().is_some_and(|base| allowed.starts_with(base.as_str()))
        };
        match self.files.as_ref().filter(served) {
            Some(server) => server.file_of(url),
            None => Some(allowed),
        }
    }

    /// `url` in a tab of its own.
    pub(super) fn open_in_tab(&self, url: &str, background: bool, cx: &mut Context<Self>) {
        if let Some(url) = self.address_outside(url) {
            cx.emit(BrowserEvent::OpenTab { url, background });
        }
    }

    /// The page has `url` open in a tab: in front only while it has the keys. A page may do it
    /// seconds after the click, when the user types in another pane.
    #[cfg(page)]
    pub(super) fn page_opens(&self, url: &str, background: bool, cx: &mut Context<Self>) {
        self.open_in_tab(url, background || !self.page_has_keys(), cx);
    }

    /// The page opened a window: it takes the stage, and the keys where the page had them.
    #[cfg(page)]
    pub(super) fn open_popup(
        &mut self,
        page: Option<page::Page>,
        events: async_channel::Receiver<PageEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = self.page_has_keys() || self.focus.contains_focused(window, cx);
        // Whoever asked is behind it now, and what was looked for too.
        self.no_to_all(cx);
        self.drop_pick();
        self.finding = false;
        self.set_found(None, cx);
        self.with_page(|p| p.end_find());
        self.rows = None;
        self.popups += 1;
        let id = self.popups;
        self.popup = Some(Popup { id, page: page.map(Rc::new), ..Popup::default() });
        self.sound();
        if keys {
            self.release_keys();
            window.focus(&self.focus, cx);
            self.keys_to_page.set(true);
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Some(events) = guard::next_of(&events, moment(cx)).await {
                let there = this.update_in(cx, |this, window, cx| {
                    events.into_iter().all(|event| {
                        let there = this.popup.as_ref().is_some_and(|popup| popup.id == id);
                        if there {
                            this.on_popup(event, window, cx);
                        }
                        there
                    })
                });
                if !there.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// What the pop-up's page says.
    #[cfg(page)]
    pub(super) fn on_popup(
        &mut self,
        event: PageEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PageEvent::Changed => self.read_popup(),
            PageEvent::Loading(url) => {
                self.no_to_all(cx);
                let url = self.address_of(&url);
                if let Some(popup) = &mut self.popup {
                    popup.shown.loading = true;
                    popup.settled = false;
                    popup.under_way = url;
                }
            }
            PageEvent::Commit | PageEvent::Loaded(Ok(())) => {
                if matches!(event, PageEvent::Commit) {
                    self.new_page_asks();
                }
                if let Some(popup) = &mut self.popup {
                    popup.shown.loading &= matches!(event, PageEvent::Commit);
                    popup.shown.error = None;
                    popup.under_way = None;
                    popup.settled = true;
                }
                self.read_popup();
            }
            PageEvent::Loaded(Err(why)) => {
                self.no_to_all(cx);
                let at = self.front_url().to_owned();
                if let Some(popup) = &mut self.popup {
                    let url = popup.under_way.take().unwrap_or(at);
                    let failed = Failed { why: Why::Load(why), url, typed: None };
                    // Nobody asks its server until it is there: a sign-in goes on by a click.
                    let why = if failed.waits() { LoadError::Other(0) } else { why };
                    popup.shown.loading = false;
                    popup.settled = false;
                    popup.shown.error = Some(Failed { why: Why::Load(why), ..failed });
                }
            }
            PageEvent::Stopped | PageEvent::WasFile => {
                if let Some(popup) = &mut self.popup {
                    if matches!(event, PageEvent::WasFile) {
                        popup.shown.error = None;
                    }
                    popup.shown.loading = false;
                    popup.under_way = None;
                    popup.settled = popup.shown.error.is_none();
                }
                self.read_popup();
            }
            PageEvent::Leave(url) => self.page_opens(&url, false, cx),
            PageEvent::Ask(id, ask, by_user) => self.on_ask(id, ask, by_user, window, cx),
            PageEvent::Closed | PageEvent::Failed(_) => self.close_popup(window, cx),
            PageEvent::Gone => {
                self.lose_downloads(cx);
                self.close_popup(window, cx);
            }
            PageEvent::Ready
            | PageEvent::Found { .. }
            | PageEvent::Finds
            | PageEvent::Popup(..) => {}
            // What it is told of as a page in front.
            PageEvent::Blocked(..)
            | PageEvent::NewTab { .. }
            | PageEvent::InTab(_)
            | PageEvent::Outside(_)
            | PageEvent::PopupBlocked(_)
            | PageEvent::Key(..)
            | PageEvent::Menu(_)
            | PageEvent::Focus(_) => self.on_page(event, window, cx),
        }
        cx.notify();
    }

    /// Takes over the pop-up's address, once it is of the page it shows: the engine names one
    /// that is still on its way there too, over what the opener has written.
    #[cfg(page)]
    fn read_popup(&mut self) {
        let Some(popup) = self.popup.as_ref().filter(|popup| popup.settled) else { return };
        let Some(page) = &popup.page else { return };
        let (Some(state), committed) = (page.state(), page.committed()) else { return };
        let same = |url: &&str| host_of(url) == host_of(&committed);
        let url = Some(state.url.as_str()).filter(same).and_then(|url| self.address_of(url));
        if let (Some(url), Some(popup)) = (url, &mut self.popup) {
            popup.shown.url = url;
        }
    }

    /// The pop-up goes, and the page that opened it is there again.
    pub(super) fn close_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_none() {
            return;
        }
        let keys = self.page_has_keys() || self.focus.contains_focused(window, cx);
        self.no_to_all(cx);
        let _popup = self.popup.take();
        #[cfg(page)]
        self.loads.outlive(_popup.and_then(|popup| popup.page));
        if keys {
            window.focus(&self.focus, cx);
            self.keys_to_page.set(true);
        }
        cx.notify();
    }

    /// The pop-up goes to `to`, as the user has said.
    pub(super) fn popup_goes(&self, _to: &str) {
        #[cfg(page)]
        if let Some(Popup { page: Some(page), .. }) = &self.popup {
            page.navigate(_to, Zone::Web);
        }
    }

    /// The pop-up's page again; after an error the address that failed.
    pub(super) fn reload_popup(&self) {
        #[cfg(page)]
        if let Some(Popup { page: Some(page), shown, .. }) = &self.popup {
            match &shown.error {
                Some(failed) if !failed.page_died() => self.popup_goes(&failed.url),
                _ => page.reload(),
            }
        }
    }

    /// The page wanted a window it did not get: said once a page.
    #[cfg_attr(not(page), allow(dead_code))]
    pub(super) fn popup_blocked(&mut self, url: &str) {
        if !std::mem::replace(&mut self.refused.told, true) {
            self.refused.url = Some(self.address_outside(url).unwrap_or_default());
        }
    }

    /// Whether the strip about a blocked pop-up shows.
    pub(super) fn has_blocked(&self) -> bool {
        self.refused.url.is_some()
    }

    /// `Pop-up blocked: <host>`. Its host alone: such an address often holds a code for one use.
    pub(super) fn render_blocked(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let url = self.refused.url.clone().unwrap_or_default();
        let line = match url.is_empty() {
            true => "Pop-up blocked".to_owned(),
            false => format!("Pop-up blocked: {}", name_of(&url)),
        };
        let open = (!url.is_empty()).then(|| {
            let press = cx.listener(move |this, _: &trunkr_ui::Pressed, _, cx| {
                this.refused.url = None;
                this.open_in_tab(&url, false, cx);
                cx.notify();
            });
            let open = Button::new("bp-blocked-open", "Open").size(Size::Compact).on_press(press);
            div().flex_none().debug_selector(|| "bp-blocked-open".into()).child(open)
        });
        strip(t)
            .debug_selector(|| "bp-blocked".into())
            .child(cut_text("bp-blocked-line", line).flex_1())
            .children(open)
            .child(
                bar::bar_button("bp-blocked-x", icons::CLOSE, "Close".into(), true, t.text_dim, t)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.refused.url = None;
                        cx.notify();
                    })),
            )
    }
}

#[cfg(all(test, page))]
mod tests {
    use super::super::tests::{camera, drawn_wide, narrow_pane};
    use super::*;
    use gpui::{Modifiers, TestAppContext};
    use trunkr_core::browser_pane::Device;
    use trunkr_core::page_asks::AskId;

    /// The pop-up takes the stage and the bar. Its opener's questions are a no then, its own are
    /// as it closes, and its address is its opener's until it has a page.
    #[gpui::test]
    fn a_popup_answers_for_itself_and_gives_the_bar_back(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let (says, hears) = async_channel::unbounded();
        let opener = "http://localhost:5173";
        pane.update_in(cx, |p, window, cx| {
            p.on_page(PageEvent::Ask(AskId(1), camera(opener), true), window, cx);
            window.focus(&p.focus, cx);
            p.open_popup(None, hears, window, cx);
            assert_eq!(p.answered, [(AskId(1), false)]);
            assert_eq!(p.front_url(), "http://localhost:5173/");
        });
        drawn_wide(&host, 900.0, cx);
        let close = cx.debug_bounds("bp-popup-close").expect("whose window it is").center();

        let site = "https://accounts.example.com/login?state=1";
        says.try_send(PageEvent::Loading(site.into())).unwrap();
        cx.run_until_parked();
        pane.update(cx, |p, _| {
            assert!(p.front_shown().loading);
            assert_eq!(p.front_url(), "http://localhost:5173/", "it is not there yet");
            assert!(!p.shown.loading, "the opener does nothing");
        });
        says.try_send(PageEvent::Commit).unwrap();
        says.try_send(PageEvent::Ask(AskId(2), camera("https://accounts.example.com"), true))
            .unwrap();
        cx.run_until_parked();
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-ask").is_some(), "it asks in the same strip");

        cx.simulate_click(close, Modifiers::none());
        drawn_wide(&host, 900.0, cx);
        pane.update_in(cx, |p, window, _| {
            assert!(p.popup.is_none());
            assert_eq!(p.answered.last(), Some(&(AskId(2), false)));
            assert!(p.focus.is_focused(window) && p.keys_to_page.get(), "the keys come back");
        });
        assert!(cx.debug_bounds("bp-popup-close").is_none());
        // Nobody hears a window that is closed.
        says.try_send(PageEvent::Closed).unwrap();
        cx.run_until_parked();
        assert!(says.is_closed());
    }

    /// A page that opens a tab after the user has gone to another pane opens it behind: in front
    /// it would take what they type there. What they picked in a menu comes in front.
    #[gpui::test]
    fn a_page_opens_a_tab_in_front_only_with_the_keys(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let opened = Rc::new(RefCell::new(Vec::new()));
        let opens = opened.clone();
        cx.update(|_, cx| {
            let hears = move |_, event: &BrowserEvent, _: &mut App| {
                if let BrowserEvent::OpenTab { background, .. } = event {
                    opens.borrow_mut().push(*background);
                }
            };
            cx.subscribe(&pane, hears).detach();
        });
        let url = || "https://example.com/2".to_owned();
        for keys in [true, false] {
            pane.update_in(cx, |p, window, cx| {
                p.fake_keys = keys;
                p.on_page(PageEvent::NewTab { url: url(), background: false }, window, cx);
                p.on_page(PageEvent::NewTab { url: url(), background: true }, window, cx);
                p.on_page(PageEvent::InTab(url()), window, cx);
                p.on_popup(PageEvent::Leave(url()), window, cx);
            });
            assert_eq!(opened.take(), [!keys, true, false, !keys], "the page has the keys: {keys}");
        }
    }

    /// One strip a page, however many windows it wanted. `Open` makes a tab.
    #[gpui::test]
    fn a_blocked_popup_is_told_once_a_page(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let opened = Rc::new(RefCell::new(Vec::new()));
        let opens = opened.clone();
        cx.update(|_, cx| {
            let hears = move |_, event: &BrowserEvent, _: &mut App| {
                if let BrowserEvent::OpenTab { url, background } = event {
                    opens.borrow_mut().push((url.clone(), *background));
                }
            };
            cx.subscribe(&pane, hears).detach();
        });
        let ad = "https://ads.example.com/win?code=1";
        let wants = |cx: &mut gpui::VisualTestContext| {
            pane.update_in(cx, |p, window, cx| {
                p.on_page(PageEvent::PopupBlocked(ad.into()), window, cx);
            });
            drawn_wide(&host, 900.0, cx);
            cx.debug_bounds("bp-blocked-open")
        };
        let open = wants(cx).expect("the strip").center();
        cx.simulate_click(open, Modifiers::none());
        assert_eq!(*opened.borrow(), [(ad.to_owned(), false)]);
        assert!(wants(cx).is_none(), "it was told");
        pane.update_in(cx, |p, window, cx| p.on_page(PageEvent::Commit, window, cx));
        assert!(wants(cx).is_some(), "another page");
    }
}
