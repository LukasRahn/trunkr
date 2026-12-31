//! The app's button in Windows' taskbar: how many agents need the user, as a small number on it, and
//! one flash when the first of them does while another app is in front. macOS and Linux have neither
//! here: their notifications say it.

use trunkr_core::chrome::Rgba;

/// The main window's button.
#[derive(Default)]
pub struct Taskbar {
    #[cfg(windows)]
    to: Option<std::sync::mpsc::Sender<(usize, Rgba)>>,
    shown: usize,
    /// How often it flashed.
    #[cfg(test)]
    pub flashes: usize,
}

impl Taskbar {
    /// The button of `window`.
    pub fn of(window: &gpui::Window) -> Taskbar {
        #[cfg(all(windows, not(test)))]
        {
            let to = Some(win::follow(crate::window_picture::handle(window)));
            Taskbar { to, ..Taskbar::default() }
        }
        #[cfg(not(all(windows, not(test))))]
        {
            let _ = window;
            Taskbar::default()
        }
    }

    /// How many need the user now, on a ground of `colour`. Whether it is the first of them.
    pub fn show(&mut self, count: usize, colour: Rgba) -> bool {
        let before = std::mem::replace(&mut self.shown, count);
        #[cfg(windows)]
        if before != count
            && let Some(to) = &self.to
        {
            let _ = to.send((count, colour));
        }
        #[cfg(not(windows))]
        let _ = colour;
        before == 0 && count > 0
    }

    #[cfg(test)]
    pub fn shown(&self) -> usize {
        self.shown
    }
}

