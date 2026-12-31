//! The pictures of a conversation as they are drawn: small ones made off the UI's thread, once
//! each, and the large one of the viewer only while that is open. A file is read only where it is
//! on this disk; one on the web is a link until the user opens it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Image, ImageFormat, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, StatefulInteractiveElement, Styled,
    StyledImage, WeakEntity, div, img, px,
};
use trunkr_chat::model::Kind;
use trunkr_chat::picture::Data;
use trunkr_chat::rows::Row;
use trunkr_chat::text::Block;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::page_files::there_without_links;
use trunkr_core::path_links::is_network_path;
use trunkr_ui::{Button, Size, Tip, cut_text, hsla};

use super::ChatView;
use super::menus::About;
use super::rich::{Paper, To};

/// The longer side of a small one, for twice the size it is drawn at.
const SMALL: u32 = 960;
/// A file larger than this is not read.
const FILE: u64 = 40_000_000;
/// A file that shows is looked at again so long after the last time.
const LOOKS: Duration = Duration::from_secs(2);
/// So many small ones are kept.
const KEPT: usize = 200;

/// Which picture: one of an entry's, a file the agent's words name, or one that goes along with the
/// next message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Which {
    Of { place: Option<String>, entry: u64, n: usize },
    File(String),
    Shot(u64),
}

#[derive(Clone)]
pub(super) enum Shown {
    Waits,
    Here { small: Arc<Image>, width: u32, height: u32 },
    Gone,
}

/// When a file was written and how long it is; `None`: it is not there.
type Stamp = Option<(SystemTime, u64)>;

struct Kept {
    shown: Shown,
    /// When it was last drawn, by the shelf's clock.
    at: u64,
    /// A file may be written anew: what it was when it was read, and when that was looked at.
    stamp: Stamp,
    looked: Instant,
}

/// The small pictures.
#[derive(Default)]
pub(super) struct Shelf {
    all: HashMap<Which, Kept>,
    clock: u64,
    /// Where those of the last frame lie.
    pub places: Vec<(Bounds<Pixels>, Which)>,
}

impl Shelf {
    pub fn clear(&mut self) {
        self.all.clear();
    }

    fn sweep(&mut self) {
        if self.all.len() <= KEPT {
            return;
        }
        let mut seen: Vec<u64> = self.all.values().map(|kept| kept.at).collect();
        seen.sort_unstable();
        let old = seen[seen.len() - KEPT / 2];
        self.all.retain(|_, kept| kept.at >= old);
    }
}

/// Whether `target`, as Markdown names it, is a page's and not a file's.
pub(super) fn on_the_web(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The file `path` names for an agent in `folder`; `None`: nothing that is read from here.
pub(super) fn file_of(path: &str, folder: &Path) -> Option<PathBuf> {
    let path = path.strip_prefix("file:///").map_or(path, |rest| {
        // `file:///C:/a.png` names a drive, `file:///a.png` the root.
        if rest.as_bytes().get(1) == Some(&b':') { rest } else { &path["file://".len()..] }
    });
    if is_network_path(path) || path.contains(char::is_control) || path.contains("://") {
        return None;
    }
    let file = folder.join(path);
    (file.is_absolute() && !is_network_path(&file.to_string_lossy())).then_some(file)
}

/// Reads the disk.
fn stamp_of(data: &Data, folder: &Path) -> Stamp {
    let Data::File(path) = data else { return None };
    let file = file_of(path, folder).filter(|file| there_without_links(file))?;
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The bytes of `data`. Reads the disk.
pub(super) fn bytes_of(data: &Data, folder: &Path) -> Option<Arc<[u8]>> {
    match data {
        Data::Bytes(bytes) => Some(bytes.clone()),
        Data::File(path) => {
            let file = file_of(path, folder)?;
            if !there_without_links(&file) {
                return None;
            }
            let meta = std::fs::metadata(&file).ok()?;
            if !meta.is_file() || meta.len() > FILE {
                return None;
            }
            std::fs::read(file).ok().map(Into::into)
        }
        Data::Gone => None,
    }
}

/// How `bytes` are written and how large they are; `None`: no picture this app draws.
fn look(bytes: &[u8]) -> Option<(image::ImageFormat, ImageFormat, u32, u32)> {
    let format = image::guess_format(bytes).ok()?;
    let kind = match format {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        _ => return None,
    };
    let reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let (width, height) = reader.into_dimensions().ok()?;
    let most = trunkr_core::pasted_images::MAX_PASTED_IMAGE_PIXELS;
    let fits = width > 0 && height > 0 && u64::from(width) * u64::from(height) <= most;
    fits.then_some((format, kind, width, height))
}

/// Whether pictures of `format` may move. Every frame of one would be held whole, so only its first
/// is drawn.
fn may_move(format: image::ImageFormat) -> bool {
    matches!(format, image::ImageFormat::Gif | image::ImageFormat::WebP)
}

fn png(picture: &image::DynamicImage) -> Option<Image> {
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Image::from_bytes(ImageFormat::Png, out.into_inner()))
}

/// `bytes` as the whole picture, with its size.
pub(super) fn whole(bytes: &[u8]) -> Option<(Arc<Image>, u32, u32)> {
    let (format, kind, width, height) = look(bytes)?;
    let whole = match may_move(format) {
        true => png(&image::load_from_memory_with_format(bytes, format).ok()?)?,
        false => Image::from_bytes(kind, bytes.to_vec()),
    };
    Some((Arc::new(whole), width, height))
}

/// `bytes` as a small picture. The size is the whole one's.
pub(super) fn small(bytes: &[u8]) -> Option<Shown> {
    let (format, kind, width, height) = look(bytes)?;
    let small = if width.max(height) <= SMALL && !may_move(format) {
        Image::from_bytes(kind, bytes.to_vec())
    } else {
        let picture = image::load_from_memory_with_format(bytes, format).ok()?;
        let fits = width.max(height) <= SMALL;
        png(&if fits { picture } else { picture.thumbnail(SMALL, SMALL) })?
    };
    Some(Shown::Here { small: Arc::new(small), width, height })
}

/// A picture as a row shows it.
#[derive(Clone)]
pub(super) struct Tile {
    pub which: Which,
    pub shown: Shown,
    /// What it is called, for the tooltip.
    pub name: String,
    /// Its address, where it is on the web: nothing loads it.
    pub web: Option<String>,
}

const GAP: f32 = 8.0;

/// The size a picture of `width` × `height` is drawn at within `most`: never larger than it is.
pub(super) fn fitted((width, height): (u32, u32), most: (f32, f32)) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let by = (most.0 / w).min(most.1 / h).min(1.0);
    ((w * by).max(24.0), (h * by).max(24.0))
}

