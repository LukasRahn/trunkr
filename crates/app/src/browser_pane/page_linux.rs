//! A browser pane's page on Linux under X11: WebKitGTK (the system's WebKit) in a borderless GTK
//! window that is reparented into gpui's X11 window, locked down as the Windows and macOS pages:
//! - its web context is the pane's [`Store`]: the shared one keeps its logins, its files in the
//!   data folder's `browser-panes/feeds` ([`kept_context`]); a file's page has one that nothing
//!   keeps (`WebContext::new_ephemeral`), new for every page;
//! - no bridge into the page (no script message handlers, no web extension): what the app runs in
//!   it, and the one script that hears its errors, are in a world of the app's own
//!   ([`shared::WORLD`]); no printing, no full screen, no file dropped onto it;
//! - camera, microphone, location, the clipboard, a log-in, a script's dialog and a certificate
//!   near this computer are the user's to answer ([`Guard::ask_user`]), every other permission is
//!   refused (autoplay is a website policy, allowed); a new window only after a click, and a real
//!   one only as the pane's pop-up ([`open_popup`]); a file goes into the user's folder ([`receive`]);
//! - the top frame and every frame inside it go where [`Guard`] lets them, through every redirect.
//!   WebKitGTK's policy decision does not say which frame navigates, so it lets through what either
//!   rule allows and the top frame is judged again as its load starts, is redirected and commits
//!   ([`guard_top_frame`]); a top-frame load that fails the check is stopped. Every other request,
//!   a frame's document too, is judged by the rule list WebKit compiles ([`webkit_rules`]): nothing
//!   nearer to this computer than the page itself. A page without that list is no page. That list
//!   does not see what WebRTC sends, so peer connections are off.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (its
//! sandbox has to hold then: WebKit's bubblewrap one, which every context here switches on, #502),
//! and what [`trunkr_core::browser_pane`] names as known limits. And one of its own: a script that
//! sends the page inward is refused without a word, as it may be a frame's.
//!
//! Wayland has no way to put another program's surface into gpui's window, and without `bwrap` and
//! `xdg-dbus-proxy` the sandbox cannot run: there the pane says why, and the ways in are hidden
//! ([`supported`]). A `bwrap` that is installed but refused ([`sandbox_works`]) makes no page.
//!
//! GTK runs on gpui's main thread: [`Page::open`] starts it once and a timer of the app runs its
//! pending events ([`pump`]). Every call and callback runs there; a callback only sends a
//! [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gpui::{App, Bounds, Pixels, Window};
use gtk::gio::{self, TlsCertificateFlags};
use gtk::glib::translate::{ToGlibPtr, from_glib_full};
use gtk::glib::{self, Propagation, gobject_ffi};
use gtk::prelude::*;
use trunkr_core::browser_pane::{
    CertificateWhy, LoadError, NewWindow, Store, Zone, allowed_url, may_trust, new_window,
    webkit_rules,
};
use trunkr_core::held::HeldKeys;
use trunkr_core::page_asks::{
    Answer, Ask, AskId, DialogKind, Permission, clean_line, clean_text, origin_of,
};
use trunkr_core::page_downloads::State;
use trunkr_core::page_keys::spelled;
use webkit2gtk::{
    AuthenticationRequestExt, AuthenticationScheme, AutoplayPolicy, ContextMenu, ContextMenuAction,
    ContextMenuExt, ContextMenuItem, ContextMenuItemExt, Credential, CredentialPersistence,
    Download, DownloadError, DownloadExt, FindControllerExt, FindOptions,
    GeolocationPermissionRequest, HitTestResult, HitTestResultExt, LoadEvent, NavigationAction,
    NavigationPolicyDecision, NavigationPolicyDecisionExt, NavigationType, NetworkError,
    PermissionRequest, PermissionRequestExt, PolicyDecision, PolicyDecisionExt, PolicyDecisionType,
    PolicyError, ResponsePolicyDecision, ResponsePolicyDecisionExt, ScriptDialog, ScriptDialogType,
    SettingsExt, SnapshotOptions, SnapshotRegion, URIRequestExt, URIResponseExt,
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt,
    UserMediaPermissionRequest, UserMediaPermissionRequestExt, UserScript, UserScriptInjectionTime,
    WebContext, WebContextExt, WebInspectorExt, WebView, WebViewExt, WebsiteDataManager,
    WebsiteDataManagerExt, WebsiteDataManagerExtManual, WebsiteDataTypes, WebsitePolicies,
    WindowPropertiesExt, ffi as webkit,
};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
use x11rb::rust_connection::RustConnection;

use super::data::delete_store;
use super::guard::{
    Chords, Done, Guard, Known, Loads, NO_RULES, PageAct, PageEvent, PageState, Redirect, Run,
    Wish, is_blank,
};
use super::trust;
use super::webkit::{self as shared, Matches, Row};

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
    /// The pages there are: a download names its view alone.
    static PAGES: RefCell<Vec<Receives>> = const { RefCell::new(Vec::new()) };
}

/// A page's view, with what judges its downloads.
type Receives = (glib::WeakRef<WebView>, Weak<Guard>, Weak<Notes>);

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
        // A log-in is asked for anew after a start, and never put into the system's keyring.
        manager.set_persistent_credential_storage_enabled(false);
        let ctx = WebContext::with_website_data_manager(&manager);
        lock_context(&ctx)?;
        made.borrow_mut().push((name, ctx.clone()));
        Ok(ctx)
    })
}

/// Puts the rule list on a page's `rules`, compiled at the first one of a run; only then is the
/// page ready.
fn rule_then_ready(
    folder: &Path,
    rules: UserContentManager,
    guard: Rc<Guard>,
) -> Result<(), String> {
    let list = COMPILED.get();
    if !list.is_null() {
        // SAFETY: the list lives as long as the app; the manager takes a reference of its own.
        unsafe { webkit::webkit_user_content_manager_add_filter(rules.to_glib_none().0, list) };
        guard.send(PageEvent::Ready);
        return Ok(());
    }
    compile(folder, c"trunkr-near", webkit_rules(true, Zone::Web), move |list| {
        if list.is_null() {
            return guard.send(PageEvent::Failed(NO_RULES.into()));
        }
        // SAFETY: as above; the list is ours from here on, and `COMPILED` keeps it.
        unsafe { webkit::webkit_user_content_manager_add_filter(rules.to_glib_none().0, list) };
        COMPILED.set(list);
        guard.send(PageEvent::Ready);
    })
}

