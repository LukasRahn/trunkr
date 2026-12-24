//! A browser pane's page on Linux under X11: WebKitGTK (the system's WebKit) in a borderless GTK
//! window that is reparented into gpui's X11 window, locked down as the Windows and macOS pages
//! (Electron's `main/browser-panes.ts`, #1226, #487):
//! - a local page: a web context that nothing keeps (`WebContext::new_ephemeral`), new for every
//!   page, so nothing of a page survives it or mixes with another pane's. A feed page: the one
//!   persistent context every feed pane shares, its files in the data folder's
//!   `browser-panes/feeds` ([`kept_context`]), so a login to a feed stays (#299); claude.ai's
//!   likewise in `browser-panes/claude` (#691);
//! - no bridge into the page (no script message handlers, no injected scripts, no web extension),
//!   no inspector, no context menu, no JavaScript dialogs, no printing, no file chooser, no file
//!   dropped onto it;
//! - every permission request refused (autoplay is a website policy, allowed), downloads
//!   cancelled, new windows refused (no popup, no system browser), no credential prompt, no full
//!   screen;
//! - the top frame stays on loopback, a feed or a file's folder (#691), whichever the address bar picked ([`top_frame_url`]),
//!   through every navigation and redirect; a subframe may load http(s) and about:blank only (no
//!   loopback one under a feed), so no frame hands off to an OS program. WebKitGTK's policy
//!   decision does not say which frame navigates, so it lets through what either rule allows and
//!   the top frame is checked again as its load starts, is redirected and commits
//!   ([`guard_top_frame`]); a top-frame load that fails the check is stopped.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (its
//! sandbox has to hold then: WebKit's bubblewrap one, which every context here switches on, #502),
//! and what the page fetches for itself.
//!
//! Wayland has no way to put another program's surface into gpui's window, and without `bwrap` and
//! `xdg-dbus-proxy` the sandbox cannot run: there the pane says why, and the ways in are hidden
//! ([`supported`]). A `bwrap` that is installed but refused ([`sandbox_works`]) makes no page.
//!
//! GTK runs on gpui's main thread: [`Page::open`] starts it once and a timer of the app runs its
//! pending events ([`pump`]). Every call and callback runs there; a callback only sends a
//! [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::ffi::c_ulong;
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use async_channel::Sender;
use gpui::{App, Bounds, Pixels, Window};
use gtk::glib::translate::ToGlibPtr;
use gtk::glib::{self, Propagation};
use gtk::prelude::*;
use manifold_core::browser_pane::{
    Kept, Zone, host_of, sign_in_url, subframe_allowed, top_frame_url,
};
use webkit2gtk::{
    AuthenticationRequestExt, AutoplayPolicy, DownloadExt, FileChooserRequestExt, LoadEvent,
    NavigationPolicyDecision, NavigationPolicyDecisionExt, NetworkError, PermissionRequestExt,
    PolicyDecisionExt, PolicyDecisionType, PolicyError, ResponsePolicyDecision,
    ResponsePolicyDecisionExt, ScriptDialogType, SettingsExt, URIRequestExt, WebContext,
    WebContextExt, WebView, WebViewExt, WebsiteDataManager, WebsitePolicies,
};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, InputFocus};
use x11rb::rust_connection::RustConnection;

/// What the page tells its pane.
pub enum PageEvent {
    /// The page exists: what was asked of it before can happen now.
    Ready,
    /// It could not be made. WebKitGTK makes its view at once; kept for the Windows page's shape.
    #[allow(dead_code)]
    Failed(String),
    /// Its address, title or history changed: read them again.
    Changed,
    /// A top-frame load started.
    Loading,
    /// A top-frame load ended; with why, when it failed (its web process ended, too).
    Loaded(Option<String>),
    /// A navigation to this host was refused.
    Blocked(String),
    /// The page took the keyboard, or gave it up.
    Focus(bool),
    /// Its browser ended. WebKitGTK only loses a page's web process, which a reload brings back.
    #[allow(dead_code)]
    Gone,
}

/// What the pane shows of its page.
pub struct PageState {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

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
    SANDBOX_TOOLS.iter().all(|p| manifold_term::which(p).is_some())
}

