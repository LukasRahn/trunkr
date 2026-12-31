//! A page an agent wrote taken along: saved as a file where the user says, or its picture on the
//! clipboard. What is made of it is made while the user still looks for the place, so it is mostly
//! there as that is found.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, AppContext as _, AsyncWindowContext, ClipboardItem, Image, ImageFormat, Window};
use trunkr_core::page_downloads::download_name;
use trunkr_ui::{flash, flash_refused};

use crate::browser_pane::{export, shot};
use crate::page_store::dress;

/// It could not be made, or not be written.
const NOT_SAVED: &str = "Could not save the page";
const NOT_COPIED: &str = "Could not copy the page";
/// What takes longer than this says that it is at it, and then that it is done.
const SLOW: Duration = Duration::from_millis(700);

/// What a page is saved as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveAs {
    Html,
    Png,
    Pdf,
}

impl SaveAs {
    fn ending(self) -> &'static str {
        match self {
            SaveAs::Html => "html",
            SaveAs::Png => "png",
            SaveAs::Pdf => "pdf",
        }
    }
}

/// A page to take along.
pub(crate) struct Out {
    pub file: PathBuf,
    /// The look that shows now, for a page of the app's own: it may have been drawn in another one.
    pub css: Option<String>,
    /// What it is called.
    pub name: String,
    /// Where the user looks for a place first, if that is there.
    pub folder: PathBuf,
}

/// Asks where to and saves it there as `kind`. Of what works at once nothing is said.
pub(crate) fn save(out: Out, kind: SaveAs, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            if saved(out, kind, cx).await.is_err() {
                let _ = cx.update(|window, cx| flash_refused(window, cx, NOT_SAVED));
            }
        })
        .detach();
}

async fn saved(out: Out, kind: SaveAs, cx: &mut AsyncWindowContext) -> Result<(), ()> {
    let folder = out.folder.clone();
    let there = cx.background_spawn(async move { folder.is_dir() }).await;
    let folder = if there { Some(out.folder.clone()) } else { trunkr_config::paths::home_dir() };
    let name = file_name(&out.name, kind);
    let asked = cx.update(|_, cx| {
        cx.prompt_for_new_path(folder.as_deref().unwrap_or(Path::new("")), Some(&name))
    });
    let make = cx.spawn(async move |cx| made(&out, kind, cx).await);
    let to = match asked.map_err(|_| ())?.await {
        Ok(Ok(Some(to))) => to,
        Ok(Err(e)) => {
            log::warn!("a page: nothing asks where to save it: {e}");
            return Err(());
        }
        // The user thought better of it.
        _ => return Ok(()),
    };
    let (all, slow) = patient(make, "Saving\u{2026}", cx).await;
    let (bytes, cut) = all.ok_or(())?;
    let write = cx.background_spawn(async move { std::fs::write(place_of(to, kind), bytes) });
    write.await.map_err(|e| log::warn!("a page: it was not saved: {e}"))?;
    says_done("Saved", slow, cut, cx);
    Ok(())
}

/// Puts its picture on the clipboard.
pub(crate) fn copy(out: Out, window: &mut Window, cx: &mut App) {
    window
        .spawn(cx, async move |cx| {
            let make = cx.spawn(async move |cx| made(&out, SaveAs::Png, cx).await);
            let (all, _) = patient(make, "Copying\u{2026}", cx).await;
            let Some((png, cut)) = all else {
                let _ = cx.update(|window, cx| flash_refused(window, cx, NOT_COPIED));
                return;
            };
            let image = Image::from_bytes(ImageFormat::Png, png);
            let _ = cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&image)));
            says_done("Copied", true, cut, cx);
        })
        .detach();
}

/// What `kind` of it has in it, and whether that ends before the page does.
async fn made(out: &Out, kind: SaveAs, cx: &mut AsyncWindowContext) -> Option<(Vec<u8>, bool)> {
    let as_file = async |cx: &mut AsyncWindowContext| {
        let (file, css) = (out.file.clone(), out.css.clone());
        let read = async move {
            if let Some(css) = css {
                dress(&file, &css)?;
            }
            std::fs::read(&file)
        };
        let read = cx.background_spawn(read).await;
        read.inspect_err(|e| log::warn!("a page to take along: {e}")).ok()
    };
    let kind = match kind {
        SaveAs::Html => return Some((as_file(cx).await?, false)),
        SaveAs::Png => export::Kind::Picture,
        SaveAs::Pdf => export::Kind::Pdf,
    };
    let turn = shot::turn(cx).await?;
    as_file(cx).await?;
    export::make(turn, out.file.clone(), kind, cx).await
}

/// What `work` comes to, and whether it took so long that the user was told what it does.
async fn patient<T: 'static>(
    work: gpui::Task<T>,
    doing: &'static str,
    cx: &mut AsyncWindowContext,
) -> (T, bool) {
    let slow = Rc::new(Cell::new(false));
    let was = slow.clone();
    let says = cx.spawn(async move |cx| {
        cx.background_executor().timer(SLOW).await;
        was.set(cx.update(|window, cx| flash(window, cx, doing)).is_ok());
    });
    let done = work.await;
    drop(says);
    (done, slow.get())
}

/// Says that the user can go on with it: only where they waited, or where not all of it is there.
fn says_done(did: &str, waited: bool, cut: bool, cx: &mut AsyncWindowContext) {
    let words = match (cut, waited) {
        (true, _) => format!("{did} what fits in a picture, a PDF has all of it"),
        (false, true) => did.to_owned(),
        (false, false) => return,
    };
    let _ = cx.update(|window, cx| flash(window, cx, words));
}

/// What a file of the page called `name` is called at first.
fn file_name(name: &str, kind: SaveAs) -> String {
    let name = name.replace(['/', '\\'], "-");
    let name = if name.trim().is_empty() { "Page" } else { name.trim() };
    download_name(&format!("{name}.{}", kind.ending()), |_| false)
}

/// Where `to` is written, which the user may have named without its ending: with it, and then as
/// one more beside a file that is there, as nobody was asked about that one. Reads the disk.
fn place_of(to: PathBuf, kind: SaveAs) -> PathBuf {
    // "v1.2" has none either.
    let ending = to.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let has = !ending.is_empty() && ending.chars().any(|c| c.is_ascii_alphabetic());
    let Some(name) = to.file_name().and_then(|name| name.to_str()).filter(|_| !has) else {
        return to;
    };
    let name = format!("{name}.{}", kind.ending());
    let name = download_name(&name, |name| to.with_file_name(name).exists());
    to.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WHEN a page is saved THEN its file has its name as every system takes it, with the ending
    /// that says what it is, and no file the user was not asked about is written over.
    #[test]
    fn a_file_has_the_name_of_its_page() {
        let named = |name: &str| file_name(name, SaveAs::Pdf);
        assert_eq!(named("Sales: this year?"), "Sales_ this year_.pdf");
        assert_eq!(named("A/B test v1.2"), "A-B test v1.2.pdf");
        assert_eq!((named(" "), named("con")), ("Page.pdf".into(), "_con.pdf".into()));

        let dir = tempfile::tempdir().unwrap();
        let place = |name: &str| {
            let to = place_of(dir.path().join(name), SaveAs::Png);
            to.file_name().unwrap().to_string_lossy().into_owned()
        };
        std::fs::write(dir.path().join("a.png"), "").unwrap();
        assert_eq!(["a.png", "a.txt"].map(place), ["a.png", "a.txt"], "that one was asked about");
        assert_eq!(["b", "v1.2", "a"].map(place), ["b.png", "v1.2.png", "a (2).png"]);
    }
}
