//! The windows a page asks for. A tab is the pane's to open; a pop-up is a second page in the
//! same profile, made while the engine waits with the page's call and locked down before the
//! engine gets it, so nothing ever runs in one that is not.

use std::rc::Rc;

use async_channel::Receiver;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{NewWindowRequestedEventHandler, WindowCloseRequestedEventHandler};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
use windows::core::Interface;

use super::{Making, Page, host, says, text_of};
use crate::browser_pane::guard::{Guard, PageEvent, Wish};

type Done = windows::core::Result<()>;

/// The engine waits as long as this is there.
struct Waits(ICoreWebView2Deferral);

impl Drop for Waits {
    fn drop(&mut self) {
        if let Err(e) = unsafe { self.0.Complete() } {
            log::warn!("browser pane: a pop-up: {e}");
        }
    }
}

/// A pop-up being made, for its opener.
pub(super) struct Opening {
    args: ICoreWebView2NewWindowRequestedEventArgs,
    waits: Waits,
    opener: Rc<Guard>,
    url: String,
    page: Page,
    events: Receiver<PageEvent>,
}

impl Opening {
    /// Its page is made and locked down, or is not: the engine gets it, and then the pane.
    pub fn end(self, made: Done) {
        let Opening { args, waits, opener, url, page, events } = self;
        let given = made.and_then(|()| {
            let live = page.live.borrow();
            let view = live.as_ref().map(|live| &live.webview);
            unsafe { args.SetNewWindow(view) }
        });
        drop(waits);
        opener.send(match given {
            Ok(()) => PageEvent::Popup(Box::new(page), events),
            Err(e) => {
                log::error!("browser pane: a pop-up: {e}");
                PageEvent::PopupBlocked(url)
            }
        });
    }
}

/// What the page says of the window it wants.
fn wish_of(
    args: &ICoreWebView2NewWindowRequestedEventArgs,
    host: windows::Win32::Foundation::HWND,
) -> windows::core::Result<Wish> {
    unsafe {
        let features = args.WindowFeatures()?;
        let named = args.cast::<ICoreWebView2NewWindowRequestedEventArgs2>()?;
        let ctrl = GetKeyState(VK_CONTROL.0.into()) < 0;
        Ok(Wish {
            name: text_of(|v| named.Name(v))?,
            has_size: says(|v| features.HasSize(v)),
            clicked: says(|v| args.IsUserInitiated(v)),
            background: ctrl || host::was_middle_click(host),
        })
    }
}

pub(super) fn listen(
    webview: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    making: &Making,
) -> Done {
    let (guard, env, kit) = (making.guard.clone(), env.clone(), making.kit.clone());
    let inside = making.inside;
    let asked = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // Without a window from here on none opens.
        unsafe { args.SetHandled(true)? };
        let url = text_of(|v| unsafe { args.Uri(v) })?;
        if !guard.new_window(&url, &wish_of(&args, inside)?) {
            return Ok(());
        }
        let waits = Waits(unsafe { args.GetDeferral()? });
        let (tx, events) = async_channel::unbounded();
        let (judge, open) = guard.popup(tx);
        let made = Page::begin(&kit, judge, Some(open)).and_then(|(page, mut making)| {
            let opener = guard.clone();
            making.opening = Some(Opening { args, waits, opener, url: url.clone(), page, events });
            making.controller(env.clone())
        });
        if let Err(e) = made {
            log::error!("browser pane: a pop-up: {e}");
            guard.send(PageEvent::PopupBlocked(url));
        }
        Ok(())
    }));
    let tell = making.guard.clone();
    let closes = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        tell.send(PageEvent::Closed);
        Ok(())
    }));
    let mut token = 0;
    unsafe {
        webview.add_NewWindowRequested(&asked, &mut token)?;
        webview.add_WindowCloseRequested(&closes, &mut token)
    }
}
