//! A local file's path typed into a pane: a file or folder dropped on the pane, and the screenshot
//! fallback of the app's own paste. The quoting is `trunkr_core::drop_path_quote`, the image folder
//! `trunkr_core::pasted_images`; this decides WHEN, and says in the pane's header why nothing was pasted.
//! Both go through the pane's one paste funnel, so an agent in the pane sees a paste.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use gpui::{ClipboardEntry, ClipboardItem, Context, Image, ImageFormat, Window};
use trunkr_core::drop_path_quote::{
    PasteTarget, PathPasteRefusal, paste_paths_text, paste_target_for,
};
use trunkr_core::pasted_images::{
    ImagePasteRefusal, MAX_PASTED_IMAGE_PIXELS, PASTED_IMAGES_DIR, new_pasted_image_name,
    save_pasted_image,
};

use super::{PaneEvent, TerminalView};

/// A path that is no text (not UTF-8): a control character stands in for it, which every shell's
/// quoting refuses as unsupported, at the place the path itself would be judged.
fn path_text(path: &Path) -> &str {
    path.to_str().unwrap_or("\0")
}

/// One short hint in the pane's header; the quiet refusal shows none.
fn refuse(text: &'static str, cx: &mut Context<TerminalView>) {
    if !text.is_empty() {
        cx.emit(PaneEvent::Hint { text: text.into(), refused: true });
    }
}

/// Where a pasted image goes and the text the pane gets for it, decided BEFORE anything is
/// encoded or written: the quoting refuses an SSH pane and a shell we cannot quote for, and each
/// of them costs no encode and leaves no file behind.
pub(crate) fn image_destination(
    target: PasteTarget,
    data_dir: Option<PathBuf>,
) -> Result<(PathBuf, String, String), ImagePasteRefusal> {
    // Absolute: the pane reads the path from its own folder, not the app's (a `--data-dir` can
    // be relative).
    let data_dir = data_dir.and_then(|d| std::path::absolute(d).ok());
    let dir = data_dir.ok_or(ImagePasteRefusal::Failed)?.join(PASTED_IMAGES_DIR);
    let name = new_pasted_image_name().map_err(|_| ImagePasteRefusal::Failed)?;
    let path = dir.join(&name);
    let text =
        paste_paths_text(&[path_text(&path)], target, None).map_err(ImagePasteRefusal::Path)?;
    Ok((dir, name, text))
}

/// The clipboard image as PNG bytes: a PNG as it is, anything else decoded and encoded. Its size is
/// read from the header first, so a gigantic bitmap costs no encode.
pub(crate) fn clipboard_png(image: &Image) -> Result<Vec<u8>, ImagePasteRefusal> {
    let format = match image.format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Ico => image::ImageFormat::Ico,
        ImageFormat::Pnm => image::ImageFormat::Pnm,
        // Never reaches here (`raster_image` passes none): a vector image has no pixels to save.
        ImageFormat::Svg => return Err(ImagePasteRefusal::NoImage),
    };
    let reader = image::ImageReader::with_format(Cursor::new(&image.bytes), format);
    let (width, height) = reader.into_dimensions().map_err(|_| ImagePasteRefusal::Failed)?;
    if u64::from(width) * u64::from(height) > MAX_PASTED_IMAGE_PIXELS {
        return Err(ImagePasteRefusal::TooLarge);
    }
    if format == image::ImageFormat::Png {
        return Ok(image.bytes.clone());
    }
    let decoded = image::load_from_memory_with_format(&image.bytes, format)
        .map_err(|_| ImagePasteRefusal::Failed)?;
    let mut png = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| ImagePasteRefusal::Failed)?;
    Ok(png)
}

/// The clipboard's text: its text entries only, or `None`. gpui's own `text()` falls back to the
/// paths of files copied in Explorer, which would reach the shell unquoted and run together:
/// [`clipboard_files`] has those.
pub(crate) fn clipboard_text(item: &ClipboardItem) -> Option<String> {
    let text: String = item
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::String(s) => Some(s.text().as_str()),
            _ => None,
        })
        .collect();
    (!text.is_empty()).then_some(text)
}

/// The files copied to the clipboard, if it holds any.
pub(crate) fn clipboard_files(item: &ClipboardItem) -> Option<Vec<PathBuf>> {
    let files: Vec<PathBuf> = item
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(files) => Some(files.paths().to_vec()),
            _ => None,
        })
        .flatten()
        .collect();
    (!files.is_empty()).then_some(files)
}

/// The clipboard's first image with pixels, if it holds one.
fn raster_image(item: Option<ClipboardItem>) -> Option<Image> {
    item?.into_entries().find_map(|entry| match entry {
        ClipboardEntry::Image(image) if image.format != ImageFormat::Svg => Some(image),
        _ => None,
    })
}

