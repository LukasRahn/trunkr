//! A browser pane's page on Linux under X11: WebKitGTK (the system's WebKit) in a borderless GTK
//! window that is reparented into gpui's X11 window, locked down as the Windows and macOS pages:
//! - its web context is the pane's [`Store`]: the shared one keeps its logins, its files in the
//!   data folder's `browser-panes/feeds` ([`kept_context`]); a file's page has one that nothing
//!   keeps (`WebContext::new_ephemeral`), new for every page;
//! - no bridge into the page (no script message handlers, no injected scripts, no web extension),
//!   no inspector, no context menu, no JavaScript dialogs, no printing, no file chooser, no file
//!   dropped onto it;
//! - every permission request refused (autoplay is a website policy, allowed), downloads
//!   cancelled, a new window only after a click and as a tab of the app's (one that would talk back
//!   to the page loads in its place), no credential prompt, no full screen;
//! - the top frame and every frame inside it go where [`Guard`] lets them, through every redirect.
//!   WebKitGTK's policy decision does not say which frame navigates, so it lets through what either
//!   rule allows and the top frame is judged again as its load starts, is redirected and commits
//!   ([`guard_top_frame`]); a top-frame load that fails the check is stopped. Every other request
//!   is judged by the rule list WebKit compiles ([`webkit_rules`]): nothing nearer to this computer
//!   than the page itself. A page without that list is no page.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (its
//! sandbox has to hold then: WebKit's bubblewrap one, which every context here switches on, #502),
//! and what [`trunkr_core::browser_pane`] names as known limits.
//!
//! Wayland has no way to put another program's surface into gpui's window, and without `bwrap` and
//! `xdg-dbus-proxy` the sandbox cannot run: there the pane says why, and the ways in are hidden
//! ([`supported`]). A `bwrap` that is installed but refused ([`sandbox_works`]) makes no page.
//!
//! GTK runs on gpui's main thread: [`Page::open`] starts it once and a timer of the app runs its
//! pending events ([`pump`]). Every call and callback runs there; a callback only sends a
//! [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_ulong, c_void};
use std::path::Path;
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use async_channel::Sender;
use gpui::{App, Bounds, Pixels, Window};
use gtk::gio::{self, TlsCertificateFlags};
use gtk::glib::translate::{ToGlibPtr, from_glib_full};
use gtk::glib::{self, Propagation, gobject_ffi};
use gtk::prelude::*;
use trunkr_core::browser_pane::{CertificateWhy, LoadError, Store, Zone, webkit_rules};
use trunkr_core::page_asks::{Answer, AskId};
use webkit2gtk::{
    AuthenticationRequestExt, AutoplayPolicy, DownloadExt, FileChooserRequestExt, LoadEvent,
    NavigationAction, NavigationPolicyDecision, NavigationPolicyDecisionExt, NetworkError,
    PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType, PolicyError,
    ResponsePolicyDecision, ResponsePolicyDecisionExt, ScriptDialogType, SettingsExt,
    URIRequestExt, UserContentManager, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager, WebsiteDataManagerExtManual, WebsiteDataTypes, WebsitePolicies,
    ffi as webkit,
};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
use x11rb::rust_connection::RustConnection;

use super::guard::{
    Chords, Done, Guard, Known, Loads, NO_RULES, PageEvent, PageState, Redirect, Wish, is_blank,
};

// Exported by libgdk-3, which gtk links already: the X window behind a GDK window.
unsafe extern "C" {
    fn gdk_x11_window_get_xid(window: *mut gtk::gdk::ffi::GdkWindow) -> c_ulong;
}

/// The id of gpui's X11 window, or `None` under Wayland (or without a window handle).
pub fn x11_window(window: &Window) -> Option<u32> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        _ => None,
    }
}

/// Whether this session can show a page: WebKit's sandbox is installed ([`sandbox_installed`]) and
/// gpui draws on X11. Checked against the app's first window; until then, whether a Wayland
/// display is named at all.
pub fn supported(window: Option<&Window>) -> bool {
    sandbox_installed()
        && match window {
            Some(window) => x11_window(window).is_some(),
            None => std::env::var_os("WAYLAND_DISPLAY").is_none_or(|d| d.is_empty()),
        }
}

