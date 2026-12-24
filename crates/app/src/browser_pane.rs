//! A browser pane: a pane that shows a web page or a local HTML file instead of a terminal. This
//! is its toolbar (back, forward, reload, the address, the "Local" tag, the preview size and
//! rotation) and its stage, where the page goes; what the stage shows besides one is `start`.
//!
//! On Windows the page is a native window UNDER the app's drawing (`page.rs`): it shows only where
//! the window paints nothing. So the stage paints its ground around the page and hands the page's
//! rectangle to the workspace ([`Holes`]), which paints its own ground around it too. On macOS it
//! is a WKWebView OVER gpui's view (`page_mac.rs`), placed in the same rectangle. While
//! anything of the app lies over the pane (a menu, a dialog, the picker, a page), its tab is not
//! shown, or the address field has its rows in the stage, the page hides: it would take the clicks
//! meant for what lies over it.
//!
//! Where there is no page (no flag, Linux, no WebView2, a fifth pane) the stage says
//! why, and the pane never becomes a terminal either.

// Where a build has no page, what takes in a page's word is there without one.
#![cfg_attr(not(page), allow(dead_code))]

#[cfg(page)]
mod guard;
mod history;
#[cfg(windows)]
mod page;
#[cfg(target_os = "macos")]
#[path = "browser_pane/page_mac.rs"]
mod page;
#[cfg(all(target_os = "linux", page))]
#[path = "browser_pane/page_linux.rs"]
mod page;
mod start;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Corners, CursorStyle, Div, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, HighlightStyle, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, StyledText, Subscription,
    Task, Window, canvas, container_query, div, fill, outline, point, prelude::*, px, relative,
    size,
};
use serde_json::Value;
use trunkr_core::browser_pane::{
    Device, Engine, FEEDS, Go, LeafState, LoadError, PageBox, Refusal, Store, Zone, address,
    allowed_url, around, error_text, file_input, file_page_parts, here_addresses, host_of,
    is_feed_url, is_here, is_local_page, preview_viewport, scheme_guessed, search_url,
    shown_address, zoom_step,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::layout::Rect;
use trunkr_core::page_files::{FileServer, html_file};
use trunkr_core::web_history::{Row, RowKind};
use trunkr_ui::text_input_actions::{Delete, Down, Up};
use trunkr_ui::{
    Button, MenuFamily, MenuItem, ScrollArea, Size, TextField, TextFieldEvent, TextFieldOptions,
    Tip, chrome, cut_text, hsla, info_tip, open_dropdown, ui_font,
};

use crate::icons::{self, icon};

use start::{Failed, Rows, Why};

#[cfg(page)]
use guard::{NO_RULES, PageEvent, PageState};
#[cfg(page)]
use page::{DEV_TOOLS, ERROR_IS_A_PAGE, SIGN_OUT};
#[cfg(not(page))]
const DEV_TOOLS: bool = false;
#[cfg(not(page))]
const ERROR_IS_A_PAGE: bool = false;
#[cfg(not(page))]
const SIGN_OUT: bool = false;

/// The browser panes' folder in the data folder: WebView2's profile, macOS' stores' ids.
pub const FOLDER: &str = "browser-panes";
/// The switch in the pane's menu (#513, #515): a feed stops with its tab's agents. On by default.
pub const FOLLOW_AGENT: &str = "feedsFollowAgent";

/// The folders an HTML file's page never reads the whole of (#691): the home folder, those a
/// download lands in, and the temp folders, which hold every program's files: this user's, and
/// `/tmp` where that is another one (macOS) ([`trunkr_core::page_files::html_file`]).
pub fn wide_folders() -> Vec<std::path::PathBuf> {
    let unix = |path: &str| cfg!(unix).then(|| std::path::PathBuf::from(path));
    let folders = [
        trunkr_config::paths::home_dir(),
        dirs::download_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        Some(std::env::temp_dir()),
        unix("/tmp"),
        unix("/var/tmp"),
    ];
    folders.into_iter().flatten().collect()
}

/// Whether a page's title is an address on the server for a file's folder, with its scheme or as
/// a tab shows one: no title of the page's own.
fn served_by_address(title: &str) -> bool {
    title.strip_prefix("http://").unwrap_or(title).starts_with("127.0.0.1:")
}

/// Whether a page's title is only its address, as an engine names a page without one.
fn is_its_address(title: &str, url: &str) -> bool {
    fn bare(text: &str) -> &str {
        let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"));
        rest.unwrap_or(text).trim_end_matches('/')
    }
    bare(title) == bare(url)
}

/// The dev ports a server answers on right now, asked on loopback in both families at once.
#[cfg(not(test))]
fn listening_ports() -> Vec<u16> {
    use trunkr_core::browser_pane::{DEV_PORTS, dev_url};
    let wait = Duration::from_millis(150);
    std::thread::scope(|s| {
        let asked: Vec<_> = DEV_PORTS
            .iter()
            .map(|&(port, _)| s.spawn(move || answers(&here_addresses(&dev_url(port)), wait)))
            .collect();
        let up = DEV_PORTS.iter().zip(asked);
        up.filter_map(|(&(port, _), up)| up.join().unwrap_or(false).then_some(port)).collect()
    })
}

/// Whether something takes a connection at one of `places`, each given `wait`.
fn answers(places: &[std::net::SocketAddr], wait: Duration) -> bool {
    places.iter().any(|place| std::net::TcpStream::connect_timeout(place, wait).is_ok())
}

/// Where the pages showed in the last frame, in the window's pixels: the holes the window's
/// ground leaves. The workspace empties it as it draws; each shown page puts itself in.
pub type Holes = Rc<RefCell<Vec<Bounds<Pixels>>>>;

/// The bar's measures: a button, the gap between two, the room at its sides, the address's least.
const BAR_BUTTON: f32 = 24.0;
const BAR_GAP: f32 = 4.0;
const BAR_PAD: f32 = 8.0;
const ADDRESS_LEAST: f32 = 60.0;

type Act = fn(&mut BrowserPane, &mut Window, &mut Context<BrowserPane>);

/// A button of the bar that gives way into the More menu.
struct BarAct {
    id: &'static str,
    glyph: &'static [u8],
    label: &'static str,
    enabled: bool,
    run: Act,
}

/// What the bar has room for (#723). What does not fit gives way whole, from the end: first the
/// extras, which wrap out of sight by themselves, then the last of `BrowserPane::bar_acts` into
/// More, then the address. The size chip and More stay: the sides give way for them, then the
/// chip's label is cut, and at last the two share the width.
struct BarRoom {
    buttons: usize,
    address: bool,
    pad: f32,
    gap: f32,
    /// The chip's width where its label is cut.
    cut: Option<f32>,
    more: f32,
}

impl BarRoom {
    /// In a bar `width` wide, with a size chip `chip` wide whole and `count` buttons that may go.
    fn of(width: f32, chip: f32, count: usize) -> BarRoom {
        let ends = chip + BAR_GAP + BAR_BUTTON;
        let left = width - 2.0 * BAR_PAD - ends - ADDRESS_LEAST - BAR_GAP;
        let cut = width < ends;
        let more = if cut { BAR_BUTTON.min(width / 2.0) } else { BAR_BUTTON };
        BarRoom {
            // A negative room is 0 buttons: `as` saturates.
            buttons: ((left / (BAR_BUTTON + BAR_GAP)) as usize).min(count),
            address: left >= 0.0,
            pad: ((width - ends) / 2.0).clamp(0.0, BAR_PAD),
            gap: if cut { 0.0 } else { BAR_GAP },
            cut: cut.then_some(width - more),
            more,
        }
    }
}

/// What a pane tells the workspace.
pub enum BrowserEvent {
    /// Its leaf's `browser` changed (a new address, preview size or rotation): store it.
    Save(Value),
    /// The page took the keyboard: this is the active pane now.
    Activate,
}

/// Whether the pane has its page.
enum Made {
    /// Asked for, not there yet.
    Pending,
    Ready,
    /// None, and the reason in the ⓘ.
    Off(SharedString),
    /// Four have one already.
    Limit,
    /// Its browser ended: Reload makes a new page.
    Gone,
}

impl Made {
    /// Without a page to come: the pane takes no address and not the keyboard.
    fn without_page(&self) -> bool {
        matches!(self, Made::Off(_) | Made::Limit)
    }
}

/// What the page last said about itself.
#[derive(Default)]
struct Shown {
    /// The page's address; empty before the first page is there.
    url: String,
    title: String,
    loading: bool,
    can_back: bool,
    can_forward: bool,
    /// Why the last load of the top frame brought no page. It stays until one is there.
    error: Option<Failed>,
}

/// A load the user asked for, until its page is there, it failed or it was stopped.
struct Asked {
    url: String,
    /// What was typed for it, where that was an address.
    typed: Option<String>,
    /// The engine has begun it: what it says from then on is of this load.
    begun: bool,
}

pub struct BrowserPane {
    state: LeafState,
    shown: Shown,
    made: Made,
    asked: Option<Asked>,
    /// The address of the load under way.
    under_way: Option<String>,
    /// Asks why the load under way failed ([`Self::find_out`]).
    finding_out: Option<Task<()>>,
    /// The page's own address is the one it shows: no load under way, and no error over it.
    settled: bool,
    /// The page the history took last, and when: its title may come late.
    recorded: Option<(String, Instant)>,
    field: Entity<TextField>,
    /// The text the app put into the field last: any other was typed.
    put: Option<String>,
    /// The rows while the field is in use; the page hides under them.
    rows: Option<Rows>,
    rows_scroll: ScrollHandle,
    focus: FocusHandle,
    holes: Holes,
    /// Something of the app lies over the pane this frame; the workspace says so as it draws.
    pub covered: bool,
    /// Where its page lay in the last frame, shown or not, in the window's pixels: the notices
    /// cover only a page they reach (#394).
    pub page_at: Rc<Cell<Bounds<Pixels>>>,
    /// Its tab is not shown, or another pane fills it ([`BrowserPane::set_hidden`]).
    pub hidden: bool,
    /// An agent in its tab was at work when the workspace last said ([`Self::set_agent_working`]).
    agent_worked: bool,
    /// The last agent in its tab finished: a feed stops until one works again, or a click.
    paused: bool,
    /// The user's own mute, and zoom: this pane's, not saved.
    muted: bool,
    zoom: f64,
    /// The dev ports a server answers on, while the start page or the rows show.
    listening: Vec<u16>,
    /// "Find on page" is open, and its field.
    finding: bool,
    find: Entity<TextField>,
    /// Its page's profile slot, 1 to 4; `None` for a fifth.
    slot: Option<usize>,
    /// What serves the folder of the HTML file it shows (#691); `None` on any other page.
    files: Option<FileServer>,
    /// How often an agent's `open_url` reloaded it.
    #[cfg(test)]
    pub(crate) reloads: usize,
    #[cfg(page)]
    page: Option<Rc<page::Page>>,
    /// Counts its pages: what an earlier one still says is not heard.
    #[cfg(page)]
    page_count: usize,
    /// The browser takes a while to start, and the stage says so.
    slow_start: bool,
    /// The page gets the keyboard as soon as it is drawn: the user went to it from the field.
    keys_to_page: Rc<Cell<bool>>,
    /// The origins of this computer and its network this pane has been on.
    #[cfg(page)]
    known: guard::Known,
    /// What a page would say, where a test has none.
    #[cfg(all(test, page))]
    fake: Option<PageState>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowserEvent> for BrowserPane {}

impl BrowserPane {
    /// The pane of a leaf whose `browser` is `raw` (untrusted: from disk or another device). With
    /// `slot` it makes its page in that profile slot (1 to 4); without, it is a fifth.
    pub fn new(
        raw: &Value,
        slot: Option<usize>,
        holes: Holes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = LeafState::parse(raw).unwrap_or(LeafState {
            url: String::new(),
            device: None,
            rotated: false,
        });
        let field = cx.new(|cx| {
            TextField::new(
                TextFieldOptions {
                    size: Size::Compact,
                    placeholder: "Address or search".into(),
                    initial: state.url.clone().into(),
                    masked: false,
                },
                cx,
            )
        });
        let submit = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            TextFieldEvent::Changed => this.typed(cx),
            TextFieldEvent::Submit => this.submit(window, cx),
        });
        let keys = field.focus_handle(cx);
        // The keys come back to the field with the window too: what is typed stays then.
        let focused = cx.on_focus(&keys, window, |this, _, cx| {
            this.keys_to_page.set(false);
            if this.untouched(cx) {
                this.field.update(cx, |f, cx| f.select_all(cx));
            }
            cx.notify();
        });
        let blurred = cx.on_blur(&keys, window, |this, window, cx| {
            if !this.field.focus_handle(cx).is_focused(window) {
                this.rows = None;
                this.restore_address(cx);
                cx.notify();
            }
        });
        let find = cx.new(|cx| {
            TextField::new(
                TextFieldOptions {
                    size: Size::Compact,
                    placeholder: "Find on page".into(),
                    initial: "".into(),
                    masked: false,
                },
                cx,
            )
        });
        let found = cx.subscribe_in(&find, window, |this, _, event, _, cx| {
            if matches!(event, TextFieldEvent::Submit) {
                this.find_next(false, cx);
            }
        });
        // Every two seconds: which dev servers are up, for the start page and the rows, and whether
        // a server of this computer that refused the page answers now.
        #[cfg(not(test))]
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok((servers, places)) = this.read_with(cx, |p, _| p.to_ask()) else { break };
                let ask = async move {
                    let up = servers.then(listening_ports);
                    (up, answers(&places, Duration::from_millis(300)))
                };
                let (up, answers) = cx.background_executor().spawn(ask).await;
                if this.update_in(cx, |p, window, cx| p.heard(up, answers, window, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
        let asked = (!state.url.is_empty()).then(|| Asked {
            url: state.url.clone(),
            typed: None,
            begun: false,
        });
        let mut this = BrowserPane {
            put: Some(state.url.clone()),
            state,
            shown: Shown::default(),
            made: Made::Pending,
            asked,
            under_way: None,
            finding_out: None,
            settled: false,
            recorded: None,
            field,
            rows: None,
            rows_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            holes,
            covered: false,
            page_at: Rc::default(),
            hidden: false,
            agent_worked: false,
            paused: false,
            muted: false,
            zoom: 1.0,
            listening: Vec::new(),
            finding: false,
            find,
            slot,
            files: None,
            #[cfg(test)]
            reloads: 0,
            #[cfg(page)]
            page: None,
            #[cfg(page)]
            page_count: 0,
            slow_start: false,
            keys_to_page: Rc::default(),
            #[cfg(page)]
            known: Default::default(),
            #[cfg(all(test, page))]
            fake: None,
            _subscriptions: vec![submit, found, focused, blurred],
        };
        // The window moved: the page's own popups follow it.
        #[cfg(page)]
        this._subscriptions.push(cx.observe_window_bounds(window, |this, _, _| {
            if let Some(page) = &this.page {
                page.moved();
            }
        }));
        this.made = match slot {
            // Where no page can be, `open` says why (#487).
            _ if !cfg!(page) => this.open(0, window, cx),
            // Behind the ways in, the pane refuses too: without the flag no page is made. Under
            // Wayland the flag is off too, and the page says why.
            _ if !Flags::this_build().browser_pane && !page_session(window) => {
                Made::Off(NO_SESSION.into())
            }
            #[cfg(all(target_os = "linux", page))]
            _ if !page::sandbox_works() => Made::Off(NO_SANDBOX.into()),
            _ if !Flags::this_build().browser_pane => {
                Made::Off("This build has no browser panes.".into())
            }
            None => Made::Limit,
            Some(slot) => this.open(slot, window, cx),
        };
        if this.made.without_page() {
            this.asked = None;
        }
        this
    }

    #[cfg(not(page))]
    fn open(&mut self, _slot: usize, _: &mut Window, _: &mut Context<Self>) -> Made {
        Made::Off(if cfg!(target_os = "linux") {
            "This build has no browser panes.".into()
        } else {
            "Browser panes run on Windows, macOS and Linux (X11) only.".into()
        })
    }

    /// Makes the page for the address asked for, in its store under the data folder, and takes in
    /// what it reports.
    #[cfg(page)]
    fn open(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) -> Made {
        let Some(folder) = crate::config::data_dir(cx).map(|d| d.join(FOLDER)) else {
            return Made::Off("This run has no data folder.".into());
        };
        let Some(parent) = page_parent(window) else {
            return Made::Off(NO_PARENT.into());
        };
        static OLDER: std::sync::Once = std::sync::Once::new();
        OLDER.call_once(|| page::forget_claude(&folder));
        let (tx, rx) = async_channel::unbounded();
        let store = Store::of(self.asked.as_ref().map_or("", |asked| &asked.url), slot);
        let known = self.known.clone();
        #[cfg(target_os = "linux")]
        let made = page::Page::open(parent, &folder, store, known, tx, cx);
        #[cfg(not(target_os = "linux"))]
        let made = page::Page::open(parent, &folder, store, known, tx);
        match made {
            Ok(page) => self.page = Some(Rc::new(page)),
            Err(e) => {
                log::error!("browser pane: {e}");
                return Made::Off(START_FAILED.into());
            }
        }
        self.page_count += 1;
        let this_one = self.page_count;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let heard = this.update_in(cx, |this, window, cx| {
                    if this.page_count == this_one {
                        this.on_page(event, window, cx);
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.slow_start = false;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.page_count == this_one && matches!(this.made, Made::Pending) {
                    this.slow_start = true;
                    cx.notify();
                }
            });
        })
        .detach();
        Made::Pending
    }

    #[cfg(page)]
    fn on_page(&mut self, event: PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(event, PageEvent::Changed | PageEvent::Focus(_) | PageEvent::Blocked(..)) {
            self.finding_out = None;
        }
        match event {
            PageEvent::Ready => {
                self.made = Made::Ready;
                // Its tab may have gone while the page was being made.
                self.sound();
                self.load(window, cx);
            }
            PageEvent::Failed(e) => {
                log::error!("browser pane: {e}");
                self.page = None;
                self.asked = None;
                self.made = Made::Off(if e == NO_RULES { NO_RULES } else { START_FAILED }.into());
            }
            PageEvent::Changed => self.read_page(window, cx),
            PageEvent::Loading(url) => {
                self.shown.loading = true;
                self.settled = false;
                self.under_way = self.address_of(&url);
                if let Some(asked) = &mut self.asked {
                    asked.begun = true;
                }
            }
            PageEvent::Commit => self.page_there(window, cx),
            PageEvent::Loaded(Ok(())) => {
                self.shown.loading = false;
                // A move inside the page ends without another one.
                self.page_there(window, cx);
                self.remember(cx);
            }
            PageEvent::Loaded(Err(LoadError::Other(0))) => self.find_out(window, cx),
            PageEvent::Loaded(Err(why)) => self.failed(Why::Load(why), window, cx),
            PageEvent::Stopped => {
                self.shown.loading = false;
                self.asked = self.asked.take().filter(|asked| !asked.begun);
                self.under_way = None;
                self.settled = self.shown.error.is_none();
                self.read_page(window, cx);
                self.put_address(window, cx);
            }
            PageEvent::Blocked(host, clicked) => {
                if clicked {
                    trunkr_ui::flash_refused(window, cx, format!("Blocked: {host}"));
                }
            }
            PageEvent::Leave(url) => {
                self.navigate(&url, window, cx);
            }
            PageEvent::Focus(true) => cx.emit(BrowserEvent::Activate),
            PageEvent::Focus(false) => {}
            // Nothing calls into the dead page again; Reload makes a new one.
            PageEvent::Gone => {
                self.page = None;
                self.made = Made::Gone;
                if let Some(asked) = &mut self.asked {
                    asked.begun = true;
                }
                self.failed(Why::Load(LoadError::BrowserEnded), window, cx);
            }
        }
        cx.notify();
    }

    /// The page of the load under way is there: nothing hides it any more, and its address is the
    /// leaf's.
    fn page_there(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settled = true;
        self.shown.error = None;
        self.under_way = None;
        self.read_page(window, cx);
        if self.asked.as_ref().is_some_and(|asked| asked.begun) {
            self.asked = None;
        }
        self.put_address(window, cx);
    }

    /// The load under way failed and the engine does not say why, as WebView2 with a connection
    /// that was refused: a server of this computer is asked whether it is there at all.
    fn find_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let places = here_addresses(self.under_way.as_deref().unwrap_or(self.page_url()));
        if places.is_empty() {
            return self.failed(Why::Load(LoadError::Other(0)), window, cx);
        }
        self.finding_out = Some(cx.spawn_in(window, async move |this, cx| {
            let ask = async move { answers(&places, Duration::from_millis(300)) };
            let up = cx.background_executor().spawn(ask).await;
            let why = if up { LoadError::Other(0) } else { LoadError::Refused };
            let _ = this.update_in(cx, |p, window, cx| p.failed(Why::Load(why), window, cx));
        }));
    }

    /// The load under way brought no page. The bar has the address that failed, the leaf keeps its
    /// own. An error of the load before one that was just asked for is nobody's.
    fn failed(&mut self, why: Why, window: &mut Window, cx: &mut Context<Self>) {
        if self.asked.as_ref().is_some_and(|asked| !asked.begun) {
            return;
        }
        let (asked, typed) = self.asked.take().map(|a| (a.url, a.typed)).unzip();
        let url = self.under_way.take().or(asked).unwrap_or_else(|| self.page_url().to_owned());
        self.shown.loading = false;
        self.shown.title.clear();
        self.shown.error = Some(Failed { why, url, typed: typed.flatten() });
        self.settled = false;
        self.keys_to_page.set(false);
        self.put_address(window, cx);
        cx.notify();
    }

    #[cfg(page)]
    fn page_state(&self) -> Option<PageState> {
        #[cfg(test)]
        if let Some(state) = &self.fake {
            return Some(state.clone());
        }
        self.page.as_ref()?.state()
    }

    /// Takes over the page's history, and its address and title once they are what it shows.
    fn read_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(page)]
        {
            let Some(read) = self.page_state() else { return };
            self.shown.can_back = read.can_back;
            self.shown.can_forward = read.can_forward;
            let Some(url) = self.address_of(&read.url).filter(|_| self.settled) else { return };
            self.shown.title = read.title;
            if let Some((page, at)) = &self.recorded
                && *page == url
                && at.elapsed() < Duration::from_secs(5)
            {
                history::retitle(&url, &self.own_title(&url), cx);
            }
            self.page_went(url, cx);
            self.put_address(window, cx);
        }
        #[cfg(not(page))]
        let _ = (window, cx);
    }

    /// The page's title, without one that is only its address.
    fn own_title(&self, url: &str) -> String {
        let title = self.shown.title.trim();
        if is_its_address(title, url) { String::new() } else { title.to_owned() }
    }

    /// A load ended well: the page is in the history now. A file is not.
    fn remember(&mut self, cx: &mut Context<Self>) {
        let url = self.shown.url.clone();
        if url.is_empty() || self.files.is_some() || self.asked.is_some() {
            return;
        }
        history::record(&url, &self.own_title(&url), cx);
        self.recorded = Some((url, Instant::now()));
    }

    /// The address the bar shows for the page's own `url`; anything a page may not have
    /// (`about:blank`) is none. A file's page (#691) has its file's address only, never its
    /// server's: no leaf holds that one's token.
    fn address_of(&self, url: &str) -> Option<String> {
        match &self.files {
            Some(server) => server.file_of(url),
            None => allowed_url(url),
        }
    }

    /// Whether a typed or picked `url` needs a new page, the one there made in `held`: another
    /// store's. And a file's page (#691) shares its page with no other address: Back would lead
    /// to its server's address, and its cookies would be a local server's too.
    fn needs_new_page(&self, held: &Store, url: &str) -> bool {
        *held != Store::of(url, self.slot.unwrap_or_default()) || self.files.is_some()
    }

    /// The page is on `url` now, and so is the leaf. A page moves by itself too, and then two do
    /// not take the leaf along: a feed, whose address changes with every video, so that the config
    /// is not written per swipe nor the tab reopened on an old video (#310); and an HTML file
    /// (#691), whose folder is the opened file's, which a page of a subfolder is not.
    pub(crate) fn page_went(&mut self, url: String, cx: &mut Context<Self>) {
        self.shown.url = url.clone();
        let by_user = self.asked.as_ref().is_some_and(|asked| asked.begun);
        let swiped = is_feed_url(&url) && is_feed_url(&self.state.url);
        if !by_user && (swiped || url.starts_with("file:")) {
            return;
        }
        let before = self.state.to_json();
        self.state.url = url;
        let now = self.state.to_json();
        if now != before {
            cx.emit(BrowserEvent::Save(now));
        }
    }

    /// The address the pane is on, whole: the one asked for or that failed, else the leaf's.
    pub(crate) fn url(&self) -> &str {
        self.ahead().unwrap_or(&self.state.url)
    }

    /// The address asked for, or the one that failed.
    fn ahead(&self) -> Option<&str> {
        let asked = self.asked.as_ref().map(|asked| asked.url.as_str());
        asked.or(self.shown.error.as_ref().map(|failed| failed.url.as_str()))
    }

    /// The address of the page itself, the leaf's before there is one.
    fn page_url(&self) -> &str {
        if self.shown.url.is_empty() { &self.state.url } else { &self.shown.url }
    }

    /// What the address field says while nobody types.
    fn bar_url(&self) -> &str {
        self.ahead().unwrap_or(self.page_url())
    }

    /// Puts the pane's address into the field, unless the user is typing there.
    fn put_address(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = self.field.focus_handle(cx).is_focused(window);
        if focused && (self.rows.is_some() || !self.untouched(cx)) {
            return;
        }
        // Only a new address is selected anew: the caret may be in this one.
        if self.restore_address(cx) && focused {
            self.field.update(cx, |f, cx| f.select_all(cx));
        }
    }

    /// Whether the field had another text.
    fn restore_address(&mut self, cx: &mut Context<Self>) -> bool {
        let url = self.bar_url().to_owned();
        let other = self.field.read(cx).text(cx) != url;
        if other {
            self.field.update(cx, |f, cx| f.set_text(&url, cx));
        }
        self.put = Some(url);
        other
    }

    /// The field has what the app put there.
    fn untouched(&self, cx: &App) -> bool {
        self.put.as_deref() == Some(self.field.read(cx).text(cx).as_ref())
    }

    /// The field's text changed: typed, unless it is what the app put there.
    fn typed(&mut self, cx: &mut Context<Self>) {
        if self.untouched(cx) {
            return;
        }
        self.put = None;
        self.show_rows(self.rows_now(cx), cx);
    }

    /// The rows for the field as it is: the start page's while nothing is typed.
    fn rows_now(&self, cx: &mut App) -> Rows {
        let text = self.field.read(cx).text(cx);
        if self.untouched(cx) || text.trim().is_empty() {
            let list = history::start_rows(&self.listening, cx);
            return Rows { list, at: None, refusal: None, start: true };
        }
        let refusal = address(&text).err().map(Refusal::text);
        let list = history::suggest(&text, &self.listening, cx);
        Rows { list, at: refusal.is_none().then_some(0), refusal, start: false }
    }

    fn show_rows(&mut self, rows: Rows, cx: &mut Context<Self>) {
        self.rows_scroll.scroll_to_item(rows.at.map_or(0, |at| rows.drawn_at(at)));
        self.rows = Some(rows);
        cx.notify();
    }

    /// Up or Down in the field: another row, and Down opens them.
    fn step_row(&mut self, down: bool, cx: &mut Context<Self>) {
        // While an IME composes they pick its candidate.
        if self.field.read(cx).is_composing(cx) {
            return;
        }
        cx.stop_propagation();
        let mut rows = match self.rows.take() {
            Some(rows) => rows,
            None if down => self.rows_now(cx),
            None => return,
        };
        let last = rows.list.len().checked_sub(1);
        rows.at = match rows.at {
            None if down => last.map(|_| 0),
            Some(at) if down => last.map(|last| (at + 1).min(last)),
            at => at.map(|at| at.saturating_sub(1)),
        };
        self.show_rows(rows, cx);
    }

    /// Delete on a page of the history takes it out; anywhere else it is the text's.
    fn forget_row(&mut self, cx: &mut Context<Self>) {
        let Some(rows) = &self.rows else { return };
        let page = rows.picked().filter(|row| row.kind == RowKind::Page);
        let (Some(url), Some(at)) = (page.map(|row| row.url.clone()), rows.at) else { return };
        if self.field.read(cx).is_composing(cx) {
            return;
        }
        cx.stop_propagation();
        history::remove(&url, cx);
        let mut rows = self.rows_now(cx);
        rows.at = rows.list.len().checked_sub(1).map(|last| at.min(last));
        self.show_rows(rows, cx);
    }

    /// Enter in the field: the picked row, else the text.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.rows.as_ref().and_then(Rows::picked).cloned();
        match picked.filter(|row| !matches!(row.kind, RowKind::Enter(_))) {
            Some(row) => self.open_row(&row, window, cx),
            None => {
                let text = self.field.read(cx).text(cx);
                if self.navigate(&text, window, cx) {
                    self.leave_field(window, cx);
                }
            }
        }
    }

    /// Goes where `row` leads.
    fn open_row(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(row.kind, RowKind::Enter(_)) {
            let text = self.field.read(cx).text(cx);
            if !self.navigate(&text, window, cx) {
                return;
            }
        } else {
            self.go(row.url.clone(), None, window, cx);
        }
        self.leave_field(window, cx);
    }

    /// From the field to the page, which gets the keys once it shows.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rows = None;
        window.focus(&self.focus, cx);
        self.keys_to_page.set(true);
        self.restore_address(cx);
        cx.notify();
    }

    /// Esc in the field: the page's address again and no rows; then the keys to the page.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.field.read(cx).is_composing(cx) {
            return;
        }
        if self.rows.take().is_some() || !self.untouched(cx) {
            cx.stop_propagation();
            self.restore_address(cx);
            self.field.update(cx, |f, cx| f.select_all(cx));
            cx.notify();
        } else if !self.shown.url.is_empty() && self.shown.error.is_none() {
            cx.stop_propagation();
            self.leave_field(window, cx);
        }
    }

    /// What to ask this computer now: whether its dev servers are up, and where a page waits for
    /// its server.
    #[cfg_attr(test, allow(dead_code))]
    fn to_ask(&self) -> (bool, Vec<std::net::SocketAddr>) {
        if self.hidden {
            return (false, Vec::new());
        }
        let servers = self.rows.is_some() || (self.ready() && self.is_empty());
        let waits = self.shown.error.as_ref().filter(|e| self.asked.is_none() && e.waits());
        (servers, waits.map(|failed| here_addresses(&failed.url)).unwrap_or_default())
    }

    /// The answers to [`Self::to_ask`]: a server that answers now gets its page loaded again.
    #[cfg_attr(test, allow(dead_code))]
    fn heard(
        &mut self,
        up: Option<Vec<u16>>,
        answers: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(up) = up.filter(|up| *up != self.listening) {
            self.listening = up;
            if let Some(old) = &self.rows {
                // The picked row stays picked, wherever it is now.
                let picked = old.picked().cloned();
                let mut rows = self.rows_now(cx);
                if let Some(picked) = picked {
                    rows.at = rows.list.iter().position(|row| *row == picked).or(rows.at);
                }
                self.rows = Some(rows);
            }
            cx.notify();
        }
        let waits = |failed: &&Failed| answers && self.asked.is_none() && failed.waits();
        if self.shown.error.as_ref().filter(waits).is_some() {
            self.reload(window, cx);
        }
    }

    /// Loads the address asked for in the page: an HTML file through the server for its folder
    /// (#691), this pane's or a new one; one that is gone says so instead.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.asked.as_ref().map(|asked| asked.url.clone()) else { return };
        let served = match file_input(&url) {
            None => {
                self.files = None;
                Ok((url, Zone::Web))
            }
            Some(path) => path.and_then(|path| self.serve(&path)),
        };
        match served {
            Ok((_page, _zone)) => {
                #[cfg(page)]
                self.with_page(|p| p.navigate(&_page, _zone));
            }
            Err(refusal) => {
                if let Some(asked) = &mut self.asked {
                    asked.begun = true;
                }
                let gone = refusal == Refusal::NoFile;
                let why = if gone { Why::Load(LoadError::FileGone) } else { Why::File(refusal) };
                self.failed(why, window, cx);
            }
        }
    }

    /// The address the page loads for HTML file `path`, and its zone: on the server for its
    /// folder, which this pane keeps while it shows that folder (#691).
    fn serve(&mut self, path: &std::path::Path) -> Result<(String, Zone), Refusal> {
        let file = html_file(path, &wide_folders())?;
        if self.files.as_ref().is_none_or(|s| s.folder() != file.folder) {
            self.files = None;
            match FileServer::start(&file.folder) {
                Ok(server) => self.files = Some(server),
                Err(e) => {
                    log::error!("browser pane: no server for a file's folder: {e}");
                    return Err(Refusal::NoFile);
                }
            }
        }
        let server = self.files.as_ref().ok_or(Refusal::NoFile)?;
        Ok((server.url_of(&file.name), server.zone()))
    }

    /// An agent's `open_url` for the page this pane is on (#691): the page again, as Reload
    /// loads it. After the user went on to another page from it, back to the one the agent
    /// names; after an error that one too, not what the address bar says, as Reload would.
    pub(crate) fn reload_for_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.reloads += 1;
        }
        if self.ahead().is_none() && self.page_url() == self.state.url {
            return self.reload(window, cx);
        }
        self.ask(self.url().to_owned(), None, false, window, cx);
    }

    #[cfg(page)]
    fn with_page(&self, f: impl FnOnce(&page::Page)) {
        if let Some(page) = &self.page {
            f(page);
        }
    }

    fn ready(&self) -> bool {
        matches!(self.made, Made::Ready)
    }

    /// Nothing loaded and nothing asked for: the start page shows.
    fn is_empty(&self) -> bool {
        self.bar_url().is_empty()
    }

    /// Back to the start page (#515): the leaf's address goes, and the page with it, so a feed's
    /// video ends; a new page waits for the next address.
    fn home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || self.is_empty() {
            return;
        }
        self.state.url.clear();
        cx.emit(BrowserEvent::Save(self.state.to_json()));
        self.asked = None;
        self.finding = false;
        self.renew(window, cx);
        self.put_address(window, cx);
        cx.notify();
    }

    /// A new page in the place of this one, which loads what is asked for once it is there.
    fn renew(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.slot else { return };
        self.files = None;
        self.shown = Shown::default();
        self.under_way = None;
        self.settled = false;
        #[cfg(page)]
        {
            self.page = None;
        }
        self.made = self.open(slot, window, cx);
    }

    /// Whether Back does something.
    fn can_go_back(&self) -> bool {
        self.shown.can_back || self.page_under_error()
    }

    /// The page before a failed load is still there, under the error.
    fn page_under_error(&self) -> bool {
        let failed = self.shown.error.as_ref();
        !ERROR_IS_A_PAGE && !self.shown.url.is_empty() && failed.is_some_and(|f| !f.page_died())
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_under_error() {
            self.shown.error = None;
            self.settled = true;
            self.read_page(window, cx);
            self.put_address(window, cx);
            cx.notify();
            return;
        }
        #[cfg(page)]
        self.with_page(|p| p.back());
    }

    fn set_zoom(&mut self, zoom: f64, cx: &mut Context<Self>) {
        self.zoom = zoom;
        cx.notify();
    }

    fn hard_reload(&self) {
        #[cfg(page)]
        self.with_page(|p| p.hard_reload());
    }

    fn dev_tools(&self) {
        #[cfg(page)]
        self.with_page(|p| p.dev_tools());
    }

    /// "Find on page": its strip opens under the bar and takes the keys.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = true;
        self.release_keys();
        window.focus(&self.find.focus_handle(cx), cx);
        cx.notify();
    }

    /// The next match of the strip's text (the one before, `back`), by the page's own
    /// `window.find`; the text goes in as a JSON string, which is a JavaScript one.
    fn find_next(&self, back: bool, cx: &App) {
        let text = self.find.read(cx).text(cx).to_string();
        if text.is_empty() {
            return;
        }
        let _script = format!("window.find({}, false, {back}, true)", Value::from(text));
        #[cfg(page)]
        self.with_page(|p| p.script(&_script));
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = false;
        // The strip held the keys: they go to the address, not nowhere.
        window.focus(&self.field.focus_handle(cx), cx);
        #[cfg(page)]
        self.with_page(|p| p.script("getSelection().removeAllRanges()"));
        cx.notify();
    }

    /// Asks before every site's login goes.
    fn ask_sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let body = "Signs you out of every site in the browser panes. Saved passwords stay.";
        let asked = move |yes: bool, _: &mut Window, cx: &mut App| {
            if yes {
                let _ = this.update(cx, |_this, _| {
                    #[cfg(page)]
                    _this.with_page(|p| p.sign_out());
                });
            }
        };
        trunkr_ui::confirm(window, cx, "Sign out of all sites?", body, "Sign out", "Cancel", asked);
    }

    /// The bar's last button: what has no button of its own, after those of `bar_acts` past the
    /// first `shown`, which the bar had no room for.
    fn more_menu(
        &mut self,
        at: Point<Pixels>,
        shown: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let gave_way = self.bar_acts().into_iter().skip(shown).map(|act| {
            let this = this.clone();
            let item = MenuItem::item(act.label, move |window, cx| {
                let _ = this.update(cx, |pane, cx| (act.run)(pane, window, cx));
            });
            if act.enabled { item } else { item.disabled() }
        });
        let mut items: Vec<MenuItem> = gave_way.collect();
        // A page that is gone has only those: Reload brings it back.
        if self.ready() {
            if !items.is_empty() {
                items.push(MenuItem::Separator);
            }
            items.extend(self.more_items(cx));
        }
        // Empty: the page left since the frame that took the press.
        if !items.is_empty() {
            open_dropdown(window, cx, MenuFamily::Floating, at, items);
        }
    }

    fn more_items(&self, cx: &Context<Self>) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        let act = |label: &'static str, f: Act| {
            let this = this.clone();
            MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |pane, cx| f(pane, window, cx));
            })
        };
        let url = self.shown.url.clone();
        let loaded = !url.is_empty();
        let engine = history::engine(cx);
        let follow = crate::config::setting(cx, FOLLOW_AGENT, true);
        let mut items = Vec::new();
        if loaded {
            // Not for a file's page (#691): `open_link` hands over an http(s) address only.
            if !url.starts_with("file:") {
                items.push(MenuItem::item("Open in system browser", move |_, cx| {
                    crate::pane::open_link(&url, cx)
                }));
            }
            items.push(act("Find on page", |pane, window, cx| pane.open_find(window, cx)));
            items.push(act("Hard reload", |pane, _, _| pane.hard_reload()));
        }
        if DEV_TOOLS && loaded {
            items.push(act("Dev tools", |pane, _, _| pane.dev_tools()));
        }
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        let switch = MenuItem::item("Stop feeds with the agent", move |_, cx| {
            crate::config::set_setting(cx, FOLLOW_AGENT, (!follow).into());
            cx.refresh_windows();
        });
        let tip = "A feed stops when the agents in its tab finish, and plays on when one works \
                   again.";
        let engines = Engine::ALL.into_iter().map(|e| {
            let item = MenuItem::item(e.label(), move |_, cx| history::set_engine(e, cx));
            item.current(e == engine)
        });
        items.push(MenuItem::submenu("Search with", engines.collect()).right(engine.label()));
        items.push(switch.current(follow).tip(tip));
        if SIGN_OUT && loaded && self.files.is_none() {
            let ask = act("Sign out of all sites\u{2026}", |pane, window, cx| {
                pane.ask_sign_out(window, cx)
            });
            items.push(ask.danger());
        }
        items
    }

    /// Goes where `text` leads, as typed into the address field: to an address, to a search for
    /// it, or to an HTML file (#691), as its `file:` address once found on the disk. Whether it
    /// did; else the refusal says why, and the text stays.
    fn navigate(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let to = address(text).and_then(|go| match go {
            Go::Page(url) => Ok((url, Some(text.trim().to_owned()))),
            Go::Search(query) => Ok((search_url(history::engine(cx), &query), None)),
            Go::File(path) => html_file(&path, &wide_folders()).map(|file| (file.url(), None)),
        });
        match to {
            Ok((url, typed)) => {
                self.go(url, typed, window, cx);
                true
            }
            Err(refusal) => {
                trunkr_ui::flash_refused(window, cx, refusal.text());
                false
            }
        }
    }

    /// Goes to `url`, which the user typed (`typed`) or picked.
    fn go(
        &mut self,
        url: String,
        typed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(page)]
        let held = self.page.as_ref().map(|page| page.store().clone());
        #[cfg(not(page))]
        let held = None::<Store>;
        let fresh = held.is_some_and(|held| self.needs_new_page(&held, &url));
        self.ask(url, typed, fresh, window, cx);
    }

    /// Asks for `url`, in a new page where `fresh` or where the old one is gone.
    fn ask(
        &mut self,
        url: String,
        typed: Option<String>,
        fresh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.made.without_page() {
            return;
        }
        self.asked = Some(Asked { url, typed, begun: false });
        if fresh || matches!(self.made, Made::Gone) {
            self.renew(window, cx);
        } else if self.ready() {
            self.load(window, cx);
        }
        self.put_address(window, cx);
        // From a local page to a feed in the same page: a stopped pane's feed is silent.
        self.sound();
        cx.notify();
    }

    /// Reload; after an error the address that failed, and after its browser ended in a new page.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let again = match &self.shown.error {
            Some(failed) if !failed.page_died() => Some((failed.url.clone(), failed.typed.clone())),
            _ if matches!(self.made, Made::Gone) || self.shown.url.is_empty() => {
                Some((self.url().to_owned(), None))
            }
            _ => None,
        };
        match again.filter(|(url, _)| !url.is_empty()) {
            Some((url, typed)) => self.ask(url, typed, false, window, cx),
            None => {
                #[cfg(page)]
                self.with_page(|p| p.reload());
            }
        }
    }

    pub(crate) fn set_preview(&mut self, device: Device, rotated: bool, cx: &mut Context<Self>) {
        self.state.device = (device != Device::Fit).then_some(device);
        self.state.rotated = rotated && device != Device::Fit;
        cx.emit(BrowserEvent::Save(self.state.to_json()));
        cx.notify();
    }

    /// What takes the keys when the pane becomes the active one: the address bar, unless the
    /// page holds them already (that is what made it active). `None` for a pane that will have
    /// no page: it takes no address, and the workspace keeps the keys.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        if self.made.without_page() {
            None
        } else if self.page_has_keys() {
            Some(self.focus.clone())
        } else {
            Some(self.field.focus_handle(cx))
        }
    }

    /// Its tab is shown or not this frame; a hidden one's page goes, and with it its sound: a
    /// video plays on behind a tab you can't see (#310).
    pub fn set_hidden(&mut self, hidden: bool) {
        if hidden != self.hidden {
            self.hidden = hidden;
            self.sound();
        }
        if hidden {
            self.hide();
        }
    }

    /// Whether an agent in its tab is at work now (#513). A feed stops when the last one
    /// finishes and plays on when one works again; a tab no agent worked in never stops it.
    pub fn set_agent_working(&mut self, working: bool) {
        let paused = !working && (self.paused || self.agent_worked);
        self.agent_worked = working;
        self.set_paused(paused);
    }

    /// The switch is off: no agent stops this pane, and none that worked is remembered.
    pub fn forget_agents(&mut self) {
        self.agent_worked = false;
        self.set_paused(false);
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        if paused != self.paused {
            self.paused = paused;
            self.sound();
        }
    }

    /// A feed is stopped: a local page never is, it is what the agent built.
    pub(crate) fn feed_paused(&self) -> bool {
        self.paused && is_feed_url(self.page_url())
    }

    /// The page's sound, off while it is not shown.
    // shortcut: a stopped feed is hidden and muted, its video runs on unseen (but on macOS,
    // whose mute pauses); pause the media itself if that shows in the CPU.
    fn sound(&self) {
        #[cfg(page)]
        self.with_page(|p| {
            // A local page has no Sound button: it never keeps a mute.
            let muted = self.muted && !is_local_page(self.page_url());
            p.mute(self.hidden || muted || self.feed_paused())
        });
    }

    pub(crate) fn page_has_keys(&self) -> bool {
        #[cfg(page)]
        if let Some(page) = &self.page {
            return page.focused();
        }
        false
    }

    /// The keyboard back to the window, if the page has it: a click anywhere on the app.
    pub fn release_keys(&self) {
        #[cfg(page)]
        self.with_page(|p| p.release_keys());
    }

    /// Whether this pane has a page (made or being made): one of the four.
    pub fn has_page(&self) -> bool {
        #[cfg(page)]
        if self.page.is_some() {
            return true;
        }
        false
    }

    fn hide(&self) {
        #[cfg(page)]
        self.with_page(|p| p.place(None));
    }

    #[cfg(test)]
    pub fn set_title_for_test(&mut self, title: &str) {
        self.shown.title = title.into();
    }

    /// The page's title, if it has one.
    pub fn title(&self) -> Option<SharedString> {
        match self.shown.title.trim() {
            "" => None,
            // A file's page without a title (#691): WebView2 names it by its server's address.
            title if self.files.is_some() && served_by_address(title) => None,
            title => Some(title.to_owned().into()),
        }
    }

    /// Where it is, for a pane with neither a title nor a name of its own.
    pub fn place(&self) -> SharedString {
        match self.bar_url() {
            "" => "Browser".into(),
            url => file_page_parts(url).map_or_else(|| host_of(url), |(name, _)| name).into(),
        }
    }

    /// The one line the stage shows where there will be no page, and its ⓘ.
    fn note(&self) -> Option<(&'static str, SharedString)> {
        match &self.made {
            Made::Off(why) => Some(("Browser unavailable", why.clone())),
            Made::Limit => Some((
                "Too many browser panes",
                "At most four at a time. Close one, then reopen this layout.".into(),
            )),
            _ => None,
        }
    }

    fn device_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.state.device.unwrap_or(Device::Fit);
        let rotated = self.state.rotated;
        let items = Device::ALL
            .into_iter()
            .map(|device| {
                let (w, h) = device.size();
                let label = match device {
                    Device::Fit => device.label().to_owned(),
                    _ => format!("{} {w}\u{d7}{h}", device.label()),
                };
                let this = cx.entity().downgrade();
                let item = MenuItem::item(label, move |_, cx| {
                    let _ = this.update(cx, |p, cx| p.set_preview(device, rotated, cx));
                });
                // ✓ on the current one (#583), which a click leaves as it is.
                if device == current { item.current(true).inert() } else { item.current(false) }
            })
            .collect();
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The bar's buttons that may give way, in its order (Rotate, beside More, last).
    fn bar_acts(&self) -> Vec<BarAct> {
        let ready = self.ready();
        let mut acts = vec![
            BarAct {
                id: "bp-back",
                glyph: icons::BACK,
                label: "Back",
                enabled: ready && self.can_go_back(),
                run: |this, window, cx| this.go_back(window, cx),
            },
            BarAct {
                id: "bp-forward",
                glyph: icons::FORWARD,
                label: "Forward",
                enabled: ready && self.shown.can_forward,
                run: |_this, _, _| {
                    #[cfg(page)]
                    _this.with_page(|p| p.forward());
                },
            },
            // While a page loads, Reload is Stop.
            if ready && self.shown.loading {
                BarAct {
                    id: "bp-stop",
                    glyph: icons::CLOSE,
                    label: "Stop",
                    enabled: true,
                    run: |this, _, cx| {
                        #[cfg(page)]
                        this.with_page(|p| p.stop());
                        this.shown.loading = false;
                        cx.notify();
                    },
                }
            } else {
                BarAct {
                    id: "bp-reload",
                    glyph: icons::RELOAD,
                    label: "Reload",
                    enabled: (ready && !self.is_empty()) || matches!(self.made, Made::Gone),
                    run: |this, window, cx| this.reload(window, cx),
                }
            },
            BarAct {
                id: "bp-home",
                glyph: icons::HOME,
                label: "Home",
                enabled: ready && !self.is_empty(),
                run: |this, window, cx| this.home(window, cx),
            },
        ];
        if self.state.device.unwrap_or(Device::Fit) != Device::Fit {
            acts.push(BarAct {
                id: "bp-rotate",
                glyph: icons::ROTATE,
                label: "Rotate",
                enabled: true,
                run: |this, _, cx| {
                    let device = this.state.device.unwrap_or(Device::Fit);
                    this.set_preview(device, !this.state.rotated, cx);
                },
            });
        }
        acts
    }

    /// The bar's box. Its row is made once the box's width is known, as that decides what is in it.
    fn render_bar(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        // Its tallest part and 4 px over and under it: the address field, or a button without one.
        let tallest = if self.made.without_page() { BAR_BUTTON } else { tokens::CTL_H_SM };
        let (this, theme) = (cx.entity(), *t);
        let row = container_query(move |room, window, cx| {
            this.update(cx, |this, cx| this.bar_row(room.width.into(), &theme, window, cx))
        });
        div().flex_none().h(px(tallest + 8.0)).bg(hsla(t.bg)).child(row)
    }

    /// The bar's row in a bar `width` wide.
    fn bar_row(
        &self,
        width: f32,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let ready = self.ready();
        let device = self.state.device.unwrap_or(Device::Fit);
        let acts = self.bar_acts();
        let room = BarRoom::of(width, chip_width(device.label(), window), acts.len());
        let mut buttons = acts.iter().take(room.buttons).map(|act| {
            let run = act.run;
            let button = bar_button(act.id, act.glyph, act.label, act.enabled, t);
            button.on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| run(this, window, cx)),
            )
        });
        // The first four are left of the address.
        let nav: Vec<_> = buttons.by_ref().take(4).collect();
        let rotate = buttons.next();
        let loading = ready && self.shown.loading;
        let loaded = ready && !self.shown.url.is_empty();
        let copy = bar_button("bp-copy", icons::COPY, "Copy address", loaded, t).on_click(
            cx.listener(|this, _: &ClickEvent, window, cx| {
                if !this.shown.url.is_empty() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.shown.url.clone()));
                    trunkr_ui::flash(window, cx, "Copied");
                }
            }),
        );
        let sound = (loaded && !is_local_page(&self.shown.url)).then(|| {
            let (glyph, label) =
                if self.muted { (icons::SOUND_OFF, "Sound on") } else { (icons::SOUND_ON, "Mute") };
            bar_button("bp-sound", glyph, label, true, t).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.muted = !this.muted;
                    this.sound();
                    cx.notify();
                },
            ))
        });
        let zoom = loaded.then(|| {
            let step = |id: &'static str, sign: &'static str, up: bool| {
                div().id(id).px(px(5.0)).cursor_pointer().child(sign).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.set_zoom(zoom_step(this.zoom, up), cx);
                    },
                ))
            };
            let percent = format!("{}%", (self.zoom * 100.0).round() as i64);
            let reset = div()
                .id("bp-zoom-reset")
                .cursor_pointer()
                .child(percent)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_zoom(1.0, cx)));
            let group = tag(div().id("bp-zoom"), t)
                .debug_selector(|| "bp-zoom".into())
                .flex()
                .items_center()
                .px(px(0.0))
                .child(step("bp-zoom-out", "-", false))
                .child(reset)
                .child(step("bp-zoom-in", "+", true));
            Tip::new("bp-zoom-tip", "Zoom", group)
        });
        // With a button that can act in it, More opens without a page too.
        let shown = room.buttons;
        let opens = ready || acts.iter().skip(shown).any(|act| act.enabled);
        let more = bar_button("bp-more", icons::MORE, "More", opens, t)
            .w(px(room.more))
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Right))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if opens {
                        this.more_menu(e.position, shown, window, cx);
                    }
                }),
            );
        // Without the keys the field is only a box with the address. A pane that will have no page
        // shows it greyed out and takes nothing.
        let field = div().debug_selector(|| "bp-address".into());
        let field = if room.address {
            field.relative().flex_1().min_w(px(ADDRESS_LEAST))
        } else {
            // Out of sight, but still there for the keys it may hold.
            field.absolute().w(px(0.0)).h(px(0.0)).overflow_hidden()
        };
        let field = if self.made.without_page() {
            field.opacity(0.5).child(
                div()
                    .px(px(10.0))
                    .text_size(px(tokens::CTL_FONT_SM))
                    .text_color(hsla(t.text_faint))
                    // One line: the bar is as tall as a button, and a second would lie over the
                    // header.
                    .child(cut_text("bp-address-off", "Address or search")),
            )
        } else {
            field
                .when(self.shown.loading, |d| d.opacity(0.8))
                .capture_action(cx.listener(|this, _: &Down, _, cx| this.step_row(true, cx)))
                .capture_action(cx.listener(|this, _: &Up, _, cx| this.step_row(false, cx)))
                .capture_action(cx.listener(|this, _: &Delete, _, cx| this.forget_row(cx)))
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" {
                        this.escape(window, cx);
                    }
                }))
                .map(|field| {
                    let in_use = self.field.focus_handle(cx).is_focused(window);
                    match in_use || !room.address || self.bar_url().is_empty() {
                        true => field.child(self.field.clone()),
                        false => field.child(self.address_box(t, cx)),
                    }
                })
        };
        // The load line, under the address while a page loads.
        let line = loading.then(|| {
            div().absolute().left_0().right_0().bottom_0().h(px(2.0)).bg(hsla(t.text_dim))
        });
        let field = field.children(line);
        let local = (ready && is_here(self.bar_url())).then(|| {
            let badge = tag(div().id("bp-local-tag"), t).child("Local");
            Tip::new("bp-local", "Local connection", badge)
        });
        let label = div().child(device.label());
        let preview = tag(div().id("bp-device").cursor_pointer(), t)
            .debug_selector(|| "bp-device".into())
            .relative()
            // Over the tag's border, as `tag` gives it one.
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Left).inset(px(-1.0)))
            .map(|chip| match room.cut {
                Some(w) => chip
                    .w(px(w))
                    .px(px(1.0))
                    .overflow_hidden()
                    .child(label.overflow_hidden().whitespace_nowrap().text_ellipsis()),
                None => chip.child(label),
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.device_menu(e.position, window, cx);
                }),
            );
        let tip: SharedString = match room.cut {
            Some(_) => format!("Preview size: {}", device.label()).into(),
            None => "Preview size".into(),
        };
        // In a narrow pane (#675) the address gives way first, down to its least; then these,
        // whole and from the end: one that does not fit goes to a row under the bar, out of sight.
        // A row keeps its first child, so that is an empty one, and the margin takes back its gap.
        let extras = room.address.then(|| {
            div()
                .debug_selector(|| "bp-extras".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(BAR_GAP))
                .gap_y(px(BAR_BUTTON))
                .ml(px(-BAR_GAP))
                .h(px(BAR_BUTTON))
                .min_w(px(0.0))
                .overflow_hidden()
                .child(div().flex_none().w(px(0.0)).h(px(BAR_BUTTON)))
                .child(copy)
                .children(local)
                .children(sound)
                .children(zoom)
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(room.gap))
            .px(px(room.pad))
            .children(nav)
            .child(field)
            .children(extras)
            .child(Tip::new("bp-device-tip", tip, preview))
            .children(rotate)
            .child(more)
    }

    /// The address field without the keys: the host stands out, so nobody takes one site for
    /// another. A click gives the field the keys with the whole address selected.
    fn address_box(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (before, host, rest) = shown_address(self.bar_url());
        let text = SharedString::from(format!("{before}{host}{rest}"));
        let end = before.len() + host.len();
        let faint = HighlightStyle { color: Some(hsla(t.text_faint)), ..Default::default() };
        let parts = [0..before.len(), end..text.len()].into_iter().filter(|part| !part.is_empty());
        let shown = StyledText::new(text.clone()).with_highlights(parts.map(|part| (part, faint)));
        div()
            .id("bp-address-box")
            .debug_selector(|| "bp-address-box".into())
            .flex()
            .items_center()
            .h(px(tokens::CTL_H_SM))
            .px(px(tokens::SPACE_SM))
            .bg(hsla(t.bg_elev))
            .border_1()
            .border_color(hsla(t.field_line()))
            .rounded(trunkr_ui::rpx(tokens::CTL_RADIUS_SM))
            .font_family(ui_font())
            .text_size(px(tokens::CTL_FONT_SM))
            .line_height(relative(tokens::LINE_HEIGHT))
            .text_color(hsla(t.text))
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    // The pane's own box would take the keys.
                    window.prevent_default();
                    window.focus(&this.field.focus_handle(cx), cx);
                }),
            )
            .child(
                Tip::new("bp-address-text", text, shown)
                    .when_cut()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
            )
    }

    /// "Find on page": the text, the match before and the next one, and its close. Enter finds
    /// the next, Esc closes.
    fn render_find(&mut self, t: &ChromeTheme, cx: &mut Context<Self>) -> Option<Div> {
        let step = |id: &'static str, glyph: &'static [u8], label: &'static str, back: bool| {
            bar_button(id, glyph, label, true, t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.find_next(back, cx)))
        };
        self.finding.then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .py(px(4.0))
                .bg(hsla(t.bg))
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    if e.keystroke.key == "escape" {
                        this.close_find(window, cx);
                    }
                }))
                .child(div().flex_1().min_w(px(60.0)).child(self.find.clone()))
                .child(step("bp-find-prev", icons::BACK, "Previous", true))
                .child(step("bp-find-next", icons::FORWARD, "Next", false))
                .child(bar_button("bp-find-close", icons::CLOSE, "Close", true, t).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.close_find(window, cx)),
                ))
        })
    }

    /// The stage: its ground around the page, the page placed in it, and what shows instead of one.
    fn render_stage(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let show = self.shows_page();
        let device = self.state.device.unwrap_or(Device::Fit);
        let rotated = self.state.rotated;
        let (holes, page_at) = (self.holes.clone(), self.page_at.clone());
        let (ground, line) = (hsla(t.bg), hsla(t.border_soft()));
        let radius = trunkr_ui::inner_rpx(tokens::RADIUS_MD);
        #[cfg(page)]
        let page = self.page.clone();
        #[cfg(page)]
        let (keys, focus) = (self.keys_to_page.clone(), self.focus.clone());
        let user_zoom = self.zoom;
        let rows = self.render_rows(t, cx);
        let error = self.render_error(t, cx);
        let starting = matches!(self.made, Made::Pending) && self.slow_start && self.rows.is_none();
        let starting = starting.then_some(("Starting the browser\u{2026}", None));
        let note = self.note().map(|(text, tip)| (text, Some(tip))).or(starting);
        let note = note.map(|(text, tip)| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .p(px(12.0))
                // #743: too narrow, the line is cut at its end (whole on hover), never at both.
                .child(
                    div()
                        .debug_selector(|| "bp-note-line".into())
                        .flex()
                        .items_center()
                        .max_w_full()
                        .min_w(px(0.0))
                        .gap(px(4.0))
                        .text_size(px(tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_faint))
                        .child(cut_text("bp-note-text", text))
                        .children(tip.map(|tip| div().flex_none().child(info_tip("bp-note", tip)))),
                )
        });
        let stopped = self.ready() && self.feed_paused();
        let paused = (stopped && self.rows.is_none() && self.shown.error.is_none()).then(|| {
            let tip = "A feed stops when the agents in this tab finish, and plays on when one \
                       works again.";
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(tokens::UI_FONT_SM))
                        .text_color(hsla(t.text_faint))
                        .child("No agent working")
                        .child(info_tip("bp-paused", tip)),
                )
                .child(Button::new("bp-play-on", "Keep watching").size(Size::Compact).on_press(
                    cx.listener(|this, _, _, cx| {
                        this.set_paused(false);
                        cx.notify();
                    }),
                ))
        });
        let stage = canvas(
            move |bounds, _, _| {
                let w = f32::from(bounds.size.width) as f64;
                let h = f32::from(bounds.size.height) as f64;
                let (b, zoom) = preview_viewport(w, h, device, rotated);
                let page = page_bounds(bounds, b);
                page_at.set(page);
                let hole = (show && b.width > 0 && b.height > 0).then_some(page);
                if let Some(hole) = hole {
                    holes.borrow_mut().push(hole);
                }
                (page, hole, zoom)
            },
            move |bounds, (page_box, hole, zoom), window, _| {
                let holes: Vec<Rect> = hole.iter().map(|h| rect_of(*h)).collect();
                let whole = rect_of(bounds);
                for part in around(whole, &holes) {
                    // The card's bottom corners are round: so are the parts that reach them.
                    let bottom = part.y + part.h >= whole.y + whole.h;
                    let left = bottom && part.x <= whole.x;
                    let right = bottom && part.x + part.w >= whole.x + whole.w;
                    let corners = Corners {
                        top_left: px(0.0),
                        top_right: px(0.0),
                        bottom_right: if right { radius } else { px(0.0) },
                        bottom_left: if left { radius } else { px(0.0) },
                    };
                    window.paint_quad(fill(bounds_of(part), ground).corner_radii(corners));
                }
                if device != Device::Fit {
                    window.paint_quad(outline(page_box, line, gpui::BorderStyle::Solid));
                }
                #[cfg(page)]
                if let Some(page) = &page {
                    let scale = window.scale_factor();
                    page.place(hole.map(|h| (physical(h, scale), zoom * user_zoom)));
                    // The user went on from the field to another part of the app: not to the page.
                    let asked = hole.is_some() && window.is_window_active() && keys.take();
                    if asked && focus.is_focused(window) {
                        page.take_keys();
                    }
                }
                let _ = (zoom, user_zoom);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(stage)
            .children(note)
            .children(paused)
            .children(error)
            .children(rows)
    }

    /// Whether its page shows: nothing of the app is in its place.
    fn shows_page(&self) -> bool {
        self.ready()
            && !self.shown.url.is_empty()
            && self.shown.error.is_none()
            && self.rows.is_none()
            && !self.covered
            && !self.hidden
            && !self.feed_paused()
    }
}

