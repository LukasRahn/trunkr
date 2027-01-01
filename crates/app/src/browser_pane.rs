//! A browser pane: a pane that shows a web page or a local HTML file instead of a terminal. This
//! is its state and its stage, where the page goes; what the stage shows besides one is `start`.
//! Its toolbar is `bar`, the strips under it `strips`, what a page asks `asks`, and the menu of a
//! right-click `page_menu`. A page's own window is `popup`, what it downloads `downloads`, and the
//! certificates the user went past are `trust`. What the pages of macOS and Linux share is `webkit`.
//!
//! On Windows the page is a native window UNDER the app's drawing (`page.rs`): it shows only where
//! the window paints nothing. So the stage paints its ground around the page and hands the page's
//! rectangle to the workspace ([`Holes`]), which paints its own ground around it too. What else
//! of the app lies over the pane (a menu, a dialog, the picker) draws over the page, which only
//! stops taking the mouse. On macOS it is a WKWebView OVER gpui's view (`page_mac.rs`), on Linux
//! under X11 a WebKitGTK window over gpui's (`page_linux.rs`), placed in the same rectangle, and
//! hides then, as under the address field's rows: so the menu of a right-click is the engine's own
//! there. Everywhere it hides while its tab is not shown.
//!
//! A pane has no page before it is shown, and one hidden long loses it to another
//! ([`BrowserPane::sleep`]): the workspace says when. Whose cookies and logins a page has, and how
//! they go, is `data`.
//!
//! Where there is no page (no flag, Wayland, no WebView2) the stage says why, and the pane never
//! becomes a terminal either.

// Where a build has no page, what takes in a page's word is there without one.
#![cfg_attr(not(page), allow(dead_code))]

mod asks;
mod bar;
#[cfg(windows)]
mod cdp;
mod compare;
mod data;
mod downloads;
pub(crate) mod export;
#[cfg(page)]
mod guard;
mod history;
pub(crate) mod look;
mod notes;
mod own;
#[cfg(windows)]
mod page;
#[cfg(target_os = "macos")]
#[path = "browser_pane/page_mac.rs"]
mod page;
#[cfg(all(target_os = "linux", page))]
#[path = "browser_pane/page_linux.rs"]
mod page;
mod page_bar;
#[cfg(page)]
mod page_menu;
mod pick;
mod popup;
mod says;
mod server;
#[cfg_attr(not(page), path = "browser_pane/no_shot.rs")]
pub(crate) mod shot;
mod start;
mod strips;
#[cfg(page)]
mod trust;
#[cfg(all(page, any(not(windows), test)))]
mod webkit;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Corners, CursorStyle, Div, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, Pixels,
    ScrollHandle, SharedString, Stateful, Subscription, Task, Window, canvas, container_query, div,
    fill, outline, point, prelude::*, px, relative, size,
};
use serde_json::Value;
use trunkr_chat::pages::Page;
use trunkr_core::browser_pane::{
    DEV_PORTS, Device, Engine, FEEDS, Go, LeafState, LivePage, LoadError, PageBox, Refusal, Store,
    Zone, address, allowed_url, around, error_text, file_input, file_page_parts, here_addresses,
    host_of, is_feed_url, is_here, may_trust, page_went_along, preview_viewport, scheme_guessed,
    search_url, shown_address,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::folder_move::Moves;
use trunkr_core::glide::Edges;
use trunkr_core::layout::{PaneId, Rect};
use trunkr_core::page_downloads::Downloads;
use trunkr_core::page_files::{FileServer, html_file};
use trunkr_core::page_forward::OnServer;
use trunkr_core::web_history::{Row, RowKind};
use trunkr_ui::text_input_actions::{Delete, Down, Up};
use trunkr_ui::{
    Button, MenuFamily, MenuItem, Pressed, ScrollArea, Size, TextField, TextFieldEvent,
    TextFieldOptions, TextInput, Tip, chrome, cut_text, hsla, info_tip, open_dropdown, pressable,
    tabbing_in, ui_font,
};

use crate::icons::{self, PaneMark, icon};
use crate::port_forward;

pub use bar::bind_keys;
pub use data::{Project, forget};
pub(crate) use own::{Back, Home, decoded, looks_own, own_file};
pub(crate) use pick::PickAgent;
pub(crate) use says::Words;

use asks::Asking;
use popup::Popup;
use start::{Failed, Remedy, Rows, Why};
use strips::Found;

#[cfg(page)]
use guard::{NO_RULES, PageEvent, PageState};
#[cfg(page)]
use page::{DEV_TOOLS, ERROR_IS_A_PAGE, LIES_UNDER, MAY_TRUST, picks};
#[cfg(not(page))]
const DEV_TOOLS: bool = false;
#[cfg(not(page))]
const ERROR_IS_A_PAGE: bool = false;
#[cfg(not(page))]
const LIES_UNDER: bool = false;
#[cfg(not(page))]
const MAY_TRUST: bool = false;
#[cfg(not(page))]
fn picks() -> bool {
    false
}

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
        trunkr_config::paths::download_dir(),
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

/// Those of `ports` a server answers on right now, asked on loopback in both families at once.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn listening_ports(ports: Vec<u16>) -> Vec<u16> {
    use trunkr_core::browser_pane::dev_url;
    let wait = Duration::from_millis(150);
    std::thread::scope(|s| {
        let ask = |port| s.spawn(move || answers(&here_addresses(&dev_url(port)), wait));
        let asked: Vec<_> = ports.iter().map(|&port| (port, ask(port))).collect();
        let up =
            asked.into_iter().filter_map(|(port, up)| up.join().unwrap_or(false).then_some(port));
        up.collect()
    })
}

/// The ports the terminals name ([`BrowserPane::ports_from`]).
type NamedPorts = Box<dyn Fn(&App) -> Vec<u16>>;

/// Whether something takes a connection at one of `places`, each given `wait`.
fn answers(places: &[std::net::SocketAddr], wait: Duration) -> bool {
    places.iter().any(|place| std::net::TcpStream::connect_timeout(place, wait).is_ok())
}

/// Where the pages showed in the last frame, in the window's pixels: the holes the window's
/// ground leaves. The workspace empties it as it draws; each shown page puts itself in.
pub type Holes = Rc<RefCell<Vec<Bounds<Pixels>>>>;

/// What a pane tells the workspace.
pub enum BrowserEvent {
    /// Its leaf's `browser` changed (a new address, preview size or rotation): store it.
    Save(Value),
    /// The page took the keyboard: this is the active pane now.
    Activate,
    /// The user wants this address, a link of the page, in a tab of its own: behind this one for
    /// `background`.
    #[cfg_attr(not(page), allow(dead_code))]
    OpenTab { url: String, background: bool },
    /// A download ended, or waits for the user, while nobody saw the pane.
    #[cfg_attr(not(page), allow(dead_code))]
    Downloaded { name: String, state: trunkr_core::page_downloads::State },
    /// What the pane was opened with is a file, and its download has begun: it has no page.
    #[cfg_attr(not(page), allow(dead_code))]
    OnlyDownload,
    /// The user wants a picked element in the prompt of agent pane `to`, its picture (PNG) too.
    /// [`BrowserPane::pick_is_added`] hears that it is there.
    Pick { to: PaneId, text: String, picture: Option<Vec<u8>> },
    /// The user wants everything gone that the pages in this store left there.
    Clear(Store),
    /// The user wants the way to this program of a server again, for the page at `url`.
    Connect { on: OnServer, url: String },
    /// The user clicked on an agent's `page`, and `words` go to its conversation. `None`: nobody knows
    /// which page that is. [`BrowserPane::words_are_there`] hears that they did.
    Words { page: Option<Box<Page>>, words: Words },
    /// The user wants to see the answer `page` is from. `keep`: something of theirs is on the page.
    ToAnswer { page: Box<Page>, keep: bool },
    /// The user is done with the page that has the whole tab.
    BackToChat { keep: bool },
    /// The user chose what to do with the page in this file.
    Way(std::path::PathBuf, crate::pane::PageWay),
}

/// Whether the pane has its page.
enum Made {
    /// Not yet, or not any more: it is made as the pane is shown ([`BrowserPane::wake`]).
    Asleep,
    /// Asked for, not there yet.
    Pending,
    Ready,
    /// None, and the reason in the ⓘ.
    Off(SharedString),
    /// Its browser ended: Reload makes a new page.
    Gone,
}