/// Whether WebKit's sandbox really runs here, tried once per run. Installed, `bwrap` may still be
/// refused its namespaces (Ubuntu's AppArmor restriction), and WebKit then crashes the whole app at
/// its first page; this run asks for the same namespaces, so it fails the same way.
pub fn sandbox_works() -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    *WORKS.get_or_init(|| {
        let Some(bwrap) = manifold_term::which("bwrap").filter(|_| sandbox_installed()) else {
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
    /// The kept persistent contexts (the feeds', claude.ai's), each made on first use.
    static KEPT: RefCell<Vec<(Kept, WebContext)>> = const { RefCell::new(Vec::new()) };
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

/// The context `kept` lives in: persistent, its files in `folder`'s `feeds` or `claude` (#691).
fn kept_context(folder: &Path, kept: Kept) -> Result<WebContext, String> {
    KEPT.with(|made| {
        if let Some((_, ctx)) = made.borrow().iter().find(|(k, _)| *k == kept) {
            return Ok(ctx.clone());
        }
        let base = folder.join(match kept {
            Kept::Feeds => "feeds",
            Kept::Claude => "claude",
        });
        let manager = WebsiteDataManager::builder()
            .base_data_directory(base.join("data").to_string_lossy().into_owned())
            .base_cache_directory(base.join("cache").to_string_lossy().into_owned())
            .build();
        let ctx = WebContext::with_website_data_manager(&manager);
        lock_context(&ctx)?;
        made.borrow_mut().push((kept, ctx.clone()));
        Ok(ctx)
    })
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

/// The inspector of a page in an unmanaged window and the clearing of the feeds' context are
/// not built here yet: the pane's menu offers neither.
pub const DEV_TOOLS: bool = false;
pub const SIGN_OUT: bool = false;

/// Where a page goes: the window's logical pixels and gpui's scale, and its zoom.
pub type Placement = ((Bounds<Pixels>, f32), f64);

/// One pane's page. Dropping it closes the page.
pub struct Page {
    /// gpui's X11 window, which holds the page's.
    parent: u32,
    window: gtk::Window,
    view: WebView,
    x11: Rc<RustConnection>,
    /// The zone the last [`Page::navigate`] picked: loopback, a feed, or a file's folder (#691).
    local: Rc<Cell<Zone>>,
    focused: Rc<Cell<bool>>,
    /// Made in a kept context ([`kept_context`]), not one of its own.
    kept: Option<Kept>,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<Placement>>,
}

impl Page {
    /// Makes a page in gpui's X11 window `parent`, in the kept context of `kept` (its files
    /// in `folder`) and else in one of its own; [`PageEvent::Ready`] follows.
    pub fn open(
        parent: u32,
        folder: &Path,
        kept: Option<Kept>,
        events: Sender<PageEvent>,
        cx: &mut App,
    ) -> Result<Page, String> {
        start_gtk(cx)?;
        let x11 = x11()?;
        let context = match kept {
            Some(kept) => kept_context(folder, kept)?,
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
        let view = WebView::builder()
            .web_context(&context)
            .settings(&settings)
            .website_policies(&policies)
            .build();
        let local = Rc::new(Cell::new(Zone::first(kept)));
        let focused = Rc::new(Cell::new(false));
        lock_down(&view, &events, &local);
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

        let _ = events.try_send(PageEvent::Ready);
        Ok(Page { parent, window, view, x11, local, focused, kept, placed: Cell::new(None) })
    }

    /// The kept context it was made in: a page of another zone's needs another page.
    pub fn holds(&self) -> Option<Kept> {
        self.kept
    }

    /// Loads `url`, which the caller has judged ([`manifold_core::browser_pane`]); the guard
    /// judges every navigation again, and keeps the page in `url`'s zone.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.local.set(zone);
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

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        self.view.evaluate_javascript(js, None, None, None::<&gtk::gio::Cancellable>, |_| {});
    }

    /// Not here ([`DEV_TOOLS`], [`SIGN_OUT`]).
    pub fn dev_tools(&self) {}

    pub fn sign_out(&self) {}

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
    /// it gets Enter and Esc.
    pub fn place(&self, at: Option<Placement>) {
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
        self.release_keys();
        self.view.stop_loading();
        // SAFETY: the window is ours alone; nothing of it is used after this.
        unsafe { self.window.destroy() };
    }
}

/// The top frame stays in its zone: a load that left it is stopped, and the pane hears of it.
fn guard_top_frame(view: &WebView, local: &Cell<Zone>, events: &Sender<PageEvent>) -> bool {
    let Some(uri) = view.uri().map(|u| u.to_string()) else { return true };
    if uri == "about:blank" || top_frame_url(local.get(), &uri).is_some() {
        return true;
    }
    view.stop_loading();
    let _ = events.try_send(PageEvent::Blocked(host_of(&uri)));
    false
}

/// A failed load in one short line; `None` for one that was only replaced by another or that
/// the guard stopped.
fn load_error(error: &glib::Error) -> Option<String> {
    if error.matches(NetworkError::Cancelled)
        || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
    {
        return None;
    }
    let text = error.message();
    Some(if text.contains("Connection refused") {
        "Connection refused".into()
    } else if text.contains("resolve") {
        "Host not found".into()
    } else if text.contains("timed out") || text.contains("Timeout") {
        "Timed out".into()
    } else {
        text.chars().take(80).collect()
    })
}

/// The handlers that make the page harmless and tell the pane what it does.
fn lock_down(view: &WebView, events: &Sender<PageEvent>, local: &Rc<Cell<Zone>>) {
    // Navigations: what either the top-frame or the subframe rule allows (WebKitGTK does not say
    // which frame); the top frame is checked again by `guard_top_frame`. New windows: none, a
    // feed's sign-in loads in the pane (#513).
    let (tx, zone) = (events.clone(), local.clone());
    view.connect_decide_policy(move |view, decision, kind| {
        match kind {
            PolicyDecisionType::NavigationAction => {
                let Some(nav) = decision.downcast_ref::<NavigationPolicyDecision>() else {
                    decision.ignore();
                    return true;
                };
                let uri = nav
                    .navigation_action()
                    .and_then(|a| a.request())
                    .and_then(|r| r.uri())
                    .map(|u| u.to_string());
                let allowed = uri.as_deref().is_some_and(|u| {
                    top_frame_url(zone.get(), u).is_some() || subframe_allowed(zone.get(), u)
                });
                if allowed {
                    decision.use_();
                } else {
                    decision.ignore();
                    if let Some(uri) = uri {
                        let _ = tx.try_send(PageEvent::Blocked(host_of(&uri)));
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
                let uri = decision
                    .downcast_ref::<NavigationPolicyDecision>()
                    .and_then(|nav| nav.navigation_action())
                    .and_then(|a| a.request())
                    .and_then(|r| r.uri());
                if zone.get().kept().is_some()
                    && let Some(uri) = uri
                    && sign_in_url(&uri)
                {
                    view.load_uri(&uri);
                }
                decision.ignore();
            }
            _ => decision.ignore(),
        }
        true
    });
    // A feed's sign-in popup loads in the pane itself, judged like any navigation (#513).
    let zone = local.clone();
    view.connect_create(move |view, action| {
        // Any other popup (an ad's, a script's) goes nowhere, and without a toast.
        if zone.get().kept().is_some()
            && let Some(uri) = action.clone().request().and_then(|r| r.uri())
            && sign_in_url(&uri)
        {
            view.load_uri(&uri);
        }
        None
    });
    // No credential prompt (an https iframe answering 401), as Electron cancels `login`.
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

    // What the pane shows of it, and the top frame's guard as a load goes on.
    let failed: Rc<RefCell<Option<String>>> = Rc::default();
    let (tx, zone, error) = (events.clone(), local.clone(), failed.clone());
    view.connect_load_changed(move |view, event| match event {
        LoadEvent::Started => {
            error.borrow_mut().take();
            if guard_top_frame(view, &zone, &tx) {
                let _ = tx.try_send(PageEvent::Loading);
            }
        }
        LoadEvent::Redirected => {
            guard_top_frame(view, &zone, &tx);
        }
        LoadEvent::Committed => {
            // A commit off the zone is the guard's backstop: nothing of it stays shown.
            if !guard_top_frame(view, &zone, &tx) {
                view.load_uri("about:blank");
            }
            let _ = tx.try_send(PageEvent::Changed);
        }
        LoadEvent::Finished => {
            let _ = tx.try_send(PageEvent::Loaded(error.borrow_mut().take()));
            let _ = tx.try_send(PageEvent::Changed);
        }
        _ => {}
    });
    let error = failed;
    view.connect_load_failed(move |_, _, _, e| {
        *error.borrow_mut() = load_error(e);
        false
    });
    let tx = events.clone();
    view.connect_web_process_terminated(move |_, _| {
        let _ = tx.try_send(PageEvent::Loaded(Some("Page crashed".into())));
    });
    let tx = events.clone();
    view.connect_uri_notify(move |_| {
        let _ = tx.try_send(PageEvent::Changed);
    });
    let tx = events.clone();
    view.connect_title_notify(move |_| {
        let _ = tx.try_send(PageEvent::Changed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_load_is_no_error_and_a_refused_one_is_short() {
        let cancelled = glib::Error::new(NetworkError::Cancelled, "Load request cancelled");
        assert_eq!(load_error(&cancelled), None);
        let refused = glib::Error::new(
            NetworkError::Transport,
            "Could not connect to localhost: Connection refused",
        );
        assert_eq!(load_error(&refused).as_deref(), Some("Connection refused"));
    }
}