impl Focusable for BrowserPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowserPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let bar = self.render_bar(&t, cx);
        let find = self.render_find(&t, cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .children(find)
            .child(self.render_stage(&t, cx))
    }
}

/// How wide the size chip is with `label` whole ([`tag`]'s padding and border around it).
fn chip_width(label: &'static str, window: &Window) -> f32 {
    let run = window.text_style().to_run(label.len());
    let size = px(tokens::UI_FONT_SM);
    let line = window.text_system().shape_line(label.into(), size, &[run], None);
    f32::from(line.width.ceil()) + 14.0
}

/// A toolbar button: faint while it cannot act.
fn bar_button(
    id: &'static str,
    glyph: &'static [u8],
    label: &'static str,
    enabled: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .h(px(BAR_BUTTON))
        .rounded(trunkr_ui::rpx(5.0))
        .child(
            icon(glyph, 14.0)
                .debug_selector(move || format!("{id}-icon"))
                .max_w_full()
                .text_color(hsla(t.text_dim)),
        );
    let button = if enabled {
        button.cursor_pointer().hover(|s| s.bg(hsla(t.hover)))
    } else {
        button.opacity(0.4)
    };
    // The box has the width, so that More's can narrow in the narrowest bar.
    div()
        .id((id, 1usize))
        .debug_selector(move || id.into())
        .flex_none()
        .w(px(BAR_BUTTON))
        .child(Tip::new((id, 2usize), label, button))
}

