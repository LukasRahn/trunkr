//! A browser pane's page on Windows: a WebView2 (the system's Edge runtime) in a child window of
//! the app's window, locked down as Electron's `main/browser-panes.ts` locks its view (#1226):
//! - a local page: an InPrivate profile of its own per slot (`browser-pane-<n>`) in our data
//!   folder, cleared before each new page loads, so nothing of a page survives it or mixes with
//!   another pane's. A feed page: the one persistent profile every feed pane shares
//!   ([`FEED_PROFILE`]), so a login to a feed stays (#299);
//! - no bridge into the page (no host objects, no web messages), no dev tools but a local page's, no context menu, no
//!   browser shortcuts, no autofill or saved passwords but in the feed profile (#513);
//! - every permission request but autoplay refused, downloads cancelled, new windows refused (no popup, no
//!   system browser; a feed's loads in the pane), no credential prompt, no external program for a link, no screen capture
//!   (a runtime without these hooks makes no page);
//! - the top frame stays on loopback, a feed or a file's folder (#691), whichever the address bar picked ([`top_frame_url`]),
//!   through every navigation and redirect; a subframe may load http(s) and about:blank only (no
//!   loopback one under a feed), so no frame hands off to an OS program. A navigation whose address
//!   cannot be read is refused;
//! - no JavaScript dialogs, no file dropped onto the page, no way past a certificate error.
//!
//! What it does NOT protect against: a bug in the browser engine exploitable from web content (the
//! runtime's sandbox has to hold then, as in any browser), and what the page fetches for itself.
//!
//! The app's own drawing lies over this window (gpui's composition is topmost), so the page shows
//! only where the window paints nothing ([`super::BrowserPane`] leaves that hole). Every call and
//! callback runs on the UI thread, WebView2's apartment; a callback only sends a [`PageEvent`].

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};