impl TerminalView {
    /// What the pane's pty runs, as far as a local path is concerned. Read from the binary it was
    /// started with, never from what the pane was asked to run: an SSH pane is ssh, whatever else
    /// it believes. No live shell (not started, or ended) is no target.
    pub(crate) fn paste_target(&self) -> Result<PasteTarget, PathPasteRefusal> {
        let live = self.program.as_deref().filter(|_| self.exit_code().is_none());
        let program = live.ok_or(PathPasteRefusal::NoPane)?;
        Ok(program.to_str().map_or(PasteTarget::Unknown, |p| paste_target_for(p, cfg!(windows))))
    }

    /// Files dropped on the pane: their paths, quoted for its shell, typed with no Enter. All or
    /// nothing: one path that cannot be quoted refuses the drop.
    pub fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.in_chat(window, cx, |chat, window, cx| chat.drop_files(paths, window, cx)) {
            return;
        }
        let texts: Vec<&str> = paths.iter().map(|p| path_text(p)).collect();
        match self.paste_target().and_then(|target| paste_paths_text(&texts, target, None)) {
            Ok(text) => self.paste_text(text, window, cx),
            Err(reason) => refuse(reason.text(), cx),
        }
    }

    /// The app's paste found no text (`clipboardImagePath`): the clipboard image, saved in the data
    /// folder, pasted as that file's quoted path. Nothing on the clipboard is the quiet case, as a
    /// paste of nothing always was. The encode and the write run off the UI thread. An SSH pane's
    /// image goes to its host instead (#764, the workspace's `host_paste`).
    pub(super) fn paste_image(
        &mut self,
        item: Option<ClipboardItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(image) = raster_image(item) else { return };
        if self.paste_target() == Ok(PasteTarget::Remote) {
            return cx.emit(PaneEvent::PasteImageOnHost(std::sync::Arc::new(image)));
        }
        let data_dir = crate::config::data_dir(cx);
        let prepared = self
            .paste_target()
            .map_err(ImagePasteRefusal::Path)
            .and_then(|target| image_destination(target, data_dir));
        let (dir, name, text) = match prepared {
            Ok(prepared) => prepared,
            Err(reason) => return refuse(reason.text(), cx),
        };
        cx.spawn_in(window, async move |view, cx| {
            let save = async move {
                clipboard_png(&image).and_then(|png| save_pasted_image(&dir, &name, &png))
            };
            let saved = cx.background_executor().spawn(save).await;
            let _ = view.update_in(cx, |view, window, cx| match saved {
                // The shell may have ended during the encode: nothing to paste into then.
                Ok(_) if view.paste_target().is_err() => {
                    refuse(PathPasteRefusal::NoPane.text(), cx)
                }
                Ok(_) => {
                    cx.emit(PaneEvent::Hint { text: "Image pasted".into(), refused: false });
                    view.paste_text(text, window, cx);
                }
                Err(reason) => refuse(reason.text(), cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn bmp(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(width, height, image::Rgb([200, 100, 50]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Bmp)
            .unwrap();
        out
    }

    /// PNG's CRC-32 (IEEE), for a header edited in place.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    fn clip(format: ImageFormat, bytes: Vec<u8>) -> Image {
        Image { format, bytes, id: 0 }
    }

    #[test]
    fn a_png_is_saved_as_it_is() {
        let bytes = png(3, 2);
        assert_eq!(clipboard_png(&clip(ImageFormat::Png, bytes.clone())), Ok(bytes));
    }

    #[test]
    fn a_bitmap_is_encoded_as_png_with_its_pixels() {
        let out = clipboard_png(&clip(ImageFormat::Bmp, bmp(4, 3))).unwrap();
        let back = image::load_from_memory_with_format(&out, image::ImageFormat::Png).unwrap();
        assert_eq!((back.width(), back.height()), (4, 3));
        assert_eq!(back.to_rgb8().get_pixel(1, 1), &image::Rgb([200, 100, 50]));
    }

    #[test]
    fn too_many_pixels_are_refused_from_the_header_alone() {
        // 8001 x 8000 is just over the limit; the header says so before any pixel is decoded.
        let mut header = png(1, 1);
        // IHDR's width and height sit at bytes 16..24 of a PNG, its CRC (over type and data) at
        // 29..33: without a matching CRC the decoder would refuse the header as corrupt.
        header[16..20].copy_from_slice(&8001u32.to_be_bytes());
        header[20..24].copy_from_slice(&8000u32.to_be_bytes());
        let crc = crc32(&header[12..29]);
        header[29..33].copy_from_slice(&crc.to_be_bytes());
        let over = clipboard_png(&clip(ImageFormat::Png, header.clone()));
        assert_eq!(over, Err(ImagePasteRefusal::TooLarge));
        // Negative control: the same edit to a size at the limit is read, not refused.
        header[16..20].copy_from_slice(&8000u32.to_be_bytes());
        let crc = crc32(&header[12..29]);
        header[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(clipboard_png(&clip(ImageFormat::Png, header.clone())), Ok(header));
        const {
            assert!(8001 * 8000 > MAX_PASTED_IMAGE_PIXELS && 8000 * 8000 == MAX_PASTED_IMAGE_PIXELS)
        };
    }

    #[test]
    fn bytes_that_are_not_the_image_they_claim_fail() {
        let wrong = clip(ImageFormat::Bmp, b"not a bitmap".to_vec());
        assert_eq!(clipboard_png(&wrong), Err(ImagePasteRefusal::Failed));
    }

    #[test]
    fn only_an_image_with_pixels_is_taken_from_the_clipboard() {
        assert_eq!(raster_image(None), None);
        assert_eq!(raster_image(Some(ClipboardItem::new_string("text".into()))), None);
        let svg = ClipboardItem::from(clip(ImageFormat::Svg, b"<svg/>".to_vec()));
        assert_eq!(raster_image(Some(svg)), None);
        let png = clip(ImageFormat::Png, png(1, 1));
        assert_eq!(raster_image(Some(ClipboardItem::from(png.clone()))), Some(png));
    }

    #[test]
    fn the_image_path_is_quoted_before_anything_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let data = Some(tmp.path().to_owned());
        let remote = image_destination(PasteTarget::Remote, data.clone());
        assert_eq!(remote, Err(ImagePasteRefusal::Path(PathPasteRefusal::Remote)));
        let unknown = image_destination(PasteTarget::Unknown, data.clone());
        assert_eq!(unknown, Err(ImagePasteRefusal::Path(PathPasteRefusal::UnknownShell)));
        assert!(!tmp.path().join(PASTED_IMAGES_DIR).exists(), "no folder for a refused paste");
        let shell = PasteTarget::Shell(trunkr_core::drop_path_quote::PasteShell::Posix);
        let (dir, name, text) = image_destination(shell, data).unwrap();
        assert_eq!(dir, tmp.path().join(PASTED_IMAGES_DIR));
        assert_eq!(
            text,
            format!("'{}' ", dir.join(&name).to_str().unwrap().replace('\'', "'\\''"))
        );
        assert_eq!(image_destination(shell, None), Err(ImagePasteRefusal::Failed));
    }

    #[test]
    fn copied_files_are_no_text_to_paste() {
        let files = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![PathBuf::from("My Docs/a.txt"), PathBuf::from("b.txt")].into(),
            ))],
        };
        assert_eq!(clipboard_text(&files), None);
        let paths = clipboard_files(&files).unwrap_or_default();
        assert_eq!(paths, [PathBuf::from("My Docs/a.txt"), PathBuf::from("b.txt")]);
        // Negative control: gpui's own text() would hand the paths over, unquoted.
        assert!(files.text().is_some());
        let text = ClipboardItem::new_string("echo hi".into());
        assert_eq!(clipboard_text(&text).as_deref(), Some("echo hi"));
        assert_eq!(clipboard_files(&text), None);
        assert_eq!(clipboard_text(&ClipboardItem::new_string(String::new())), None);
    }

    #[test]
    fn a_relative_data_folder_gives_an_absolute_image_path() {
        let shell = PasteTarget::Shell(trunkr_core::drop_path_quote::PasteShell::Posix);
        let (dir, _, _) = image_destination(shell, Some(PathBuf::from("relative-data"))).unwrap();
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(dir.ends_with(Path::new("relative-data").join(PASTED_IMAGES_DIR)));
    }

    #[test]
    fn a_path_is_its_own_text() {
        assert_eq!(path_text(Path::new("/fine/it's here")), "/fine/it's here");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_no_text_refuses_the_drop_as_unsupported() {
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/a\xffb"));
        let shell = PasteTarget::Shell(trunkr_core::drop_path_quote::PasteShell::Posix);
        let texts = ["/ok", path_text(odd)];
        assert_eq!(paste_paths_text(&texts, shell, None), Err(PathPasteRefusal::Unsupported));
        // …but a remote pane is still said to be remote first, as for any other path.
        let remote = paste_paths_text(&texts, PasteTarget::Remote, None);
        assert_eq!(remote, Err(PathPasteRefusal::Remote));
    }
}