/// A small tag: the "Local" badge and the preview size.
fn tag(d: Stateful<Div>, t: &ChromeTheme) -> Stateful<Div> {
    d.flex_none()
        .px(px(6.0))
        .rounded(trunkr_ui::rpx(8.0))
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_faint))
        .border_1()
        .border_color(hsla(t.border))
}

/// Why a page could not be made, on this platform.
#[cfg(page)]
const START_FAILED: &str = if cfg!(windows) {
    "WebView2 is missing or failed to start."
} else if cfg!(target_os = "macos") {
    "WebKit failed to start."
} else {
    "WebKitGTK is missing or failed to start."
};

/// Why a Linux session under Wayland has no page.
const NO_SESSION: &str = "Browser panes need an X11 session on Linux for now.";

/// Why there is no page without the window to put it in.
#[cfg(page)]
const NO_PARENT: &str =
    if cfg!(target_os = "linux") { NO_SESSION } else { "No window to show the page in." };

/// Why Linux without a working WebKit sandbox has no page (#502): bubblewrap and xdg-dbus-proxy
/// missing, or bubblewrap refused its user namespace.
#[cfg(all(target_os = "linux", page))]
const NO_SANDBOX: &str = "Browser panes need a working bubblewrap sandbox.";

/// What of `window` a page goes into.
#[cfg(windows)]
fn page_parent(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as _)),
        _ => None,
    }
}
#[cfg(target_os = "macos")]
use page::host_view as page_parent;
#[cfg(all(target_os = "linux", page))]
use page::x11_window as page_parent;

