//! What the pane's pages download ([`trunkr_core::page_downloads`]): a strip for each, and a
//! message for one that ends while nobody looks at the pane. A file a page chose is never opened
//! from here, only shown in its folder.

#[cfg(page)]
use trunkr_core::page_downloads::{DONE_STAYS, MAX_RUNNING};
use trunkr_core::page_downloads::{Download, State};
use trunkr_ui::ButtonVariant;

use super::strips::strip;
use super::*;

/// What there is to know about a file the engine's check does not vouch for.
const UNSURE: &str = "The browser's check does not know this file. Keep it only if you trust it.";
const GONE: &str = "The file is gone";
/// Under this a button has its icon alone.
const ROOMY: f32 = 360.0;

impl BrowserPane {
    /// Hears what its downloads say, for as long as it is there; quitting ends them.
    #[cfg(page)]
    pub(super) fn listen_to_loads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let news = self.load_news.clone();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(news) = news.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_load(news, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let quits = cx.on_app_quit(|this: &mut Self, cx| {
            let running = this.downloads.running() > 0;
            this.loads.end_all();
            let time = cx.background_executor().timer(Duration::from_millis(150));
            async move {
                // The engine takes the part files away.
                if running {
                    time.await;
                }
            }
        });
        self._subscriptions.push(quits);
    }