/// What gets a compiled list, which is its own then: null where WebKit takes none.
type Compiled = Box<dyn FnOnce(*mut webkit::WebKitUserContentFilter)>;

/// Compiles `text` under `name`, in the pages' `folder`, for `then`. The safe binding leaves the
/// lists' store out, so it is called as in C.
fn compile(
    folder: &Path,
    name: &CStr,
    text: String,
    then: impl FnOnce(*mut webkit::WebKitUserContentFilter) + 'static,
) -> Result<(), String> {
    /// The list is compiled, or not: `data` is the box [`compile`] made for this call.
    unsafe extern "C" fn compiled(
        store: *mut gobject_ffi::GObject,
        result: *mut gio::ffi::GAsyncResult,
        data: *mut c_void,
    ) {
        // SAFETY: GIO calls this once with the pointer it was given, and `store` and `result` live
        // for the call.
        unsafe {
            let then = *Box::from_raw(data.cast::<Compiled>());
            let mut error = null_mut();
            let list = webkit::webkit_user_content_filter_store_save_finish(
                store.cast(),
                result,
                &mut error,
            );
            if list.is_null() && !error.is_null() {
                let error: glib::Error = from_glib_full(error);
                log::error!("browser pane: the rule list: {error}");
            }
            then(list);
        }
    }

    let folder = folder.join("rules");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let at = CString::new(folder.to_string_lossy().into_owned()).map_err(|e| e.to_string())?;
    let text = glib::Bytes::from_owned(text);
    let data = Box::into_raw(Box::new(Box::new(then) as Compiled));
    // SAFETY: every pointer lives through the call; WebKit takes references of its own to the store
    // and the text, and gives `data` to `compiled`.
    unsafe {
        let store = webkit::webkit_user_content_filter_store_new(at.as_ptr());
        webkit::webkit_user_content_filter_store_save(
            store,
            name.as_ptr(),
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
/// which WebKitGTK 4.1 leaves off unless asked (#502), and its downloads go through [`receive`].
/// `Err` where the sandbox cannot run ([`sandbox_works`]): no page then, not a crash.
fn lock_context(ctx: &WebContext) -> Result<(), String> {
    if !sandbox_works() {
        return Err("WebKit's sandbox (bubblewrap) cannot run here".into());
    }
    ctx.set_sandbox_enabled(true);
    ctx.connect_download_started(receive);
    Ok(())
}

/// WebKit's own inspector, docked to the page until the user takes it out.
pub const DEV_TOOLS: bool = true;
/// A failed load leaves the page before it as it was.
pub const ERROR_IS_A_PAGE: bool = false;
/// The page is a window over gpui's: it hides while something of the app lies over it.
pub const LIES_UNDER: bool = false;
/// The user may go past a certificate's error where [`may_trust`].
pub const MAY_TRUST: bool = true;
/// What [`Page::console`] hears.
pub const CONSOLE: &str = shared::CONSOLE;

/// How many matches of a search are counted; of more, WebKit says that there are more.
const MOST_MATCHES: u32 = 10_000;

/// An element of a page can be picked.
pub fn picks() -> bool {
    true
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
    std::thread::spawn(move || delete_store(&old));
}

/// Where a page goes: the window's logical pixels and gpui's scale, and its zoom.
pub type Placement = ((Bounds<Pixels>, f32), f64);

/// What the pages of one pane are made with: a pop-up has its opener's.
#[derive(Clone)]
struct Kit {
    /// gpui's X11 window, which holds the pages'.
    parent: u32,
    x11: Rc<RustConnection>,
    store: Store,
    chords: Chords,
    rules: UserContentManager,
    settings: webkit2gtk::Settings,
    policies: WebsitePolicies,
    /// The pages' own folder.
    folder: PathBuf,
}

/// What the handlers of one page keep from one signal to the next.
#[derive(Default)]
struct Notes {
    /// The certificate the last load failed on, where the user may go past it.
    refused: RefCell<Option<(trust::Shown, gio::TlsCertificate)>>,
    matches: RefCell<Matches>,
    /// Where the frame goes that was let go last, but to no empty page.
    target: RefCell<Option<String>>,
    /// The user clicked or typed for what a frame loads.
    clicked: Cell<bool>,
    /// The load under way became a file.
    is_file: Cell<bool>,
    /// The files the policy let go on, by the addresses WebKit may name them by.
    files: RefCell<Vec<[String; 2]>>,
    /// The window the policy let the page have, by its address.
    granted: RefCell<Option<String>>,
    /// A pop-up until WebKit says that it can show.
    popup: RefCell<Option<(Page, Receiver<PageEvent>)>>,
}

/// One pane's page, or its pop-up. Dropping it closes the page.
pub struct Page {
    kit: Kit,
    window: gtk::Window,
    view: WebView,
    guard: Rc<Guard>,
    notes: Rc<Notes>,
    focused: Rc<Cell<bool>>,
    /// The keys pressed in it, or before it got them ([`Self::knows_keys`]).
    keys: Rc<RefCell<HeldKeys>>,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<Placement>>,
    /// The zone whose own rules it has, and how many loads were asked for.
    ruled: Rc<Cell<Zone>>,
    asks: Rc<Cell<usize>>,
    /// The pane has a pop-up as long as this is there.
    _open: Option<Rc<()>>,
}

impl Page {
    /// Makes a page in gpui's X11 window `parent`, in the context of `store` (its files in
    /// `folder`); [`PageEvent::Ready`] follows once the rule list is on it.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        parent: u32,
        folder: &Path,
        store: Store,
        known: Known,
        loads: &Rc<Loads>,
        chords: Chords,
        events: Sender<PageEvent>,
        cx: &mut App,
    ) -> Result<Page, String> {
        if store == Store::Shut {
            return Err("Linux takes no picture of a page yet".into());
        }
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
        settings.set_enable_developer_extras(true);
        // Every window a script asks for comes to the guard, which blocks those without a click.
        settings.set_javascript_can_open_windows_automatically(true);
        settings.set_enable_fullscreen(false);
        settings.set_enable_media_stream(true);
        settings.set_enable_webrtc(false);
        settings.set_enable_back_forward_navigation_gestures(false);
        settings.set_enable_write_console_messages_to_stdout(false);
        // Autoplay alone is allowed: a feed starts the next video on a wheel swipe, no gesture.
        settings.set_media_playback_requires_user_gesture(false);
        let policies = WebsitePolicies::builder().autoplay(AutoplayPolicy::Allow).build();
        let rules = UserContentManager::new();
        rules.add_script(&UserScript::for_world(
            shared::HEARD,
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            shared::WORLD,
            &[],
            &[],
        ));
        let view = WebView::builder()
            .web_context(&context)
            .user_content_manager(&rules)
            .settings(&settings)
            .website_policies(&policies)
            .build();
        let guard = Guard::new(known, loads, events);
        let (content, folder) = (rules.clone(), folder.to_owned());
        let kit = Kit { parent, x11, store, chords, rules: content, settings, policies, folder };
        let folder = kit.folder.clone();
        let page = Page::make(kit, view, guard.clone(), None)?;
        // Nothing is loaded before: a rule must not be missing.
        rule_then_ready(&folder, rules, guard)?;
        Ok(page)
    }

    /// Locks `view` down and puts it into gpui's window, out of sight.
    fn make(
        kit: Kit,
        view: WebView,
        guard: Rc<Guard>,
        open: Option<Rc<()>>,
    ) -> Result<Page, String> {
        let notes: Rc<Notes> = Rc::default();
        let focused = Rc::new(Cell::new(false));
        lock_down(&view, &kit, &guard, &notes, open.is_some());
        // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
        view.drag_dest_unset();

        // An unmanaged window (no window manager frame, no taskbar entry), put into gpui's.
        let window = gtk::Window::new(gtk::WindowType::Popup);
        window.set_decorated(false);
        window.set_accept_focus(true);
        window.add(&view);
        window.realize();
        hear_keys(&window, false);
        let xid = window
            .window()
            // SAFETY: a realized GDK window of the X11 backend, alive while `window` is.
            .map(|w| unsafe { gdk_x11_window_get_xid(w.to_glib_none().0) } as u32)
            .ok_or("GTK made no X window")?;
        // GDK made the window over its own connection: the server knows it once that is through.
        // A failed reparent is no page: the window would show over other programs once placed.
        window.display().sync();
        let reparented = kit
            .x11
            .reparent_window(xid, kit.parent, 0, 0)
            .map_err(|e| e.to_string())
            .and_then(|cookie| cookie.check().map_err(|e| e.to_string()));
        if let Err(e) = reparented {
            // SAFETY: the window is ours alone and never used again.
            unsafe { window.destroy() };
            return Err(format!("X11: {e}"));
        }

        // A click on the page, or on its inspector, gives it the keyboard: nothing else does, the
        // window is unmanaged.
        let (tell, mark, conn) = (guard.clone(), focused.clone(), kit.x11.clone());
        let hears = window.clone();
        let takes_keys = Rc::new(move || {
            if !mark.replace(true) {
                hear_keys(&hears, true);
                let _ = conn.set_input_focus(InputFocus::PARENT, xid, x11rb::CURRENT_TIME);
                let _ = conn.flush();
                tell.send(PageEvent::Focus(true));
            }
        });
        let (click, seen) = (takes_keys.clone(), notes.clone());
        view.connect_button_press_event(move |_, _| {
            click();
            // It moves the selection, where the search would go on: that begins anew.
            seen.matches.take();
            Propagation::Proceed
        });
        if let Some(inspector) = view.inspector() {
            inspector.connect_attach(move |inspector| {
                if let Some(view) = inspector.web_view() {
                    let click = takes_keys.clone();
                    view.connect_button_press_event(move |_, _| {
                        click();
                        Propagation::Proceed
                    });
                }
                false
            });
        }
        let keys = Rc::new(RefCell::new(HeldKeys::default()));
        let (tell, mark, down) = (guard.clone(), focused.clone(), keys.clone());
        window.connect_focus_out_event(move |window, _| {
            hear_keys(window, false);
            down.borrow_mut().forget();
            if mark.replace(false) {
                tell.send(PageEvent::Focus(false));
            }
            Propagation::Proceed
        });
        // The window hears of a key before the page in it.
        let (tell, chords, down) = (guard.clone(), kit.chords.clone(), keys.clone());
        window.connect_key_press_event(move |_, key| {
            let (name, stroke) = stroke_of(key);
            // GTK does not say whether the key is held.
            let held = down.borrow_mut().press(&name, None, trunkr_ui::mono_ms());
            if !chords.borrow().contains(&stroke) {
                return Propagation::Proceed;
            }
            tell.send(PageEvent::Key(stroke, held));
            Propagation::Stop
        });
        let up = keys.clone();
        window.connect_key_release_event(move |_, _| {
            up.borrow_mut().release(trunkr_ui::mono_ms());
            Propagation::Proceed
        });
        PAGES.with_borrow_mut(|pages| {
            pages.retain(|(view, ..)| view.upgrade().is_some());
            pages.push((view.downgrade(), Rc::downgrade(&guard), Rc::downgrade(&notes)));
        });
        let placed = Cell::new(None);
        let (ruled, asks) = Default::default();
        Ok(Page {
            kit,
            window,
            view,
            guard,
            notes,
            focused,
            keys,
            placed,
            ruled,
            asks,
            _open: open,
        })
    }

    /// The store it was made in: a page of another one needs another `Page`.
    pub fn store(&self) -> &Store {
        &self.kit.store
    }

    /// Its downloads are another pane's from here on.
    pub fn loads_go_to(&self, loads: &Rc<Loads>) {
        self.guard.loads_go_to(loads);
    }

    /// Whether it has something of a site in it that is not on this computer.
    pub fn frames_others(&self) -> bool {
        self.guard.frames_others()
    }

    /// Loads `url`, which the user typed or picked and the caller has judged
    /// ([`trunkr_core::browser_pane`]); the guard judges every navigation again.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.guard.ask(url, zone);
        self.asks.set(self.asks.get() + 1);
        if zone.servers_ports().next().is_none() || self.ruled.get() == zone {
            return self.view.load_uri(url);
        }
        // A server's page has rules by its ports: nothing of it loads before they are there.
        let (asks, mine, url) = (self.asks.clone(), self.asks.get(), url.to_owned());
        let (view, guard, ruled) = (self.view.clone(), self.guard.clone(), self.ruled.clone());
        let rules = self.kit.rules.clone();
        let text = webkit_rules(true, zone);
        let done = compile(&self.kit.folder, c"trunkr-server", text, move |list| {
            let general = COMPILED.get();
            if list.is_null() || general.is_null() {
                return guard.send(PageEvent::Failed(NO_RULES.into()));
            }
            let all = rules.to_glib_none().0;
            // SAFETY: both lists live: one as long as the app, the other for this call. The manager
            // takes a reference of its own.
            unsafe {
                // Those for other ports would keep the page from its own.
                webkit::webkit_user_content_manager_remove_all_filters(all);
                webkit::webkit_user_content_manager_add_filter(all, general);
                webkit::webkit_user_content_manager_add_filter(all, list);
                webkit::webkit_user_content_filter_unref(list);
            }
            ruled.set(zone);
            // It may have been sent somewhere else meanwhile.
            if asks.get() == mine {
                view.load_uri(&url);
            }
        });
        if let Err(e) = done {
            self.guard.send(PageEvent::Failed(e));
        }
    }

    /// The same for a page an agent wrote. No page has WebRTC here, so it needs nothing more.
    pub fn navigate_own(&self, url: &str, zone: Zone) {
        self.navigate(url, zone);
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

    /// The user goes past the certificate the last load failed on: loaded again, the page shows.
    /// The context keeps it for the host alone, on every port, and for this very certificate.
    pub fn trust_host(&self) {
        let (Some((shown, certificate)), Some(context)) =
            (self.notes.refused.take(), self.view.context())
        else {
            return;
        };
        let host = shown.0.rsplit_once(':').map_or(shown.0.as_str(), |(host, _)| host);
        context.allow_tls_certificate_for_host(&certificate, host);
        trust::pass(&self.kit.store, shown);
    }

    /// The next match of `text` in the page (the one before, not `forward`), the first of a new
    /// text; round the page's end. [`PageEvent::Found`] says how many there are.
    pub fn find(&self, text: &str, forward: bool) {
        if text.is_empty() {
            return self.end_find();
        }
        let Some(finder) = self.view.find_controller() else { return };
        if self.notes.matches.borrow_mut().look(text, forward) {
            self.script(shared::UNSELECT);
            let how = FindOptions::CASE_INSENSITIVE | FindOptions::WRAP_AROUND;
            finder.search(text, how.bits(), MOST_MATCHES);
        } else if forward {
            finder.search_next();
        } else {
            finder.search_previous();
        }
    }

    /// Nothing is looked for any more.
    pub fn end_find(&self) {
        self.notes.matches.take();
        if let Some(finder) = self.view.find_controller() {
            finder.search_finish();
        }
        self.script(shared::UNSELECT);
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        self.view.evaluate_javascript(js, None, None, gio::Cancellable::NONE, |_| {});
    }

    /// The value of `js`, a text or the promise of one, in the app's own world of the page: it
    /// shares the page's elements, not its variables. `None` where it has none, and once the page
    /// went.
    pub fn run(&self, js: &str, done: Done<Option<String>>) {
        let world = Some(shared::WORLD);
        let answer = move |value: Result<_, glib::Error>| done(value.ok().map(text_of));
        self.view.call_async_javascript_function(
            &shared::body(js),
            None,
            world,
            None,
            gio::Cancellable::NONE,
            answer,
        );
    }

    /// A picture of what the page shows, as PNG: `at` of it (left, top, width, height in the
    /// viewport, CSS pixels) with a little around it, or all.
    pub fn picture(&self, at: Option<[f64; 4]>, most: f64, done: Done<Option<Vec<u8>>>) {
        let zoom = self.view.zoom_level();
        let css = |n: i32| f64::from(n) / zoom;
        let view = [css(self.view.allocated_width()), css(self.view.allocated_height())];
        let (region, how) = (SnapshotRegion::Visible, SnapshotOptions::NONE);
        self.view.snapshot(region, how, gio::Cancellable::NONE, move |drawn| {
            let drawn = drawn.ok().and_then(|d| gtk::cairo::ImageSurface::try_from(d).ok());
            done(drawn.and_then(|drawn| {
                let side = |n: i32| u32::try_from(n).ok();
                let size = [side(drawn.width())?, side(drawn.height())?];
                let stride = usize::try_from(drawn.stride()).ok()?;
                let mut png = None;
                let read = drawn.with_data(|d| png = shared::png(d, stride, size, view, at, most));
                read.ok().and(png)
            }));
        });
    }

    /// What went wrong in the page since it loaded, the oldest first ([`CONSOLE`]).
    pub fn console(&self, done: Done<Vec<String>>) {
        self.run(shared::READ_HEARD, Box::new(|answer| done(shared::heard(answer))));
    }

    /// WebKit's inspector, with the keyboard.
    pub fn dev_tools(&self) {
        if let Some(inspector) = self.view.inspector() {
            self.take_keys();
            inspector.show();
        }
    }

    /// Whether it plays a sound.
    pub fn plays(&self) -> bool {
        self.view.is_playing_audio()
    }

    /// Its address, title and history.
    pub fn state(&self) -> Option<PageState> {
        Some(PageState {
            url: self.view.uri().map(|u| u.to_string()).unwrap_or_default(),
            committed: self.guard.page(),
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

    /// The page gets the keyboard next. `keys` are those pressed before: one still held down goes on
    /// there, and is not pressed anew.
    pub fn knows_keys(&self, keys: HeldKeys) {
        if !self.focused.get() {
            self.keys.replace(keys);
        }
    }

    /// The keyboard to the page, as a click on it gives it.
    pub fn take_keys(&self) {
        let xid = self
            .window
            .window()
            // SAFETY: as in [`Page::open`]: the window is realized as long as the page lives.
            .map(|w| unsafe { gdk_x11_window_get_xid(w.to_glib_none().0) } as u32);
        if let Some(xid) = xid.filter(|_| !self.focused.replace(true)) {
            hear_keys(&self.window, true);
            let _ = self.kit.x11.set_input_focus(InputFocus::PARENT, xid, x11rb::CURRENT_TIME);
            let _ = self.kit.x11.flush();
            self.view.grab_focus();
            self.guard.send(PageEvent::Focus(true));
        }
    }

    /// The keyboard back to gpui's window, if the page has it: a click on the app never reaches the
    /// page, so the app takes it back itself.
    pub fn release_keys(&self) {
        if self.focused.replace(false) {
            hear_keys(&self.window, false);
            let (x11, parent) = (&self.kit.x11, self.kit.parent);
            let _ = x11.set_input_focus(InputFocus::PARENT, parent, x11rb::CURRENT_TIME);
            let _ = x11.flush();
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

/// Judges the top frame's load, which goes to `to`: one that may not is stopped, and the pane hears
/// of it. Whether it may go on.
fn guard_top_frame(
    view: &WebView,
    guard: &Guard,
    to: &str,
    redirect: Redirect,
    clicked: bool,
) -> bool {
    let may = guard.top(to, redirect, clicked);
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

/// The address of a request, or of what came for it.
fn address(uri: Option<glib::GString>) -> String {
    uri.map(String::from).unwrap_or_default()
}

fn text_of(value: impl std::fmt::Display) -> String {
    value.to_string()
}

/// How the user asked for what `action` opens.
fn wish_of(action: &NavigationAction) -> Wish {
    const MIDDLE: u32 = 2;
    let ctrl = action.modifiers() & gtk::gdk::ModifierType::CONTROL_MASK.bits() != 0;
    Wish {
        // The binding takes a name out of its own copy.
        name: address(action.clone().frame_name()),
        has_size: false,
        clicked: action.is_user_gesture(),
        background: ctrl || action.mouse_button() == MIDDLE,
    }
}

/// Whether keys may come to the page's `window`. X11 gives them to the window under the pointer, not
/// to the one around it that has the keyboard: a page that has not got it must not ask for any.
fn hear_keys(window: &gtk::Window, hears: bool) {
    use gtk::gdk::EventMask;

    let Some(window) = window.window() else { return };
    let mut events = window.events();
    events.set(EventMask::KEY_PRESS_MASK | EventMask::KEY_RELEASE_MASK, hears);
    window.set_events(events);
    window.display().flush();
}

/// A key press as gpui spells it on X11: the key, and it with what is held beside it.
fn stroke_of(key: &gtk::gdk::EventKey) -> (String, String) {
    use gtk::gdk::ModifierType as Held;

    let (held, mut symbol) = (key.state(), key.keyval());
    // Where the keyboard types another script, the key is the one of its first layout.
    if symbol.to_unicode().is_some_and(|c| !c.is_ascii()) {
        let map = gtk::gdk::Display::default().and_then(|d| gtk::gdk::Keymap::for_display(&d));
        let code = u32::from(key.hardware_keycode());
        let first = map.and_then(|map| map.translate_keyboard_state(code, held, 0));
        if let Some((first, ..)) = first {
            symbol = first.into();
        }
    }
    let mut shift = held.contains(Held::SHIFT_MASK);
    let name = symbol.name().map(String::from).unwrap_or_default();
    let name = shared::x_key(&name, symbol.to_unicode(), &mut shift);
    let (ctrl, alt) = (held.contains(Held::CONTROL_MASK), held.contains(Held::MOD1_MASK));
    let super_ = held.intersects(Held::MOD4_MASK | Held::SUPER_MASK);
    let stroke = spelled(&name, ctrl, alt, shift, super_);
    (name, stroke)
}

/// Judges what a frame goes to, what comes for it, and a window the page asks for.
fn decide(
    decision: &PolicyDecision,
    kind: PolicyDecisionType,
    guard: &Rc<Guard>,
    notes: &Rc<Notes>,
) {
    if kind == PolicyDecisionType::Response {
        return decide_response(decision, guard, notes);
    }
    let action =
        decision.downcast_ref::<NavigationPolicyDecision>().and_then(|nav| nav.navigation_action());
    let Some(mut action) = action else { return decision.ignore() };
    let to = address(action.request().and_then(|r| r.uri()));
    let wish = wish_of(&action);
    if kind == PolicyDecisionType::NewWindowAction {
        // The window itself is made in `create`, which hears of this one next.
        if guard.new_window(&to, &wish) {
            notes.granted.replace(Some(to));
            decision.use_();
        } else {
            decision.ignore();
        }
        return;
    }
    let redirect = if action.is_redirect() { Redirect::Yes } else { Redirect::No };
    notes.clicked.set(wish.clicked);
    if action.navigation_type() == NavigationType::BackForward {
        guard.goes_back();
    }
    let link = action.navigation_type() == NavigationType::LinkClicked;
    if link && wish.clicked && wish.background && redirect == Redirect::No {
        decision.ignore();
        guard.tab(&to, true);
    } else if guard.any_frame(&to, redirect) {
        // What either the top-frame or the frame rule allows: WebKitGTK does not say which frame
        // it is. The top frame is judged again by `guard_top_frame`, a frame by the rule list.
        notes.target.replace(Some(to).filter(|to| !to.starts_with("about:")));
        decision.use_();
    } else {
        decision.ignore();
        // Refused again, and with a word or a page of its own: the user clicked, or a page they
        // wait for is sent on.
        if wish.clicked || (redirect == Redirect::Yes && guard.is_coming()) {
            guard.top(&to, redirect, wish.clicked);
        }
    }
}

/// What the page cannot show, or its server sends as a file, is a download, where the guard lets
/// it begin.
fn decide_response(decision: &PolicyDecision, guard: &Rc<Guard>, notes: &Rc<Notes>) {
    let Some(answer) = decision.downcast_ref::<ResponsePolicyDecision>() else {
        return decision.ignore();
    };
    let response = answer.response();
    let kept = response.as_ref().and_then(|r| r.http_headers()?.one("Content-Disposition"));
    if answer.is_mime_type_supported() && !shared::is_attachment(kept.as_deref()) {
        return decision.use_();
    }
    let from = address(response.and_then(|r| r.uri()));
    let top = answer.is_main_frame_main_resource();
    if top {
        notes.is_file.set(true);
    }
    if guard.one_more_file(top, notes.clicked.get()) && guard.download(&from) {
        let asked = address(answer.request().and_then(|r| r.uri()));
        notes.files.borrow_mut().push([asked, from]);
        decision.download();
    } else {
        decision.ignore();
    }
}

/// A download of WebKit's.
struct Receiving {
    download: Download,
    /// It ends with the context it began in, which a file's page has for itself.
    _context: WebContext,
    from: String,
    ended: Rc<Cell<Option<State>>>,
}

impl Run for Receiving {
    fn from(&self) -> &str {
        &self.from
    }

    fn state(&self) -> State {
        self.ended.get().unwrap_or_else(|| {
            let of = self.download.response().map(|r| r.content_length()).filter(|of| *of > 0);
            State::Running { got: self.download.received_data_length(), of }
        })
    }

    /// WebKit checks no file: none waits for the user.
    fn keep(&self) -> bool {
        false
    }

    /// WebKit deletes the part file.
    fn end(&self) {
        if self.ended.get().is_none() {
            self.download.cancel();
        }
    }
}

/// Why a download ended without its file.
fn why(error: &glib::Error) -> &'static str {
    if error.message().to_lowercase().contains("no space left") {
        "The disk is full"
    } else if error.matches(DownloadError::Destination) {
        "The file could not be written"
    } else if error.matches(DownloadError::Network) {
        "The connection was lost"
    } else {
        "It ended before the file was complete"
    }
}

/// `context` begins `download`: one of a page that is there, which the policy let go on or which
/// is judged now (a link with a `download` of its own). It goes into the user's folder once WebKit
/// asks where to.
fn receive(context: &WebContext, download: &Download) {
    let from = address(download.request().and_then(|r| r.uri()));
    let view = download.web_view();
    let page = view.and_then(|view| {
        PAGES.with_borrow(|pages| {
            let (_, guard, notes) =
                pages.iter().find(|(v, ..)| v.upgrade().as_ref() == Some(&view))?;
            Some((guard.upgrade()?, notes.upgrade()?))
        })
    });
    let Some((guard, notes)) = page else { return download.cancel() };
    let let_go = {
        let mut files = notes.files.borrow_mut();
        let at = files.iter().position(|names| names.contains(&from));
        at.map(|at| files.swap_remove(at)).is_some()
    };
    let may = || guard.one_more_file(false, notes.clicked.get()) && guard.download(&from);
    if !let_go && !may() {
        return download.cancel();
    }
    let ended: Rc<Cell<Option<State>>> = Rc::default();
    let end = ended.clone();
    download.connect_failed(move |_, e| {
        end.set(Some(end.get().unwrap_or(State::Failed(why(e)))));
    });
    // It comes after a failure too.
    let end = ended.clone();
    download.connect_finished(move |_| end.set(Some(end.get().unwrap_or(State::Done))));
    download.set_allow_overwrite(false);
    let context = context.clone();
    download.connect_decide_destination(move |download, suggested| {
        // Nobody asked while its server sent it on: a public page's file comes from no server here.
        let came_from = address(download.response().and_then(|r| r.uri()));
        let may = came_from.is_empty() || came_from == from || guard.may_send(&from, &came_from);
        let path = may.then(|| shared::file_for(suggested)).flatten();
        let uri = path.as_ref().and_then(|path| glib::filename_to_uri(path, None).ok());
        let begins = path.zip(uri).filter(|(path, _)| {
            let (download, _context) = (download.clone(), context.clone());
            let run = Receiving { download, _context, from: from.clone(), ended: ended.clone() };
            guard.load_begins(path.clone(), run)
        });
        match begins {
            Some((_, uri)) => download.set_destination(&uri),
            None => download.cancel(),
        }
        true
    });
}

/// The window the page of `opener` gets: a view beside its own, locked down before the engine has
/// it. The pane hears of it once WebKit can show it.
fn open_popup(
    kit: &Kit,
    opener: &WebView,
    guard: &Rc<Guard>,
    notes: &Rc<Notes>,
    (to, wish): (String, Wish),
    granted: bool,
) -> Result<gtk::Widget, String> {
    // The opener's rule list, settings and policies: a view beside another has none by itself.
    let view = WebView::builder()
        .related_view(opener)
        .user_content_manager(&kit.rules)
        .settings(&kit.settings)
        .website_policies(&kit.policies)
        .build();
    let (tx, events) = async_channel::unbounded();
    let (judge, open) = guard.popup(tx);
    let page = Page::make(kit.clone(), view.clone(), judge, Some(open))?;
    notes.popup.replace(Some((page, events)));
    let (waits, tell) = (Rc::downgrade(notes), guard.clone());
    view.connect_ready_to_show(move |view| {
        let made = waits.upgrade().and_then(|notes| notes.popup.take());
        let Some((page, events)) = made else { return };
        // Only now WebKit says whether the script gave it a size. Without one, and without another
        // reason to be a window, it is a tab.
        let size = view.window_properties().map(|p| p.geometry());
        let has_size = size.is_some_and(|size| size.width() > 0 || size.height() > 0);
        match new_window(&to, &wish.name, has_size, true, wish.background) {
            NewWindow::Tab { background } if !granted => {
                page.guard.retire();
                tell.send(PageEvent::NewTab { url: to.clone(), background });
                // Not from within a signal of its own.
                glib::idle_add_local_once(move || drop(page));
            }
            _ => tell.send(PageEvent::Popup(Box::new(page), events)),
        }
    });
    Ok(view.upcast())
}

/// A permission the page asks for: camera, microphone, location and the clipboard are the user's
/// to give, every other one is refused.
fn asks_permission(guard: &Rc<Guard>, request: &PermissionRequest) {
    let kinds: &'static [Permission] =
        if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
            let raw: *mut webkit::WebKitUserMediaPermissionRequest = media.to_glib_none().0;
            // SAFETY: the request lives for the call.
            let screen =
                unsafe { webkit::webkit_user_media_permission_is_for_display_device(raw) } != 0;
            match (media.is_for_video_device(), media.is_for_audio_device()) {
                _ if screen => &[],
                (true, true) => &[Permission::Camera, Permission::Microphone],
                (true, false) => &[Permission::Camera],
                (false, true) => &[Permission::Microphone],
                (false, false) => &[],
            }
        } else if request.is::<GeolocationPermissionRequest>() {
            &[Permission::Location]
        } else if request.type_().name() == "WebKitClipboardPermissionRequest" {
            // Newer than the binding.
            &[Permission::Clipboard]
        } else {
            &[]
        };
    let request = request.clone();
    // WebKitGTK does not name the frame; one of another site asks only where the page lets it.
    shared::ask_permissions(guard, origin_of(&guard.page()), kinds, move |yes| {
        if yes { request.allow() } else { request.deny() }
    });
}

/// `alert`, `confirm` and `prompt`: unanswered they are cancelled. A `beforeunload` one would keep
/// the page from leaving, so it is answered "leave".
fn asks_dialog(guard: &Rc<Guard>, dialog: &ScriptDialog) {
    let kind = match dialog.dialog_type() {
        ScriptDialogType::Alert => DialogKind::Alert,
        ScriptDialogType::Confirm => DialogKind::Confirm,
        ScriptDialogType::Prompt => {
            let text = dialog.prompt_get_default_text();
            DialogKind::Prompt(clean_line(text.as_deref().unwrap_or_default()))
        }
        ScriptDialogType::BeforeUnloadConfirm => return dialog.confirm_set_confirmed(true),
        _ => return,
    };
    let confirms = kind == DialogKind::Confirm;
    let text = clean_text(dialog.message().as_deref().unwrap_or_default());
    let ask = Ask::Dialog { origin: origin_of(&guard.page()), kind, text };
    // The page waits as long as somebody has it.
    let dialog = dialog.clone();
    guard.ask_user(ask, false, move |answer| {
        match answer {
            Answer::Yes if confirms => dialog.confirm_set_confirmed(true),
            Answer::Text(text) => dialog.prompt_set_text(&text),
            _ => {}
        }
        dialog.close();
    });
}

/// A server that wants a user and a password gets them from the user, when it is the page's own.
/// They are kept as long as the app runs, by WebKit alone.
fn asks_login(guard: &Rc<Guard>, request: &webkit2gtk::AuthenticationRequest) {
    let by_password = matches!(
        request.scheme(),
        AuthenticationScheme::Default
            | AuthenticationScheme::HttpBasic
            | AuthenticationScheme::HttpDigest
            | AuthenticationScheme::Ntlm
    );
    let origin = request.security_origin().filter(|_| by_password && !request.is_for_proxy());
    let ask = origin.and_then(|origin| {
        let (scheme, host) = (address(origin.protocol()), address(origin.host()));
        let origin = shared::origin_in_parts(&scheme, &host, origin.port().into());
        shared::login(guard, origin, request.realm().as_deref(), request.is_retry())
    });
    let Some(ask) = ask else { return request.cancel() };
    let request = request.clone();
    guard.ask_user(ask, guard.is_coming(), move |answer| {
        let Answer::Login { user, password } = answer else { return request.cancel() };
        let given = Credential::new(&user, &password, CredentialPersistence::ForSession);
        let raw: *const webkit::WebKitCredential = given.to_glib_none().0;
        // SAFETY: both live for the call; WebKit takes its own copy. The binding leaves it out.
        unsafe {
            let request = request.to_glib_none().0;
            webkit::webkit_authentication_request_authenticate(request, raw.cast_mut());
        }
    });
}

/// The engine's own action, where the app keeps it.
fn kept(action: ContextMenuAction) -> Option<Row> {
    Some(match action {
        ContextMenuAction::CopyLinkToClipboard => Row::CopyLink,
        ContextMenuAction::CopyImageUrlToClipboard => Row::CopyPictureAddress,
        ContextMenuAction::CopyImageToClipboard => Row::Engine(PageAct::CopyPicture),
        ContextMenuAction::Cut => Row::Engine(PageAct::Cut),
        ContextMenuAction::Copy => Row::Engine(PageAct::Copy),
        ContextMenuAction::Paste => Row::Engine(PageAct::Paste),
        ContextMenuAction::SelectAll => Row::Engine(PageAct::SelectAll),
        ContextMenuAction::GoBack => Row::Engine(PageAct::Back),
        ContextMenuAction::GoForward => Row::Engine(PageAct::Forward),
        ContextMenuAction::Reload => Row::Engine(PageAct::Reload),
        ContextMenuAction::InspectElement => Row::Engine(PageAct::Inspect),
        _ => return None,
    })
}

/// The menu of a right-click: the engine's own, as one of the app's would hide the page, with what
/// the app keeps of it in the app's words, and the link's two ways out. Whether it has a row.
fn fill_menu(guard: &Rc<Guard>, menu: &ContextMenu, under: &HitTestResult) -> bool {
    let mut rows = Vec::new();
    let link = under.link_uri().filter(|_| under.context_is_link() && !guard.is_file());
    if let Some(link) = link.as_deref().and_then(allowed_url) {
        for row in [Row::Tab, Row::Browser] {
            let (tell, link) = (guard.clone(), link.clone());
            let action = gio::SimpleAction::new("trunkr-link", None);
            // Never inward from here: a click on the link itself asks.
            action.set_enabled(guard.leads_to(&link));
            action.connect_activate(move |_, _| match row {
                Row::Tab => tell.tab(&link, false),
                _ => tell.outside(&link),
            });
            rows.push((row, ContextMenuItem::from_gaction(&action, row.label(), None)));
        }
    }
    for item in menu.items() {
        let act = item.stock_action();
        let Some(row) = kept(act) else { continue };
        let own = ContextMenuItem::from_stock_action_with_label(act, row.label());
        let works = item.gaction().is_none_or(|action| action.is_enabled());
        if let Some(action) = own.gaction().and_downcast::<gio::SimpleAction>() {
            action.set_enabled(works);
        }
        rows.push((row, own));
    }
    menu.remove_all();
    for (n, group) in shared::in_groups(rows).into_iter().enumerate() {
        if n > 0 {
            menu.append(&ContextMenuItem::new_separator());
        }
        group.iter().for_each(|item| menu.append(item));
    }
    menu.n_items() > 0
}

/// The handlers that make the page harmless and tell the pane what it does.
fn lock_down(view: &WebView, kit: &Kit, guard: &Rc<Guard>, notes: &Rc<Notes>, is_popup: bool) {
    let (judge, seen) = (guard.clone(), notes.clone());
    view.connect_decide_policy(move |_, decision, kind| {
        decide(decision, kind, &judge, &seen);
        true
    });
    // A window the policy let through, or one a script asks for, which has not been judged: whether
    // that one has a size nobody knows yet.
    let (judge, seen, with) = (guard.clone(), notes.clone(), kit.clone());
    view.connect_create(move |view, action| {
        let to = address(action.request().and_then(|r| r.uri()));
        let wish = wish_of(action);
        let granted = seen.granted.take().is_some_and(|granted| granted == to);
        if !granted && !judge.new_window(&to, &Wish { has_size: true, name: String::new(), ..wish })
        {
            return None;
        }
        match open_popup(&with, view, &judge, &seen, (to.clone(), wish_of(action)), granted) {
            Ok(window) => Some(window),
            Err(e) => {
                log::error!("browser pane: a pop-up: {e}");
                judge.send(PageEvent::PopupBlocked(to));
                None
            }
        }
    });
    let tell = guard.clone();
    view.connect_close(move |_| tell.send(PageEvent::Closed));
    let judge = guard.clone();
    view.connect_authenticate(move |_, request| {
        asks_login(&judge, request);
        true
    });
    let judge = guard.clone();
    view.connect_permission_request(move |_, request| {
        asks_permission(&judge, request);
        true
    });
    let judge = guard.clone();
    view.connect_script_dialog(move |_, dialog| {
        asks_dialog(&judge, dialog);
        true
    });
    let judge = guard.clone();
    view.connect_context_menu(move |_, menu, _, under| !fill_menu(&judge, menu, under));
    view.connect_print(|_, _| true);
    view.connect_show_notification(|_, _| true);
    view.connect_enter_fullscreen(|_| true);
    if let Some(finder) = view.find_controller() {
        let (tell, seen) = (guard.clone(), notes.clone());
        finder.connect_found_text(move |_, of| {
            let counted = (of <= MOST_MATCHES).then_some(of as usize);
            tell.send(counted.map_or(PageEvent::Finds, |of| {
                let at = seen.matches.borrow().at(of);
                PageEvent::Found { at, of }
            }));
        });
        let tell = guard.clone();
        finder.connect_failed_to_find_text(move |_| {
            tell.send(PageEvent::Found { at: 0, of: 0 });
        });
    }

    // What the pane shows of it, and the top frame's guard as a load goes on. How the load under
    // way failed, until WebKit says it ended; `Some(None)` for one that was only stopped.
    let failed: Rc<Cell<Option<Option<LoadError>>>> = Rc::default();
    let (judge, end, seen) = (guard.clone(), failed.clone(), notes.clone());
    view.connect_load_changed(move |view, event| {
        let at = address(view.uri());
        let is_empty = at == "about:blank";
        match event {
            LoadEvent::Started => {
                end.set(None);
                seen.is_file.set(false);
                seen.refused.take();
                // Until a load is redirected or commits, the view names the page before it, but for
                // a load of the app's.
                let to = seen.target.take().unwrap_or(at);
                let clicked = seen.clicked.get();
                if !is_blank(&to) && guard_top_frame(view, &judge, &to, Redirect::No, clicked) {
                    judge.started();
                }
            }
            LoadEvent::Redirected => {
                if guard_top_frame(view, &judge, &at, Redirect::Yes, false) {
                    judge.started();
                }
            }
            // A new pop-up's, the one a refused page is replaced with, or one a script sent the
            // window to: `decide` lets that go, as it may be a frame's. In a pop-up its opener
            // could write there what it likes, under the name of the page before.
            LoadEvent::Committed if is_empty => {
                if is_popup && judge.has_shown() {
                    judge.send(PageEvent::Closed);
                }
            }
            LoadEvent::Finished if is_empty => judge.stopped(),
            LoadEvent::Committed => {
                // A commit at an address nobody judged is the guard's backstop: nothing of it
                // stays shown.
                let judged = at == judge.under_way();
                if judged || guard_top_frame(view, &judge, &at, Redirect::Yes, false) {
                    seen.matches.take();
                    judge.committed(true);
                } else {
                    view.load_uri("about:blank");
                }
            }
            LoadEvent::Finished => match end.take() {
                None => judge.send(PageEvent::Loaded(Ok(()))),
                Some(Some(error)) => judge.failed(error),
                Some(None) if seen.is_file.take() => judge.was_file(),
                Some(None) => judge.stopped(),
            },
            _ => {}
        }
    });
    let (end, seen) = (failed.clone(), notes.clone());
    view.connect_load_failed_with_tls_errors(move |_, url, certificate, why| {
        end.set(Some(Some(LoadError::Certificate(certificate_why(why)))));
        seen.refused.replace(may_trust(url).map(|host| {
            let text = certificate.certificate_pem().map(String::from).unwrap_or_default();
            ((host, text.into_bytes()), certificate.clone())
        }));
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
    view.connect_web_process_terminated(move |_, _| tell.failed(LoadError::Crashed));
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

    #[test]
    fn a_download_says_why_it_failed() {
        let full = glib::Error::new(DownloadError::Destination, "No space left on device");
        assert_eq!(why(&full), "The disk is full");
        let lost = glib::Error::new(DownloadError::Network, "Socket I/O timed out");
        assert_eq!(why(&lost), "The connection was lost");
        let ended = glib::Error::new(DownloadError::CancelledByUser, "User cancelled");
        assert_eq!(why(&ended), "It ended before the file was complete");
    }
}