/// Whether this window's session can hold a page: everywhere but Linux under Wayland.
fn page_session(_window: &Window) -> bool {
    #[cfg(all(target_os = "linux", page))]
    return page::x11_window(_window).is_some();
    #[cfg(not(all(target_os = "linux", page)))]
    true
}

/// Tells the flags whether this run can show a page (#487): not under Wayland, and not on Linux
/// without the `webkit` feature. Before the first window, a guess from the environment; with
/// `window`, what gpui opened.
pub fn note_page_support(window: Option<&Window>) {
    let yes = if cfg!(target_os = "linux") {
        #[cfg(all(target_os = "linux", page))]
        let yes = page::supported(window);
        #[cfg(not(all(target_os = "linux", page)))]
        let yes = {
            let _ = window;
            false
        };
        yes
    } else {
        let _ = window;
        cfg!(page)
    };
    trunkr_core::flags::set_page_support(yes);
}

/// The page's box in the window, from its place in the stage.
fn page_bounds(stage: Bounds<Pixels>, b: PageBox) -> Bounds<Pixels> {
    let origin = point(stage.origin.x + px(b.x as f32), stage.origin.y + px(b.y as f32));
    Bounds { origin, size: size(px(b.width as f32), px(b.height as f32)) }
}

fn rect_of(b: Bounds<Pixels>) -> Rect {
    Rect {
        x: b.origin.x.into(),
        y: b.origin.y.into(),
        w: b.size.width.into(),
        h: b.size.height.into(),
    }
}

