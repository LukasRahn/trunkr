//! The window a page is in, inside the app's own: where the page shows, and whether it gets the
//! mouse. The app draws over it, so a menu or a dialog lies over a page that goes on showing; the
//! host is disabled meanwhile, and what is clicked there is the app's window's.

use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DestroyWindow, GWLP_USERDATA, GWLP_WNDPROC, SWP_HIDEWINDOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowLongPtrW,
    SetWindowPos, WINDOW_EX_STYLE, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_PARENTNOTIFY, WM_RBUTTONDOWN,
    WNDPROC, WS_CHILD, WS_CLIPCHILDREN,
};
use windows::core::w;

pub(super) struct Host(pub HWND);

/// What the system's class does with a message.
static OF_CLASS: OnceLock<isize> = OnceLock::new();

/// Keeps whether the last button pressed on the page was the middle one: the engine says of a
/// click only that there was one, and tells the windows around it which.
unsafe extern "system" fn hears(at: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_PARENTNOTIFY {
        let button = (w.0 & 0xffff) as u32;
        if [WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN].contains(&button) {
            let middle = isize::from(button == WM_MBUTTONDOWN);
            unsafe { SetWindowLongPtrW(at, GWLP_USERDATA, middle) };
        }
    }
    let class = OF_CLASS.get().copied().unwrap_or_default();
    unsafe { CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(class), at, msg, w, l) }
}

/// Whether the last button pressed on the page in window `host` was the middle one. Asked once.
pub(super) fn was_middle_click(host: HWND) -> bool {
    unsafe { SetWindowLongPtrW(host, GWLP_USERDATA, 0) == 1 }
}

impl Host {
    pub fn new(parent: HWND) -> windows::core::Result<Host> {
        // A class of the system's: the page fills it, so it draws nothing itself.
        let (class, style) = (w!("STATIC"), WS_CHILD | WS_CLIPCHILDREN);
        let ex = WINDOW_EX_STYLE::default();
        let parent = Some(parent);
        unsafe {
            let host =
                CreateWindowExW(ex, class, w!(""), style, 0, 0, 0, 0, parent, None, None, None)?;
            let class = SetWindowLongPtrW(host, GWLP_WNDPROC, hears as *const () as isize);
            OF_CLASS.get_or_init(|| class);
            Ok(Host(host))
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