use async_channel::Sender;
use manifold_core::browser_pane::{
    Kept, Zone, host_of, sign_in_url, subframe_allowed, top_frame_url,
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, ClearBrowsingDataCompletedHandler,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler,
    DownloadStartingEventHandler, FocusChangedEventHandler, HistoryChangedEventHandler,
    LaunchingExternalUriSchemeEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, ScreenCaptureStartingEventHandler,
    ScriptDialogOpeningEventHandler, ServerCertificateErrorDetectedEventHandler,
    SourceChangedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

/// What the page tells its pane.
pub enum PageEvent {
    /// The page exists: what was asked of it before can happen now.
    Ready,
    /// It could not be made (no WebView2 runtime, a folder it cannot use).
    Failed(String),
    /// Its address, title or history changed: read them again.
    Changed,
    /// A top-frame load started.
    Loading,
    /// A top-frame load ended; with why, when it failed (its renderer crashed or hangs, too).
    Loaded(Option<String>),
    /// A navigation to this host was refused.
    Blocked(String),
    /// The page took the keyboard, or gave it up.
    Focus(bool),
    /// Its browser process ended: this page is dead, only a new one shows anything.
    Gone,
}

/// What the pane shows of its page.
pub struct PageState {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
}

struct Live {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

/// One pane's page. Dropping it closes the page.
pub struct Page {
    parent: HWND,
    live: Rc<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
    /// The zone the last [`Page::navigate`] picked: loopback, a feed, or a file's folder (#691).
    local: Rc<Cell<Zone>>,
    /// Made in a kept profile ([`FEED_PROFILE`], [`CLAUDE_PROFILE`]), not its slot's.
    kept: Option<Kept>,
    /// Where it was put last, in the window's pixels, and its zoom; `None` while hidden.
    placed: Cell<Option<(RECT, f64)>>,
}

/// A local page has the engine's dev tools, and a feed's login can be forgotten.
pub const DEV_TOOLS: bool = true;
pub const SIGN_OUT: bool = true;

/// The persistent profile every feed page shares.
pub const FEED_PROFILE: &str = "browser-feeds";
/// The persistent profile every claude.ai page shares (#691), apart from the feeds'.
pub const CLAUDE_PROFILE: &str = "browser-claude";

/// The profile a page is made in: its slot's InPrivate one, or a kept one by its name.
#[derive(Clone, Copy)]
enum Profile {
    Private(usize),
    Kept(&'static str),
}

impl Page {
    /// Starts making a page in `parent`, in the kept profile of `kept` and else in its profile
    /// `slot`, the runtime's files in `folder`; [`PageEvent::Ready`] says when it is there.
    pub fn open(
        parent: HWND,
        folder: &Path,
        slot: usize,
        kept: Option<Kept>,
        events: Sender<PageEvent>,
    ) -> Result<Page, String> {
        let live = Rc::new(RefCell::new(None));
        let focused = Rc::new(Cell::new(false));
        let local = Rc::new(Cell::new(Zone::first(kept)));
        let profile = match kept {
            None => Profile::Private(slot),
            Some(Kept::Feeds) => Profile::Kept(FEED_PROFILE),
            Some(Kept::Claude) => Profile::Kept(CLAUDE_PROFILE),
        };
        let weak = Rc::downgrade(&live);
        let (marked, zone) = (focused.clone(), local.clone());
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                let made = result.and_then(|()| {
                    let env = env.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                    controller(env, parent, profile, events.clone(), weak, marked, zone)
                });
                if let Err(e) = made {
                    let _ = events.try_send(PageEvent::Failed(e.message()));
                }
                Ok(())
            }));
        let options: ICoreWebView2EnvironmentOptions =
            CoreWebView2EnvironmentOptions::default().into();
        let folder = HSTRING::from(folder.as_os_str());
        let made = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &handler)
        };
        made.map_err(|e| e.message())?;
        Ok(Page { parent, live, focused, local, kept, placed: Cell::new(None) })
    }

    /// The kept profile it was made in: a page of another zone's needs another page.
    pub fn holds(&self) -> Option<Kept> {
        self.kept
    }

    fn with(&self, f: impl FnOnce(&Live) -> windows::core::Result<()>) {
        if let Some(live) = self.live.borrow().as_ref()
            && let Err(e) = f(live)
        {
            log::error!("browser pane: {e}");
        }
    }

    /// Loads `url`, which the caller has judged ([`manifold_core::browser_pane`]); the guard
    /// judges every navigation again, and keeps the page in `url`'s zone.
    pub fn navigate(&self, url: &str, zone: Zone) {
        self.local.set(zone);
        let url = HSTRING::from(url);
        self.with(|l| unsafe { l.webview.Navigate(&url) });
    }

    pub fn back(&self) {
        self.with(|l| unsafe { l.webview.GoBack() });
    }

    pub fn forward(&self) {
        self.with(|l| unsafe { l.webview.GoForward() });
    }

    pub fn reload(&self) {
        self.with(|l| unsafe { l.webview.Reload() });
    }

    pub fn stop(&self) {
        self.with(|l| unsafe { l.webview.Stop() });
    }

    /// Reload past the cache.
    pub fn hard_reload(&self) {
        let (method, cache) =
            (HSTRING::from("Page.reload"), HSTRING::from(r#"{"ignoreCache":true}"#));
        let done = None::<&ICoreWebView2CallDevToolsProtocolMethodCompletedHandler>;
        self.with(|l| unsafe { l.webview.CallDevToolsProtocolMethod(&method, &cache, done) });
    }

    /// Runs `js` in the page, whose answer nobody reads: the page gets no way back to the app.
    pub fn script(&self, js: &str) {
        let js = HSTRING::from(js);
        let done = None::<&ICoreWebView2ExecuteScriptCompletedHandler>;
        self.with(|l| unsafe { l.webview.ExecuteScript(&js, done) });
    }

    /// The engine's dev tools, in a window of their own; a feed's page has none ([`lock_down`]).
    pub fn dev_tools(&self) {
        self.with(|l| unsafe { l.webview.OpenDevToolsWindow() });
    }

    /// Forgets the profile's cookies (every feed's login), then loads the page again. Saved
    /// passwords stay.
    pub fn sign_out(&self) {
        self.with(|l| unsafe {
            let view = l.webview.clone();
            let cleared =
                ClearBrowsingDataCompletedHandler::create(Box::new(move |_| view.Reload()));
            let profile: ICoreWebView2Profile2 =
                l.webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()?;
            profile.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, &cleared)
        });
    }

    /// Its address, title and history, once it exists.
    pub fn state(&self) -> Option<PageState> {
        let live = self.live.borrow();
        let webview = &live.as_ref()?.webview;
        let text = |read: &dyn Fn(*mut PWSTR) -> windows::core::Result<()>| {
            let mut value = PWSTR::null();
            read(&mut value).map(|()| take_pwstr(value)).unwrap_or_default()
        };
        let mut back = BOOL::default();
        let mut forward = BOOL::default();
        unsafe {
            let _ = webview.CanGoBack(&mut back);
            let _ = webview.CanGoForward(&mut forward);
            Some(PageState {
                url: text(&|v| webview.Source(v)),
                title: text(&|v| webview.DocumentTitle(v)),
                can_back: back.as_bool(),
                can_forward: forward.as_bool(),
            })
        }
    }

    /// Puts the page at `rect` (the window's pixels) at `zoom`, or hides it. A page that had the
    /// keyboard gives it back to the window as it hides, so a dialog over it gets Enter and Esc.
    pub fn place(&self, at: Option<(RECT, f64)>) {
        if self.live.borrow().is_none() || self.placed.get() == at {
            return;
        }
        self.placed.set(at);
        if at.is_none() {
            self.release_keys();
        }
        self.with(|l| unsafe {
            match at {
                Some((rect, zoom)) => {
                    l.controller.SetBounds(rect)?;
                    l.controller.SetZoomFactor(zoom)?;
                    l.controller.SetIsVisible(true)
                }
                None => l.controller.SetIsVisible(false),
            }
        });
    }

    /// Silences the page, or gives it its sound back.
    pub fn mute(&self, muted: bool) {
        self.with(|l| unsafe { l.webview.cast::<ICoreWebView2_8>()?.SetIsMuted(muted) });
    }

    /// The window moved: the page's own popups (a `<select>`) follow it.
    pub fn moved(&self) {
        self.with(|l| unsafe { l.controller.NotifyParentWindowPositionChanged() });
    }

    /// Whether the page has the keyboard.
    pub fn focused(&self) -> bool {
        self.focused.get()
    }

    /// The keyboard back to the app's window, if the page has it: a click on the app never
    /// reaches the page's window, so the app takes it back itself.
    pub fn release_keys(&self) {
        if self.focused.get() {
            let _ = unsafe { SetFocus(Some(self.parent)) };
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.release_keys();
        if let Some(live) = self.live.borrow_mut().take() {
            let _ = unsafe { live.controller.Close() };
        }
    }
}

/// The environment is there: make the page's window, in the InPrivate profile of its slot, or
/// in a kept one ([`FEED_PROFILE`], [`CLAUDE_PROFILE`]).
fn controller(
    env: ICoreWebView2Environment,
    parent: HWND,
    profile: Profile,
    events: Sender<PageEvent>,
    live: Weak<RefCell<Option<Live>>>,
    focused: Rc<Cell<bool>>,
    local: Rc<Cell<Zone>>,
) -> windows::core::Result<()> {
    let env: ICoreWebView2Environment10 = env.cast()?;
    let options = unsafe { env.CreateCoreWebView2ControllerOptions()? };
    unsafe {
        match profile {
            Profile::Private(slot) => {
                options.SetProfileName(&HSTRING::from(format!("browser-pane-{slot}")))?;
                options.SetIsInPrivateModeEnabled(true)?;
            }
            Profile::Kept(name) => options.SetProfileName(&HSTRING::from(name))?,
        }
    }
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let controller = result
                .and_then(|()| controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            let made = controller.and_then(|controller| {
                // The pane closed while its page was being made: close the page too.
                let Some(live) = live.upgrade() else {
                    unsafe { controller.Close()? };
                    return Ok(());
                };
                // A kept profile keeps what it holds: that is its point.
                let set_up =
                    lock_down(&controller, &events, &focused, &local).and_then(|webview| {
                        if let Profile::Private(_) = profile {
                            clear_then_ready(&webview, &events)?;
                        } else {
                            let _ = events.try_send(PageEvent::Ready);
                        }
                        Ok(webview)
                    });
                match set_up {
                    Ok(webview) => {
                        *live.borrow_mut() = Some(Live { controller, webview });
                        Ok(())
                    }
                    // A page that is not locked down is no page: closed at once.
                    Err(e) => {
                        let _ = unsafe { controller.Close() };
                        Err(e)
                    }
                }
            });
            if let Err(e) = made {
                let _ = events.try_send(PageEvent::Failed(e.message()));
            }
            Ok(())
        },
    ));
    unsafe { env.CreateCoreWebView2ControllerWithOptions(parent, &options, &done) }
}