fn bounds_of(r: Rect) -> Bounds<Pixels> {
    Bounds { origin: point(px(r.x), px(r.y)), size: size(px(r.w), px(r.h)) }
}

/// The window's ground around `holes` (the pages shown), for the workspace's root: where it paints
/// nothing, the pages under it show.
pub fn ground(holes: Holes, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let holes: Vec<Rect> = holes.borrow().iter().map(|h| rect_of(*h)).collect();
            for part in around(rect_of(bounds), &holes) {
                window.paint_quad(fill(bounds_of(part), colour));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// `b` as the macOS page takes it: the window's points, as gpui lays out.
#[cfg(target_os = "macos")]
fn physical(b: Bounds<Pixels>, _scale: f32) -> Bounds<Pixels> {
    b
}

/// `b` as the Linux page takes it: gpui's logical pixels and its scale, which the page turns
/// into GTK's units.
#[cfg(all(target_os = "linux", page))]
fn physical(b: Bounds<Pixels>, scale: f32) -> (Bounds<Pixels>, f32) {
    (b, scale)
}

/// `b` in the window's device pixels, grown to whole pixels: the page covers its hole fully, and
/// what it has beyond lies under the app's drawing.
#[cfg(windows)]
fn physical(b: Bounds<Pixels>, scale: f32) -> windows::Win32::Foundation::RECT {
    let r = rect_of(b);
    windows::Win32::Foundation::RECT {
        left: (r.x * scale).floor() as i32,
        top: (r.y * scale).floor() as i32,
        right: ((r.x + r.w) * scale).ceil() as i32,
        bottom: ((r.y + r.h) * scale).ceil() as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use trunkr_core::page_files::HtmlFile;

    /// A folder `mockups` with `a.html` in it.
    fn mockups() -> (tempfile::TempDir, std::path::PathBuf) {
        let top = tempfile::tempdir().unwrap();
        let site = top.path().join("mockups");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(site.join("a.html"), "<p>a</p>").unwrap();
        (top, site)
    }

    /// A pane on the leaf whose `browser.url` is `url`; its page is never made (no data folder).
    fn pane_on<'a>(
        url: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<BrowserPane>, &'a mut VisualTestContext) {
        cx.update(trunkr_ui::init);
        let raw = serde_json::json!({"url": url});
        cx.add_window_view(|window, cx| {
            BrowserPane::new(&raw, Some(1), Holes::default(), window, cx)
        })
    }

    /// #675: in a narrow pane the address and the bar's extras give way, and the preview size and
    /// ⋯ stay whole inside the bar.
    #[gpui::test]
    fn a_narrow_bar_keeps_the_preview_size_and_more(cx: &mut TestAppContext) {
        let local = "http://localhost:5173/";
        let (pane, cx) = pane_on(local, cx);
        pane.update(cx, |p, _| {
            p.made = Made::Ready;
            p.shown.url = local.into();
            p.state.device = Some(Device::Laptop);
        });
        let drawn_at = |width: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(width), px(600.0)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let names = ["bp-device", "bp-more", "bp-extras", "bp-zoom"];
            names.map(|name| cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}")))
        };
        let [device, more, extras, zoom] = drawn_at(340.0, cx);
        assert!(more.right() <= px(340.0 - 8.0), "⋯ is cut: {more:?}");
        assert!(device.right() <= more.left(), "the preview size is cut: {device:?}");
        assert!(extras.right() <= device.left(), "{extras:?}");
        assert!(zoom.top() >= extras.bottom(), "the zoom is cut, not gone: {zoom:?}");
        // Wide, nothing gives way.
        let [.., extras, zoom] = drawn_at(900.0, cx);
        assert!(zoom.bottom() <= extras.bottom(), "the zoom is gone: {zoom:?}");
    }

    /// The pane in a wide window, `width` wide, as a split makes it.
    struct Narrow {
        overlay: Entity<trunkr_ui::OverlayHost>,
        pane: Entity<BrowserPane>,
        width: f32,
    }

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pane = div().w(px(self.width)).h(px(400.0)).child(self.pane.clone());
            trunkr_ui::window_root(pane, &self.overlay)
        }
    }

    /// A pane on a loaded local page with every button of the bar, its preview `device`.
    fn narrow_pane(
        device: Device,
        cx: &mut TestAppContext,
    ) -> (Entity<Narrow>, &mut VisualTestContext) {
        cx.update(trunkr_ui::init);
        let local = "http://localhost:5173/";
        let (host, cx) = cx.add_window_view(|window, cx| Narrow {
            overlay: trunkr_ui::OverlayHost::install(window, cx),
            pane: cx.new(|cx| {
                let raw = serde_json::json!({"url": local});
                let mut pane = BrowserPane::new(&raw, Some(1), Holes::default(), window, cx);
                pane.made = Made::Ready;
                pane.shown.url = local.into();
                pane.state.device = Some(device);
                pane
            }),
            width: 900.0,
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(gpui::size(px(1000.0), px(700.0)));
        // The activation is still on its way, and a window's change closes the menu a click opens.
        cx.run_until_parked();
        (host, cx)
    }

    fn drawn_wide(host: &Entity<Narrow>, width: f32, cx: &mut VisualTestContext) {
        host.update(cx, |h, cx| {
            h.width = width;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// #743: a note too long for a narrow pane starts at its first letter, ends in "…" inside the
    /// pane and shows whole on hover; wide, it is whole and shows no tooltip of its own.
    #[gpui::test]
    fn a_narrow_panes_note_is_cut_at_its_end_and_whole_on_hover(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update(cx, |p, cx| {
            p.made = Made::Limit;
            cx.notify();
        });
        let overlay = host.update(cx, |h, _| h.overlay.clone());
        let hovered = |at: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay =
                std::time::Duration::from_millis(trunkr_core::timers::TooltipClock::DELAY_MS + 20);
            std::thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            cx.update(|_, cx| overlay.read(cx).tip_owner().cloned())
        };
        let text = gpui::ElementId::from("bp-note-text");

        drawn_wide(&host, 90.0, cx);
        let line = cx.debug_bounds("bp-note-line").expect("the note is drawn");
        assert!(line.left() >= px(0.0) && line.right() <= px(90.0), "cut at both ends: {line:?}");
        let start = point(line.left() + px(4.0), line.center().y);
        assert_eq!(hovered(start, cx), Some(text.clone()), "not whole on hover");

        hovered(point(px(500.0), px(600.0)), cx);
        drawn_wide(&host, 900.0, cx);
        let line = cx.debug_bounds("bp-note-line").expect("the note is drawn");
        let start = point(line.left() + px(4.0), line.center().y);
        assert_eq!(hovered(start, cx), None, "a whole note shows a tooltip");
    }

    /// The sweeps' least width. A divider leaves a pane 5 % of its split: about 9 px in the least
    /// window beside both side columns. Splits in splits can leave less, which holds no two boxes
    /// with a border and an icon.
    const NARROWEST: u16 = 8;

    /// #723: at every width Copy is whole or out of sight, and wide it follows the address as the
    /// other buttons follow each other.
    #[gpui::test]
    fn copy_is_whole_or_not_shown_at_every_width(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Laptop, cx);
        for width in NARROWEST..=900 {
            drawn_wide(&host, width.into(), cx);
            let Some(copy) = cx.debug_bounds("bp-copy") else { continue };
            let row = cx.debug_bounds("bp-extras").unwrap();
            if copy.top() >= row.bottom() {
                continue;
            }
            let whole = copy.left() >= row.left() && copy.right() <= row.right();
            assert!(whole && copy.size.width == px(24.0), "cut at {width}: {copy:?} in {row:?}");
        }
        let [address, copy] = ["bp-address", "bp-copy"].map(|n| cx.debug_bounds(n).unwrap());
        assert_eq!(copy.left() - address.right(), px(4.0), "a gap before Copy");
    }

    /// #723: at every width down to the narrowest the size chip and ⋯ are whole inside the pane,
    /// apart from the other buttons, and a click opens each one's menu.
    #[gpui::test]
    fn the_size_chip_and_more_are_whole_at_every_width(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        for device in Device::ALL {
            pane.update(cx, |p, cx| {
                p.state.device = Some(device);
                cx.notify();
            });
            drawn_wide(&host, 900.0, cx);
            // With its whole label.
            let full = cx.debug_bounds("bp-device").unwrap().size.width;
            for width in NARROWEST..=900 {
                drawn_wide(&host, width.into(), cx);
                let [chip, more] = ["bp-device", "bp-more"].map(|n| cx.debug_bounds(n).unwrap());
                let (end, at) = (px(width.into()), format!("{device:?} at {width}"));
                assert!(chip.left() >= px(0.0), "the chip is cut, {at}: {chip:?}");
                assert!(chip.right() <= more.left(), "⋯ over the chip, {at}: {chip:?} {more:?}");
                assert!(more.right() <= end, "⋯ is cut, {at}: {more:?}");
                let glyph = cx.debug_bounds("bp-more-icon").unwrap();
                let whole = glyph.left() >= more.left() && glyph.right() <= more.right();
                assert!(whole, "⋯'s icon is cut, {at}: {glyph:?} in {more:?}");
                let least = px(4.0);
                assert!(chip.size.width >= least && more.size.width >= least, "no room, {at}");
                if end >= full + px(30.0) {
                    assert!((chip.size.width - full).abs() <= px(1.0), "label cut, {at}: {chip:?}");
                    assert_eq!(more.size.width, px(24.0), "{at}");
                }
                for name in ["bp-back", "bp-forward", "bp-reload", "bp-home"] {
                    if let Some(b) = cx.debug_bounds(name) {
                        let whole = b.size.width == px(24.0) && b.left() >= px(0.0);
                        assert!(whole && b.right() <= chip.left(), "{name}, {at}: {b:?}");
                    }
                }
                if let Some(b) = cx.debug_bounds("bp-rotate") {
                    let between = b.left() >= chip.right() && b.right() <= more.left();
                    assert!(between && b.size.width == px(24.0), "Rotate, {at}: {b:?}");
                }
            }
            for width in [NARROWEST, 48, 100, 200, 256, 306] {
                for name in ["bp-device", "bp-more"] {
                    drawn_wide(&host, width.into(), cx);
                    let button = cx.debug_bounds(name).unwrap();
                    cx.simulate_click(button.center(), gpui::Modifiers::none());
                    cx.update(|_, cx| {
                        let overlay = host.read(cx).overlay.clone();
                        assert!(overlay.read(cx).menu_open(), "{name} at {width}, {device:?}");
                        overlay.update(cx, |o, cx| o.close_menu(cx));
                    });
                }
            }
        }
    }

    /// #723: what gave way in the narrow bar is first in ⋯, and works from there.
    #[gpui::test]
    fn what_gave_way_is_in_more(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Laptop, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let pick = |row: &'static str, cx: &mut VisualTestContext| {
            drawn_wide(&host, 120.0, cx);
            let more = cx.debug_bounds("bp-more").unwrap();
            cx.simulate_click(more.center(), gpui::Modifiers::none());
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let item = cx.debug_bounds(row).expect("no such row in ⋯");
            cx.simulate_click(item.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        // Back, Forward, Reload, Home, Rotate.
        pick("menu-row-4", cx);
        pane.update(cx, |p, _| assert!(p.state.rotated, "Rotate"));
        pick("menu-row-3", cx);
        pane.update(cx, |p, _| assert!(p.is_empty(), "Home"));
        // Its page gone, More still opens: Reload is in it.
        pane.update(cx, |p, cx| {
            p.made = Made::Gone;
            cx.notify();
        });
        cx.update(|_, cx| {
            let overlay = host.read(cx).overlay.clone();
            overlay.update(cx, |o, cx| o.close_menu(cx));
        });
        drawn_wide(&host, 120.0, cx);
        let more = cx.debug_bounds("bp-more").unwrap();
        cx.simulate_click(more.center(), gpui::Modifiers::none());
        cx.update(|_, cx| assert!(host.read(cx).overlay.read(cx).menu_open(), "no Reload"));
    }

    /// #723: without a page the greyed address is cut on one line, inside the bar.
    #[gpui::test]
    fn a_page_less_address_stays_on_one_line(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update(cx, |p, cx| {
            p.made = Made::Limit;
            cx.notify();
        });
        for width in NARROWEST..=900 {
            drawn_wide(&host, width.into(), cx);
            let address = cx.debug_bounds("bp-address").unwrap();
            let one_line = address.size.height <= px(BAR_BUTTON);
            assert!(one_line, "wrapped at {width}: {address:?}");
        }
    }

    /// #723: the address gone from a narrow bar still takes the keys it held.
    #[gpui::test]
    fn an_address_out_of_sight_keeps_the_keys(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Laptop, cx);
        drawn_wide(&host, 900.0, cx);
        let field = cx.update(|_, cx| host.read(cx).pane.read(cx).field.clone());
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        drawn_wide(&host, 120.0, cx);
        assert_eq!(cx.debug_bounds("bp-address").unwrap().size.width, px(0.0));
        cx.simulate_input("x");
        cx.update(|_, cx| assert!(field.read(cx).text(cx).contains('x'), "the keys went nowhere"));
    }

    /// The leaf's address asked for again, as at a start.
    fn load_leaf(pane: &Entity<BrowserPane>, cx: &mut VisualTestContext) {
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            let url = p.state.url.clone();
            p.ask(url, None, false, window, cx);
        });
    }

    /// #691: a leaf on an HTML file, as the app starts again, has its folder served again.
    #[gpui::test]
    fn a_file_leaf_is_served_from_its_folder_again(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let file = html_file(&site.join("a.html"), &[]).unwrap();
        let (pane, cx) = pane_on(&file.url(), cx);
        load_leaf(&pane, cx);
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert_eq!(p.url(), file.url());
            assert_eq!(p.files.as_ref().map(|s| s.folder()), Some(file.folder.as_path()));
            assert_eq!(p.shown.error, None);
        });
    }

    /// #691: a leaf on an HTML file that is gone (another device's: a Mac's path on Windows, and
    /// the other way) says so, and keeps its address, so no save syncs an empty one back.
    #[gpui::test]
    fn a_file_leaf_whose_file_is_gone_says_so(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let gone = HtmlFile { folder: site, name: "gone.html".into() }.url();
        let theirs =
            if cfg!(windows) { "file:///Users/me/m/a.html" } else { "file:///C:/m/a.html" };
        for url in [gone.as_str(), theirs] {
            let (pane, cx) = pane_on(url, cx);
            load_leaf(&pane, cx);
            cx.update(|_, cx| {
                let p = pane.read(cx);
                assert!(p.files.is_none());
                assert_eq!((p.url(), p.state.url.as_str()), (url, url));
                let failed = p.shown.error.as_ref().expect("an error page");
                assert_eq!(failed.says().0, "File not found");
            });
        }
    }

    /// #691: a file right in the temp folder is not served: its page would read what every
    /// program keeps there.
    #[test]
    fn the_temp_folder_is_not_served_whole() {
        let file = tempfile::Builder::new().suffix(".html").tempfile().unwrap();
        assert_eq!(html_file(file.path(), &wide_folders()), Err(Refusal::WideFolder));
        // Nor `/tmp` where this user's temp folder is another one (macOS).
        #[cfg(unix)]
        for shared in ["/tmp", "/var/tmp"] {
            assert!(wide_folders().contains(&std::path::PathBuf::from(shared)), "{shared}");
        }
    }

    /// #691: a file's pane shows a file's address only, never its server's, and a file shares
    /// its page with no other address: Back would lead to its server's address, which the leaf
    /// would then hold. Every site shares one profile, a feed's too.
    #[gpui::test]
    fn a_files_page_is_shared_with_no_other_address(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let file = html_file(&site.join("a.html"), &[]).unwrap().url();
        let local = "http://localhost:5173/";
        let (pane, cx) = pane_on("", cx);
        pane.update_in(cx, |p, window, cx| {
            let shared = Store::of(local, 1);
            assert!(p.needs_new_page(&shared, &file));
            for other in [local, "https://www.youtube.com/", "https://example.com/"] {
                assert!(!p.needs_new_page(&shared, other), "{other}");
            }
            assert_eq!(p.address_of(local).as_deref(), Some(local));
            // On a file: nothing else in its page, and no address but a file's of its folder.
            p.made = Made::Ready;
            p.go(file.clone(), None, window, cx);
            let private = Store::of(&file, 1);
            assert!(p.needs_new_page(&private, local) && p.needs_new_page(&private, &file));
            let server = p.files.as_ref().expect("its folder's server");
            let (at, base) = (server.url_of("a.html"), server.zone().file_base().unwrap());
            assert_eq!(p.address_of(&at), Some(file.clone()));
            let stopped = "http://127.0.0.1:9/00000000000000000000000000000001/a.html";
            let fake = format!("{base}claude.ai:/x.html");
            for other in [local, stopped, fake.as_str()] {
                assert_eq!(p.address_of(other), None, "{other}");
            }
        });
    }

    /// #691: an agent's `open_url` for the pane's page leads back to it after the user went on
    /// to another page of the folder. A page without a title has none, not its server's
    /// address, and the system browser is offered no file.
    #[gpui::test]
    fn an_agents_reload_leads_back_to_the_page_it_names(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let file = html_file(&site.join("a.html"), &[]).unwrap();
        let (opened, other) = (file.url(), HtmlFile { name: "b.html".into(), ..file }.url());
        let (pane, cx) = pane_on(&opened, cx);
        load_leaf(&pane, cx);
        let offers = |p: &BrowserPane, cx: &Context<BrowserPane>| {
            let named = |i: &MenuItem| match i {
                MenuItem::Item { label, .. } => label.as_ref() == "Open in system browser",
                _ => false,
            };
            p.more_items(cx).iter().any(named)
        };
        pane.update_in(cx, |p, window, cx| {
            // The page came, and the user clicked on to b.html: the leaf stays on the file the
            // agent opened.
            p.asked = None;
            p.page_went(other.clone(), cx);
            assert_eq!((p.shown.url.as_str(), p.url()), (other.as_str(), opened.as_str()));
            p.reload_for_agent(window, cx);
            let asked = p.asked.as_ref().map(|asked| asked.url.as_str());
            assert_eq!((asked, p.reloads), (Some(opened.as_str()), 1));
            // After a failed load too: the page the agent names, not what the field says.
            p.asked.as_mut().unwrap().begun = true;
            p.failed(Why::Load(LoadError::Reset), window, cx);
            p.field.update(cx, |f, cx| f.set_text("localhost:9", cx));
            p.reload_for_agent(window, cx);
            assert_eq!(p.asked.as_ref().map(|asked| asked.url.as_str()), Some(opened.as_str()));
            // WebView2 names a page without a title by its address: the server's, token and all.
            let served = p.files.as_ref().expect("its folder's server").url_of("a.html");
            for title in [served.replacen("http://", "", 1), served] {
                p.shown.title = title;
                assert_eq!(p.title(), None);
            }
            p.shown.title = "Port forwards".into();
            assert_eq!(p.title().as_deref(), Some("Port forwards"));
            assert!(!offers(p, cx), "a file is nothing the system browser is given");
            p.files = None;
            p.shown.url = "http://localhost:5173/".into();
            assert!(offers(p, cx));
        });
    }

    /// The rows under the address field are in the page's place: it hides while they show, and is
    /// back as it was on Esc. Another Esc leaves the field.
    #[gpui::test]
    fn the_rows_hide_the_page_until_esc(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let shows = |cx: &mut VisualTestContext| {
            pane.update(cx, |p, _| p.holes.borrow_mut().clear());
            drawn_wide(&host, 900.0, cx);
            // The change drew the window once already.
            pane.update(cx, |p, _| !p.holes.borrow().is_empty())
        };
        assert!(shows(cx));
        // A click takes the whole address, and shows no rows yet.
        let address = cx.debug_bounds("bp-address-box").expect("the address");
        cx.simulate_click(address.center(), gpui::Modifiers::none());
        assert!(shows(cx));
        assert!(cx.debug_bounds("bp-address-box").is_none(), "the field has the keys");
        cx.simulate_input("exa");
        assert!(!shows(cx), "the page lies under the rows");
        assert!(cx.debug_bounds("bp-row-0").is_some());
        pane.update(cx, |p, cx| assert_eq!(p.field.read(cx).text(cx), "exa"));

        cx.simulate_keystrokes("escape");
        assert!(shows(cx), "the page is not back");
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.field.read(cx).text(cx), "http://localhost:5173/");
            assert_eq!(p.shown.url, "http://localhost:5173/");
            assert!(p.field.focus_handle(cx).is_focused(window));
        });
        cx.simulate_keystrokes("escape");
        pane.update_in(cx, |p, window, cx| {
            assert!(!p.field.focus_handle(cx).is_focused(window));
            assert!(p.keys_to_page.get(), "the page gets the keys");
        });
    }

    /// Down and Up walk the rows, Enter opens the one that is picked, Delete takes a page out of
    /// the history, and a refused text says why in the first row's place.
    #[gpui::test]
    fn the_rows_are_walked_opened_and_forgotten(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        cx.update(|_, cx| {
            history::record("https://example.com/a", "First", cx);
            history::record("https://example.com/b", "Second", cx);
            history::record("https://example.com/b", "Second", cx);
        });
        let urls = |cx: &mut VisualTestContext| {
            pane.update(cx, |p, _| {
                let rows = p.rows.as_ref().expect("the rows");
                let urls: Vec<_> = rows.list.iter().map(|row| row.url.clone()).collect();
                (urls, rows.at)
            })
        };
        let field = pane.update(cx, |p, cx| p.field.focus_handle(cx));
        cx.update(|window, cx| window.focus(&field, cx));
        drawn_wide(&host, 900.0, cx);
        cx.simulate_input("exam");
        drawn_wide(&host, 900.0, cx);
        let (search, a, b) = (
            "https://duckduckgo.com/?q=exam".to_owned(),
            "https://example.com/a".to_owned(),
            "https://example.com/b".to_owned(),
        );
        assert_eq!(urls(cx), (vec![search.clone(), b.clone(), a.clone()], Some(0)));
        cx.simulate_keystrokes("down down down up");
        assert_eq!(urls(cx).1, Some(1));
        cx.simulate_keystrokes("delete");
        assert_eq!(urls(cx), (vec![search, a.clone()], Some(1)));
        pane.update(cx, |p, cx| assert_eq!(p.field.read(cx).text(cx), "exam", "the text stays"));
        cx.simulate_keystrokes("enter");
        pane.update(cx, |p, _| {
            assert!(p.rows.is_none());
            assert_eq!(p.asked.as_ref().map(|asked| asked.url.as_str()), Some(a.as_str()));
        });

        cx.update(|window, cx| window.focus(&field, cx));
        drawn_wide(&host, 900.0, cx);
        cx.simulate_input("javascript:x");
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-refusal").is_some());
        assert_eq!(urls(cx), (Vec::new(), None));
        cx.simulate_keystrokes("enter");
        pane.update(cx, |p, cx| {
            assert_eq!(p.asked.as_ref().map(|asked| asked.url.as_str()), Some(a.as_str()));
            assert_eq!(p.field.read(cx).text(cx), "javascript:x", "the refused text went");
        });
    }

    /// What a page would say: its address and title now.
    #[cfg(page)]
    fn page_at(url: &str, title: &str) -> Option<PageState> {
        Some(PageState {
            url: url.into(),
            title: title.into(),
            can_back: false,
            can_forward: false,
        })
    }

    /// The bar shows an address that failed; the leaf keeps its own until a load succeeds, which
    /// takes the error away. A typed one is known as typed.
    #[cfg(page)]
    #[gpui::test]
    fn a_failed_load_leaves_the_leaf_where_it_was(cx: &mut TestAppContext) {
        let local = "http://localhost:5173/";
        let (pane, cx) = pane_on(local, cx);
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            p.shown.url = local.into();
            assert!(p.navigate("example.com/x?token=1", window, cx));
            let site = "https://example.com/x?token=1";
            assert_eq!((p.url(), p.state.url.as_str()), (site, local));
            // What the load before says on its way out is nobody's error.
            p.on_page(PageEvent::Loaded(Err(LoadError::Reset)), window, cx);
            assert_eq!(p.shown.error, None);

            p.on_page(PageEvent::Loading(site.into()), window, cx);
            p.on_page(PageEvent::Loaded(Err(LoadError::Refused)), window, cx);
            let failed = p.shown.error.clone().expect("an error page");
            assert_eq!(
                (failed.url.as_str(), failed.typed.as_deref()),
                (site, Some("example.com/x?token=1"))
            );
            assert_eq!((p.bar_url(), p.state.url.as_str()), (site, local));
            assert!(!p.shows_page());

            // Again: the error stays until a page is there, and the leaf has no token.
            p.reload(window, cx);
            assert!(p.shown.error.is_some() && p.asked.is_some());
            p.on_page(PageEvent::Loading(site.into()), window, cx);
            p.fake = page_at(site, "Example");
            p.on_page(PageEvent::Commit, window, cx);
            assert_eq!((p.shown.error.as_ref(), p.asked.is_none()), (None, true));
            assert_eq!((p.state.url.as_str(), p.shows_page()), (site, true));
            assert_eq!(p.state.to_json()["url"], "https://example.com/x");

            // It is in the history, and takes its title when that comes late.
            p.on_page(PageEvent::Loaded(Ok(())), window, cx);
            p.fake = page_at(site, "Example, loaded");
            p.on_page(PageEvent::Changed, window, cx);
            let rows = history::start_rows(&[], cx);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].url, "https://example.com/x");
            assert_eq!(rows[0].title, "Example, loaded");
        });
    }

    /// A load that was stopped leaves the page that was there, or the error; a page that crashed
    /// is loaded again.
    #[cfg(page)]
    #[gpui::test]
    fn a_stopped_load_leaves_what_was_there(cx: &mut TestAppContext) {
        let local = "http://localhost:5173/";
        let (pane, cx) = pane_on(local, cx);
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            p.fake = page_at(local, "Shop");
            p.shown.url = local.into();
            let stop = |p: &mut BrowserPane, window: &mut Window, cx: &mut Context<BrowserPane>| {
                p.go("https://example.com/".into(), None, window, cx);
                p.on_page(PageEvent::Loading("https://example.com/".into()), window, cx);
                assert_eq!(p.bar_url(), "https://example.com/");
                p.on_page(PageEvent::Stopped, window, cx);
            };
            stop(p, window, cx);
            assert_eq!((p.bar_url(), p.shows_page()), (local, true));

            p.on_page(PageEvent::Loading(format!("{local}a")), window, cx);
            p.on_page(PageEvent::Loaded(Err(LoadError::Refused)), window, cx);
            stop(p, window, cx);
            let failed = p.shown.error.as_ref().expect("the error before");
            assert_eq!(failed.url, format!("{local}a"));
            // Its server is asked for, and its page loads as soon as it answers.
            assert_eq!(p.to_ask().1.len(), 2);
            p.heard(None, true, window, cx);
            assert_eq!(p.url(), format!("{local}a"));
            assert!(p.to_ask().1.is_empty(), "one load at a time");

            p.asked = None;
            p.on_page(PageEvent::Gone, window, cx);
            assert_eq!(p.shown.error.as_ref().unwrap().says().0, "The browser ended");
            assert!(p.shown.error.as_ref().unwrap().page_died());
        });
    }

    /// WebView2 calls a refused connection an unknown error: the pane looks itself, and waits for
    /// a dev server that is not there.
    #[cfg(page)]
    #[gpui::test]
    fn a_failure_without_a_reason_is_looked_into(cx: &mut TestAppContext) {
        let (pane, cx) = pane_on("http://localhost:5173/", cx);
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let local = format!("http://{}/", server.local_addr().expect("its address"));
        let fail = |url: &str, cx: &mut gpui::VisualTestContext| {
            pane.update_in(cx, |p, window, cx| {
                p.made = Made::Ready;
                p.on_page(PageEvent::Loading(url.into()), window, cx);
                p.on_page(PageEvent::Loaded(Err(LoadError::Other(0))), window, cx);
            });
            cx.run_until_parked();
            pane.read_with(cx, |p, _| p.shown.error.clone().expect("an error page"))
        };
        // Something is there and talks nonsense: loading it again and again helps nobody.
        let nonsense = fail(&local, cx);
        assert_eq!((nonsense.says().0, nonsense.waits()), ("Can't load this page", false));
        drop(server);
        assert!(fail(&local, cx).waits());
        let site = fail("https://example.com/", cx);
        assert_eq!(site.says(), ("Can't load this page", "example.com".into()));
    }
}