/// The programs WebKit's sandbox starts a web process through (#502).
const SANDBOX_TOOLS: [&str; 2] = ["bwrap", "xdg-dbus-proxy"];

/// Whether WebKit's sandbox programs are installed: a PATH lookup, cheap enough for the start.
fn sandbox_installed() -> bool {
    SANDBOX_TOOLS.iter().all(|p| trunkr_term::which(p).is_some())
}

/// Whether WebKit's sandbox really runs here, tried once per run. Installed, `bwrap` may still be
/// refused its namespaces (Ubuntu's AppArmor restriction), and WebKit then crashes the whole app at
/// its first page; this run asks for the same namespaces, so it fails the same way.
pub fn sandbox_works() -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    *WORKS.get_or_init(|| {
        let Some(bwrap) = trunkr_term::which("bwrap").filter(|_| sandbox_installed()) else {
            return false;
        };
        // WebKit unshares pid, ipc, uts and net too: a namespace refused there must fail here.
        let child = Command::new(bwrap)
            .args(["--unshare-all", "--ro-bind", "/", "/", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { return false };
        // This runs on the UI thread: a bwrap that hangs counts as not working, not as a freeze.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    })
}

thread_local! {
    /// GTK started (or failed to), and the app's timer runs its events.
    static GTK: RefCell<Option<Result<(), String>>> = const { RefCell::new(None) };
    /// The persistent contexts by their folders, each made on first use.
    static KEPT: RefCell<Vec<(String, WebContext)>> = const { RefCell::new(Vec::new()) };
    /// The rule list, compiled at the first page of a run and never given back.
    static COMPILED: Cell<*mut webkit::WebKitUserContentFilter> = const { Cell::new(null_mut()) };
    /// The connection the pages are reparented and focused through.
    static X11: RefCell<Option<Rc<RustConnection>>> = const { RefCell::new(None) };
}

/// Starts GTK on this (gpui's main) thread, on X11, and the timer that runs its events.
fn start_gtk(cx: &mut App) -> Result<(), String> {
    GTK.with(|gtk_state| {
        if let Some(done) = gtk_state.borrow().as_ref() {
            return done.clone();
        }
        // gpui is on X11 here; GTK must be too, or it cannot live in gpui's window.
        gtk::gdk::set_allowed_backends("x11");
        let done = gtk::init().map_err(|e| format!("GTK: {e}"));
        if done.is_ok() {
            cx.spawn(async move |cx| pump(cx).await).detach();
        }
        *gtk_state.borrow_mut() = Some(done.clone());
        done
    })
}

/// Runs GTK's pending events every few milliseconds, as long as the app runs.
async fn pump(cx: &mut gpui::AsyncApp) {
    loop {
        cx.background_executor().timer(Duration::from_millis(8)).await;
        let mut budget = 200;
        while budget > 0 && gtk::events_pending() {
            gtk::main_iteration_do(false);
            budget -= 1;
        }
    }
}

fn x11() -> Result<Rc<RustConnection>, String> {
    X11.with(|slot| {
        if let Some(conn) = slot.borrow().as_ref() {
            return Ok(conn.clone());
        }
        let (conn, _) = RustConnection::connect(None).map_err(|e| format!("X11: {e}"))?;
        let conn = Rc::new(conn);
        *slot.borrow_mut() = Some(conn.clone());
        Ok(conn)
    })
}

/// The persistent context whose files are in `folder`'s `name`.
fn kept_context(folder: &Path, name: String) -> Result<WebContext, String> {
    KEPT.with(|made| {
        if let Some((_, ctx)) = made.borrow().iter().find(|(n, _)| *n == name) {
            return Ok(ctx.clone());
        }
        let base = folder.join(&name);
        let manager = WebsiteDataManager::builder()
            .base_data_directory(base.join("data").to_string_lossy().into_owned())
            .base_cache_directory(base.join("cache").to_string_lossy().into_owned())
            .build();
        let ctx = WebContext::with_website_data_manager(&manager);
        lock_context(&ctx)?;
        made.borrow_mut().push((name, ctx.clone()));
        Ok(ctx)
    })
}

/// Puts the rule list on a page's `rules`, compiled at the first one of a run; only then is the
/// page ready. The safe binding leaves the list's store out, so it is called as in C.
fn rule_then_ready(
    folder: &Path,
    rules: UserContentManager,
    guard: Rc<Guard>,
) -> Result<(), String> {
    /// The list is compiled, or not: `data` is the box [`rule_then_ready`] made for this call.
    unsafe extern "C" fn compiled(
        store: *mut gobject_ffi::GObject,
        result: *mut gio::ffi::GAsyncResult,
        data: *mut c_void,
    ) {
        // SAFETY: GIO calls this once with the pointer it was given, and `store` and `result` live
        // for the call. The list is ours from here on; `COMPILED` keeps it.
        unsafe {
            let (rules, guard) = *Box::from_raw(data.cast::<(UserContentManager, Rc<Guard>)>());
            let mut error = null_mut();
            let list = webkit::webkit_user_content_filter_store_save_finish(
                store.cast(),
                result,
                &mut error,
            );
            if list.is_null() {
                if !error.is_null() {
                    let error: glib::Error = from_glib_full(error);
                    log::error!("browser pane: the rule list: {error}");
                }
                return guard.send(PageEvent::Failed(NO_RULES.into()));
            }
            webkit::webkit_user_content_manager_add_filter(rules.to_glib_none().0, list);
            COMPILED.set(list);
            guard.send(PageEvent::Ready);
        }
    }

    let list = COMPILED.get();
    if !list.is_null() {
        // SAFETY: the list lives as long as the app; the manager takes a reference of its own.
        unsafe { webkit::webkit_user_content_manager_add_filter(rules.to_glib_none().0, list) };
        guard.send(PageEvent::Ready);
        return Ok(());
    }
    let folder = folder.join("rules");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let at = CString::new(folder.to_string_lossy().into_owned()).map_err(|e| e.to_string())?;
    let text = glib::Bytes::from_owned(webkit_rules());
    let data = Box::into_raw(Box::new((rules, guard)));
    // SAFETY: every pointer lives through the call; WebKit takes references of its own to the store
    // and the text, and gives `data` to `compiled`.
    unsafe {
        let store = webkit::webkit_user_content_filter_store_new(at.as_ptr());
        webkit::webkit_user_content_filter_store_save(
            store,
            c"trunkr-near".as_ptr(),
            text.to_glib_none().0,
            null_mut(),
            Some(compiled),
            data.cast(),
        );
        gobject_ffi::g_object_unref(store.cast());
    }
    Ok(())
}

/// Locks `ctx` down before it has a page: its web processes run in WebKit's bubblewrap sandbox,
/// which WebKitGTK 4.1 leaves off unless asked (#502), and no download of a page lands anywhere.
/// `Err` where the sandbox cannot run ([`sandbox_works`]): no page then, not a crash.
fn lock_context(ctx: &WebContext) -> Result<(), String> {
    if !sandbox_works() {
        return Err("WebKit's sandbox (bubblewrap) cannot run here".into());
    }
    ctx.set_sandbox_enabled(true);
    ctx.connect_download_started(|_, download| download.cancel());
    Ok(())
}

/// The inspector of a page in an unmanaged window is not built here yet: the pane's menu does not
/// offer it.
pub const DEV_TOOLS: bool = false;
/// A failed load leaves the page before it as it was.
pub const ERROR_IS_A_PAGE: bool = false;
/// The page is a window over gpui's: it hides while something of the app lies over it.
pub const LIES_UNDER: bool = false;
/// A certificate WebKit refuses has no way past it here.
pub const MAY_TRUST: bool = false;
/// Picking an element needs a world of the app's own in the page.
pub const PICKS: bool = false;
/// What [`Page::console`] hears.
pub const CONSOLE: &str = "not read here";

/// Whether `url` shows past a certificate the user waved through ([`MAY_TRUST`]).
pub fn is_unchecked(_store: &Store, _url: &str) -> bool {
    false
}

/// Whether every [`Store`] is one of its own: a folder each.
pub fn keeps_apart() -> bool {
    true
}

/// Empties the store of a page that is closed for it.
pub struct Emptier(Option<WebsiteDataManager>);

impl Emptier {
    pub fn of(page: Rc<Page>) -> Emptier {
        Emptier(page.view.website_data_manager())
    }

    /// Takes everything out of the store. `told` hears whether it is empty; nothing, where the
    /// engine names no store.
    pub fn empty(&self, told: Sender<bool>) {
        let Some(store) = &self.0 else { return };
        let done = move |result: Result<(), glib::Error>| {
            if let Err(e) = &result {
                log::error!("browser pane: its data is not cleared: {e}");
            }
            let _ = told.try_send(result.is_ok());
        };
        // Whatever its age.
        let ever = glib::TimeSpan(0);
        store.clear(WebsiteDataTypes::ALL, ever, gio::Cancellable::NONE, done);
    }
}

/// Deletes the context claude.ai had for itself in older versions (#691): its pages are in the
/// shared one now.
pub fn forget_claude(folder: &Path) {
    let old = folder.join("claude");
    std::thread::spawn(move || std::fs::remove_dir_all(old));
}

/// Where a page goes: the window's logical pixels and gpui's scale, and its zoom.
pub type Placement = ((Bounds<Pixels>, f32), f64);

/// One pane's page. Dropping it closes the page.
pub struct Page {
    /// gpui's X11 window, which holds the page's.
    parent: u32,
    window: gtk::Window,
    view: WebView,
    x11: Rc<RustConnection>,
    guard: Rc<Guard>,
    focused: Rc<Cell<bool>>,
    store: Store,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<Placement>>,
}

impl Page {
    /// Makes a page in gpui's X11 window `parent`, in the context of `store` (its files in
    /// `folder`); [`PageEvent::Ready`] follows once the rule list is on it.
    pub fn open(
        parent: u32,
        folder: &Path,
        store: Store,
        known: Known,
        loads: &Rc<Loads>,
        _chords: Chords,
        events: Sender<PageEvent>,
        cx: &mut App,
    ) -> Result<Page, String> {
        start_gtk(cx)?;
        let x11 = x11()?;
        let context = match store.linux_folder() {
            Some(name) => kept_context(folder, name)?,
            None => {
                let ctx = WebContext::new_ephemeral();
                lock_context(&ctx)?;
                ctx
            }
        };
        let settings = webkit2gtk::Settings::new();
        settings.set_enable_developer_extras(false);
        settings.set_javascript_can_open_windows_automatically(false);
        settings.set_enable_fullscreen(false);
        settings.set_enable_media_stream(false);
        settings.set_enable_webrtc(false);
        settings.set_enable_back_forward_navigation_gestures(false);
        settings.set_enable_write_console_messages_to_stdout(false);
        // Autoplay alone is allowed: a feed starts the next video on a wheel swipe, no gesture.
        settings.set_media_playback_requires_user_gesture(false);
        let policies = WebsitePolicies::builder().autoplay(AutoplayPolicy::Allow).build();
        let rules = UserContentManager::new();
        let view = WebView::builder()
            .web_context(&context)
            .user_content_manager(&rules)
            .settings(&settings)
            .website_policies(&policies)
            .build();
        let guard = Guard::new(known, loads, events.clone());
        let focused = Rc::new(Cell::new(false));
        lock_down(&view, &guard);
        // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
        view.drag_dest_unset();

        // An unmanaged window (no window manager frame, no taskbar entry), put into gpui's.
        let window = gtk::Window::new(gtk::WindowType::Popup);
        window.set_decorated(false);
        window.set_accept_focus(true);
        window.add(&view);
        window.realize();
        let xid = window
            .window()
            // SAFETY: a realized GDK window of the X11 backend, alive while `window` is.
            .map(|w| unsafe { gdk_x11_window_get_xid(w.to_glib_none().0) } as u32)
            .ok_or("GTK made no X window")?;
        // GDK made the window over its own connection: the server knows it once that is through.
        // A failed reparent is no page: the window would show over other programs once placed.
        window.display().sync();
        let reparented = x11
            .reparent_window(xid, parent, 0, 0)
            .map_err(|e| e.to_string())
            .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
        if let Err(e) = reparented {
            // SAFETY: the window is ours alone and never used again.
            unsafe { window.destroy() };
            return Err(format!("X11: {e}"));
        }

        // A click on the page gives it the keyboard: nothing else does, the window is unmanaged.
        let (tx, mark, conn) = (events.clone(), focused.clone(), x11.clone());
        view.connect_button_press_event(move |_, _| {
            if !mark.get() {
                let _ = conn.set_input_focus(InputFocus::PARENT, xid, x11rb::CURRENT_TIME);
                let _ = conn.flush();
                mark.set(true);
                let _ = tx.try_send(PageEvent::Focus(true));
            }
            Propagation::Proceed
        });
        let (tx, mark) = (events.clone(), focused.clone());
        window.connect_focus_out_event(move |_, _| {
            if mark.replace(false) {
                let _ = tx.try_send(PageEvent::Focus(false));
            }
            Propagation::Proceed
        });

        let page = Page {
            parent,
            window,
            view,
            x11,
            guard: guard.clone(),
            focused,
            store,
            placed: Cell::new(None),
        };
        // Nothing is loaded before: a rule must not be missing.
        rule_then_ready(folder, rules, guard)?;
        Ok(page)
    }

    /// The store it was made in: a page of another one needs another `Page`.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Its downloads are another pane's from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        self.guard.loads_go_to(loads);
    }

    /// The address of the page shown, by what came: a script never changes its host.
    pub fn committed(&self) -> String {
        self.guard.page()
    }

    /// Loads `url`, which the user typed or picked and the caller has judged
    /// ([`trunkr_core::browser_pane`]); the guard judges every navigation again.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.guard.ask(url, zone);
        self.view.load_uri(url);
    }

    pub fn back(&self) {
        self.view.go_back();
    }

    pub fn forward(&self) {
        self.view.go_forward();
    }

    pub fn reload(&self) {
        self.view.reload();
    }

    pub fn stop(&self) {
        self.view.stop_loading();
    }

    /// Reload past the cache.
    pub fn hard_reload(&self) {
        self.view.reload_bypass_cache();
    }

    /// The user's answer to a question of the page.
    pub fn answer(&self, id: AskId, answer: Answer) {
        self.guard.answer(id, answer);
    }

    /// Whether the page may lead to `url` without a question.
    pub fn leads_to(&self, url: &str) -> bool {
        self.guard.leads_to(url)
    }

    /// Not here ([`MAY_TRUST`]).
    pub fn trust_host(&self) {}

    /// The next match of `text` in the page (the one before, not `forward`), round its end.
    /// WebKit selects it; how many there are nobody hears.
    pub fn find(&self, text: &str, forward: bool) {
        if text.is_empty() {
            return self.end_find();
        }
        self.script(&super::find_script(text, forward));
    }

    /// Nothing is looked for any more.
    pub fn end_find(&self) {
        self.script("getSelection().removeAllRanges()");
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        self.view.evaluate_javascript(js, None, None, None::<&gtk::gio::Cancellable>, |_| {});
    }

    /// Nothing runs in a page of WebKit's yet: no value.
    pub fn run(&self, _js: &str, done: Done<Option<String>>) {
        done(None);
    }

    /// No picture of a page yet.
    pub fn picture(&self, _at: Option<[f64; 4]>, done: Done<Option<Vec<u8>>>) {
        done(None);
    }

    /// Nothing is heard of a page's console yet.
    pub fn console(&self, done: Done<Vec<String>>) {
        done(Vec::new());
    }

    /// Not here ([`DEV_TOOLS`]).
    pub fn dev_tools(&self) {}

    /// Whether it plays a sound.
    pub fn plays(&self) -> bool {
        self.view.is_playing_audio()
    }

    /// Its address, title and history.
    pub fn state(&self) -> Option<PageState> {
        Some(PageState {
            url: self.view.uri().map(|u| u.to_string()).unwrap_or_default(),
            title: self.view.title().map(|t| t.to_string()).unwrap_or_default(),
            can_back: self.view.can_go_back(),
            can_forward: self.view.can_go_forward(),
        })
    }

    /// Puts the page at `at` (the window's logical pixels and gpui's scale) at `zoom`, or hides it.
    /// A page that had the keyboard gives it back to gpui's window as it hides, so a dialog over
    /// it gets Enter and Esc. The pane never shows it beneath something ([`LIES_UNDER`]).
    pub fn place(&self, at: Option<Placement>, _under: bool, _over: &[(Bounds<Pixels>, f32)]) {
        if self.placed.get() == at {
            return;
        }
        self.placed.set(at);
        let Some(((b, scale), zoom)) = at else {
            self.release_keys();
            self.window.hide();
            return;
        };
        // gpui's X11 window counts device pixels; GTK its own units, `gtk_scale` of them each.
        let gtk_scale = self.window.scale_factor().max(1) as f32;
        let unit = |v: Pixels| (f32::from(v) * scale / gtk_scale).round() as i32;
        let (x, y) = (unit(b.origin.x), unit(b.origin.y));
        let (w, h) = (unit(b.size.width).max(1), unit(b.size.height).max(1));
        self.window.move_(x, y);
        self.window.resize(w, h);
        self.view.set_zoom_level(zoom * f64::from(scale / gtk_scale));
        if !self.window.is_visible() {
            self.window.show_all();
        }
    }

    pub fn mute(&self, muted: bool) {
        self.view.set_is_muted(muted);
    }

    /// The window moved: the page moves with it, being a part of it.
    pub fn moved(&self) {}

    /// Whether the page has the keyboard.
    pub fn focused(&self) -> bool {
        self.focused.get()
    }

    /// The keyboard to the page, as a click on it gives it.
    pub fn take_keys(&self) {
        let xid = self
            .window
            .window()
            // SAFETY: as in [`Page::open`]: the window is realized as long as the page lives.
            .map(|w| unsafe { gdk_x11_window_get_xid(w.to_glib_none().0) } as u32);
        if let Some(xid) = xid.filter(|_| !self.focused.replace(true)) {
            let _ = self.x11.set_input_focus(InputFocus::PARENT, xid, x11rb::CURRENT_TIME);
            let _ = self.x11.flush();
            self.view.grab_focus();
            self.guard.send(PageEvent::Focus(true));
        }
    }

    /// The keyboard back to gpui's window, if the page has it: a click on the app never reaches the
    /// page, so the app takes it back itself.
    pub fn release_keys(&self) {
        if self.focused.replace(false) {
            let _ = self.x11.set_input_focus(InputFocus::PARENT, self.parent, x11rb::CURRENT_TIME);
            let _ = self.x11.flush();
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.guard.no_more();
        self.release_keys();
        self.view.stop_loading();
        // SAFETY: the window is ours alone; nothing of it is used after this.
        unsafe { self.window.destroy() };
    }
}

/// Judges the top frame's load as it is now: one that may not go there is stopped, and the pane
/// hears of it. Whether it may go on.
fn guard_top_frame(view: &WebView, guard: &Guard, redirect: Redirect, clicked: bool) -> bool {
    let to = view.uri().map(|u| u.to_string()).unwrap_or_default();
    let may = guard.top(&to, redirect, clicked);
    if !may {
        view.stop_loading();
    }
    may
}

/// Why a load failed; `None` for one that was only stopped, replaced by another or refused by the
/// guard.
fn load_error(error: &glib::Error) -> Option<LoadError> {
    if error.matches(NetworkError::Cancelled)
        || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
    {
        return None;
    }
    // WebKit hands on what its network library said, in words.
    let text = error.message().to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    Some(if says(&["refused"]) {
        LoadError::Refused
    } else if says(&["resolv", "name or service not known"]) {
        LoadError::NoHost
    } else if says(&["timed out", "timeout"]) {
        LoadError::Timeout
    } else if says(&["network is unreachable", "network unreachable"]) {
        LoadError::Offline
    } else if says(&["reset", "terminated unexpectedly", "closed"]) {
        LoadError::Reset
    } else if says(&["too many redirects"]) {
        LoadError::Redirects
    } else {
        let raw: *const glib::ffi::GError = error.to_glib_none().0;
        // SAFETY: the pointer is `error`'s own.
        LoadError::Other(unsafe { (*raw).code })
    })
}

/// The first reason of those GIO gives for not taking a certificate.
fn certificate_why(why: TlsCertificateFlags) -> CertificateWhy {
    if why.contains(TlsCertificateFlags::REVOKED) {
        CertificateWhy::Revoked
    } else if why.contains(TlsCertificateFlags::EXPIRED) {
        CertificateWhy::Expired
    } else if why.contains(TlsCertificateFlags::BAD_IDENTITY) {
        CertificateWhy::Name
    } else if why.contains(TlsCertificateFlags::UNKNOWN_CA) {
        CertificateWhy::Untrusted
    } else {
        CertificateWhy::Invalid
    }
}

/// How the user asked for the new window of `action`.
fn wish_of(action: Option<&NavigationAction>) -> Wish {
    const MIDDLE: u32 = 2;
    let Some(action) = action else { return Wish::default() };
    let ctrl = action.modifiers() & gtk::gdk::ModifierType::CONTROL_MASK.bits() != 0;
    Wish {
        clicked: action.is_user_gesture(),
        background: ctrl || action.mouse_button() == MIDDLE,
        ..Wish::default()
    }
}

/// The handlers that make the page harmless and tell the pane what it does.
fn lock_down(view: &WebView, guard: &Rc<Guard>) {
    // Navigations: what either the top-frame or the frame rule allows (WebKitGTK does not say
    // which frame); the top frame is judged again by `guard_top_frame`.
    let clicked = Rc::new(Cell::new(false));
    let (judge, click) = (guard.clone(), clicked.clone());
    view.connect_decide_policy(move |view, decision, kind| {
        let mut action = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|nav| nav.navigation_action());
        let redirected = action.as_mut().is_some_and(|a| a.is_redirect());
        let to = action.as_ref().and_then(|a| a.request()).and_then(|r| r.uri());
        let to = to.map(|u| u.to_string()).unwrap_or_default();
        let by_user = action.as_ref().is_some_and(|a| a.is_user_gesture());
        match kind {
            PolicyDecisionType::NavigationAction => {
                click.set(by_user);
                let redirect = if redirected { Redirect::Yes } else { Redirect::No };
                if judge.any_frame(&to, redirect) {
                    decision.use_();
                } else {
                    decision.ignore();
                    // Refused again, and with a word or a page of its own: the user clicked.
                    if by_user {
                        judge.top(&to, redirect, true);
                    }
                }
            }
            // What the page cannot show would be a download: refused.
            PolicyDecisionType::Response => {
                let shows = decision
                    .downcast_ref::<ResponsePolicyDecision>()
                    .is_some_and(|r| r.is_mime_type_supported());
                if shows { decision.use_() } else { decision.ignore() }
            }
            // A link that asks for a new window never reaches `create`.
            PolicyDecisionType::NewWindowAction => {
                decision.ignore();
                if judge.new_window(&to, &wish_of(action.as_ref())) && !is_blank(&to) {
                    view.load_uri(&to);
                }
            }
            _ => decision.ignore(),
        }
        true
    });
    // A script's popup likewise.
    let judge = guard.clone();
    view.connect_create(move |view, action| {
        let to = action.request().and_then(|r| r.uri()).map(|u| u.to_string()).unwrap_or_default();
        if judge.new_window(&to, &wish_of(Some(action))) && !is_blank(&to) {
            view.load_uri(&to);
        }
        None
    });
    // No credential prompt (an https iframe answering 401).
    view.connect_authenticate(|_, request| {
        request.cancel();
        true
    });
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    view.connect_context_menu(|_, _, _, _| true);
    // Unanswered, a dialog is cancelled; a `beforeunload` one would keep the page from leaving.
    view.connect_script_dialog(|_, dialog| {
        if dialog.dialog_type() == ScriptDialogType::BeforeUnloadConfirm {
            dialog.confirm_set_confirmed(true);
        }
        true
    });
    view.connect_print(|_, _| true);
    view.connect_show_notification(|_, _| true);
    view.connect_run_file_chooser(|_, request| {
        request.cancel();
        true
    });
    view.connect_enter_fullscreen(|_| true);

    // What the pane shows of it, and the top frame's guard as a load goes on. How the load under
    // way failed, until WebKit says it ended; `Some(None)` for one that was only stopped.
    let failed: Rc<Cell<Option<Option<LoadError>>>> = Rc::default();
    let (judge, end) = (guard.clone(), failed.clone());
    view.connect_load_changed(move |view, event| {
        // The empty page a refused one is replaced with.
        if view.uri().is_some_and(|uri| uri == "about:blank") {
            return;
        }
        match event {
            LoadEvent::Started => {
                end.set(None);
                if guard_top_frame(view, &judge, Redirect::No, clicked.replace(false)) {
                    judge.started();
                }
            }
            LoadEvent::Redirected => {
                if guard_top_frame(view, &judge, Redirect::Yes, false) {
                    judge.started();
                }
            }
            LoadEvent::Committed => {
                // A commit at an address nobody judged is the guard's backstop: nothing of it
                // stays shown.
                let judged = view.uri().is_some_and(|uri| uri == judge.under_way());
                if judged || guard_top_frame(view, &judge, Redirect::Yes, false) {
                    judge.committed(true);
                } else {
                    view.load_uri("about:blank");
                }
            }
            LoadEvent::Finished => match end.take() {
                None => judge.send(PageEvent::Loaded(Ok(()))),
                Some(Some(error)) => judge.send(PageEvent::Loaded(Err(error))),
                Some(None) => judge.stopped(),
            },
            _ => {}
        }
    });
    let end = failed.clone();
    view.connect_load_failed_with_tls_errors(move |_, _, _, why| {
        end.set(Some(Some(LoadError::Certificate(certificate_why(why)))));
        // WebKit goes on to `load-failed`, which then keeps this.
        false
    });
    let end = failed;
    view.connect_load_failed(move |_, _, _, e| {
        if !matches!(end.get(), Some(Some(LoadError::Certificate(_)))) {
            end.set(Some(load_error(e)));
        }
        // Handled: the pane says what went wrong, not a page of WebKit's.
        true
    });
    let tell = guard.clone();
    view.connect_web_process_terminated(move |_, _| {
        tell.send(PageEvent::Loaded(Err(LoadError::Crashed)));
    });
    let tell = guard.clone();
    view.connect_uri_notify(move |_| tell.send(PageEvent::Changed));
    let tell = guard.clone();
    view.connect_title_notify(move |_| tell.send(PageEvent::Changed));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_load_says_why_and_a_cancelled_one_nothing() {
        let cancelled = glib::Error::new(NetworkError::Cancelled, "Load request cancelled");
        assert_eq!(load_error(&cancelled), None);
        let refused = glib::Error::new(
            NetworkError::Transport,
            "Could not connect to localhost: Connection refused",
        );
        assert_eq!(load_error(&refused), Some(LoadError::Refused));
        let both = TlsCertificateFlags::EXPIRED | TlsCertificateFlags::UNKNOWN_CA;
        assert_eq!(certificate_why(both), CertificateWhy::Expired);
    }
}
