//! `window_picture` (#1025): a PNG of the window for an agent that builds the look. The window's
//! last frame is drawn once more into a texture of its own (gpui's `render_to_image`), so the
//! picture shows the window as Manifold drew it, covered or not, and asks the system for no
//! screen recording. It shows all of the window (every pane, what is typed there, Settings), so
//! the user is asked on a card first (`workspace/agent_asks.rs`) or has allowed this tool on its
//! own. The file goes to `<data folder>/window-pictures/`, which keeps the newest [`KEEP`]; the
//! agent hears its path and gets it as an image.
//!
//! No shipped build has it: gpui draws a window into a picture only with
//! its `test-support` feature, which would ship test code. The picture through the system's own
//! capture is #1089; once builds have it, All tools' tip (`settings_index::ALLOW_ALL_INFO`)
//! names it among what only its own Allow lets through.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gpui::{App, Window};
use image::RgbaImage;
use manifold_config::atomic::write_atomic;
use manifold_core::agent_tools::Outcome;

use crate::agent_tools::Reply;

/// The folder in the data folder; the MCP server reads a picture only from there.
pub const FOLDER: &str = manifold_core::agent_tools::PICTURES;
/// How many pictures the folder keeps.
pub const KEEP: usize = 5;

/// What the agent hears where this build or system draws no picture.
pub const NO_PICTURE: &str = "No picture: this build of Manifold cannot draw its window into one.";
/// What the agent hears when the window drew no frame without the card: it is minimised, say.
pub const NO_FRAME: &str = "No picture: the window drew no frame";
/// What the agent hears in a run that saves nothing.
const NO_FOLDER: &str = "No picture: Manifold runs without a data folder.";

/// Whether this build can draw its window into a picture: gpui does that only with its
/// `test-support` feature (the app's `window_picture`), and only on Windows and macOS. The
/// feature is off by default, so every shipped build answers [`NO_PICTURE`]: decided for #1025
/// on 2026-12-14, until the system's own capture takes the picture (#1089).
pub const BUILT: bool =
    cfg!(any(test, all(feature = "window_picture", any(windows, target_os = "macos"))));

/// A test's picture, in place of the window's frame: a headless test window has no renderer.
#[cfg(test)]
pub struct TestPicture(pub RgbaImage);
#[cfg(test)]
impl gpui::Global for TestPicture {}

/// The window's last frame drawn into a picture.
#[cfg(any(test, feature = "window_picture"))]
fn draw(window: &Window, cx: &App) -> anyhow::Result<RgbaImage> {
    #[cfg(test)]
    if let Some(TestPicture(image)) = cx.try_global::<TestPicture>() {
        return Ok(image.clone());
    }
    // Only a test reads the app here.
    let _ = cx;
    window.render_to_image()
}

#[cfg(not(any(test, feature = "window_picture")))]
fn draw(_window: &Window, _cx: &App) -> anyhow::Result<RgbaImage> {
    anyhow::bail!(NO_PICTURE)
}

/// Where a picture would go, before the user is asked for one. `Err`: what the agent hears at
/// once, with no card, as nothing would come of a yes (a build that draws none, a run without a
/// data folder).
pub fn folder(cx: &App) -> Result<PathBuf, &'static str> {
    if !BUILT {
        return Err(NO_PICTURE);
    }
    crate::config::data_dir(cx).map(|data| data.join(FOLDER)).ok_or(NO_FOLDER)
}

/// The window's last frame as a picture for the agent, after the user's yes (`agreed`: how it
/// came, as every card's call hears it first): drawn here, then encoded and written off the UI
/// thread. `reply` hears the file's path and carries the picture, or why there is none.
pub fn send(reply: Reply, agreed: &'static str, window: &Window, cx: &App) {
    let failed = move |why: String| failed(agreed, &why);
    let drawn = folder(cx).map_err(str::to_owned).and_then(|dir| {
        let no = |e: anyhow::Error| {
            format!("No picture: {}", manifold_core::mcp_probe::one_line(&e.to_string()))
        };
        Ok((dir, draw(window, cx).map_err(no)?))
    });
    let (dir, image) = match drawn {
        Ok(drawn) => drawn,
        Err(why) => {
            let _ = reply.try_send(failed(why));
            return;
        }
    };
    let now = manifold_core::clock::epoch_now_ms();
    cx.background_executor()
        .spawn(async move {
            let outcome = match save(&dir, &image, now) {
                Ok(path) => Outcome::picture(format!("{agreed}: {}", said(&image, &path)), path),
                Err(e) => failed(format!("No picture: it could not be written: {e}")),
            };
            let _ = reply.try_send(outcome);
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
        "Manifold's window as it is now, {} x {} pixels: {}",
        image.width(),
        image.height(),
        path.display()
    )
}

/// `image` written as a PNG into `dir` (made when missing), named by `now` (ms since the epoch);
/// all but the newest [`KEEP`] pictures there are deleted.
pub fn save(dir: &Path, image: &RgbaImage, now: u64) -> io::Result<PathBuf> {
    if image.width() == 0 || image.height() == 0 {
        return Err(io::Error::other("the window has no size now"));
    }
    fs::create_dir_all(dir)?;
    let mut png = Vec::new();
    image
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(io::Error::other)?;
    // Two pictures within a millisecond: the second gets the next name.
    let mut at = now;
    let path = loop {
        let path = dir.join(format!("window-{at}.png"));
        if !path.exists() {
            break path;
        }
        at += 1;
    };
    write_atomic(&path, &png)?;
    sweep(dir, &path);
    Ok(path)
}

/// Deletes all but the newest [`KEEP`] pictures of `dir`: by name, which counts up. Never
/// `written`, the one just made: a clock set back gives it an older name than the rest.
fn sweep(dir: &Path, written: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut pictures: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let at = name.strip_prefix("window-")?.strip_suffix(".png")?.parse().ok()?;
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
            format!("Manifold's window as it is now, 1203 x 801 pixels: {}", path.display())
        );
        assert!(save(tmp.path(), &RgbaImage::new(0, 10), 8).is_err());
    }

    #[test]
    fn the_folder_keeps_the_newest_five() {
        let tmp = tempfile::tempdir().unwrap();
        let image = RgbaImage::new(2, 2);
        for at in [1, 1, 3, 4, 5, 6, 7] {
            save(tmp.path(), &image, at).unwrap();
        }
        fs::write(tmp.path().join("notes.txt"), "kept").unwrap();
        let mut names: Vec<String> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let kept = ["notes.txt", "window-3.png", "window-4.png", "window-5.png", "window-6.png"];
        assert_eq!(names, [&kept[..], &["window-7.png"]].concat());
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