/// How many of pictures `widths` wide stand in two lines of `room`.
fn in_two_lines(widths: &[f32], room: f32) -> usize {
    let (mut line, mut x) = (0, 0.0);
    for (i, w) in widths.iter().enumerate() {
        if x > 0.0 && x + GAP + w > room {
            (line, x) = (line + 1, 0.0);
            if line == 2 {
                return i;
            }
        }
        x += if x > 0.0 { GAP + w } else { *w };
    }
    widths.len()
}

/// The pictures of a row: one alone as it is, several at one height, each as wide as it is, in two
/// lines at most.
pub(super) fn gallery(
    id: impl Into<gpui::ElementId>,
    tiles: Vec<Tile>,
    high: f32,
    p: &Paper<'_>,
    right: bool,
) -> gpui::Stateful<gpui::Div> {
    let (t, room) = (p.t, p.room);
    let alone = tiles.len() == 1;
    let high = if room < 500.0 { high.min(95.0) } else { high };
    let size = |tile: &Tile| match &tile.shown {
        _ if tile.web.is_some() => (room.min(320.0), 88.0),
        Shown::Here { width, height, .. } if alone => {
            fitted((*width, *height), (room.min(360.0), 240.0))
        }
        Shown::Here { width, height, .. } => {
            let w = *width as f32 / (*height).max(1) as f32 * high;
            (w.clamp(40.0, room.min(360.0)), high)
        }
        _ => (high * 1.4, high),
    };
    let sizes: Vec<(f32, f32)> = tiles.iter().map(size).collect();
    let widths: Vec<f32> = sizes.iter().map(|s| s.0).collect();
    let shown = in_two_lines(&widths, room);
    let rest = tiles.len() - shown;
    let view = p.view.clone();
    div()
        .id(id)
        .debug_selector(|| "chat-pictures".into())
        .flex()
        .flex_wrap()
        .gap(px(GAP))
        .when(right, |d| d.justify_end())
        .children(tiles.into_iter().zip(sizes).take(shown).enumerate().map(|(i, (tile, size))| {
            let covered = (rest > 0 && i + 1 == shown).then(|| format!("+{}", rest + 1));
            let marked = p.about.as_ref() == Some(&About::Picture(tile.which.clone()));
            picture(i, tile, size, covered, marked, t, &view)
        }))
}

