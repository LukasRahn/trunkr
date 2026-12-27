//! `window_picture` (#1025): a PNG of the window for an agent that builds the look. Windows takes it
//! of the window's own content (`PrintWindow`, #1089), covered or not, and of nothing else on the
//! screen. It shows all of the window (every pane, its web pages, what is typed there, Settings), so
//! the user is asked on a card first (`workspace/agent_asks.rs`) or has allowed this tool on its
//! own. The file goes to `<data folder>/window-pictures/`, which keeps the newest [`KEEP`]; the
//! agent hears its path and gets it as an image.
//!
//! macOS and Linux have none: what takes a picture there takes the whole screen, which no agent
//! must get. Their agents are not told of the tool (`agent_tools::DRAWS_WINDOW`).
//!
//! The pictures of web pages (`page_picture`, `workspace/page_tools.rs`) are in the same folder:
//! those come from the page's engine, so every build has them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui::{App, Window};
use image::RgbaImage;
use trunkr_config::atomic::write_atomic;
use trunkr_core::agent_tools::{DRAWS_WINDOW, Outcome};

use crate::agent_tools::Reply;

/// The folder in the data folder; the MCP server reads a picture only from there.
pub const FOLDER: &str = trunkr_core::agent_tools::PICTURES;
/// How many pictures the folder keeps.
pub const KEEP: usize = 5;

/// What the agent hears where the system takes no picture of the window alone.
pub const NO_PICTURE: &str = "No picture: Trunkr takes none of its window on this system.";
/// What the agent hears when the window drew no frame without the card.
pub const NO_FRAME: &str = "No picture: the window drew no frame";
/// What the agent hears in a run that saves nothing.
const NO_FOLDER: &str = "No picture: Trunkr runs without a data folder.";

/// Whether this build takes a picture of its window. A test has one of its own ([`TestPicture`]).
pub const BUILT: bool = DRAWS_WINDOW || cfg!(test);

/// A test's picture, in place of the window's: a headless test window has none.
#[cfg(test)]
pub struct TestPicture(pub RgbaImage);
#[cfg(test)]
impl gpui::Global for TestPicture {}

/// What takes the picture of `window`, off the UI thread.
#[cfg(all(windows, not(test)))]
fn camera(window: &Window, _: &App) -> impl FnOnce() -> Result<RgbaImage, String> + Send + 'static {
    let window = handle(window);
    move || {
        // The last frame may still be on its way to the screen: the picture would show the one
        // before it, with the card.
        // SAFETY: a plain call without arguments.
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
        print(window)
    }
}

#[cfg(all(not(windows), not(test)))]
fn camera(_: &Window, _: &App) -> impl FnOnce() -> Result<RgbaImage, String> + Send + 'static {
    || Err(NO_PICTURE.into())
}

#[cfg(test)]
fn camera(_: &Window, cx: &App) -> impl FnOnce() -> Result<RgbaImage, String> + Send + 'static {
    let image = cx.try_global::<TestPicture>().map(|picture| picture.0.clone());
    move || image.ok_or_else(|| NO_PICTURE.into())
}

/// `window` as the system knows it (its `HWND`), for [`print`].
#[cfg(windows)]
pub fn handle(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// What the window with the [`handle`] `window` shows, covered by others or not, and nothing else
/// of the screen. From any thread.
#[cfg(windows)]
pub fn print(window: isize) -> Result<RgbaImage, String> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic};
    let hwnd = HWND(window as _);
    let mut rect = RECT::default();
    // SAFETY: plain GDI on our own window; every object made here is released below.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return Err("the window is minimised".into());
        }
        GetClientRect(hwnd, &mut rect).map_err(|e| e.to_string())?;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 {
            return Err("the window has no size".into());
        }
        let screen = GetDC(Some(hwnd));
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bitmap.into());
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT: a DirectX window's content too.
        let printed = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(1 | 2)).as_bool();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        SelectObject(dc, old);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(Some(hwnd), screen);
        if !printed || lines != h {
            return Err("Windows took no picture of the window".into());
        }
        // BGRA to RGBA, every pixel opaque.
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        RgbaImage::from_raw(w as u32, h as u32, pixels).ok_or_else(|| "a picture cut short".into())
    }
}

/// Where a picture would go, before the user is asked for one. `Err`: what the agent hears at
/// once, with no card, as nothing would come of a yes (a system without it, a run without a data
/// folder).
pub fn folder(cx: &App) -> Result<PathBuf, &'static str> {
    if !BUILT {
        return Err(NO_PICTURE);
    }
    crate::config::data_dir(cx).map(|data| data.join(FOLDER)).ok_or(NO_FOLDER)
}

/// The window as it is now as a picture for the agent, after the user's yes (`agreed`: how it
/// came, as every card's call hears it first): taken, encoded and written off the UI thread.
/// `reply` hears the file's path and carries the picture, or why there is none.
pub fn send(reply: Reply, agreed: &'static str, window: &Window, cx: &App) {
    let dir = match folder(cx) {
        Ok(dir) => dir,
        Err(why) => {
            let _ = reply.try_send(failed(agreed, why));
            return;
        }
    };
    let camera = camera(window, cx);
    let now = trunkr_core::clock::epoch_now_ms();
    let picture = move || {
        let image = camera().map_err(|why| format!("No picture: {why}"))?;
        let path = save(&dir, &image, now)
            .map_err(|e| format!("No picture: it could not be written: {e}"))?;
        Ok::<_, String>(Outcome::picture(format!("{agreed}: {}", said(&image, &path)), path))
    };
    cx.background_executor()
        .spawn(async move {
            let _ = reply.try_send(picture().unwrap_or_else(|why| failed(agreed, &why)));
        })
        .detach();
}

