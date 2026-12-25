//! The window a page is in, inside the app's own: where the page shows, and whether it gets the
//! mouse. The app draws over it, so a menu or a dialog lies over a page that goes on showing; the
//! host is disabled meanwhile, and what is clicked there is the app's window's.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN,
};
use windows::core::w;

pub(super) struct Host(pub HWND);

impl Host {
    pub fn new(parent: HWND) -> windows::core::Result<Host> {
        // A class of the system's: the page fills it, so it draws nothing itself.
        let (class, style) = (w!("STATIC"), WS_CHILD | WS_CLIPCHILDREN);
        let ex = WINDOW_EX_STYLE::default();
        let parent = Some(parent);
        unsafe {
            CreateWindowExW(ex, class, w!(""), style, 0, 0, 0, 0, parent, None, None, None)
                .map(Host)
        }
    }

    /// Puts it at `rect` of the app's window, and shows it.
    pub fn put(&self, rect: RECT) -> windows::core::Result<()> {
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        unsafe { SetWindowPos(self.0, None, rect.left, rect.top, w, h, flags) }
    }

    /// Leaves the app's window what lies in `parts`, in the window's own pixels: a card is there.
    pub fn leave(&self, at: RECT, parts: &[RECT]) {
        let (left, top) = (at.left, at.top);
        unsafe {
            let region = (!parts.is_empty()).then(|| {
                let whole = CreateRectRgn(0, 0, at.right - left, at.bottom - top);
                for part in parts {
                    let part = CreateRectRgn(
                        part.left - left,
                        part.top - top,
                        part.right - left,
                        part.bottom - top,
                    );
                    CombineRgn(Some(whole), Some(whole), Some(part), RGN_DIFF);
                    let _ = DeleteObject(part.into());
                }
                whole
            });
            // The window has the region from here on.
            SetWindowRgn(self.0, region, true);
        }
    }

    pub fn hide(&self) -> windows::core::Result<()> {
        let stays = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        unsafe { SetWindowPos(self.0, None, 0, 0, 0, 0, stays | SWP_HIDEWINDOW) }
    }

    pub fn takes_mouse(&self, yes: bool) {
        let _ = unsafe { EnableWindow(self.0, yes) };
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}
