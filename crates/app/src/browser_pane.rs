//! A browser pane (Electron's `renderer/browser-pane.ts`, flag `BROWSER_PANE`, #1226): a pane that
//! shows a local web page or a short-video feed (#296) instead of a terminal. This is its toolbar
//! (back, forward, reload, the address, the "Local" tag, the preview size and rotation) and its
//! stage, where the page goes.
//!
//! On Windows the page is a native window UNDER the app's drawing ([`page`]): it shows only where
//! the window paints nothing. So the stage paints its ground around the page and hands the page's
//! rectangle to the workspace ([`Holes`]), which paints its own ground around it too. On macOS it
//! is a WKWebView OVER gpui's view (`page_mac.rs`), placed in the same rectangle. While
//! anything of the app lies over the pane (a menu, a dialog, the picker, a page), or its tab is not
//! shown, the page hides: it would take the clicks meant for what lies over it.
//!
//! Where there is no page (no flag, Linux, no WebView2, a fifth pane) the stage says
//! why, and the pane never becomes a terminal either.

#[cfg(windows)]
mod page;
#[cfg(target_os = "macos")]
#[path = "browser_pane/page_mac.rs"]
mod page;
#[cfg(all(target_os = "linux", page))]
#[path = "browser_pane/page_linux.rs"]
mod page;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    App, Bounds, ClickEvent, Context, Corners, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, SharedString,
    Stateful, Subscription, Window, canvas, container_query, div, fill, linear_color_stop,
    linear_gradient, outline, point, prelude::*, px, size,
};
use manifold_core::browser_pane::{
    DEV_PORTS, Device, FEEDS, Kept, LeafState, PageBox, Refusal, Zone, around, dev_url, file_input,
    is_local_page, is_local_url, normalize_input, parse_recent, preview_viewport, zoom_step,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::flags::Flags;
use manifold_core::layout::Rect;
use manifold_core::page_files::{FileServer, html_file};
use manifold_ui::{
    Button, MenuFamily, MenuItem, Size, TextField, TextFieldEvent, TextFieldOptions, Tip, chrome,
    hsla, info_tip, mono_font, open_dropdown,
};
use serde_json::Value;

use crate::icons::{self, icon};

#[cfg(page)]
use page::{DEV_TOOLS, SIGN_OUT};
#[cfg(not(page))]
const DEV_TOOLS: bool = false;
#[cfg(not(page))]
const SIGN_OUT: bool = false;

/// The switch in the pane's menu (#513, #515): a feed stops with its tab's agents. On by default.
pub const FOLLOW_AGENT: &str = "feedsFollowAgent";

/// The folders an HTML file's page never reads the whole of (#691): the home folder, those a
/// download lands in, and the temp folders, which hold every program's files: this user's, and
/// `/tmp` where that is another one (macOS) ([`manifold_core::page_files::html_file`]).
pub fn wide_folders() -> Vec<std::path::PathBuf> {
    let unix = |path: &str| cfg!(unix).then(|| std::path::PathBuf::from(path));
    let folders = [
        manifold_config::paths::home_dir(),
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

/// The recent local pages (#515), on this device only: `browser-recent.json` in the data folder,
/// read once.
struct Recent(Vec<(String, String)>);

impl gpui::Global for Recent {}

fn recent_file(cx: &App) -> Option<std::path::PathBuf> {
    crate::config::data_dir(cx).map(|d| d.join("browser-recent.json"))
}

fn recent(cx: &mut App) -> Vec<(String, String)> {
    if !cx.has_global::<Recent>() {
        let read = recent_file(cx).and_then(|f| std::fs::read(f).ok());
        let list = read.and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        cx.set_global(Recent(list.map(|v| parse_recent(&v)).unwrap_or_default()));
    }
    cx.global::<Recent>().0.clone()
}

/// A local page loaded: it leads the recent list, here and in its file.
#[cfg(page)]
fn remember(url: &str, title: &str, cx: &mut App) {
    use manifold_core::browser_pane::{push_recent, recent_json};
    let mut list = recent(cx);
    let before = list.clone();
    push_recent(&mut list, url, title);
    if list == before {
        return;
    }
    if let Some(file) = recent_file(cx)
        && let Err(e) =
            manifold_config::atomic::write_atomic(&file, recent_json(&list).to_string().as_bytes())
    {
        log::error!("browser pane: recent pages not saved: {e}");
    }
    cx.set_global(Recent(list));
}

/// The dev ports a server answers on right now, asked on loopback in both families at once.
#[cfg(not(test))]
fn listening_ports() -> Vec<u16> {
    use std::net::{Ipv6Addr, SocketAddr, TcpStream};
    let wait = std::time::Duration::from_millis(150);
    std::thread::scope(|s| {
        let asked: Vec<_> = DEV_PORTS
            .iter()
            .map(|&(port, _)| {
                s.spawn(move || {
                    let both = [
                        SocketAddr::from(([127, 0, 0, 1], port)),
                        (Ipv6Addr::LOCALHOST, port).into(),
                    ];
                    both.iter().any(|a| TcpStream::connect_timeout(a, wait).is_ok())
                })
            })
            .collect();
        let up = DEV_PORTS.iter().zip(asked);
        up.filter_map(|(&(port, _), up)| up.join().unwrap_or(false).then_some(port)).collect()
    })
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
#[cfg_attr(not(page), allow(dead_code))]
pub enum BrowserEvent {
    /// Its leaf's `browser` changed (a new address, preview size or rotation): store it.
    Save(Value),
    /// The page took the keyboard: this is the active pane now.
    Activate,
}

/// Whether the pane has its page.
#[cfg_attr(not(page), allow(dead_code))]
enum Made {
    /// Asked for, not there yet.
    Pending,
    Ready,
    /// None, and the reason in the ⓘ.
    Off(SharedString),
    /// Four have one already.
    Limit,
    /// Its browser process ended: Reload makes a new page.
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
    url: String,
    title: String,
    loading: bool,
    can_back: bool,
    can_forward: bool,
    /// Why the last top-frame load failed.
    error: Option<String>,
    /// The user stopped this load: what it leaves is no page to remember.
    #[cfg_attr(not(page), allow(dead_code))]
    stopped: bool,
    /// The leaf's HTML file is gone (#691), and `error` is its address.
    missing: bool,
}

pub struct BrowserPane {
    state: LeafState,
    shown: Shown,
    made: Made,
    field: Entity<TextField>,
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
    /// The user's own mute of a feed, and zoom of a local page: this pane's, not saved.
    muted: bool,
    zoom: f64,
    /// The dev ports a server answers on, while the start page shows.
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
                    placeholder: "localhost:5173".into(),
                    initial: state.url.clone().into(),
                    masked: false,
                },
                cx,
            )
        });
        let submit = cx.subscribe_in(&field, window, |this, field, event, window, cx| {
            if matches!(event, TextFieldEvent::Submit) {
                let text = field.read(cx).text(cx);
                this.navigate(&text, window, cx);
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
        // The start page asks which dev servers are up, every few seconds while it shows.
        #[cfg(not(test))]
        cx.spawn(async move |this, cx| {
            loop {
                let asking = this.read_with(cx, |p, _| p.ready() && p.is_empty() && !p.hidden);
                let Ok(asking) = asking else { break };
                if asking {
                    let up = cx.background_executor().spawn(async { listening_ports() }).await;
                    let told = this.update(cx, |p, cx| {
                        if p.listening != up {
                            p.listening = up;
                            cx.notify();
                        }
                    });
                    if told.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            }
        })
        .detach();
        let mut this = BrowserPane {
            state,
            shown: Shown::default(),
            made: Made::Pending,
            field,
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
            _subscriptions: vec![submit, found],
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

    /// Makes the page in gpui's X11 window, in a context of its own (a feed's: the feeds' one),
    /// and takes in what it reports. Linux needs no profile slot: each local page's context is
    /// new.
    #[cfg(all(target_os = "linux", page))]
    fn open(&mut self, _slot: usize, window: &mut Window, cx: &mut Context<Self>) -> Made {
        let Some(folder) = crate::config::data_dir(cx).map(|d| d.join("browser-panes")) else {
            return Made::Off("This run has no data folder.".into());
        };
        let Some(parent) = page::x11_window(window) else {
            return Made::Off(NO_SESSION.into());
        };
        let (tx, rx) = async_channel::unbounded();
        let kept = Kept::of(&self.state.url);
        match page::Page::open(parent, &folder, kept, tx, cx) {
            Ok(page) => self.page = Some(Rc::new(page)),
            Err(e) => {
                log::error!("browser pane: {e}");
                return Made::Off(START_FAILED.into());
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_page(event, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Made::Pending
    }

    /// Makes the page, in its own profile under the data folder, and takes in what it reports.
    #[cfg(windows)]
    fn open(&mut self, slot: usize, window: &mut Window, cx: &mut Context<Self>) -> Made {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(folder) = crate::config::data_dir(cx).map(|d| d.join("browser-panes")) else {
            return Made::Off("This run has no data folder.".into());
        };
        let parent = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => windows::Win32::Foundation::HWND(h.hwnd.get() as _),
            _ => return Made::Off("No window to show the page in.".into()),
        };
        let (tx, rx) = async_channel::unbounded();
        let kept = Kept::of(&self.state.url);
        match page::Page::open(parent, &folder, slot, kept, tx) {
            Ok(page) => self.page = Some(Rc::new(page)),
            Err(e) => {
                log::error!("browser pane: {e}");
                return Made::Off("WebView2 is missing or failed to start.".into());
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_page(event, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Made::Pending
    }

    /// Makes the page beside gpui's view, in a store of its own (a feed's: the feeds' one), and
    /// takes in what it reports. macOS needs no profile slot: each local page's store is new.
    #[cfg(target_os = "macos")]
    fn open(&mut self, _slot: usize, window: &mut Window, cx: &mut Context<Self>) -> Made {
        let Some(folder) = crate::config::data_dir(cx).map(|d| d.join("browser-panes")) else {
            return Made::Off("This run has no data folder.".into());
        };
        let Some(host) = page::host_view(window) else {
            return Made::Off("No window to show the page in.".into());
        };
        let (tx, rx) = async_channel::unbounded();
        let kept = Kept::of(&self.state.url);
        match page::Page::open(host, &folder, kept, tx) {
            Ok(page) => self.page = Some(Rc::new(page)),
            Err(e) => {
                log::error!("browser pane: {e}");
                return Made::Off("WebKit failed to start.".into());
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_page(event, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Made::Pending
    }

    #[cfg(page)]
    fn on_page(&mut self, event: page::PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        use page::PageEvent;
        match event {
            PageEvent::Ready => {
                self.made = Made::Ready;
                // Its tab may have gone while the page was being made.
                self.sound();
                if !self.state.url.is_empty() {
                    self.load();
                }
            }
            PageEvent::Failed(e) => {
                log::error!("browser pane: {e}");
                self.page = None;
                self.made = Made::Off(START_FAILED.into());
            }
            PageEvent::Changed => self.read_page(window, cx),
            PageEvent::Loading => {
                self.shown.loading = true;
                self.shown.error = None;
                self.shown.stopped = false;
            }
            PageEvent::Loaded(error) => {
                self.shown.loading = false;
                self.shown.error = error;
                self.read_page(window, cx);
                if self.shown.error.is_none() && !self.shown.stopped {
                    let (url, title) = (self.shown.url.clone(), self.shown.title.clone());
                    remember(&url, &title, cx);
                }
            }
            PageEvent::Blocked(host) => {
                manifold_ui::toast_refused(window, cx, format!("Blocked: {host}"))
            }
            PageEvent::Focus(true) => cx.emit(BrowserEvent::Activate),
            PageEvent::Focus(false) => {}
            // Nothing calls into the dead page again; Reload makes a new one.
            PageEvent::Gone => {
                self.page = None;
                self.made = Made::Gone;
                self.shown.loading = false;
            }
        }
        cx.notify();
    }

    /// Takes over the page's address, title and history.
    #[cfg(page)]
    fn read_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(read) = self.page.as_ref().and_then(|p| p.state()) else { return };
        self.shown.title = read.title;
        self.shown.can_back = read.can_back;
        self.shown.can_forward = read.can_forward;
        let Some(url) = self.address_of(&read.url) else { return };
        if !self.field.read(cx).focus_handle(cx).is_focused(window) {
            self.field.update(cx, |f, cx| f.set_text(&url, cx));
        }
        self.page_went(url, cx);
    }

    /// The address the bar shows for the page's own `url`. The guard keeps the top frame on
    /// allowed hosts and a feed's sign-in pages; anything else (`about:blank`) is no address. A
    /// file's page (#691) has its file's address only, never its server's: no leaf or recent
    /// list holds that one's token.
    #[cfg_attr(not(page), allow(dead_code))]
    fn address_of(&self, url: &str) -> Option<String> {
        use manifold_core::browser_pane::{allowed_url, top_frame_url};
        match &self.files {
            Some(server) => server.file_of(url),
            None => allowed_url(url).or_else(|| top_frame_url(Zone::Feed, url)),
        }
    }

    /// Whether the address bar's `url` needs a new page, the one there made in profile `held`.
    /// Between a local page and a feed the profile changes. And a file's page (#691) shares its
    /// page with no other address: Back would lead to its server's address, which a local
    /// page's zone allows, and its cookies would be a local server's too. A page that has
    /// loaded nothing yet takes a file as it is.
    #[cfg_attr(not(page), allow(dead_code))]
    fn needs_new_page(&self, held: Option<Kept>, url: &str) -> bool {
        let to_file = file_input(url).is_some() && !self.shown.url.is_empty();
        held != Kept::of(url) || self.files.is_some() || to_file
    }

    /// The page went to `url` on its own. A local page's address is the leaf's now. A feed keeps
    /// the one the address bar gave it: its address changes with every video, so following it
    /// would write the config per swipe and reopen the workspace on an old video (#310). So does
    /// an HTML file (#691): its folder is the opened file's, which a page of a subfolder is not.
    #[cfg_attr(not(page), allow(dead_code))]
    pub(crate) fn page_went(&mut self, url: String, cx: &mut Context<Self>) {
        self.shown.url = url.clone();
        if is_local_url(&url) && url != self.state.url {
            self.state.url = url;
            cx.emit(BrowserEvent::Save(self.state.to_json()));
        }
    }

    /// The leaf's address as the pane holds it: the whole of it.
    pub(crate) fn url(&self) -> &str {
        &self.state.url
    }

    /// Loads the leaf's address in the page: an HTML file through the server for its folder
    /// (#691), this pane's or a new one; a file that is gone says so instead.
    fn load(&mut self) {
        let url = self.state.url.clone();
        self.shown.url = url.clone();
        self.shown.missing = false;
        let served = match file_input(&url) {
            None => {
                self.files = None;
                Ok((url.clone(), Zone::of(&url)))
            }
            Some(path) => path.and_then(|path| self.serve(&path)),
        };
        let (page, zone) = match served {
            Ok(at) => at,
            Err(why) => {
                self.shown.missing = why == Refusal::NoFile;
                self.shown.error = Some(if self.shown.missing { url } else { why.text().into() });
                return;
            }
        };
        #[cfg(page)]
        self.with_page(|p| p.navigate(&page, zone));
        let _ = (page, zone);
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
        let on_it = self.shown.error.is_none() && self.shown.url == self.state.url;
        if !self.ready() || on_it {
            return self.reload(window, cx);
        }
        let url = self.state.url.clone();
        self.field.update(cx, |f, cx| f.set_text(&url, cx));
        self.shown.error = None;
        self.load();
        cx.notify();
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
        self.state.url.is_empty() && self.shown.url.is_empty()
    }

    /// Back to the start page (#515): the leaf's address goes, and the page with it, so a feed's
    /// video ends; a new page waits for the next address.
    fn home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || self.is_empty() {
            return;
        }
        self.state.url.clear();
        cx.emit(BrowserEvent::Save(self.state.to_json()));
        self.field.update(cx, |f, cx| f.set_text("", cx));
        self.shown = Shown::default();
        self.files = None;
        self.finding = false;
        #[cfg(page)]
        if let Some(slot) = self.slot {
            self.page = None;
            self.made = self.open(slot, window, cx);
        }
        let _ = &window;
        cx.notify();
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

    /// Asks before every feed's login goes.
    fn ask_sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let body = "Signs out of YouTube, TikTok and Instagram here. Saved passwords stay.";
        let asked = move |yes: bool, _: &mut Window, cx: &mut App| {
            if yes {
                let _ = this.update(cx, |_this, _| {
                    #[cfg(page)]
                    _this.with_page(|p| p.sign_out());
                });
            }
        };
        manifold_ui::confirm(window, cx, "Sign out of feeds?", body, "Sign out", "Cancel", asked);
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
        let (loaded, local) = (!url.is_empty(), is_local_page(&url));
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
        if DEV_TOOLS && local {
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
        items.push(switch.current(follow).tip(tip));
        if SIGN_OUT && loaded && Kept::of(&self.state.url) == Some(Kept::Feeds) {
            let ask =
                act("Sign out of feeds\u{2026}", |pane, window, cx| pane.ask_sign_out(window, cx));
            items.push(ask.danger());
        }
        items
    }

    /// The address bar's text (or a quick-start tile's): loaded when it may be, else why not. An
    /// HTML file's path or `file:` address (#691) as its `file:` address once found on the disk.
    fn navigate(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let url = match file_input(text) {
            Some(path) => path.and_then(|p| html_file(&p, &wide_folders())).map(|f| f.url()),
            None => normalize_input(text),
        };
        match url {
            Ok(url) => {
                self.field.update(cx, |f, cx| f.set_text(&url, cx));
                self.state.url = url.clone();
                cx.emit(BrowserEvent::Save(self.state.to_json()));
                // Another profile, or to or from a file: a new page, which loads the leaf's
                // address once it is there.
                #[cfg(page)]
                if let Some(held) = self.page.as_ref().map(|p| p.holds())
                    && self.needs_new_page(held, &url)
                    && let Some(slot) = self.slot
                {
                    self.files = None;
                    self.page = None;
                    self.shown = Shown::default();
                    self.made = self.open(slot, window, cx);
                    cx.notify();
                    return;
                }
                self.shown.error = None;
                self.load();
                // From a local page to a feed in the same page: a stopped pane's feed is silent.
                self.sound();
            }
            Err(refusal) => manifold_ui::toast_refused(window, cx, refusal.text()),
        }
        cx.notify();
    }

    /// Reload; after an error, or with nothing loaded yet, what the address bar says. After its
    /// browser ended, a new page, which loads the leaf's address once it is there.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.made, Made::Gone)
            && let Some(slot) = self.slot
        {
            self.shown = Shown::default();
            self.made = self.open(slot, window, cx);
            cx.notify();
            return;
        }
        let retry = self.shown.error.is_some() || self.shown.url.is_empty();
        if retry {
            let text = self.field.read(cx).text(cx);
            // A feed's sign-in page is no address to type, but the page may try it again. A file
            // (#691) opens again as typed.
            #[cfg(page)]
            if !text.is_empty()
                && text == self.shown.url
                && normalize_input(&text).is_err()
                && file_input(&text).is_none()
            {
                self.with_page(|p| p.navigate(&text, Zone::first(p.holds())));
                self.shown.error = None;
                cx.notify();
                return;
            }
            self.navigate(&text, window, cx);
        }
        #[cfg(page)]
        if !retry {
            self.with_page(|p| p.reload());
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
        self.paused && Kept::of(&self.state.url) == Some(Kept::Feeds)
    }

    /// The page's sound, off while it is not shown.
    // shortcut: a stopped feed is hidden and muted, its video runs on unseen (but on macOS,
    // whose mute pauses); pause the media itself if that shows in the CPU.
    fn sound(&self) {
        #[cfg(page)]
        self.with_page(|p| {
            // The Sound button is a feed's: a local page never keeps its mute.
            let muted = self.muted && !is_local_page(&self.state.url);
            p.mute(self.hidden || muted || self.feed_paused())
        });
    }

    fn page_has_keys(&self) -> bool {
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

    /// The one line the stage shows instead of a page, and its ⓘ.
    fn note(&self) -> Option<(&'static str, SharedString)> {
        match &self.made {
            Made::Off(why) => Some(("Browser pane unavailable", why.clone())),
            Made::Limit => Some((
                "Too many browser panes",
                "At most four at a time. Close one, then reopen this layout.".into(),
            )),
            Made::Pending => None,
            Made::Gone => {
                Some(("Can't load this page", "Its browser ended. Reload starts it again.".into()))
            }
            Made::Ready => match &self.shown.error {
                // #691: the leaf's file is gone (another device's, say): its address in the ⓘ.
                Some(file) if self.shown.missing => Some(("File not found", file.clone().into())),
                Some(error) => Some(("Can't load this page", error.clone().into())),
                None if self.state.url.is_empty() && self.shown.url.is_empty() => Some((
                    "Enter an address",
                    "Local pages (localhost, 127.0.0.1 or [::1], any port), an .html file's \
                     path, claude.ai, YouTube, TikTok or Instagram."
                        .into(),
                )),
                None => None,
            },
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
                enabled: ready && self.shown.can_back,
                run: |_this, _, _| {
                    #[cfg(page)]
                    _this.with_page(|p| p.back());
                },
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
                        this.shown.stopped = true;
                        this.shown.loading = false;
                        cx.notify();
                    },
                }
            } else {
                BarAct {
                    id: "bp-reload",
                    glyph: icons::RELOAD,
                    label: "Reload",
                    enabled: ready || matches!(self.made, Made::Gone),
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
        div()
            .flex_none()
            .h(px(tallest + 9.0))
            .bg(hsla(t.bg))
            .border_b_1()
            .border_color(hsla(t.border_soft()))
            .child(row)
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
                    manifold_ui::toast(window, cx, "Address copied");
                }
            }),
        );
        // A feed has its sound, a local page its zoom: the bar stays short.
        let is_local = is_local_page(&self.shown.url);
        let sound = (loaded && !is_local).then(|| {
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
        let zoom = (loaded && is_local).then(|| {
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
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if opens {
                        this.more_menu(e.position, shown, window, cx);
                    }
                }),
            );
        // Esc puts back the address the page is on. A pane that will have no page shows the
        // field greyed out and takes nothing (Electron disables it).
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
                    .child(manifold_ui::cut_text("bp-address-off", "localhost:5173")),
            )
        } else {
            field
                .when(self.shown.loading, |d| d.opacity(0.8))
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" {
                        let shown = &this.shown.url;
                        let url = if shown.is_empty() { &this.state.url } else { shown }.clone();
                        this.field.update(cx, |f, cx| f.set_text(&url, cx));
                    }
                }))
                .child(self.field.clone())
        };
        // The load line, under the address while a page loads.
        let line = loading
            .then(|| div().absolute().left_0().right_0().bottom_0().h(px(2.0)).bg(hsla(t.accent)));
        let field = field.children(line);
        let local = (ready && is_local_url(&self.shown.url)).then(|| {
            let badge = tag(div().id("bp-local-tag"), t).child("Local");
            Tip::new("bp-local", "Local connection", badge)
        });
        let label = div().child(device.label());
        let preview = tag(div().id("bp-device").cursor_pointer(), t)
            .debug_selector(|| "bp-device".into())
            .relative()
            // Over the tag's border, as `tag` gives it one.
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Left).inset(px(-1.0)))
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
                .border_b_1()
                .border_color(hsla(t.border_soft()))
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

    /// The stage: its ground around the page, the page placed in it, or the note (an empty pane's
    /// with the quick-start tiles under it).
    fn render_stage(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let show = self.ready()
            && !self.shown.url.is_empty()
            && self.shown.error.is_none()
            && !self.covered
            && !self.hidden
            && !self.feed_paused();
        let device = self.state.device.unwrap_or(Device::Fit);
        let rotated = self.state.rotated;
        let (holes, page_at) = (self.holes.clone(), self.page_at.clone());
        let (ground, line) = (hsla(t.bg), hsla(t.border_soft()));
        let radius = manifold_ui::inner_rpx(tokens::RADIUS_MD);
        #[cfg(page)]
        let page = self.page.clone();
        let empty = self.ready() && self.is_empty();
        // The zoom is a local page's: a feed has no control to undo it.
        let user_zoom = if is_local_page(&self.shown.url) { self.zoom } else { 1.0 };
        let tiles = empty.then(|| render_quick_start(t, &self.listening, recent(cx), cx));
        let note = self.note().map(|(text, tip)| {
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
                        .child(manifold_ui::cut_text("bp-note-text", text))
                        .child(div().flex_none().child(info_tip("bp-note", tip))),
                )
                .children(tiles)
        });
        let paused = (self.ready() && self.feed_paused()).then(|| {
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

/// An empty pane's quick start (#299): the dev servers as quiet chips, the port in the terminal's
/// font; the feeds as small portrait cards, the shape of what they play, washed in their brands'
/// colours darkened enough for white text in either theme.
fn render_quick_start(
    t: &ChromeTheme,
    listening: &[u16],
    recent: Vec<(String, String)>,
    cx: &mut Context<BrowserPane>,
) -> Div {
    let (hover, edge) = (hsla(t.hover), hsla(t.border_active));
    let any_recent = !recent.is_empty();
    // The last local pages (#515): the address without its scheme, and the title it had.
    let recents =
        recent.into_iter().enumerate().map(|(i, (url, title))| {
            let label = url.trim_start_matches("http://").trim_end_matches('/').to_owned();
            div()
                .id(("bp-recent", i))
                .flex()
                .justify_between()
                .gap(px(12.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(manifold_ui::rpx(tokens::CTL_RADIUS_SM))
                .text_size(px(tokens::UI_FONT_SM))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(div().truncate().text_color(hsla(t.text)).child(label))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(160.0))
                        .truncate()
                        .text_color(hsla(t.text_faint))
                        .child(title),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.navigate(&url, window, cx)
                }))
        });
    let recents = div().flex().flex_col().w_full().max_w(px(360.0)).children(recents);
    let recents = any_recent.then_some(recents);
    let ports = DEV_PORTS.iter().map(|&(port, server)| {
        // A server answers on it right now: the chip says so in the accent.
        let up = listening.contains(&port);
        div()
            .id(("bp-port", usize::from(port)))
            .flex()
            .flex_col()
            .items_center()
            .w(px(68.0))
            .py(px(6.0))
            .rounded(manifold_ui::rpx(tokens::CTL_RADIUS_SM))
            .border_1()
            .border_color(hsla(if up { t.accent } else { t.border }))
            .cursor_pointer()
            .hover(move |s| s.bg(hover).border_color(edge))
            .child(
                div()
                    .font_family(mono_font())
                    .text_size(px(tokens::UI_FONT_LG))
                    .text_color(hsla(t.text))
                    .child(format!(":{port}")),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(if up { t.accent } else { t.text_faint }))
                    .child(server),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.navigate(&dev_url(port), window, cx)
            }))
    });
    let (black, white) = (Rgba::hex(0x000000), Rgba::hex(0xFFFFFF));
    let feeds = FEEDS.iter().enumerate().map(|(i, feed)| {
        let (top, bottom) = feed.tint;
        let wash = linear_gradient(
            180.0,
            linear_color_stop(hsla(top.mix(black, 0.85)), 0.0),
            linear_color_stop(hsla(bottom.mix(black, 0.55)), 1.0),
        );
        let url = feed.url;
        div()
            .id(("bp-feed", i))
            .flex()
            .flex_col()
            .justify_end()
            .w(px(96.0))
            .h(px(160.0))
            .p(px(10.0))
            .rounded(manifold_ui::rpx(tokens::RADIUS_MD))
            .bg(wash)
            .border_1()
            .border_color(hsla(white.with_alpha(0.08)))
            .cursor_pointer()
            .hover(move |s| s.border_color(hsla(white.with_alpha(0.6))))
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(white.with_alpha(0.75)))
                    .child(feed.site),
            )
            .child(
                div()
                    .text_size(px(tokens::UI_FONT_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(white))
                    .child(feed.name),
            )
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| this.navigate(url, window, cx)),
            )
    });
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(18.0))
        .child(div().flex().flex_wrap().justify_center().gap(px(6.0)).children(ports))
        .children(recents)
        .child(div().flex().flex_wrap().justify_center().gap(px(8.0)).children(feeds))
}