/// The slot's profile may still hold a closed page's cookies and storage (its `Close()` does not
/// wait): cleared before this page loads anything, as Electron awaits `clearStorageData()`. Only
/// then is the page ready.
fn clear_then_ready(
    webview: &ICoreWebView2,
    events: &Sender<PageEvent>,
) -> windows::core::Result<()> {
    let tx = events.clone();
    let cleared = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        let _ = tx.try_send(match result {
            Ok(()) => PageEvent::Ready,
            Err(e) => PageEvent::Failed(e.message()),
        });
        Ok(())
    }));
    unsafe {
        let profile: ICoreWebView2Profile2 =
            webview.cast::<ICoreWebView2_13>()?.Profile()?.cast()?;
        profile.ClearBrowsingDataAll(&cleared)
    }
}

/// The page's URL as a navigation reports it.
fn uri_of(args: &ICoreWebView2NavigationStartingEventArgs) -> windows::core::Result<String> {
    let mut uri = PWSTR::null();
    unsafe { args.Uri(&mut uri)? };
    Ok(take_pwstr(uri))
}

/// A failed load in one short line; `None` for one that was only replaced by another.
fn load_error(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> Option<String> {
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => return None,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => "Connection refused".into(),
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => "Server unreachable".into(),
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => "Timed out".into(),
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => "Host not found".into(),
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => "Certificate error".into(),
        other => format!("Load error {}", other.0),
    })
}