fn picture(
    i: usize,
    tile: Tile,
    (w, h): (f32, f32),
    covered: Option<String>,
    marked: bool,
    t: &ChromeTheme,
    view: &WeakEntity<ChatView>,
) -> AnyElement {
    let round = trunkr_ui::rpx(tokens::RADIUS_SM);
    let frame = div()
        .id(("picture", i))
        .debug_selector(|| "chat-picture".into())
        .relative()
        .flex_none()
        .w(px(w))
        .h(px(h))
        .rounded(round)
        .border_1()
        .border_color(hsla(if marked { t.text } else { t.border }))
        .bg(hsla(t.bg_elev))
        .overflow_hidden();
    let quiet = |words: String| {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(words)
    };
    // The menu over it asks what lies under the pointer.
    let (which, seen) = (tile.which.clone(), view.clone());
    let place = gpui::canvas(
        move |bounds, _, cx| {
            let _ = seen.update(cx, |v, _| v.shelf.places.push((bounds, which)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    if let Some(url) = tile.web {
        let host = url.split('/').nth(2).unwrap_or_default().to_owned();
        let (view, words) = (view.clone(), tile.name.clone());
        return frame
            .bg(gpui::transparent_black())
            .border_dashed()
            .border_color(hsla(t.border_active))
            .px(px(tokens::SPACE_MD))
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(cut_text(("web-name", i), tile.name).text_size(px(tokens::UI_FONT_SM)))
                    .child(
                        cut_text(("web-host", i), host)
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint)),
                    ),
            )
            .child(Button::new(("web-open", i), "Open picture").size(Size::Compact).on_press(
                move |_, window, cx| {
                    let _ = view.update(cx, |v, cx| {
                        v.follow(&To::Url(url.clone()), &words, window, cx);
                    });
                },
            ))
            .into_any_element();
    }
    let body = match &tile.shown {
        Shown::Here { small, .. } => img(small.clone())
            .size_full()
            .rounded(round)
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element(),
        Shown::Waits => quiet(String::new()).into_any_element(),
        Shown::Gone => quiet("No picture any more".into()).into_any_element(),
    };
    let there = matches!(tile.shown, Shown::Here { .. });
    let (view, which) = (view.clone(), tile.which);
    let frame = frame
        .child(body)
        .child(place)
        .children(covered.map(|words| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(t.bg.with_alpha(0.72)))
                .text_size(px(tokens::UI_FONT_LG))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(words)
        }))
        .when(there, |d| {
            d.cursor_pointer()
                .hover(|s| s.border_color(hsla(t.text_dim)))
                // The press would begin a selection.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |v, cx| v.open_viewer(&which, window, cx));
                })
        });
    match there && !tile.name.is_empty() {
        true => Tip::new(("picture-tip", i), tile.name, frame).into_any_element(),
        false => frame.into_any_element(),
    }
}

impl ChatView {
    /// The picture `which`, whose bytes are `data`; it is made if nobody asked for it before.
    pub(super) fn picture(&mut self, which: &Which, data: &Data, cx: &mut Context<Self>) -> Shown {
        self.shelf.clock += 1;
        let now = self.shelf.clock;
        let mut was = None;
        if let Some(kept) = self.shelf.all.get_mut(which) {
            kept.at = now;
            let file = matches!(data, Data::File(_));
            if !file || matches!(kept.shown, Shown::Waits) || kept.looked.elapsed() < LOOKS {
                return kept.shown.clone();
            }
            kept.looked = Instant::now();
            was = Some((kept.shown.clone(), kept.stamp));
        }
        if *data == Data::Gone {
            return Shown::Gone;
        }
        if was.is_none() {
            self.shelf.sweep();
            let kept = Kept { shown: Shown::Waits, at: now, stamp: None, looked: Instant::now() };
            self.shelf.all.insert(which.clone(), kept);
        }
        let (data, folder, key) = (self.data_by_now(data), self.folder.clone(), which.clone());
        let known = was.as_ref().map(|(_, stamp)| *stamp);
        let made = cx.background_spawn(async move {
            let stamp = stamp_of(&data, &folder);
            if known == Some(stamp) {
                return None;
            }
            let shown = bytes_of(&data, &folder).and_then(|bytes| small(&bytes));
            Some((shown.unwrap_or(Shown::Gone), stamp))
        });
        cx.spawn(async move |this, cx| {
            let Some(made) = made.await else { return };
            let _ = this.update(cx, |this, cx| {
                if let Some(kept) = this.shelf.all.get_mut(&key) {
                    (kept.shown, kept.stamp) = made;
                    // Its row may be another height now.
                    this.pictures_came(cx);
                }
            });
        })
        .detach();
        was.map_or(Shown::Waits, |(shown, _)| shown)
    }