    #[cfg(page)]
    pub(super) fn on_load(
        &mut self,
        news: guard::LoadNews,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match news {
            guard::LoadNews::TooMany => {
                let line = format!("At most {MAX_RUNNING} downloads at once");
                trunkr_ui::flash_refused(window, cx, line);
            }
            guard::LoadNews::Began { id, path, only } => {
                self.downloads.add(id, path);
                self.look_at_loads(cx);
                if only {
                    self.only_a_download(window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Asks how its downloads stand, soon and then twice a second, until none runs.
    #[cfg(page)]
    fn look_at_loads(&mut self, cx: &mut Context<Self>) {
        let mut wait = Duration::from_millis(100);
        self.looking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(wait).await;
                wait = Duration::from_millis(500);
                let goes_on = this.update(cx, |this, cx| {
                    for (id, state) in this.loads.look() {
                        if let Some(ended) = this.downloads.set(id, state).cloned() {
                            this.load_ended(ended, cx);
                        }
                    }
                    cx.notify();
                    this.downloads.running() > 0
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// The browser has ended, and what it was downloading with it.
    #[cfg(page)]
    pub(super) fn lose_downloads(&mut self, cx: &mut Context<Self>) {
        self.loads.end_all();
        for lost in self.downloads.lose("The browser has ended") {
            self.load_ended(lost, cx);
        }
    }

    #[cfg(page)]
    fn load_ended(&mut self, ended: Download, cx: &mut Context<Self>) {
        if self.hidden {
            cx.emit(BrowserEvent::Downloaded { name: ended.name, state: ended.state });
        }
        if ended.state != State::Done {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(DONE_STAYS)).await;
            let _ = this.update(cx, |this, cx| {
                this.downloads.remove(ended.id);
                cx.notify();
            });
        })
        .detach();
    }

    /// What was opened turned out to be a file: a pop-up goes, and a pane without a page yet has
    /// nothing to come back to.
    #[cfg(page)]
    fn only_a_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.popup {
            Some(popup) if popup.shown.url.is_empty() => self.close_popup(window, cx),
            None if self.shown.url.is_empty() => {
                self.asked = None;
                self.under_way = None;
                self.shown.loading = false;
                self.state.url.clear();
                self.put_address(window, cx);
                cx.emit(BrowserEvent::Save(self.state.to_json()));
                cx.emit(BrowserEvent::OnlyDownload);
            }
            _ => {}
        }
    }

    /// The downloads of `from`, a pane that was opened for nothing else, go on in this one.
    pub(crate) fn take_downloads(
        &mut self,
        from: &Entity<BrowserPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(page)]
        {
            let (list, unheard) = from.update(cx, |from, _| {
                from.loads.hand_to(&self.loads);
                from.each_page(|page| page.loads_go_to(&self.loads));
                self.loads.outlive(from.page.take());
                let unheard = std::iter::from_fn(|| from.load_news.try_recv().ok());
                (std::mem::take(&mut from.downloads), unheard.collect::<Vec<_>>())
            });
            self.downloads.take(list);
            for news in unheard {
                self.on_load(news, window, cx);
            }
            self.look_at_loads(cx);
            cx.notify();
        }
        #[cfg(not(page))]
        let _ = (from, window, cx);
    }

    fn end_download(&mut self, id: u32, cx: &mut Context<Self>) {
        #[cfg(page)]
        self.loads.end(id);
        self.downloads.remove(id);
        cx.notify();
    }

    /// The user takes a file the engine's check does not vouch for.
    fn keep_download(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(page)]
        match self.loads.keep(id) {
            true => self.look_at_loads(cx),
            false => trunkr_ui::flash_refused(window, cx, GONE),
        }
        #[cfg(not(page))]
        let _ = (id, window, cx);
    }

    /// The strips, the newest download first; the last says how many more there are.
    pub(super) fn render_downloads(
        &self,
        width: f32,
        fit: usize,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shown = self.downloads.strips(fit);
        let more = self.downloads.count() - shown.len();
        let last = shown.len().saturating_sub(1);
        let strips = shown.iter().enumerate().map(|(ix, d)| {
            self.render_download(d, if ix == last { more } else { 0 }, width, t, cx)
        });
        strips.collect()
    }

    fn render_download(
        &self,
        d: &Download,
        more: usize,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = d.id;
        let key = |part: &'static str| ElementId::from((part, id as usize));
        let faint = |text: Tip| {
            text.flex_none().text_size(px(tokens::UI_FONT_XS)).text_color(hsla(t.text_faint))
        };
        let text = div().whitespace_nowrap().child(d.text());
        let state = match d.state {
            State::Failed(why) => {
                Tip::new(key("bp-load-why"), why, text).flex_none().text_color(hsla(t.danger))
            }
            State::Unsure => {
                Tip::new(key("bp-load-why"), UNSURE, text).flex_none().text_color(hsla(t.warning))
            }
            _ => faint(cut_text(key("bp-load-state"), d.text())),
        };
        let more = (more > 0).then(|| {
            let tip = if more == 1 { "1 more download" } else { "More downloads" };
            faint(Tip::new(key("bp-load-more"), tip, format!("+{more}")))
        });
        let ghost = |id: &'static str, label: &'static str| {
            Button::new(key(id), label).size(Size::Compact).variant(ButtonVariant::Ghost)
        };
        // Where the first one was the harmless one stays.
        let ends = match d.state {
            State::Running { .. } => Some("Cancel"),
            State::Unsure => Some("Delete"),
            _ => None,
        };
        let ends = ends.map(|label| {
            let end = cx.listener(move |this, _: &trunkr_ui::Pressed, _, cx| {
                this.end_download(id, cx);
            });
            ghost("bp-load-cancel", label).on_press(end)
        });
        let keep = (d.state == State::Unsure).then(|| {
            let keep = cx.listener(move |this, _: &trunkr_ui::Pressed, window, cx| {
                this.keep_download(id, window, cx);
            });
            ghost("bp-load-keep", "Keep").on_press(keep)
        });
        let show = d.state == State::Done;
        let close = !d.is_running();
        let path = d.path.clone();
        let reveal =
            move |_: &mut BrowserPane, window: &mut Window, cx: &mut Context<Self>| match path
                .exists()
            {
                true => cx.reveal_path(&path),
                false => trunkr_ui::flash_refused(window, cx, GONE),
            };
        let show = show.then(|| match width >= ROOMY {
            true => ghost("bp-load-show", "Show in folder")
                .on_press(cx.listener(move |this, _, window, cx| reveal(this, window, cx)))
                .into_any_element(),
            false => {
                let (glyph, tip) = (icons::FOLDER, "Show in folder".into());
                bar::bar_button("bp-load-show", glyph, tip, true, t.text_dim, t)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        reveal(this, window, cx);
                    }))
                    .into_any_element()
            }
        });
        let close = close.then(|| {
            bar::bar_button("bp-load-close", icons::CLOSE, "Close".into(), true, t.text_dim, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.end_download(id, cx);
                }))
        });
        strip(t)
            .id(key("bp-load"))
            .debug_selector(move || format!("bp-load-{id}"))
            .child(cut_text(key("bp-load-name"), d.name.clone()))
            .child(state)
            .child(div().flex_1())
            .children(more)
            .children(
                keep.map(|keep| {
                    div().flex_none().debug_selector(|| "bp-load-keep".into()).child(keep)
                }),
            )
            .children(ends.map(|ends| {
                div().flex_none().debug_selector(|| "bp-load-cancel".into()).child(ends)
            }))
            .children(
                show.map(|show| {
                    div().flex_none().debug_selector(|| "bp-load-show".into()).child(show)
                }),
            )
            .children(close)
            .into_any_element()
    }
}