/// What the number reads: two characters at most.
#[cfg(any(windows, test))]
fn number(count: usize) -> String {
    if count > 9 { "9+".to_owned() } else { count.to_string() }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod win {
    use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};

    use trunkr_core::chrome::Rgba;
    use windows::Win32::Foundation::{COLORREF, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET,
        DIB_RGB_COLORS, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
        DrawTextW, FW_BOLD, GdiFlush, HBITMAP, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode,
        SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
    };
    use windows::core::{HSTRING, Result, w};

    /// The button is there a moment after the window, and takes no number before: for so long after the
    /// start it is told again, this often.
    const STARTS: Duration = Duration::from_secs(12);
    const AGAIN: Duration = Duration::from_secs(3);

    /// Shows what comes on the button of window `window`, the newest of what waits. On a thread of
    /// its own: the taskbar is another program, which can keep the app waiting.
    pub fn follow(window: isize) -> Sender<(usize, Rgba)> {
        let (to, from) = channel::<(usize, Rgba)>();
        let thread = std::thread::Builder::new().name("taskbar".into());
        let shows = thread.spawn(move || {
            // SAFETY: a plain call for this thread, which ends with the app.
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let began = Instant::now();
            let mut next = from.recv().ok();
            while let Some(mut newest) = next {
                while let Ok(newer) = from.try_recv() {
                    newest = newer;
                }
                if let Err(e) = set(window, newest.0, newest.1) {
                    log::warn!("the taskbar's number: {e}");
                }
                next = if began.elapsed() > STARTS {
                    from.recv().ok()
                } else {
                    match from.recv_timeout(AGAIN) {
                        Ok(newer) => Some(newer),
                        Err(RecvTimeoutError::Timeout) => Some(newest),
                        Err(RecvTimeoutError::Disconnected) => None,
                    }
                };
            }
        });
        if let Err(e) = shows {
            log::warn!("the taskbar's number: {e}");
        }
        to
    }

    fn set(window: isize, count: usize, colour: Rgba) -> Result<()> {
        // SAFETY: COM is ready on this thread; the taskbar copies the icon, which is ended after.
        unsafe {
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
            list.HrInit()?;
            let window = HWND(window as _);
            if count == 0 {
                return list.SetOverlayIcon(window, HICON::default(), w!(""));
            }
            let side = GetSystemMetrics(SM_CXSMICON).clamp(16, 64);
            let icon = icon(&super::number(count), side, colour)?;
            let agents = if count == 1 { "agent needs" } else { "agents need" };
            let says = HSTRING::from(format!("{count} {agents} you"));
            let set = list.SetOverlayIcon(window, icon, &says);
            let _ = DestroyIcon(icon);
            set
        }
    }

    /// `text` on a disc of `colour`, `side` px wide.
    fn icon(text: &str, side: i32, colour: Rgba) -> Result<HICON> {
        let pixels = pixels(text, side, colour)?;
        // SAFETY: both bitmaps get as many bytes as they read, and are ended once the icon, which
        // has copies of them, is made.
        unsafe {
            let bits = CreateBitmap(side, side, 1, 32, Some(pixels.as_ptr().cast()));
            // A row of the mask is whole 16-bit words.
            let none = vec![0u8; (side as usize).div_ceil(16) * 2 * side as usize];
            let mask = CreateBitmap(side, side, 1, 1, Some(none.as_ptr().cast()));
            let info = ICONINFO {
                fIcon: true.into(),
                hbmMask: mask,
                hbmColor: bits,
                ..ICONINFO::default()
            };
            let icon = CreateIconIndirect(&info);
            let _ = DeleteObject(bits.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }

    /// That icon's pixels, top row first, as blue, green, red and alpha.
    pub(super) fn pixels(text: &str, side: i32, colour: Rgba) -> Result<Vec<[u8; 4]>> {
        let ink = coverage(text, side)?;
        let [r, g, b] = [colour.r, colour.g, colour.b].map(|c| f32::from(c) / 255.0);
        // Dark on a light colour, white on a dark one.
        let light = 0.299 * r + 0.587 * g + 0.114 * b > 0.55;
        let ink_of = if light { 0.08 } else { 1.0 };
        let half = side as f32 / 2.0;
        let pixel = |at: usize| {
            let (x, y) = ((at as i32 % side) as f32 + 0.5, (at as i32 / side) as f32 + 0.5);
            let alpha = (half + 0.5 - (x - half).hypot(y - half)).clamp(0.0, 1.0);
            let ink = f32::from(ink[at]) / 255.0;
            let mix = |c: f32| ((c + (ink_of - c) * ink) * 255.0).round() as u8;
            [mix(b), mix(g), mix(r), (alpha * 255.0).round() as u8]
        };
        Ok((0..(side * side) as usize).map(pixel).collect())
    }

    /// How much of each pixel `text` covers, drawn in the middle of a square `side` px wide.
    fn coverage(text: &str, side: i32) -> Result<Vec<u8>> {
        // SAFETY: the bitmap's bits are read only after the drawing is flushed and before it is
        // ended; every object made here is ended here.
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: side,
                    // Top row first.
                    biHeight: -side,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..BITMAPINFOHEADER::default()
                },
                ..BITMAPINFO::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap: HBITMAP =
                CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            // Two characters need smaller ones.
            let height = if text.len() > 1 { side * 11 / 16 } else { side * 13 / 16 };
            let font = CreateFontW(
                -height,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old = (SelectObject(dc, bitmap.into()), SelectObject(dc, font.into()));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let mut words: Vec<u16> = text.encode_utf16().collect();
            let mut area = RECT { left: 0, top: 0, right: side, bottom: side };
            let place = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP;
            DrawTextW(dc, &mut words, &mut area, place);
            let _ = GdiFlush();
            let drawn = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (side * side) as usize);
            let ink = drawn.iter().map(|pixel| pixel[1]).collect();
            SelectObject(dc, old.0);
            SelectObject(dc, old.1);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            Ok(ink)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMBER: Rgba = Rgba::hex(0xe5b454);

    #[test]
    fn only_the_first_one_calls() {
        let mut button = Taskbar::default();
        assert!(!button.show(0, AMBER));
        assert!(button.show(1, AMBER));
        assert!(!button.show(3, AMBER) && !button.show(1, AMBER), "the user knows already");
        assert!(!button.show(0, AMBER) && button.show(2, AMBER));
        assert_eq!((number(3), number(12)), ("3".to_owned(), "9+".to_owned()));
    }

    /// The number is drawn on a round ground: its corners are clear, its middle row has ink.
    #[cfg(windows)]
    #[test]
    fn the_number_is_drawn_on_a_disc() {
        for text in ["1", "8", "9+"] {
            let side = 32;
            let pixels = win::pixels(text, side, AMBER).unwrap();
            let at = |x: i32, y: i32| pixels[(y * side + x) as usize];
            assert_eq!(at(0, 0)[3], 0, "{text}: a corner");
            assert_eq!(at(16, 2)[3], 255, "{text}: the disc");
            let dark = pixels.iter().filter(|p| p[2] < 80 && p[3] == 255).count();
            assert!((20..500).contains(&dark), "{text}: {dark} dark pixels");
            if let Ok(folder) = std::env::var("TRUNKR_SHOW_ICONS") {
                let bytes = pixels.iter().flat_map(|[b, g, r, a]| [*r, *g, *b, *a]).collect();
                let image = image::RgbaImage::from_raw(32, 32, bytes).unwrap();
                let name = format!("number-{}.png", text.replace('+', "-plus"));
                image.save(std::path::Path::new(&folder).join(name)).unwrap();
            }
        }
    }
}