impl Made {
    /// Without a page to come: the pane takes no address and not the keyboard.
    fn without_page(&self) -> bool {
        matches!(self, Made::Off(_))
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

/// How often the pane reads a page that keeps changing its title or address: a script may do it
/// hundreds of times a second.
#[cfg(page)]
const READ_EVERY: Duration = Duration::from_millis(100);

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
    /// When a change of the page was read last, and the look that takes in those since.
    read_at: Option<Instant>,
    next_read: Option<Task<()>>,
    field: Entity<TextInput>,
    /// The text the app put into the field last: any other was typed.
    put: Option<String>,
    /// The rows while the field is in use.
    rows: Option<Rows>,
    rows_scroll: ScrollHandle,
    focus: FocusHandle,
    holes: Holes,
    /// Something of the app lies over the pane this frame; the workspace says so as it draws.
    pub covered: bool,
    /// Where cards of the app lie over the window, as of its last frame.
    pub over: Vec<Bounds<Pixels>>,
    /// Where its page lay in the last frame, shown or not, in the window's pixels.
    pub page_at: Rc<Cell<Bounds<Pixels>>>,
    /// While its card glides ([`BrowserPane::set_way`]).
    way: Rc<Way>,
    /// How many strips the last frame had under the bar.
    strips: usize,
    /// Its tab is not shown, or another pane fills it ([`BrowserPane::set_hidden`]).
    pub hidden: bool,
    /// Since when it is hidden, while it is.
    hidden_since: Instant,
    /// The project of its tab.
    project: Option<data::Project>,
    /// An agent in its tab was at work when the workspace last said ([`Self::set_agent_working`]).
    agent_worked: bool,
    /// The last agent in its tab finished: a feed stops until one works again, or a click.
    paused: bool,
    /// The user's own mute: this pane's, not saved.
    muted: bool,
    /// The ports a server answers on, while the start page or the rows show.
    listening: Vec<u16>,
    named_ports: Option<NamedPorts>,
    /// "Find on page" is open, its field, and how many matches there are.
    finding: bool,
    find: Entity<TextField>,
    found: Option<Found>,
    /// The element the user picks.
    pick: pick::Picker,
    /// The page of an agent's it shows.
    own: Option<Box<own::Own>>,
    /// What an agent may see of it.
    seen: look::Seen,
    /// What the page asks.
    asking: Asking,
    card_scroll: ScrollHandle,
    /// Its slot, from 1: a file's page has a profile of its own by it.
    slot: usize,
    /// What serves the folder of the HTML file it shows (#691); `None` on any other page.
    files: Option<FileServer>,
    /// The zone of the page before that: the web's, or a server's.
    zone: Zone,
    /// How often an agent's `open_url` reloaded it.
    #[cfg(test)]
    pub(crate) reloads: usize,
    /// Before its pages: as the pane goes this ends what they download, which needs them.
    #[cfg(page)]
    loads: Rc<guard::Loads>,
    #[cfg(page)]
    page: Option<Rc<page::Page>>,
    /// Counts its pages: what an earlier one still says is not heard.
    #[cfg(page)]
    page_count: usize,
    /// The window its page has opened, and how many there were.
    popup: Option<Popup>,
    #[cfg(page)]
    popups: usize,
    /// The window its page did not get.
    refused: popup::Refused,
    /// What its pages download, how they go on, and what is still to be heard of them.
    downloads: Downloads,
    #[cfg(page)]
    load_news: async_channel::Receiver<guard::LoadNews>,
    /// Asks how they go on, while one runs.
    #[cfg(page)]
    looking: Option<Task<()>>,
    /// The browser takes a while to start, and the stage says so.
    slow_start: bool,
    /// The page gets the keyboard as soon as it is drawn: the user went to it from the field.
    keys_to_page: Rc<Cell<bool>>,
    /// The origins of this computer and its network this pane has been on.
    #[cfg(page)]
    known: guard::Known,
    /// What a page would say, where a test has none, and what it was answered: a yes or a no.
    #[cfg(all(test, page))]
    fake: Option<PageState>,
    /// The store that page is in, where a test cares.
    #[cfg(all(test, page))]
    fake_store: Option<Store>,
    /// That page has the keyboard.
    #[cfg(all(test, page))]
    fake_keys: bool,
    #[cfg(test)]
    answered: Vec<(trunkr_core::page_asks::AskId, bool)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowserEvent> for BrowserPane {}

/// What a page at `url` is called while it says no title of its own.
pub fn place_of(url: &str) -> SharedString {
    if url.is_empty() {
        return "Browser".into();
    }
    own::called(url).unwrap_or_else(|| popup::name_of(url)).into()
}

impl BrowserPane {
    /// The pane of a leaf whose `browser` is `raw` (untrusted: from disk or another device), in
    /// the window's free `slot`. It sleeps until [`Self::wake`].
    pub fn new(
        raw: &Value,
        slot: usize,
        holes: Holes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = LeafState::parse(raw).unwrap_or(LeafState {
            url: String::new(),
            device: None,
            rotated: false,
            server: None,
        });
        let field = cx.new(|cx| {
            let mut field = TextInput::new(false, &state.url, cx);
            field.set_placeholder("Address or search".into(), cx);
            field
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
        let found = cx.subscribe_in(&find, window, |this, _, event, _, cx| match event {
            // Letters still being composed are nobody's text yet.
            TextFieldEvent::Changed if this.find.read(cx).is_composing(cx) => {}
            TextFieldEvent::Changed => this.find_again(cx),
            // Enter is the strip's.
            TextFieldEvent::Submit => {}
        });
        let pick = pick::Picker::new(cx);
        let noted = cx.subscribe(pick.note(), |this, _, event, cx| this.note_event(event, cx));
        // The pane's own keys are its page's: they come back with the window, and once a menu or a
        // dialog over it is gone. They leave it with the pane's: a press on the app never reaches
        // the page, which would keep them, and one that moves no focus lets it.
        let focus = cx.focus_handle();
        let own = cx.on_focus(&focus, window, |this, window, cx| this.keys_to_page(window, cx));
        let gone = cx.on_blur(&focus, window, |this, window, _| {
            if window.is_window_active() {
                this.release_keys();
            }
        });
        // What a yes answers was not seen while another window was in front.
        let front = cx.observe_window_activation(window, |this, _, _| this.asking.came_back());
        // Every two seconds: which dev servers are up, for the start page and the rows, and whether
        // a server of this computer that refused the page answers now.
        #[cfg(not(test))]
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok((ports, places)) = this.read_with(cx, |p, cx| p.to_ask(cx)) else { break };
                let ask = async move {
                    let up = ports.map(listening_ports);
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
        #[cfg(page)]
        let (loads, load_news) = guard::Loads::new();
        let asked = (!state.url.is_empty()).then(|| Asked {
            url: state.url.clone(),
            typed: None,
            begun: false,
        });
        #[cfg_attr(not(page), allow(unused_mut))]
        let mut this = BrowserPane {
            put: Some(state.url.clone()),
            state,
            shown: Shown::default(),
            made: Made::Asleep,
            asked,
            under_way: None,
            finding_out: None,
            settled: false,
            recorded: None,
            read_at: None,
            next_read: None,
            field,
            rows: None,
            rows_scroll: ScrollHandle::new(),
            focus,
            holes,
            covered: false,
            over: Vec::new(),
            page_at: Rc::default(),
            way: Rc::default(),
            strips: 0,
            hidden: false,
            hidden_since: Instant::now(),
            project: None,
            agent_worked: false,
            paused: false,
            muted: false,
            listening: Vec::new(),
            named_ports: None,
            finding: false,
            find,
            found: None,
            pick,
            own: None,
            seen: look::Seen::default(),
            asking: Asking::new(cx),
            card_scroll: ScrollHandle::new(),
            slot,
            files: None,
            zone: Zone::Web,
            #[cfg(test)]
            reloads: 0,
            #[cfg(page)]
            page: None,
            #[cfg(page)]
            page_count: 0,
            popup: None,
            #[cfg(page)]
            popups: 0,
            refused: Default::default(),
            downloads: Downloads::default(),
            #[cfg(page)]
            loads,
            #[cfg(page)]
            load_news,
            #[cfg(page)]
            looking: None,
            slow_start: false,
            keys_to_page: Rc::default(),
            #[cfg(page)]
            known: Default::default(),
            #[cfg(all(test, page))]
            fake: None,
            #[cfg(all(test, page))]
            fake_store: None,
            #[cfg(all(test, page))]
            fake_keys: false,
            #[cfg(test)]
            answered: Vec::new(),
            _subscriptions: vec![submit, found, noted, focused, blurred, own, gone, front],
        };
        // The window moved: the page's own popups follow it.
        #[cfg(page)]
        this._subscriptions.push(cx.observe_window_bounds(window, |this, _, _| {
            this.each_page(|page| page.moved());
        }));
        #[cfg(page)]
        this.listen_to_loads(window, cx);
        this.note_own(window, cx);
        this._subscriptions.push(cx.on_release(|this, cx| this.leave_own(cx)));
        this
    }

    /// Whether its page waits for the pane to be shown.
    pub fn sleeps(&self) -> bool {
        matches!(self.made, Made::Asleep)
    }

    /// Makes the page of a pane that sleeps, which loads what is asked for.
    pub fn wake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sleeps() {
            return;
        }
        if let Some(url) = self.asked.as_ref().map(|asked| asked.url.clone()) {
            self.keep_server(&url, cx);
        }
        self.made = match () {
            // Where no page can be, `open` says why (#487).
            _ if !cfg!(page) => self.open(window, cx),
            // A test's pages need neither X11 nor a sandbox.
            #[cfg(all(test, page))]
            _ if cx.has_global::<look::TestEngine>() => self.open(window, cx),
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
            _ => self.open(window, cx),
        };
        if self.made.without_page() {
            self.asked = None;
        }
        cx.notify();
    }

    /// Closes the page of a pane nobody looks at. The pane keeps its title and its address, and
    /// loads that once it is shown again ([`Self::wake`]): the leaf's own, as after a start.
    pub fn sleep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title();
        let failed = self.shown.error.take().map(|failed| (failed.url, failed.typed));
        let asked = self.asked.take().map(|asked| (asked.url, asked.typed)).or(failed);
        let (url, typed) = asked.unwrap_or_else(|| (self.state.url.clone(), None));
        self.asked = (!url.is_empty()).then_some(Asked { url, typed, begun: false });
        self.drop_page(window, cx);
        self.shown.title = title.map(String::from).unwrap_or_default();
        self.put_address(window, cx);
    }

    /// Its page goes. A new one loads what is asked for, as soon as the pane is drawn.
    fn drop_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(window, cx);
        self.no_to_all(cx);
        self.drop_pick();
        self.set_found(None, cx);
        self.files = None;
        self.shown = Shown::default();
        self.under_way = None;
        self.finding_out = None;
        self.settled = false;
        self.own.iter_mut().for_each(|own| own.used = false);
        self.seen.page_came();
        #[cfg(page)]
        {
            self.loads.outlive(self.page.take());
            // What the old one still says is not heard.
            self.page_count += 1;
        }
        #[cfg(all(test, page))]
        {
            self.fake = None;
            self.fake_store = None;
        }
        self.made = Made::Asleep;
        cx.notify();
    }

    #[cfg(not(page))]
    fn open(&mut self, _: &mut Window, _: &mut Context<Self>) -> Made {
        Made::Off(if cfg!(target_os = "linux") {
            "This build has no browser panes.".into()
        } else {
            "Browser panes run on Windows, macOS and Linux (X11) only.".into()
        })
    }

    /// Makes the page for the address asked for, in its store under the data folder, and takes in
    /// what it reports.
    #[cfg(page)]
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Made {
        if self.asked.as_ref().is_some_and(|asked| self.is_away(&asked.url, cx)) {
            self.not_there(Why::Away, window, cx);
            return Made::Gone;
        }
        let store = self.store_for(self.asked.as_ref().map_or("", |asked| &asked.url));
        #[cfg(test)]
        if cx.has_global::<look::TestEngine>() {
            return self.open_in_test(store, cx);
        }
        let Some(folder) = crate::config::data_dir(cx).map(|d| d.join(FOLDER)) else {
            return Made::Off("This run has no data folder.".into());
        };
        let Some(parent) = page_parent(window) else {
            return Made::Off(NO_PARENT.into());
        };
        static OLDER: std::sync::Once = std::sync::Once::new();
        OLDER.call_once(|| {
            page::forget_claude(&folder);
        });
        let (tx, rx) = async_channel::unbounded();
        let (known, loads) = (self.known.clone(), &self.loads);
        let chords = cx.try_global::<bar::PageKeys>().map(|keys| keys.chords.clone());
        let chords = chords.unwrap_or_default();
        #[cfg(target_os = "linux")]
        let made = page::Page::open(parent, &folder, store, known, loads, chords, tx, cx);
        #[cfg(not(target_os = "linux"))]
        let made = page::Page::open(parent, &folder, store, known, loads, chords, tx);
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
            while let Some(events) = guard::next_of(&rx, moment(cx)).await {
                let there = this.update_in(cx, |this, window, cx| {
                    events.into_iter().all(|event| {
                        let there = this.page_count == this_one;
                        if there {
                            this.on_page(event, window, cx);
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
        if matches!(
            event,
            PageEvent::Ready
                | PageEvent::Failed(_)
                | PageEvent::Loading(_)
                | PageEvent::Commit
                | PageEvent::Loaded(_)
                | PageEvent::Stopped
                | PageEvent::WasFile
                | PageEvent::Leave(_)
                | PageEvent::Gone
        ) {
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
            PageEvent::Changed => return self.page_changed(window, cx),
            PageEvent::Loading(url) => {
                // Whoever asked is on its way out; a pop-up's page stays.
                if self.popup.is_none() {
                    self.no_to_all(cx);
                }
                self.shown.loading = true;
                self.settled = false;
                self.under_way = self.address_of(&url);
                if let Some(asked) = &mut self.asked {
                    asked.begun = true;
                }
            }
            PageEvent::Commit => {
                if self.popup.is_none() {
                    self.new_page_asks();
                }
                self.pick_lost_page();
                self.seen.page_came();
                self.set_found(None, cx);
                self.page_there(window, cx);
            }
            PageEvent::Loaded(Ok(())) => {
                self.shown.loading = false;
                // A move inside the page ends without another one.
                self.page_there(window, cx);
                self.remember(cx);
                self.find_again(cx);
                self.own_is_there(window, cx);
            }
            PageEvent::Loaded(Err(LoadError::Other(0))) => self.find_out(window, cx),
            PageEvent::Loaded(Err(why)) => self.failed(Why::Load(why), window, cx),
            PageEvent::Stopped | PageEvent::WasFile => {
                // The error was the file's, had it come before this was known.
                if matches!(event, PageEvent::WasFile) {
                    self.shown.error = None;
                }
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
            PageEvent::NewTab { url, background } => self.page_opens(&url, background, cx),
            PageEvent::InTab(url) => self.open_in_tab(&url, false, cx),
            PageEvent::Outside(url) => crate::pane::open_link(&url, cx),
            PageEvent::Popup(page, events) => self.open_popup(Some(*page), events, window, cx),
            PageEvent::PopupBlocked(url) => self.popup_blocked(&url),
            // The pane is the user's to close.
            PageEvent::Closed => {}
            // Behind a pop-up it is not there to be answered.
            PageEvent::Ask(id, ..) if self.popup.is_some() => {
                self.tell(vec![id], trunkr_core::page_asks::Answer::No);
            }
            PageEvent::Ask(id, ask, by_user) => self.on_ask(id, ask, by_user, window, cx),
            PageEvent::Found { at, of } => self.set_found(Some(Found { at, of }), cx),
            PageEvent::Finds => self.set_found(None, cx),
            PageEvent::Key(stroke, held) => self.key_from_page(&stroke, held, window, cx),
            PageEvent::Menu(menu) => self.open_page_menu(menu, window, cx),
            PageEvent::Focus(true) => cx.emit(BrowserEvent::Activate),
            PageEvent::Focus(false) => {}
            // Nothing calls into the dead page again; Reload makes a new one.
            PageEvent::Gone => {
                self.lose_downloads(cx);
                self.close_popup(window, cx);
                self.seen.page_came();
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
        // A pane starts with its address in use: its first page takes over, unless somebody types.
        let field = self.field.read(cx).is_focused(window);
        if field && self.shown.url.is_empty() && self.rows.is_none() && self.untouched(cx) {
            window.focus(&self.focus, cx);
        }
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
        if self.popup.is_none() {
            self.no_to_all(cx);
        }
        let (asked, typed) = self.asked.take().map(|a| (a.url, a.typed)).unzip();
        let url = self.under_way.take().or(asked).unwrap_or_else(|| self.page_url().to_owned());
        let refused = why == Why::Load(LoadError::Refused);
        let why = if refused && self.is_away(&url, cx) { Why::Away } else { why };
        self.shown.loading = false;
        self.shown.title.clear();
        self.shown.error = Some(Failed { why, url, typed: typed.flatten() });
        self.settled = false;
        self.keys_to_page.set(false);
        self.put_address(window, cx);
        self.next_is_drawn(cx);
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

    /// The page's title or address changed: the pane follows at once, and one that keeps changing
    /// every [`READ_EVERY`].
    #[cfg(page)]
    fn page_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.next_read.is_some() {
            return;
        }
        let now = cx.background_executor().now();
        let wait = self.read_at.map_or(Duration::ZERO, |at| READ_EVERY.saturating_sub(now - at));
        if wait.is_zero() {
            self.read_at = Some(now);
            self.read_page(window, cx);
            return cx.notify();
        }
        self.next_read = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |p, window, cx| {
                p.next_read = None;
                p.page_changed(window, cx);
            });
        }));
    }

    /// Takes over the page's history, and its address and title once they are what it shows.
    fn read_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(page)]
        {
            let Some(read) = self.page_state() else { return };
            self.shown.can_back = read.can_back;
            self.shown.can_forward = read.can_forward;
            // A page an agent wrote can name itself as it likes: it is the file that was loaded,
            // and so is where what the user clicks on it goes.
            let named = match self.own {
                Some(_) => Some(read.committed.as_str()),
                None => read.own_url(),
            };
            let own = named.filter(|_| self.settled);
            let Some(url) = own.and_then(|url| self.address_of(url)) else { return };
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
        // Nor is one whose address goes with its pane.
        if self.server_of(&url).is_some_and(|on| !port_forward::page::is_saved(on, cx)) {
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
        *held != self.store_for(url) || self.files.is_some()
    }

    /// The page is on `url` now, and so is the leaf. A page moves by itself too, and then two do
    /// not take the leaf along: a feed, whose address changes with every video, so that the config
    /// is not written per swipe nor the tab reopened on an old video (#310); and an HTML file
    /// (#691), whose folder is the opened file's, which a page of a subfolder is not.
    pub(crate) fn page_went(&mut self, url: String, cx: &mut Context<Self>) {
        self.seen.went(&url);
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
    pub fn bar_url(&self) -> &str {
        self.ahead().unwrap_or(self.page_url())
    }

    /// Puts the pane's address into the field, unless the user is typing there.
    fn put_address(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.note_own(window, cx);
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
        let other = self.field.read(cx).text() != url;
        if other {
            self.field.update(cx, |f, cx| f.set_text(&url, cx));
        }
        self.put = Some(url);
        other
    }

    /// The field has what the app put there.
    fn untouched(&self, cx: &App) -> bool {
        self.put.as_deref() == Some(self.field.read(cx).text().as_ref())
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
        let text = self.field.read(cx).text();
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
        if self.field.read(cx).is_composing() {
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
        if self.field.read(cx).is_composing() {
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
                let text = self.field.read(cx).text();
                if self.navigate(&text, window, cx) {
                    self.leave_field(window, cx);
                }
            }
        }
    }

    /// Goes where `row` leads.
    fn open_row(&mut self, row: &Row, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(row.kind, RowKind::Enter(_)) {
            let text = self.field.read(cx).text();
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
        if self.field.read(cx).is_composing() {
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

    /// Where it hears which ports of this computer the terminals name.
    pub fn ports_from(&mut self, ports: impl Fn(&App) -> Vec<u16> + 'static) {
        self.named_ports = Some(Box::new(ports));
    }

    /// What to ask this computer now: the ports a dev server may listen on, those a terminal names
    /// first, and where a page waits for its server.
    #[cfg_attr(test, allow(dead_code))]
    fn to_ask(&self, cx: &App) -> (Option<Vec<u16>>, Vec<std::net::SocketAddr>) {
        if self.hidden {
            return (None, Vec::new());
        }
        let shown = self.rows.is_some() || (self.ready() && self.is_empty());
        let servers = shown.then(|| {
            let mut ports = self.named_ports.as_ref().map(|named| named(cx)).unwrap_or_default();
            let usual = DEV_PORTS.iter().map(|&(port, _)| port);
            ports.extend(usual.filter(|port| !ports.contains(port)).collect::<Vec<_>>());
            ports
        });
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
        if !self.hidden {
            self.come_back(window, cx);
        }
    }

    /// Loads the address asked for in the page: an HTML file through the server for its folder
    /// (#691), this pane's or a new one; one that is gone says so instead.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.asked.as_ref().map(|asked| asked.url.clone()) else { return };
        self.note_own(window, cx);
        if self.dress_first(window, cx) {
            return;
        }
        if self.is_away(&url, cx) {
            return self.not_there(Why::Away, window, cx);
        }
        self.zone = self.web_zone(&url, cx);
        let served = match file_input(&url) {
            None => {
                self.files = None;
                Ok((url, self.zone))
            }
            Some(path) => path.and_then(|path| self.serve(&path)),
        };
        match served {
            Ok((_page, _zone)) => {
                #[cfg(test)]
                if let Some(own) = &self.own {
                    own.fake.asked.borrow_mut().push(("load", own.file.clone().into()));
                }
                #[cfg(page)]
                self.with_page(|p| match self.own {
                    Some(_) => p.navigate_own(&_page, _zone),
                    None => p.navigate(&_page, _zone),
                });
            }
            Err(refusal) => {
                let gone = refusal == Refusal::NoFile;
                let why = if gone { Why::Load(LoadError::FileGone) } else { Why::File(refusal) };
                self.not_there(why, window, cx);
            }
        }
    }

    /// The address asked for is not even tried.
    fn not_there(&mut self, why: Why, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(asked) = &mut self.asked {
            asked.begun = true;
        }
        self.failed(why, window, cx);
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

    /// The user's click elsewhere in the app leads to `url`: there, or once more.
    pub(crate) fn come_to(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.is_on(url) {
            true => self.reload(window, cx),
            false => self.go(url.to_owned(), None, window, cx),
        }
    }

    /// The page is to show `url`: one that does stays as the user left it.
    pub(crate) fn be_on(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_on(url) || self.shown.error.is_some() {
            self.come_to(url, window, cx);
        }
    }

    /// The address of a page that is there and goes nowhere else just now.
    pub(crate) fn rests_at(&self) -> Option<&str> {
        let rests = self.asked.is_none() && !self.shown.loading && !self.shown.url.is_empty();
        rests.then_some(self.shown.url.as_str())
    }

    /// It shows that its page did not come, and waits for no other.
    pub(crate) fn has_failed(&self) -> bool {
        self.shown.error.is_some() && self.asked.is_none()
    }

    /// The load asked for finds no server.
    #[cfg(test)]
    pub(crate) fn refuse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.under_way = self.asked.take().map(|asked| asked.url);
        self.failed(Why::Load(LoadError::Refused), window, cx);
    }

    /// Whether the page is on exactly `url`, or on its way there.
    pub(crate) fn is_on(&self, url: &str) -> bool {
        self.bar_url() == url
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

    /// Whether Back does something.
    fn can_go_back(&self) -> bool {
        self.shown.can_back || self.page_under_error()
    }

    /// The page before a failed load is still there, under the error.
    fn page_under_error(&self) -> bool {
        let Some(failed) = &self.shown.error else { return false };
        // A certificate stops a load before any engine has a page for it.
        let stays = !ERROR_IS_A_PAGE || matches!(failed.why, Why::Load(LoadError::Certificate(_)));
        stays && !self.shown.url.is_empty() && !failed.page_died()
    }

    fn go_forward(&mut self, _: &mut Context<Self>) {
        #[cfg(page)]
        self.with_page(|p| p.forward());
    }

    #[cfg_attr(not(page), allow(clippy::needless_return))]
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

    /// Reload past what is kept of the page; nothing is of an address that failed.
    #[cfg_attr(not(page), allow(clippy::needless_return))]
    fn hard_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let other_ways = self.is_away(self.page_url(), cx) || self.has_old_zone(cx);
        if self.front_shown().error.is_some() || other_ways {
            return self.reload_front(window, cx);
        }
        #[cfg(page)]
        if let Some(page) = self.front_page().filter(|_| !self.shown.url.is_empty()) {
            page.hard_reload();
        }
    }

    /// The user goes past the certificate of the address that failed.
    fn trust_and_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(page)]
        if let Some(page) = self.front_page() {
            page.trust_host();
        }
        self.reload_front(window, cx);
    }

    /// The page in front again.
    fn reload_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.popup.is_some() {
            true => self.reload_popup(),
            false => self.reload(window, cx),
        }
    }

    /// Reload by its button or key: nothing happens where there is nothing to load.
    fn reload_by_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_some() {
            self.reload_popup();
        } else if (self.ready() && !self.is_empty()) || matches!(self.made, Made::Gone) {
            self.reload(window, cx);
        }
    }

    /// The pane has the keys, so its page gets them, as soon as it shows.
    fn keys_to_page(&self, window: &Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window) && !self.page_has_keys() {
            self.keys_to_page.set(true);
            cx.notify();
        }
    }

    /// Whether the keyboard is at something over the page that is no field.
    fn is_at_a_button(&self, window: &Window, cx: &App) -> bool {
        let others = [
            self.focus.clone(),
            self.field.focus_handle(cx),
            self.find.focus_handle(cx),
            self.pick.note().focus_handle(cx),
        ];
        let own = self.own.as_ref();
        let note = own.and_then(|own| own.notes.field()).map(|field| field.focus_handle(cx));
        let compare = own.and_then(|own| own.compare.as_ref()).map(|c| c.focus().clone());
        let mut others = others.into_iter().chain(note).chain(compare);
        self.focus.contains_focused(window, cx) && !others.any(|f| f.is_focused(window))
    }

    /// Its card glides: how far each of its edges still has to go; `None`: it is where it belongs.
    /// The page is not moved along: it is put once where it is to be, or left where it is until the
    /// end if that is all within it, and the card shows what of it lies in there.
    pub fn set_way(&self, way: Option<[f32; 4]>) {
        self.way.left.set(way);
        if way.is_none() {
            self.way.stage.set(None);
        }
    }

    /// Its card is where it belongs from this frame on.
    pub fn arrive(&self) {
        self.way.left.set(self.way.left.get().map(|_| [0.0; 4]));
    }

    /// Whether something of the app lies over the whole pane, and where cards lie over the window:
    /// their parts of a page are theirs, or the page hides where it would lie over them. The
    /// page's keys come back once it is free again.
    pub fn set_covered(
        &mut self,
        covered: bool,
        over: Vec<Bounds<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.over = over;
        if std::mem::replace(&mut self.covered, covered) && !covered {
            self.keys_to_page(window, cx);
        }
    }

    fn dev_tools(&self) {
        #[cfg(page)]
        if let Some(page) = self.front_page() {
            page.dev_tools();
        }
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

    /// Goes to `url`, which the user typed (`typed`) or picked: a pop-up ends with that.
    fn go(
        &mut self,
        url: String,
        typed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = self.find_server(&url, cx);
        let fresh = moved || self.store().is_some_and(|held| self.needs_new_page(held, &url));
        self.seen.users_own();
        self.close_popup(window, cx);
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
        // Another address is an answer too.
        if self.popup.is_none() {
            self.no_to_all(cx);
        }
        let fresh = self.keep_server(&url, cx) || fresh;
        self.asked = Some(Asked { url, typed, begun: false });
        if fresh || matches!(self.made, Made::Gone) {
            self.drop_page(window, cx);
        } else if self.ready() {
            self.load(window, cx);
        }
        self.put_address(window, cx);
        // From a local page to a feed in the same page: a stopped pane's feed is silent.
        self.sound();
        cx.notify();
    }

    /// The folders have the names `moves` gives them: a page of a file in one of them is opened anew,
    /// where the file is now.
    pub(crate) fn move_folders(
        &mut self,
        moves: &Moves,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = |url: &str| page_went_along(url, &|path| moves.now(path));
        let shown = now(self.bar_url());
        if let Some(url) = now(&self.state.url) {
            self.state.url = url;
        }
        let Some(url) = shown else { return };
        if self.sleeps() {
            self.asked = Some(Asked { url, typed: None, begun: false });
            self.put_address(window, cx);
            return cx.notify();
        }
        // Its server is for the old folder, and so is all that Back leads to.
        self.ask(url, None, true, window, cx);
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
        #[cfg_attr(not(page), allow(clippy::single_match))]
        match again.filter(|(url, _)| !url.is_empty()) {
            Some((url, typed)) => self.ask(url, typed, false, window, cx),
            None if self.is_away(self.page_url(), cx) => self.failed(Why::Away, window, cx),
            None if self.has_old_zone(cx) => {
                self.ask(self.page_url().to_owned(), None, false, window, cx)
            }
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

    /// What takes the keys when the pane becomes the active one: its page, or the address bar
    /// while it has none. `None` for a pane that will have no page: it takes no address, and the
    /// workspace keeps the keys.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        if self.made.without_page() {
            None
        } else if self.page_has_keys() || self.shows_a_page() || self.own.is_some() {
            Some(self.focus.clone())
        } else {
            Some(self.field.focus_handle(cx))
        }
    }

    /// Whether the keyboard is in it: in its page or in its bar.
    pub fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.page_has_keys()
            || self.focus.contains_focused(window, cx)
            || self.field.focus_handle(cx).is_focused(window)
    }

    /// Its tab is shown or not this frame; a hidden one's page goes, and with it its sound: a
    /// video plays on behind a tab you can't see (#310).
    pub fn set_hidden(&mut self, hidden: bool) {
        if hidden != self.hidden {
            self.hidden = hidden;
            self.hidden_since = Instant::now();
            self.asking.came_back();
            self.sound();
        }
        if hidden {
            self.drop_pick();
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
        self.each_page(|p| p.mute(self.hidden || self.muted || self.feed_paused()));
    }

    pub(crate) fn page_has_keys(&self) -> bool {
        #[cfg(all(test, page))]
        if self.fake_keys {
            return true;
        }
        #[cfg(page)]
        let has = {
            let popup = self.popup.as_ref().and_then(|popup| popup.page.as_ref());
            self.page.iter().chain(popup).any(|page| page.focused())
        };
        #[cfg(not(page))]
        let has = false;
        has
    }

    /// The keyboard back to the window, if the page has it.
    pub fn release_keys(&self) {
        #[cfg(page)]
        self.each_page(|p| p.release_keys());
    }

    /// Whether this pane has a page (made or being made).
    pub fn has_page(&self) -> bool {
        #[cfg(all(test, page))]
        if self.fake.is_some() {
            return true;
        }
        #[cfg(page)]
        if self.page.is_some() {
            return true;
        }
        false
    }

    /// Its page as pane `pane`'s, for who sleeps next. `wanted`: an agent's call waits for it.
    pub fn live(&self, pane: PaneId, wanted: bool) -> Option<LivePage> {
        let hidden = self.hidden.then_some(self.hidden_since);
        // What it plays is asked for only where that keeps it.
        let busy = || {
            let asks = self.popup.is_some() || self.asking.front().is_some();
            let used = self.own.as_ref().is_some_and(|own| own.used);
            asks || used || self.downloads.running() > 0 || self.seen.is_looked_at() || self.plays()
        };
        let busy = hidden.is_some() && (wanted || busy());
        self.has_page().then_some(LivePage { pane, hidden, busy })
    }

    /// The page plays a sound, muted or not.
    fn plays(&self) -> bool {
        #[cfg(page)]
        if let Some(page) = &self.page {
            return page.plays();
        }
        false
    }

    fn hide(&self) {
        #[cfg(page)]
        self.each_page(|p| p.place(None, false, &[]));
    }

    #[cfg(test)]
    pub fn set_title_for_test(&mut self, title: &str) {
        self.shown.title = title.into();
    }

    /// Its page is on its way, and never comes.
    #[cfg(test)]
    pub fn loads_for_test(&mut self, cx: &mut Context<Self>) {
        self.made = Made::Pending;
        cx.notify();
    }

    /// The page's title, if it has one.
    pub fn title(&self) -> Option<SharedString> {
        if let Some(own) = &self.own {
            return Some(own.name().into());
        }
        match self.shown.title.trim() {
            "" => None,
            // A file's page without a title (#691): WebView2 names it by its server's address.
            title if self.files.is_some() && served_by_address(title) => None,
            title => Some(title.to_owned().into()),
        }
    }

    /// The one line the stage shows where there will be no page, and its ⓘ.
    fn note(&self) -> Option<(&'static str, SharedString)> {
        match &self.made {
            Made::Off(why) => Some(("Browser unavailable", why.clone())),
            _ => None,
        }
    }

    /// The stage: its ground around the page, the page placed in it, and what shows instead of one.
    fn render_stage(
        &mut self,
        width: f32,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let card = self.render_card(window, cx);
        // On top of the page: it gets none of the mouse meant for that.
        let under = self.covered || card.is_some() || self.rows.is_some() || self.compares();
        // While the page that loads asks for a log-in, the engine has a blank one in the old one's
        // place.
        let comes = self.popup.as_ref().map_or(&self.under_way, |popup| &popup.under_way);
        let login = matches!(self.asking.front(), Some(trunkr_core::page_asks::Ask::Login { .. }))
            && comes.is_some();
        let show = self.shows_page() && !login && (LIES_UNDER || !under);
        let device = self.state.device.unwrap_or(Device::Fit);
        let rotated = self.state.rotated;
        let (holes, page_at, way) = (self.holes.clone(), self.page_at.clone(), self.way.clone());
        let (ground, line) = (hsla(t.bg), hsla(t.border_soft()));
        let radius = trunkr_ui::inner_rpx(tokens::RADIUS_MD);
        let (round, frame) = (trunkr_ui::rpx(tokens::RADIUS_MD), trunkr_ui::line());
        #[cfg(page)]
        let (page, behind) = (self.front_page().cloned(), self.page_behind().cloned());
        #[cfg(page)]
        let (keys, focus) = (self.keys_to_page.clone(), self.focus.clone());
        let user_zoom = self.zoom(cx) * self.own_scale();
        let over = self.over.clone();
        let rows = self.render_rows(width, t, cx);
        self.draw_versions(window, cx);
        // Of an agent's page: the version before while it fades, two of them compared, and a note.
        let own =
            [self.render_before(cx), self.render_compare(t, cx), self.render_note_card(t, cx)];
        let note_at = self.note_card_at();
        let seat = self.own.as_ref().map(|own| own.seat.clone());
        let error = self.render_error(t, cx);
        let waits = match self.made {
            Made::Pending if self.slow_start => Some("Starting the browser\u{2026}"),
            // A pane that shows is woken, but for this.
            Made::Asleep => Some("Clearing browsing data\u{2026}"),
            _ => None,
        };
        let waits = waits.filter(|_| self.rows.is_none()).map(|text| (text, None));
        let note = self.note().map(|(text, tip)| (text, Some(tip))).or(waits);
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
        let stopped = self.ready() && self.popup.is_none() && self.feed_paused();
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
                let stage = way.stage(bounds);
                let w = f32::from(stage.size.width) as f64;
                let h = f32::from(stage.size.height) as f64;
                let (b, zoom) = preview_viewport(w, h, device, rotated);
                let page = page_bounds(stage, b);
                page_at.set(page);
                if let Some(seat) = &seat {
                    seat.set(own::Seat {
                        page: page.origin - bounds.origin,
                        wide: page.size.width,
                        high: page.size.height,
                        room: bounds.size,
                        zoom: zoom * user_zoom,
                    });
                }
                let over = over.into_iter().filter(|card| card.intersects(&page));
                let over: Vec<_> = over.map(|card| under_card(card, page)).collect();
                let show = show && (LIES_UNDER || over.is_empty());
                let page_box = page;
                let page = (show && b.width > 0 && b.height > 0).then_some(page);
                // What of it shows: all, but while its card is on its way to it.
                let hole = page.map(|page| page.intersect(&bounds)).filter(|h| !h.is_empty());
                if let Some(hole) = hole {
                    holes.borrow_mut().push(hole);
                }
                let note = note_at.map(|at| under_card(at + bounds.origin, page_box));
                (page_box, page, hole, zoom, over, note)
            },
            move |bounds, (page_box, shown, hole, zoom, over, note), window, cx| {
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
                // Nor does it show between two cards.
                for card in over.iter().filter_map(|card| Some(card.intersect(&hole?))) {
                    window.paint_quad(fill(card, ground));
                }
                if device != Device::Fit {
                    window.paint_quad(outline(page_box, line, gpui::BorderStyle::Solid));
                }
                // The page is a rectangle, and lies under the window: past the card's round lower
                // corners the ground goes on over it.
                let past = hole.filter(|_| LIES_UNDER).map(|hole| {
                    let card = bounds.dilate(frame);
                    past_corners(hole, card, round).map(|corner| (corner, card))
                });
                for (corner, card) in past.into_iter().flatten().filter(|(c, _)| !c.is_empty()) {
                    let Some(colour) = crate::ground::colour_at(corner.center(), window, cx) else {
                        continue;
                    };
                    // The pane's own colour first, as far as under the frame's line: two soft edges
                    // over each other, or one towards nothing, would be dark over the page.
                    let under = (ground, frame + px(1.0));
                    crate::ground::inside(corner, window, |window| {
                        for (colour, more) in [under, (hsla(colour), px(0.0))] {
                            let around = outline(card.dilate(round), colour, Default::default());
                            let around = around.border_widths(round + more);
                            let around = around.background(colour.opacity(0.0));
                            window.paint_quad(around.corner_radii(round * 2.0));
                        }
                    });
                }
                #[cfg(page)]
                if let Some(page) = &behind {
                    page.place(None, false, &[]);
                }
                #[cfg(page)]
                if let Some(page) = &page {
                    let scale = window.scale_factor();
                    let over = over.iter().chain(&note);
                    let over: Vec<_> = over.map(|card| physical(*card, scale)).collect();
                    let at = shown.map(|page| (physical(page, scale), zoom * user_zoom));
                    page.place(at, under, &over);
                    // The user went on from the field to another part of the app: not to the page.
                    // Nor beneath something: it takes them once that is gone.
                    let shows = shown.is_some() && !under;
                    let asked = shows && window.is_window_active() && keys.take();
                    if asked && focus.is_focused(window) {
                        // X11 never says that a key is held: the one that closed the pane before
                        // this one may still be.
                        #[cfg(target_os = "linux")]
                        page.knows_keys(trunkr_ui::known_keys(cx));
                        page.take_keys();
                    }
                }
                let _ = (zoom, user_zoom, under, shown, note, cx);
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
            .children(own.into_iter().flatten())
            .children(note)
            .children(paused)
            .children(error)
            .children(card)
            .children(rows)
    }

    /// Whether a page is there: no start page, and no error in its place.
    fn shows_a_page(&self) -> bool {
        let there = self.popup.is_some() || !self.shown.url.is_empty();
        self.ready() && there && self.front_shown().error.is_none()
    }

    /// Whether its page shows: nothing of the pane's own is in its place.
    fn shows_page(&self) -> bool {
        let rows = self.rows.is_some() && !LIES_UNDER;
        let paused = self.popup.is_none() && self.feed_paused();
        self.shows_a_page() && !rows && !self.hidden && !paused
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
        self.wear(cx);
        let this = cx.entity();
        // The strips under the bar go by how much room they leave the page.
        let below = container_query(move |room, window, cx| {
            this.update(cx, |this, cx| this.render_below(room, &t, window, cx))
        });
        let bar = self.render_bar(&t, cx);
        // Tab walks what is over the page; the page's own Tab is its own.
        tabbing_in(self.listen_to_keys(div(), cx), bar::CONTEXT, &self.focus)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key != "escape" {
                    return;
                }
                let whole = this.own.as_ref().is_some_and(|own| own.back.is_some());
                if this.escape_pick(window, cx).is_break() {
                    cx.stop_propagation();
                } else if whole && !this.is_at_a_button(window, cx) {
                    this.back_to_chat(cx);
                    cx.stop_propagation();
                } else if this.shows_a_page() && this.is_at_a_button(window, cx) {
                    // From a button Tab led to, back into the page.
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .child(div().flex_1().min_h(px(0.0)).child(below))
    }
}

/// "Find on page" for an engine that counts no matches: the page's own `window.find`. The text
/// goes in as a JSON string, which is a JavaScript one.
#[cfg(any(windows, target_os = "macos"))]
fn find_script(text: &str, forward: bool) -> String {
    format!("window.find({}, false, {}, true)", Value::from(text), !forward)
}

/// How long an engine may take to say what became of a load ([`guard::next_of`]).
#[cfg(page)]
fn moment(cx: &gpui::AsyncWindowContext) -> Task<()> {
    cx.background_executor().timer(Duration::from_millis(100))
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

/// The stage of a page whose card glides to another place.
#[derive(Default)]
struct Way {
    /// How far each of its edges still has to go.
    left: Cell<Option<[f32; 4]>>,
    /// Where it is taken to be meanwhile, and where it was drawn last.
    stage: Cell<Option<Bounds<Pixels>>>,
    last: Cell<Bounds<Pixels>>,
}

impl Way {
    /// Where the stage drawn at `now` is taken to be.
    fn stage(&self, now: Bounds<Pixels>) -> Bounds<Pixels> {
        let Some(left) = self.left.get() else {
            self.last.set(now);
            return now;
        };
        let end = Edges::of(rect_of(now)).moved(left);
        let before = self.stage.get().unwrap_or(self.last.get());
        // One that is squeezed out shows until then.
        let goes = end.rect().w < 1.0 || end.rect().h < 1.0;
        // Where the page lies over the window's drawing, it would lie over the other cards.
        let stays = LIES_UNDER && (goes || Edges::of(rect_of(before)).holds(end));
        let stage = if stays { before } else { bounds_of(end.rect()) };
        self.stage.set(Some(stage));
        self.last.set(stage);
        stage
    }
}

/// The page's box in the window, from its place in the stage.
fn page_bounds(stage: Bounds<Pixels>, b: PageBox) -> Bounds<Pixels> {
    let origin = point(stage.origin.x + px(b.x as f32), stage.origin.y + px(b.y as f32));
    Bounds { origin, size: size(px(b.width as f32), px(b.height as f32)) }
}

/// What of `page` lies under `card`: a little less than the card, as the page goes on showing in its
/// round corners. Not at an edge of the page the card reaches: nothing of the page is beyond that.
fn under_card(card: Bounds<Pixels>, page: Bounds<Pixels>) -> Bounds<Pixels> {
    let inside = |yes: bool| px(if yes { 3.0 } else { 0.0 });
    let from = point(
        card.left() + inside(card.left() > page.left()),
        card.top() + inside(card.top() > page.top()),
    );
    let to = point(
        card.right() - inside(card.right() < page.right()),
        card.bottom() - inside(card.bottom() < page.bottom()),
    );
    Bounds::from_corners(from, to)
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

/// Where a page's `hole` reaches into the lower corners of a `card` that is `round` there.
fn past_corners(hole: Bounds<Pixels>, card: Bounds<Pixels>, round: Pixels) -> [Bounds<Pixels>; 2] {
    let corner = size(round, round);
    let (left, right) = (card.bottom_left(), card.bottom_right());
    [point(left.x, left.y - round), point(right.x - round, right.y - round)]
        .map(|origin| Bounds { origin, size: corner }.intersect(&hole))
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
    use gpui::{Point, TestAppContext, VisualTestContext};
    use trunkr_core::browser_pane::bar_fit;
    use trunkr_core::page_asks::{Ask, AskId, DialogKind, Permission};
    use trunkr_core::page_files::HtmlFile;

    /// The page shows on in the round corners of a card within it, and not as a white spot where the
    /// card reaches the page's own corner.
    #[test]
    fn a_card_at_the_pages_edge_covers_it_up_to_there() {
        let at = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        };
        let page = at(100.0, 80.0, 400.0, 300.0);
        assert_eq!(under_card(at(200.0, 100.0, 50.0, 50.0), page), at(203.0, 103.0, 44.0, 44.0));
        // The side panel: from over the page down to its corner, its border one pixel further.
        assert_eq!(under_card(at(300.0, 40.0, 201.0, 341.0), page), at(303.0, 40.0, 198.0, 341.0));
    }

    /// WHEN a page reaches the round lower corners of its card THEN each is covered up to there, and
    /// one that ends before them is not.
    #[test]
    fn a_page_ends_at_its_cards_round_corners() {
        let at = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        };
        let card = at(99.0, 40.0, 402.0, 341.0);
        let corners = past_corners(at(100.0, 80.0, 400.0, 300.0), card, px(8.0));
        assert_eq!(corners, [at(100.0, 373.0, 7.0, 7.0), at(493.0, 373.0, 7.0, 7.0)]);
        // A small device's page in the middle of it.
        let small = past_corners(at(200.0, 80.0, 200.0, 200.0), card, px(8.0));
        assert!(small.iter().all(|corner| corner.is_empty()), "{small:?}");
    }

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
            let mut pane = BrowserPane::new(&raw, 1, Holes::default(), window, cx);
            pane.wake(window, cx);
            pane
        })
    }

    /// The pane in a wide window, `width` wide, as a split makes it.
    pub(super) struct Narrow {
        overlay: Entity<trunkr_ui::OverlayHost>,
        pub(super) pane: Entity<BrowserPane>,
        width: f32,
        height: f32,
    }

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pane = div().w(px(self.width)).h(px(self.height)).child(self.pane.clone());
            trunkr_ui::window_root(pane, &self.overlay)
        }
    }

    /// A pane on a loaded local page with every button of the bar, its preview `device`.
    pub(super) fn narrow_pane(
        device: Device,
        cx: &mut TestAppContext,
    ) -> (Entity<Narrow>, &mut VisualTestContext) {
        cx.update(trunkr_ui::init);
        let local = "http://localhost:5173/";
        let (host, cx) = cx.add_window_view(|window, cx| Narrow {
            overlay: trunkr_ui::OverlayHost::install(window, cx),
            pane: cx.new(|cx| {
                let raw = serde_json::json!({"url": local});
                let mut pane = BrowserPane::new(&raw, 1, Holes::default(), window, cx);
                pane.wake(window, cx);
                pane.made = Made::Ready;
                pane.shown.url = local.into();
                pane.state.device = Some(device);
                pane
            }),
            width: 900.0,
            height: 400.0,
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(gpui::size(px(1000.0), px(700.0)));
        // The activation is still on its way, and a window's change closes the menu a click opens.
        cx.run_until_parked();
        (host, cx)
    }

    pub(super) fn drawn_wide(host: &Entity<Narrow>, width: f32, cx: &mut VisualTestContext) {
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
            p.made = Made::Off("Only a test".into());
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

    /// Whose site it is always shows: a host too long for a narrow pane loses its beginning, in
    /// the bar, in a question and in a log-in, and the address its path before that.
    #[gpui::test]
    fn a_long_host_shows_its_end_in_a_narrow_pane(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let name = "accounts.shop.example.other.example";
        let url = format!("https://{name}/login");
        cx.update(|window, _| window.record_painted_text(true));
        // From wide to narrow: whether the host is whole.
        let sweep = |check: &dyn Fn(bool, &[String]), cx: &mut VisualTestContext| {
            let mut whole = Vec::new();
            for width in (340..=900).rev().step_by(20) {
                drawn_wide(&host, width as f32, cx);
                let texts: Vec<String> = cx.update(|window, _| {
                    window.painted_text().iter().map(|l| l.text.to_string()).collect()
                });
                let shown = texts.iter().find(|text| text.ends_with("other.example"));
                let shown = shown.unwrap_or_else(|| panic!("{texts:?} at {width}"));
                assert!(shown == name || shown.starts_with('\u{2026}'), "{texts:?} at {width}");
                check(shown == name, &texts);
                whole.push(shown == name);
            }
            (whole[0], whole[whole.len() - 1])
        };

        pane.update(cx, |p, cx| {
            p.shown.url = url.clone();
            cx.notify();
        });
        let path_goes_first = |whole: bool, texts: &[String]| {
            assert!(whole || !texts.iter().any(|text| text.starts_with('/')), "{texts:?}");
        };
        assert_eq!(sweep(&path_goes_first, cx), (true, false));

        let inward = Ask::Inward { from: url.clone(), to: "http://localhost:3000/".into() };
        pane.update_in(cx, |p, window, cx| {
            p.shown.url = "http://localhost:5173/".into();
            p.on_ask(AskId(1), inward, true, window, cx);
        });
        let short_goes_last = |_: bool, texts: &[String]| {
            let words = texts.iter().any(|text| text.starts_with(" wants"));
            assert!(!words || texts.iter().any(|text| text == "localhost:3000"), "{texts:?}");
        };
        assert_eq!(sweep(&short_goes_last, cx), (true, false));
        pane.update_in(cx, |p, window, cx| {
            p.no_to_all(cx);
            let login = Ask::Login { origin: url, realm: String::new(), again: false };
            p.on_ask(AskId(2), login, true, window, cx);
        });
        assert!(!sweep(&|_, _| {}, cx).1);
    }

    /// The sweeps' least width: More with the bar's room around it.
    const NARROWEST: u16 = 40;

    /// The labels of the More menu in a bar `width` wide.
    pub(super) fn more_in(
        pane: &Entity<BrowserPane>,
        width: f32,
        cx: &mut VisualTestContext,
    ) -> Vec<String> {
        let label = |item: &MenuItem| match item {
            MenuItem::Item { label, .. } | MenuItem::Submenu { label, .. } => label.to_string(),
            _ => "-".into(),
        };
        let fit = bar_fit(width - 12.0, 28.0, 2.0, 90.0, picks());
        pane.update(cx, |p, cx| p.more_items(fit, cx).iter().map(label).collect())
    }

    /// #723: at every width what the bar shows is whole, inside the pane and in its order, and
    /// what it has no room for is first in More. More itself never goes.
    #[gpui::test]
    fn the_bars_buttons_are_whole_or_in_more_at_every_width(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Laptop, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let nav = ["bp-back", "bp-forward", "bp-reload", "bp-address"];
        let row = nav.into_iter().chain(["bp-pick", "bp-device", "bp-more"]);
        let mut gone = vec![
            ("bp-back", "Back"),
            ("bp-forward", "Forward"),
            ("bp-reload", "Reload"),
            ("bp-device", "Preview size"),
        ];
        gone.extend(picks().then_some(("bp-pick", "Pick an element")));
        for width in NARROWEST..=700 {
            drawn_wide(&host, width.into(), cx);
            let mut end = px(0.0);
            for name in row.clone() {
                let Some(b) = cx.debug_bounds(name).filter(|b| b.size.width > px(0.0)) else {
                    continue;
                };
                assert!(b.left() >= end, "{name} at {width} lies over another: {b:?}");
                end = b.right();
                if name != "bp-address" {
                    assert_eq!(b.size.width, px(28.0), "{name} at {width} is cut");
                }
            }
            assert!(cx.debug_bounds("bp-more").is_some(), "no More at {width}");
            assert!(end <= px(width.into()), "cut at {width}");
            let more = more_in(&pane, width.into(), cx);
            for &(name, label) in &gone {
                let shown = cx.debug_bounds(name).is_some();
                assert_ne!(shown, more.iter().any(|l| l == label), "{name} at {width}");
            }
        }
    }

    /// The More menu says what the page can do now, and works from there; a page that is gone has
    /// what the bar lost and nothing else.
    #[gpui::test]
    fn more_has_what_the_page_can_do(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let mut page = vec!["Find on page", "Zoom in", "Zoom out", "Mute", "-", "Copy address"];
        page.extend(["Open in your browser", "Hard reload"]);
        page.extend(DEV_TOOLS.then_some("Developer tools"));
        page.extend(["-", "Search with"]);
        assert_eq!(more_in(&pane, 900.0, cx), page);
        let pick = |row: &'static str, cx: &mut VisualTestContext| {
            drawn_wide(&host, 120.0, cx);
            let more = cx.debug_bounds("bp-more").unwrap();
            cx.simulate_click(more.center(), gpui::Modifiers::none());
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let item = cx.debug_bounds(row).expect("no such row in More");
            cx.simulate_click(item.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let at = more_in(&pane, 120.0, cx).iter().position(|l| l == "Mute").unwrap();
        let row: &'static str = Box::leak(format!("menu-row-{at}").into_boxed_str());
        pick(row, cx);
        pane.update(cx, |p, _| assert!(p.muted, "Mute"));
        // Its page gone, More still opens: Reload is in it.
        pane.update(cx, |p, cx| {
            p.made = Made::Gone;
            cx.notify();
        });
        let lost = more_in(&pane, 120.0, cx);
        assert_eq!(lost.last().map(String::as_str), Some("Preview size"));
        assert!(lost.contains(&"Reload".to_owned()) && !lost.contains(&"Mute".to_owned()));
        drawn_wide(&host, 120.0, cx);
        let more = cx.debug_bounds("bp-more").unwrap();
        cx.simulate_click(more.center(), gpui::Modifiers::none());
        cx.update(|_, cx| assert!(host.read(cx).overlay.read(cx).menu_open(), "no Reload"));
    }

    /// More copies and opens the address the bar shows, one that failed too. What works on a page
    /// is not there without one.
    #[gpui::test]
    fn more_hands_on_the_address_that_failed(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let failed = "https://b.example/x";
        let copies = |cx: &mut VisualTestContext| {
            let rows =
                pane.update(cx, |p, cx| p.more_items(bar_fit(900.0, 28.0, 2.0, 90.0, picks()), cx));
            let copy = rows.into_iter().find_map(|row| match row {
                MenuItem::Item { label, on_select, .. } if label == "Copy address" => {
                    Some(on_select)
                }
                _ => None,
            });
            cx.update(|window, cx| copy.expect("the row")(window, cx));
            cx.read_from_clipboard().and_then(|copied| copied.text())
        };
        assert_eq!(copies(cx).as_deref(), Some("http://localhost:5173/"));
        pane.update_in(cx, |p, window, cx| {
            p.under_way = Some(failed.into());
            p.failed(Why::Load(LoadError::Refused), window, cx);
        });
        assert_eq!(copies(cx).as_deref(), Some(failed));
        // The first address of a pane fails.
        pane.update(cx, |p, _| p.shown.url.clear());
        assert_eq!(copies(cx).as_deref(), Some(failed));
        let rows = ["Copy address", "Open in your browser", "Hard reload", "-", "Search with"];
        assert_eq!(more_in(&pane, 900.0, cx), rows);
    }

    /// The zoom is the site's: it stays with its host and port, shows in the bar while the page is
    /// not whole, and is written to this device's settings.
    #[gpui::test]
    fn a_site_keeps_its_zoom(cx: &mut TestAppContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        cx.update(|cx| cx.set_global(crate::config::AppConfig(file)));
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-zoom").is_none());
        pane.update(cx, |p, cx| p.set_zoom(1.25, cx));
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-zoom").is_some());
        pane.update(cx, |p, cx| {
            p.shown.url = "http://localhost:5173/other".into();
            assert_eq!(p.zoom(cx), 1.25);
            p.shown.url = "http://localhost:3000/".into();
            assert_eq!(p.zoom(cx), 1.0);
            p.shown.url = "http://localhost:5173/".into();
            cx.notify();
        });
        drawn_wide(&host, 900.0, cx);
        let chip = cx.debug_bounds("bp-zoom").unwrap();
        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        pane.update(cx, |p, cx| assert_eq!(p.zoom(cx), 1.0));
    }

    pub(super) fn camera(page: &str) -> Ask {
        let page = page.to_owned();
        Ask::Permission { origin: page.clone(), page, kind: Permission::Camera }
    }

    pub(super) fn alert(text: &str) -> Ask {
        Ask::Dialog {
            origin: "http://localhost:5173".into(),
            kind: DialogKind::Alert,
            text: text.into(),
        }
    }

    /// A yes counts only once the question was up for a moment; then it holds for the site in
    /// every pane, and nobody is asked again.
    #[gpui::test]
    fn a_yes_counts_once_the_question_was_read(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let site = "http://localhost:5173";
        pane.update_in(cx, |p, window, cx| p.on_ask(AskId(1), camera(site), true, window, cx));
        drawn_wide(&host, 900.0, cx);
        let allow = cx.debug_bounds("bp-ask-yes").expect("the strip").center();
        cx.simulate_click(allow, gpui::Modifiers::none());
        pane.update(cx, |p, _| {
            assert_eq!(p.answered, [], "a click that was meant for the page");
            p.asking.up_for(trunkr_ui::GUARD);
        });
        cx.simulate_click(allow, gpui::Modifiers::none());
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-ask").is_none(), "the strip stays");
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.answered, [(AskId(1), true)]);
            p.on_ask(AskId(2), camera(site), true, window, cx);
            assert_eq!(p.answered.last(), Some(&(AskId(2), true)));
            p.on_ask(AskId(3), camera("https://example.com"), true, window, cx);
            assert_eq!(p.answered.len(), 2, "another site is asked for");
        });
        // Another pane on the same profile.
        let raw = serde_json::json!({"url": site});
        let other = cx.update(|window, cx| {
            cx.new(|cx| BrowserPane::new(&raw, 2, Holes::default(), window, cx))
        });
        other.update_in(cx, |p, window, cx| {
            p.on_ask(AskId(1), camera(site), true, window, cx);
            assert_eq!(p.answered, [(AskId(1), true)]);
        });
    }

    /// No is at once, and so is whatever ends the page: a load, a crash. A script's dialog nobody
    /// can see is answered at once too, and so is the fourth of a page that goes on and on.
    #[gpui::test]
    fn what_nobody_answers_is_a_no(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let no = |p: &BrowserPane, ids: &[u64]| {
            let ids: Vec<_> = ids.iter().map(|id| (AskId(*id), false)).collect();
            assert_eq!(p.answered, ids);
        };
        pane.update_in(cx, |p, window, cx| {
            p.on_ask(AskId(1), camera("https://example.com"), true, window, cx);
            p.on_ask(AskId(2), alert("Saved"), false, window, cx);
        });
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-card").is_none(), "one at a time");
        let block = cx.debug_bounds("bp-ask-no").expect("the strip").center();
        cx.simulate_click(block, gpui::Modifiers::none());
        pane.update(cx, |p, _| no(p, &[1]));
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-card").is_some());
        #[cfg(page)]
        pane.update_in(cx, |p, window, cx| {
            p.on_page(PageEvent::Loading("https://example.com/".into()), window, cx);
        });
        #[cfg(not(page))]
        pane.update(cx, |p, cx| p.no_to_all(cx));
        pane.update_in(cx, |p, window, cx| {
            no(p, &[1, 2]);
            p.set_hidden(true);
            p.on_ask(AskId(3), alert("Hello?"), false, window, cx);
            no(p, &[1, 2, 3]);
            p.set_hidden(false);
            p.answered.clear();
            for id in 4..8 {
                p.on_ask(AskId(id), alert("Again"), false, window, cx);
                p.asking.up_for(trunkr_ui::GUARD);
                p.decide(true, window, cx);
            }
            let yes: Vec<_> = p.answered.iter().map(|(_, yes)| *yes).collect();
            assert_eq!(yes, [true, true, true, false]);
        });
    }

    /// A card takes the keys of its own pane only: Enter agrees, Esc refuses, and the page has
    /// them again.
    #[gpui::test]
    fn a_card_takes_the_pages_keys_and_gives_them_back(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        let login = |again| Ask::Login {
            origin: "http://localhost:5173".into(),
            realm: "Staging".into(),
            again,
        };
        // Somebody types an address: the card waits for the user.
        pane.update_in(cx, |p, window, cx| {
            p.focus_address(window, cx);
            p.field.update(cx, |f, cx| f.set_text("example", cx));
            p.on_ask(AskId(1), login(false), true, window, cx);
            assert!(p.field.focus_handle(cx).is_focused(window));
            p.no_to_all(cx);
        });
        pane.update_in(cx, |p, window, cx| p.escape(window, cx));
        pane.update_in(cx, |p, window, cx| {
            window.focus(&p.focus, cx);
            p.on_ask(AskId(2), login(false), true, window, cx);
            p.answered.clear();
        });
        drawn_wide(&host, 900.0, cx);
        cx.simulate_input("mara");
        // The user's name leads on to the password.
        pane.update(cx, |p, _| p.asking.up_for(trunkr_ui::GUARD));
        cx.simulate_keystrokes("enter");
        cx.simulate_input("right");
        pane.update(cx, |p, _| assert_eq!(p.answered, []));
        cx.simulate_keystrokes("enter");
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.answered, [(AskId(2), true)]);
            assert!(p.focus.is_focused(window));
            p.on_ask(AskId(3), login(true), true, window, cx);
        });
        drawn_wide(&host, 900.0, cx);
        cx.simulate_keystrokes("escape");
        pane.update_in(cx, |p, window, _| {
            assert_eq!(p.answered.last(), Some(&(AskId(3), false)));
            assert!(p.focus.is_focused(window));
        });
    }