/// A download without an engine, for the tests here and the workspace's.
#[cfg(all(test, page))]
pub(crate) struct Fake {
    pub state: Cell<State>,
    pub ended: Cell<bool>,
}

#[cfg(all(test, page))]
impl guard::Run for Rc<Fake> {
    fn from(&self) -> &str {
        "https://example.com/file"
    }

    fn state(&self) -> State {
        self.state.get()
    }

    fn keep(&self) -> bool {
        self.state.set(State::Done);
        true
    }

    fn end(&self) {
        self.ended.set(true);
    }
}

#[cfg(all(test, page))]
impl BrowserPane {
    /// Its page, which has shown nothing yet, downloads `name`.
    pub(crate) fn loads(&self, name: &str) -> Rc<Fake> {
        let running = State::Running { got: 1024, of: Some(4096) };
        let fake = Rc::new(Fake { state: Cell::new(running), ended: Cell::default() });
        let guard = guard::Guard::new(self.known.clone(), &self.loads, async_channel::bounded(1).0);
        guard.load_begins(std::path::PathBuf::from(name), fake.clone());
        fake
    }

    /// What its strips say.
    pub(crate) fn told_of_loads(&self) -> Vec<String> {
        let strips = self.downloads.strips(9).iter();
        strips.map(|d| format!("{} {}", d.name, d.text())).collect()
    }
}

#[cfg(all(test, page))]
mod tests {
    use super::super::tests::{drawn_wide, narrow_pane};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use trunkr_core::browser_pane::Device;

    fn after(ms: u64, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_strip_follows_its_download(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let told = |cx: &mut VisualTestContext| pane.update(cx, |p, _| p.told_of_loads());
        let report = pane.update(cx, |p, _| p.loads("report.pdf"));
        let setup = pane.update(cx, |p, _| p.loads("setup.exe"));
        cx.run_until_parked();
        after(100, cx);
        assert_eq!(told(cx), ["setup.exe 1.0 of 4.0 KB", "report.pdf 1.0 of 4.0 KB"]);

        // One nobody vouches for waits for the user, however long.
        setup.state.set(State::Unsure);
        after(500, cx);
        after(60_000, cx);
        assert_eq!(told(cx)[0], "setup.exe Might be unsafe");
        drawn_wide(&host, 900.0, cx);
        let keep = cx.debug_bounds("bp-load-keep").expect("a way to keep it").center();
        cx.simulate_click(keep, Modifiers::none());
        after(500, cx);
        assert_eq!(told(cx)[0], "setup.exe Downloaded");
        assert!(!setup.ended.get());

        // What is there goes by itself; what failed stays, and its part is gone.
        report.state.set(State::Failed("The disk is full"));
        after(500, cx);
        assert!(report.ended.get());
        after(DONE_STAYS * 1000, cx);
        assert_eq!(told(cx), ["report.pdf Download failed"]);

        let other = pane.update(cx, |p, _| p.loads("other.pdf"));
        cx.run_until_parked();
        drawn_wide(&host, 900.0, cx);
        let cancel = cx.debug_bounds("bp-load-cancel").expect("a way to end it").center();
        cx.simulate_click(cancel, Modifiers::none());
        assert!(other.ended.get());
        assert_eq!(told(cx), ["report.pdf Download failed"]);
    }

    /// A pane nobody sees tells the workspace how its downloads end; its browser's end is theirs.
    #[gpui::test]
    fn a_hidden_panes_downloads_are_told(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hears = heard.clone();
        cx.update(|_, cx| {
            let hears = move |_, event: &BrowserEvent, _: &mut App| {
                if let BrowserEvent::Downloaded { name, state } = event {
                    hears.borrow_mut().push((name.clone(), *state));
                }
            };
            cx.subscribe(&pane, hears).detach();
        });
        let seen = pane.update(cx, |p, _| p.loads("seen.pdf"));
        cx.run_until_parked();
        seen.state.set(State::Done);
        after(100, cx);
        assert!(heard.borrow().is_empty());

        let (late, lost) = pane.update(cx, |p, _| {
            p.hidden = true;
            (p.loads("late.pdf"), p.loads("lost.iso"))
        });
        cx.run_until_parked();
        late.state.set(State::Done);
        after(100, cx);
        assert_eq!(heard.take(), [("late.pdf".to_owned(), State::Done)]);
        pane.update_in(cx, |p, window, cx| p.on_page(PageEvent::Gone, window, cx));
        assert!(lost.ended.get());
        let why = State::Failed("The browser has ended");
        assert_eq!(heard.take(), [("lost.iso".to_owned(), why)]);
    }
}
