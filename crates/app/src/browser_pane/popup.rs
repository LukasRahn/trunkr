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
                // What it still asks is a no once nobody hears it.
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
            PageEvent::Leave(url) => self.open_in_tab(&url, false, cx),
            PageEvent::Ask(id, ask, clicked) => self.on_ask(id, ask, clicked, window, cx),
            PageEvent::Closed | PageEvent::Failed(_) => self.close_popup(window, cx),
            PageEvent::Gone => {
                self.lose_downloads(cx);
                self.close_popup(window, cx);
            }
            PageEvent::Ready | PageEvent::Found { .. } | PageEvent::Popup(..) => {}
            // What it is told of as a page in front.
            PageEvent::Blocked(..)
            | PageEvent::NewTab { .. }
            | PageEvent::PopupBlocked(_)
            | PageEvent::Key(_)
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