    /// Find's strip: Esc closes it, and the page gets the keys. The strips leave the page room, and
    /// what the page asks comes first.
    #[gpui::test]
    fn the_strips_leave_the_page_its_room(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update_in(cx, |p, window, cx| {
            p.on_ask(AskId(1), camera("https://example.com"), true, window, cx);
            p.open_find(window, cx);
        });
        drawn_wide(&host, 900.0, cx);
        let [ask, find] = ["bp-ask", "bp-find"].map(|n| cx.debug_bounds(n).expect("a strip"));
        assert!(ask.bottom() <= find.top());
        host.update(cx, |h, cx| {
            h.height = 38.0 + 36.0 + 80.0;
            cx.notify();
        });
        drawn_wide(&host, 900.0, cx);
        assert!(cx.debug_bounds("bp-ask").is_some());
        assert!(cx.debug_bounds("bp-find").is_none(), "nothing left of the page");
        host.update(cx, |h, _| h.height = 400.0);
        drawn_wide(&host, 900.0, cx);
        cx.simulate_keystrokes("escape");
        pane.update_in(cx, |p, window, _| {
            assert!(!p.finding && p.focus.is_focused(window));
            assert!(p.keys_to_page.get());
        });
    }

    /// #723: without a page the greyed address is cut on one line, inside the bar.
    #[gpui::test]
    fn a_page_less_address_stays_on_one_line(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update(cx, |p, cx| {
            p.made = Made::Off("Only a test".into());
            cx.notify();
        });
        for width in NARROWEST..=900 {
            drawn_wide(&host, width.into(), cx);
            let address = cx.debug_bounds("bp-address").unwrap();
            let one_line = address.size.height <= px(tokens::CTL_H_SM);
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
        cx.update(|_, cx| assert!(field.read(cx).text().contains('x'), "the keys went nowhere"));
    }

    /// Tab in the address field leads on, past the buttons beside it to the start page's rows, and
    /// Shift+Tab back into the field: it types nothing.
    #[gpui::test]
    fn tab_leads_on_from_the_address(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update_in(cx, |p, window, cx| {
            p.shown.url.clear();
            p.state.url.clear();
            p.asked = None;
            p.restore_address(cx);
            p.listening = vec![4321];
            window.focus(&p.field.focus_handle(cx), cx);
        });
        drawn_wide(&host, 900.0, cx);
        // Preview size, More, and the server that runs here.
        cx.simulate_keystrokes("tab");
        drawn_wide(&host, 900.0, cx);
        cx.simulate_keystrokes("shift-tab");
        let typed = |cx: &mut VisualTestContext| {
            pane.update_in(cx, |p, window, cx| {
                assert!(p.field.read(cx).is_focused(window));
                p.field.read(cx).text()
            })
        };
        assert_eq!(typed(cx), "");
        for _ in 0..3 {
            drawn_wide(&host, 900.0, cx);
            cx.simulate_keystrokes("tab");
        }
        drawn_wide(&host, 900.0, cx);
        cx.simulate_keystrokes("enter");
        let asked = pane.update(cx, |p, _| p.asked.as_ref().map(|asked| asked.url.clone()));
        assert_eq!(asked.as_deref(), Some("http://localhost:4321/"));
    }

    /// The ports the terminals name are asked first, and each only once.
    #[gpui::test]
    fn the_ports_the_terminals_name_are_asked_too(cx: &mut TestAppContext) {
        let (host, cx) = narrow_pane(Device::Fit, cx);
        let pane = host.update(cx, |h, _| h.pane.clone());
        pane.update(cx, |p, cx| {
            assert_eq!(p.to_ask(cx).0, None, "a page shows");
            p.shown.url.clear();
            p.state.url.clear();
            p.asked = None;
            p.ports_from(|_| vec![4321, 5173]);
            let ports = p.to_ask(cx).0.unwrap();
            assert_eq!((ports[..2].to_vec(), ports.len()), (vec![4321, 5173], DEV_PORTS.len() + 1));
        });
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
            let shared = Store::of(local, 1, None);
            assert!(p.needs_new_page(&shared, &file));
            for other in [local, "https://www.youtube.com/", "https://example.com/"] {
                assert!(!p.needs_new_page(&shared, other), "{other}");
            }
            assert_eq!(p.address_of(local).as_deref(), Some(local));
            // On a file: nothing else in its page, and no address but a file's of its folder.
            p.made = Made::Ready;
            p.go(file.clone(), None, window, cx);
            let private = Store::of(&file, 1, None);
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
                MenuItem::Item { label, .. } => label.as_ref() == "Open in your browser",
                _ => false,
            };
            p.more_items(bar_fit(900.0, 28.0, 2.0, 90.0, picks()), cx).iter().any(named)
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
            (p.asked, p.shown.error) = (None, None);
            p.shown.url = "http://localhost:5173/".into();
            assert!(offers(p, cx));
        });
    }

    /// The rows under the address field lie over the page, or in its place where it would lie over
    /// them, until Esc. Another Esc leaves the field.
    #[gpui::test]
    fn the_rows_go_with_esc(cx: &mut TestAppContext) {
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
        pane.update_in(cx, |p, window, cx| assert!(p.field.read(cx).is_focused(window)));
        let panel = |cx: &mut VisualTestContext| cx.debug_bounds("bp-rows-panel").is_some();
        // The start page's rows, in a field that is empty: not bare over the page either.
        cx.simulate_keystrokes("backspace");
        assert_eq!((shows(cx), panel(cx)), (LIES_UNDER, LIES_UNDER));
        cx.simulate_input("exa");
        assert_eq!((shows(cx), panel(cx)), (LIES_UNDER, LIES_UNDER));
        assert!(cx.debug_bounds("bp-row-0").is_some());
        pane.update(cx, |p, cx| assert_eq!(p.field.read(cx).text(), "exa"));

        cx.simulate_keystrokes("escape");
        assert!(shows(cx), "the page is not back");
        pane.update_in(cx, |p, window, cx| {
            assert_eq!(p.field.read(cx).text(), "http://localhost:5173/");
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
        pane.update(cx, |p, cx| assert_eq!(p.field.read(cx).text(), "exam", "the text stays"));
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
            assert_eq!(p.field.read(cx).text(), "javascript:x", "the refused text went");
        });
    }

    /// What a page would say: its address and title now.
    #[cfg(page)]
    fn page_at(url: &str, title: &str) -> Option<PageState> {
        Some(PageState {
            url: url.into(),
            committed: url.into(),
            title: title.into(),
            can_back: false,
            can_forward: false,
        })
    }

    /// WebKit names the address a script of the page sends it to before anything of it is there:
    /// neither the bar nor the leaf does.
    #[cfg(page)]
    #[gpui::test]
    fn an_address_on_its_way_is_not_the_pages(cx: &mut TestAppContext) {
        let shop = "https://shop.example/";
        let (pane, cx) = pane_on(shop, cx);
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            p.fake = page_at(shop, "Shop");
            p.on_page(PageEvent::Commit, window, cx);
            let bank = "https://bank.example:8443/";
            p.fake = page_at(bank, "Shop").map(|s| PageState { committed: shop.into(), ..s });
            p.on_page(PageEvent::Changed, window, cx);
            assert_eq!((p.shown.url.as_str(), p.state.url.as_str()), (shop, shop));
            assert_eq!((p.bar_url(), p.field.read(cx).text().as_ref()), (shop, shop));
            // Its own move within its host counts.
            p.fake = page_at("https://shop.example/cart", "Cart");
            p.on_page(PageEvent::Changed, window, cx);
        });
        cx.executor().advance_clock(READ_EVERY);
        pane.update(cx, |p, _| assert_eq!(p.state.url, "https://shop.example/cart"));
    }

    /// A page that changes its title all the time is read ten times a second, not for each change,
    /// and what it says last stays.
    #[cfg(page)]
    #[gpui::test]
    fn a_page_that_keeps_changing_is_read_now_and_then(cx: &mut TestAppContext) {
        let shop = "https://shop.example/";
        let (pane, cx) = pane_on(shop, cx);
        let change = |cx: &mut VisualTestContext, n: u32| {
            pane.update_in(cx, |p, window, cx| {
                p.fake = page_at(shop, &format!("{n}"));
                p.on_page(PageEvent::Changed, window, cx);
                p.shown.title.clone()
            })
        };
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            p.fake = page_at(shop, "Shop");
            p.on_page(PageEvent::Commit, window, cx);
        });
        assert_eq!(change(cx, 1), "1", "the first shows at once");
        assert!((2..=20).all(|n| change(cx, n) == "1"));
        cx.executor().advance_clock(READ_EVERY);
        pane.update(cx, |p, _| assert_eq!(p.shown.title, "20"));
        assert_eq!(change(cx, 21), "20");
        cx.executor().advance_clock(READ_EVERY);
        cx.executor().advance_clock(READ_EVERY);
        assert_eq!(change(cx, 22), "22", "after a pause it shows at once again");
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

            // Again: the error stays until a page is there, and the leaf has no token. Past what
            // is kept too: the page before is still in the engine.
            for hard in [false, true] {
                p.asked = None;
                if hard {
                    p.hard_reload(window, cx)
                } else {
                    p.reload(window, cx)
                }
                assert_eq!(p.asked.as_ref().map(|asked| asked.url.as_str()), Some(site));
                assert!(p.shown.error.is_some());
            }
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
            assert_eq!(p.to_ask(cx).1.len(), 2);
            p.heard(None, true, window, cx);
            assert_eq!(p.url(), format!("{local}a"));
            assert!(p.to_ask(cx).1.is_empty(), "one load at a time");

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