    /// The pictures of entry `id` of the place that shows.
    pub(super) fn tiles_of(&mut self, id: u64, cx: &mut Context<Self>) -> Vec<Tile> {
        let thread = self.chat().thread_of(self.place.as_deref());
        let all = thread.and_then(|t| t.entry(id)).map(|e| e.pictures().to_vec());
        let all = all.unwrap_or_default().into_iter().enumerate();
        all.map(|(n, picture)| {
            let which = Which::Of { place: self.place.clone(), entry: id, n };
            let name = name_of(&picture.data);
            let shown = self.picture(&which, &picture.data, cx);
            Tile { which, shown, name, web: None }
        })
        .collect()
    }

    /// The pictures the words of `row` name, by how they name them.
    pub(super) fn named_pictures(
        &mut self,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> HashMap<String, Tile> {
        let Row::Text(id) = row else { return HashMap::new() };
        let thread = self.chat().thread_of(self.place.as_deref());
        let Some(Kind::Text { text, .. }) = thread.and_then(|t| t.entry(*id)).map(|e| &e.kind)
        else {
            return HashMap::new();
        };
        if !text.contains("![") {
            return HashMap::new();
        }
        let page = self.page(*id, text);
        let mut all = HashMap::new();
        for named in page.iter().filter_map(|b| match b {
            Block::Pictures { all, .. } => Some(all),
            _ => None,
        }) {
            for one in named {
                let which = Which::File(one.target.clone());
                let web = on_the_web(&one.target).then(|| one.target.clone());
                let shown = match web {
                    Some(_) => Shown::Gone,
                    None => self.picture(&which, &Data::File(one.target.clone()), cx),
                };
                let name = match one.about.trim() {
                    "" => name_of(&Data::File(one.target.clone())),
                    about => about.to_owned(),
                };
                all.insert(one.target.clone(), Tile { which, shown, name, web });
            }
        }
        all
    }
}

/// The file's name, where it is one.
pub(super) fn name_of(data: &Data) -> String {
    match data {
        Data::File(path) => path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_picture_is_read_from_this_disk_only() {
        let folder = std::env::temp_dir();
        for no in [
            r"\\host\share\a.png",
            "//host/share/a.png",
            "file://host/share/a.png",
            "file:////host/share/a.png",
            "https://example.test/a.png",
            "data:image/png;base64,aa",
            r"\??\UNC\host\a.png",
        ] {
            assert!(
                file_of(no, &folder).is_none_or(|f| !is_network_path(&f.to_string_lossy())),
                "{no}"
            );
            assert!(bytes_of(&Data::File(no.into()), &folder).is_none(), "{no}");
        }
        assert_eq!(file_of("out/a.png", &folder), Some(folder.join("out/a.png")));
        assert!(on_the_web("HTTPS://example.test/a.png") && !on_the_web("a.png"));
    }

    /// WHEN a message has many pictures THEN two lines of them show, and none is drawn larger than
    /// it is.
    #[test]
    fn pictures_stand_in_two_lines_at_most() {
        assert_eq!(in_two_lines(&[100.0; 3], 400.0), 3);
        assert_eq!(in_two_lines(&[100.0; 9], 316.0), 6);
        assert_eq!(in_two_lines(&[500.0, 500.0, 500.0], 316.0), 2, "one too wide has a line");
        assert_eq!(fitted((40, 30), (360.0, 240.0)), (40.0, 30.0));
        assert_eq!(fitted((1440, 720), (360.0, 240.0)), (360.0, 180.0));
    }

    #[test]
    fn a_large_picture_becomes_a_small_one_that_knows_its_size() {
        let mut out = std::io::Cursor::new(Vec::new());
        let picture = image::DynamicImage::new_rgb8(3000, 100);
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let bytes = out.into_inner();
        let Some(Shown::Here { small, width, height }) = small(&bytes) else { panic!() };
        assert_eq!((width, height), (3000, 100));
        let small = image::load_from_memory(small.bytes()).unwrap();
        assert_eq!(small.width(), SMALL);
        assert!(super::small(b"no picture").is_none() && whole(&bytes).is_some());
    }

    /// WHEN a picture could move THEN only its first frame is drawn.
    #[test]
    fn a_picture_that_moves_is_drawn_as_its_first_frame() {
        let frame = || image::Frame::new(image::RgbaImage::new(4, 3));
        let mut bytes = Vec::new();
        let mut gif = image::codecs::gif::GifEncoder::new(&mut bytes);
        gif.encode_frames([frame(), frame()]).unwrap();
        drop(gif);
        let (picture, width, height) = whole(&bytes).unwrap();
        assert_eq!((picture.format(), width, height), (ImageFormat::Png, 4, 3));
    }
}