/// How wide the size chip is with `label` whole ([`tag`]'s padding and border around it).
fn chip_width(label: &'static str, window: &Window) -> f32 {
    let run = window.text_style().to_run(label.len());
    let size = px(tokens::UI_FONT_SM);
    let line = window.text_system().shape_line(label.into(), size, &[run], None);
    f32::from(line.width.ceil()) + 14.0
}

/// A toolbar button (`.pane-btn`): faint while it cannot act.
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
        .rounded(manifold_ui::rpx(5.0))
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

/// A small tag (`.pane-tag`): the "Local" badge and the preview size.
fn tag(d: Stateful<Div>, t: &ChromeTheme) -> Stateful<Div> {
    d.flex_none()
        .px(px(6.0))
        .rounded(manifold_ui::rpx(8.0))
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

/// Why Linux without a working WebKit sandbox has no page (#502): bubblewrap and xdg-dbus-proxy
/// missing, or bubblewrap refused its user namespace.
#[cfg(all(target_os = "linux", page))]
const NO_SANDBOX: &str = "Browser panes need a working bubblewrap sandbox.";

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
    manifold_core::flags::set_page_support(yes);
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
    use manifold_core::page_files::HtmlFile;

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
        cx.update(manifold_ui::init);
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
        overlay: Entity<manifold_ui::OverlayHost>,
        pane: Entity<BrowserPane>,
        width: f32,
    }

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pane = div().w(px(self.width)).h(px(400.0)).child(self.pane.clone());
            manifold_ui::window_root(pane, &self.overlay)
        }
    }

    /// A pane on a loaded local page with every button of the bar, its preview `device`.
    fn narrow_pane(
        device: Device,
        cx: &mut TestAppContext,
    ) -> (Entity<Narrow>, &mut VisualTestContext) {
        cx.update(manifold_ui::init);
        let local = "http://localhost:5173/";
        let (host, cx) = cx.add_window_view(|window, cx| Narrow {
            overlay: manifold_ui::OverlayHost::install(window, cx),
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
            p.made = Made::Gone;
            cx.notify();
        });
        let overlay = host.update(cx, |h, _| h.overlay.clone());
        let hovered = |at: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay = std::time::Duration::from_millis(
                manifold_core::timers::TooltipClock::DELAY_MS + 20,
            );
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

    /// #691: a leaf on an HTML file, as the app starts again, has its folder served again.
    #[gpui::test]
    fn a_file_leaf_is_served_from_its_folder_again(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let file = html_file(&site.join("a.html"), &[]).unwrap();
        let (pane, cx) = pane_on(&file.url(), cx);
        pane.update(cx, |p, _| p.load());
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert_eq!(p.url(), file.url());
            assert_eq!(p.files.as_ref().map(|s| s.folder()), Some(file.folder.as_path()));
            assert_eq!((p.shown.error.as_deref(), p.shown.missing), (None, false));
        });
    }

    /// #691: a leaf on an HTML file that is gone (another device's) says so in its one line.
    #[gpui::test]
    fn a_file_leaf_whose_file_is_gone_says_so(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let gone = HtmlFile { folder: site, name: "gone.html".into() }.url();
        let (pane, cx) = pane_on(&gone, cx);
        pane.update(cx, |p, _| {
            p.made = Made::Ready;
            p.load();
        });
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert!(p.files.is_none());
            let (line, tip) = p.note().expect("a line in the stage");
            assert_eq!((line, tip.to_string()), ("File not found", gone.clone()));
        });
    }

    /// #691: a leaf on another device's file (a Mac's path on Windows, and the other way) keeps
    /// its address, so no save syncs an empty one back, and says the file is not found.
    #[gpui::test]
    fn a_file_leaf_from_another_device_says_file_not_found(cx: &mut TestAppContext) {
        let theirs =
            if cfg!(windows) { "file:///Users/me/m/a.html" } else { "file:///C:/m/a.html" };
        let (pane, cx) = pane_on(theirs, cx);
        pane.update(cx, |p, _| {
            p.made = Made::Ready;
            p.load();
        });
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert_eq!(p.url(), theirs);
            let (line, tip) = p.note().expect("a line in the stage");
            assert_eq!((line, tip.to_string()), ("File not found", theirs.to_owned()));
        });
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
    /// and the recent list would then hold.
    #[gpui::test]
    fn a_files_page_is_shared_with_no_other_address(cx: &mut TestAppContext) {
        let (_top, site) = mockups();
        let file = html_file(&site.join("a.html"), &[]).unwrap().url();
        let local = "http://localhost:5173/";
        let (pane, cx) = pane_on("", cx);
        pane.update(cx, |p, _| {
            // A page that loaded nothing takes a file as it is; a local server's page takes none.
            assert!(!p.needs_new_page(None, local) && !p.needs_new_page(None, &file));
            p.shown.url = local.into();
            assert!(p.needs_new_page(None, &file) && !p.needs_new_page(None, "http://[::1]:3000/"));
            assert!(p.needs_new_page(None, "https://www.youtube.com/"), "another profile");
            assert_eq!(p.address_of(local).as_deref(), Some(local));
            // On a file: nothing else in its page, and no address but a file's of its folder.
            p.state.url = file.clone();
            p.load();
            assert!(p.needs_new_page(None, local) && p.needs_new_page(None, &file));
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
        let offers = |p: &BrowserPane, cx: &Context<BrowserPane>| {
            let named = |i: &MenuItem| match i {
                MenuItem::Item { label, .. } => label.as_ref() == "Open in system browser",
                _ => false,
            };
            p.more_items(cx).iter().any(named)
        };
        pane.update_in(cx, |p, window, cx| {
            p.made = Made::Ready;
            p.load();
            // The user clicked on to b.html: the leaf stays on the file the agent opened.
            p.page_went(other.clone(), cx);
            assert_eq!((p.shown.url.as_str(), p.url()), (other.as_str(), opened.as_str()));
            p.reload_for_agent(window, cx);
            assert_eq!((p.shown.url.as_str(), p.reloads), (opened.as_str(), 1));
            // After a failed load too: the page the agent names, not what the address bar says.
            p.shown.error = Some("refused".into());
            p.field.update(cx, |f, cx| f.set_text("localhost:9", cx));
            p.reload_for_agent(window, cx);
            assert_eq!((p.url(), p.shown.error.as_deref()), (opened.as_str(), None));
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
}