/// The settings and the handlers that make the page harmless and tell the pane what it does.
fn lock_down(
    controller: &ICoreWebView2Controller,
    events: &Sender<PageEvent>,
    focused: &Rc<Cell<bool>>,
    local: &Rc<Cell<Zone>>,
) -> windows::core::Result<ICoreWebView2> {
    let mut token = 0i64;
    unsafe {
        controller.SetIsVisible(false)?;
        // A file dropped on the page goes nowhere: one meant for a terminal must not reach it.
        controller.cast::<ICoreWebView2Controller4>()?.SetAllowExternalDrop(false)?;
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        // Dev tools for a local page alone (#515), opened from the pane's menu: it is the
        // user's own app.
        let kept = local.get().kept().is_some();
        settings.SetAreDevToolsEnabled(!kept)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        // No alert, confirm or prompt: WebView2 answers them as cancelled (but a page may leave).
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        // The preview sets the zoom; Ctrl+wheel would undo it.
        settings.SetIsZoomControlEnabled(false)?;
        settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;
        let autofill = settings.cast::<ICoreWebView2Settings4>()?;
        // A kept profile (a feed's, claude.ai's) keeps its logins, so it may offer to save and fill
        // them (#513); a local page saves nothing.
        autofill.SetIsPasswordAutosaveEnabled(kept)?;
        autofill.SetIsGeneralAutofillEnabled(kept)?;

        // The top frame stays on loopback or a feed, whichever the address bar picked, redirects
        // included (they start a navigation too). A navigation whose address cannot be read is
        // refused.
        let (tx, zone) = (events.clone(), local.clone());
        let top = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let uri = uri_of(&args);
            if uri.as_deref().is_ok_and(|u| top_frame_url(zone.get(), u).is_some()) {
                let _ = tx.try_send(PageEvent::Loading);
                return Ok(());
            }
            args.SetCancel(true)?;
            if let Ok(uri) = uri {
                let _ = tx.try_send(PageEvent::Blocked(host_of(&uri)));
            }
            Ok(())
        }));
        webview.add_NavigationStarting(&top, &mut token)?;
        let (tx, zone) = (events.clone(), local.clone());
        let frame = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let uri = uri_of(&args);
            if uri.as_deref().is_ok_and(|u| subframe_allowed(zone.get(), u)) {
                return Ok(());
            }
            args.SetCancel(true)?;
            if let Ok(uri) = uri {
                let _ = tx.try_send(PageEvent::Blocked(host_of(&uri)));
            }
            Ok(())
        }));
        webview.add_FrameNavigationStarting(&frame, &mut token)?;
        // No credential prompt (an https iframe answering 401), no handing a link to another
        // program, no screen capture: all refused, as Electron cancels `login`.
        let login = BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_10>()?.add_BasicAuthenticationRequested(&login, &mut token)?;
        let launch = LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_18>()?.add_LaunchingExternalUriScheme(&launch, &mut token)?;
        let capture = ScreenCaptureStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_27>()?.add_ScreenCaptureStarting(&capture, &mut token)?;
        // Handled without a window of its own: nothing opens. A feed's sign-in popup, asked for
        // by a click, loads in the pane itself, judged by the guard like any navigation (#513).
        // shortcut: a sign-in that answers its opener has none here, a real popup window if one does
        let zone = local.clone();
        let popup = NewWindowRequestedEventHandler::create(Box::new(move |view, args| {
            let Some(args) = args else { return Ok(()) };
            args.SetHandled(true)?;
            if zone.get().kept().is_some()
                && let Some(view) = view
            {
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let mut clicked = BOOL::default();
                args.IsUserInitiated(&mut clicked)?;
                // Any other popup (an ad's, a script's) goes nowhere, and without a toast.
                let uri = take_pwstr(uri);
                if clicked.as_bool() && sign_in_url(&uri) {
                    view.Navigate(&HSTRING::from(uri))?;
                }
            }
            Ok(())
        }));
        webview.add_NewWindowRequested(&popup, &mut token)?;
        // Autoplay alone is allowed: a feed starts the next video on a wheel swipe, no gesture.
        let refuse = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                args.PermissionKind(&mut kind)?;
                args.SetState(match kind {
                    COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                    _ => COREWEBVIEW2_PERMISSION_STATE_DENY,
                })?;
            }
            Ok(())
        }));
        webview.add_PermissionRequested(&refuse, &mut token)?;
        let download = DownloadStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetCancel(true)?;
                args.SetHandled(true)?;
            }
            Ok(())
        }));
        webview.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&download, &mut token)?;
        // A certificate error fails the load, as in WebKit: Edge's page would offer a way past it.
        let certificate =
            ServerCertificateErrorDetectedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                }
                Ok(())
            }));
        webview
            .cast::<ICoreWebView2_14>()?
            .add_ServerCertificateErrorDetected(&certificate, &mut token)?;
        // A dialog unanswered is cancelled; a `beforeunload` one would keep the page from leaving
        // (an address typed in the bar), so it is answered "leave", as macOS's WebKit does.
        let dialog = ScriptDialogOpeningEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                args.Kind(&mut kind)?;
                if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD {
                    args.Accept()?;
                }
            }
            Ok(())
        }));
        webview.add_ScriptDialogOpening(&dialog, &mut token)?;

        // What the pane shows of it.
        let tx = events.clone();
        let source = SourceChangedEventHandler::create(Box::new(move |_, _| {
            let _ = tx.try_send(PageEvent::Changed);
            Ok(())
        }));
        webview.add_SourceChanged(&source, &mut token)?;
        let tx = events.clone();
        let history = HistoryChangedEventHandler::create(Box::new(move |_, _| {
            let _ = tx.try_send(PageEvent::Changed);
            Ok(())
        }));
        webview.add_HistoryChanged(&history, &mut token)?;
        let tx = events.clone();
        let title = DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
            let _ = tx.try_send(PageEvent::Changed);
            Ok(())
        }));
        webview.add_DocumentTitleChanged(&title, &mut token)?;
        let tx = events.clone();
        let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut ok = BOOL::default();
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
            args.IsSuccess(&mut ok)?;
            args.WebErrorStatus(&mut status)?;
            let error = if ok.as_bool() { None } else { load_error(status) };
            let _ = tx.try_send(PageEvent::Loaded(error));
            Ok(())
        }));
        webview.add_NavigationCompleted(&completed, &mut token)?;
        let tx = events.clone();
        let crashed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            args.ProcessFailedKind(&mut kind)?;
            let event = match kind {
                COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => PageEvent::Gone,
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => {
                    PageEvent::Loaded(Some("Page crashed".into()))
                }
                COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                    PageEvent::Loaded(Some("Page not responding".into()))
                }
                // An iframe's renderer, the GPU or a helper: the page goes on.
                _ => return Ok(()),
            };
            let _ = tx.try_send(event);
            Ok(())
        }));
        webview.add_ProcessFailed(&crashed, &mut token)?;
        for got in [true, false] {
            let (tx, focused) = (events.clone(), focused.clone());
            let changed = FocusChangedEventHandler::create(Box::new(move |_, _| {
                focused.set(got);
                let _ = tx.try_send(PageEvent::Focus(got));
                Ok(())
            }));
            if got {
                controller.add_GotFocus(&changed, &mut token)?;
            } else {
                controller.add_LostFocus(&changed, &mut token)?;
            }
        }
        Ok(webview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_error_says_so() {
        let bad = load_error(COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID);
        assert_eq!(bad.as_deref(), Some("Certificate error"));
        assert_eq!(load_error(COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED), None);
    }
}