/// What the call hears where the user's yes (`agreed`: how it came) gave no picture.
pub fn failed(agreed: &str, why: &str) -> Outcome {
    Outcome::error(format!("{agreed}, but it did not happen: {why}"))
}

/// The answer's text for `image` saved at `path`.
fn said(image: &RgbaImage, path: &Path) -> String {
    format!(
        "Trunkr's window as it is now, {} x {} pixels: {}",
        image.width(),
        image.height(),
        path.display()
    )
}

/// The folder for the pictures of web pages; `Err`: what the agent hears where there is none.
pub fn pages(cx: &App) -> Result<PathBuf, &'static str> {
    crate::config::data_dir(cx).map(|data| data.join(FOLDER)).ok_or(NO_FOLDER)
}

/// What the names of the window's and of the pages' pictures start with.
const OF_WINDOW: &str = "window-";
const OF_PAGE: &str = "page-";

/// `image` written as a PNG into `dir` (made when missing), named by `now` (ms since the epoch);
/// all but the newest [`KEEP`] pictures of the window there are deleted.
pub fn save(dir: &Path, image: &RgbaImage, now: u64) -> io::Result<PathBuf> {
    if image.width() == 0 || image.height() == 0 {
        return Err(io::Error::other("the window has no size now"));
    }
    let mut png = Vec::new();
    image
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    keep(dir, OF_WINDOW, &png, now)
}

/// `png`, a page's picture, written into `dir` as [`save`] writes the window's.
pub fn save_page(dir: &Path, png: &[u8], now: u64) -> io::Result<PathBuf> {
    keep(dir, OF_PAGE, png, now)
}

fn keep(dir: &Path, kind: &str, png: &[u8], now: u64) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    // Two pictures within a millisecond: the second gets the next name.
    let mut at = now;
    let path = loop {
        let path = dir.join(format!("{kind}{at}.png"));
        if !path.exists() {
            break path;
        }
        at += 1;
    };
    write_atomic(&path, png)?;
    sweep(dir, kind, &path);
    Ok(path)
}

/// Deletes all but the newest [`KEEP`] pictures of `kind` in `dir`: by name, which counts up. Never
/// `written`, the one just made: a clock set back gives it an older name than the rest.
fn sweep(dir: &Path, kind: &str, written: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut pictures: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let at = name.strip_prefix(kind)?.strip_suffix(".png")?.parse().ok()?;
            Some((at, e.path()))
        })
        .filter(|(_, path)| path != written)
        .collect();
    pictures.sort();
    let old = (pictures.len() + 1).saturating_sub(KEEP);
    for (_, path) in pictures.into_iter().take(old) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1025 (acceptance: a PNG of the window at its pixel size): the picture is written as a
    /// PNG of exactly the drawn size, and the answer says that size and names the file.
    #[test]
    fn the_picture_is_a_png_at_the_windows_pixel_size() {
        let tmp = tempfile::tempdir().unwrap();
        let mut image = RgbaImage::new(1203, 801);
        image.put_pixel(1202, 800, image::Rgba([10, 20, 30, 255]));
        let path = save(tmp.path(), &image, 7).unwrap();
        assert_eq!(path, tmp.path().join("window-7.png"));
        let back = image::open(&path).unwrap().to_rgba8();
        assert_eq!(back.dimensions(), (1203, 801));
        assert_eq!(back.get_pixel(1202, 800), &image::Rgba([10, 20, 30, 255]));
        assert_eq!(
            said(&image, &path),
            format!("Trunkr's window as it is now, 1203 x 801 pixels: {}", path.display())
        );
        assert!(save(tmp.path(), &RgbaImage::new(0, 10), 8).is_err());
    }

    /// #1089: a window that is minimised, or gone, gives no picture and says why; nothing else of
    /// the screen is taken in its place.
    #[cfg(windows)]
    #[test]
    fn a_minimised_window_gives_no_picture() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_MINIMIZE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;
        // SAFETY: a window of this thread, never shown, destroyed below.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("a test's"),
                WS_OVERLAPPEDWINDOW | WS_MINIMIZE,
                0,
                0,
                300,
                200,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a window");
        assert_eq!(print(window.0 as isize), Err("the window is minimised".to_owned()));
        // SAFETY: made above.
        unsafe { DestroyWindow(window).expect("destroyed") };
        assert!(print(window.0 as isize).is_err(), "a window that is gone");
        assert!(print(0).is_err(), "no window at all, never the screen");
    }

    #[test]
    fn the_folder_keeps_the_newest_five() {
        let tmp = tempfile::tempdir().unwrap();
        let image = RgbaImage::new(2, 2);
        for at in [1, 1, 3, 4, 5, 6, 7] {
            save(tmp.path(), &image, at).unwrap();
        }
        fs::write(tmp.path().join("notes.txt"), "kept").unwrap();
        // The pages' pictures are counted on their own.
        let page = save_page(tmp.path(), b"png", 1).unwrap();
        assert_eq!(page, tmp.path().join("page-1.png"));
        let mut names: Vec<String> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let kept = (3..8).map(|at| format!("window-{at}.png"));
        let kept: Vec<String> =
            ["notes.txt", "page-1.png"].map(String::from).into_iter().chain(kept).collect();
        assert_eq!(names, kept);
    }

    /// #1025: the picture just made stays, though a clock set back names it older than the rest.
    #[test]
    fn the_sweep_keeps_the_picture_just_made() {
        let tmp = tempfile::tempdir().unwrap();
        let image = RgbaImage::new(2, 2);
        for at in 10..16 {
            save(tmp.path(), &image, at).unwrap();
        }
        let path = save(tmp.path(), &image, 3).unwrap();
        assert!(path.is_file(), "the picture just made is gone");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), KEEP);
    }
}
