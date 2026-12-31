//! What the open file shows as: its text, a picture, a drawing that can be written too, or, for what
//! this app does not show, what it is and the ways to it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, FontWeight, KeyDownEvent, Pixels, SvgRenderer, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::file_kind::{is_never_text, kind_word, opens_outside};
use trunkr_core::file_stamp::FileStamp;
use trunkr_core::sftp::{format_size, visible_name};
use trunkr_core::workspace_files::{FileText, Unreadable};
use trunkr_sftp::Files;
use trunkr_sftp::text::NotOpened;
use trunkr_ui::{Button, ButtonVariant, Pressed, Size as UiSize, cut_text, hsla};

use super::doc::{DocOut, FileDoc};
use super::file_icon;
use crate::doc_head::EDGE;
use crate::icons;
use crate::picture::{self, Picture, Room, Step, Zoom, is_picture};

/// A file as it was read.
pub(crate) enum Opened {
    Text(FileText),
    Picture(Picture, FileStamp),
    /// Why it shows as neither.
    Other(Unreadable, FileStamp),
}

impl From<FileText> for Opened {
    fn from(file: FileText) -> Self {
        Opened::Text(file)
    }
}

impl Opened {
    pub(super) fn stamp(&self) -> FileStamp {
        match self {
            Opened::Text(file) => file.stamp,
            Opened::Picture(_, stamp) | Opened::Other(_, stamp) => *stamp,
        }
    }
}

/// Reads file `path`, of any kind. An error is a file that is not there or cannot be reached.
pub(super) fn open(files: &Files, path: &str, svg: SvgRenderer) -> Result<Opened, NotOpened> {
    let read = match is_picture(path) {
        false if is_never_text(path) => Err(Unreadable::Binary.into()),
        true => files.bytes(path, picture::MAX_BYTES).map(|(bytes, stamp)| {
            match Picture::of(bytes, svg) {
                Some(picture) => Opened::Picture(picture, stamp),
                None => Opened::Other(Unreadable::Binary, stamp),
            }
        }),
        false => files.read(path).map(Opened::Text),
    };
    read.or_else(|no| match no.why {
        Unreadable::Binary | Unreadable::Encoding | Unreadable::TooLarge => {
            let stamp = files.stamp(path).ok_or(NotOpened::from(Unreadable::Missing))?;
            Ok(Opened::Other(no.why, stamp))
        }
        Unreadable::Missing | Unreadable::Error => Err(no),
    })
}

/// A picture as it is looked at.
pub(super) struct Seen {
    pub picture: Picture,
    pub zoom: Zoom,
    room: Rc<Cell<Bounds<Pixels>>>,
}

impl Seen {
    pub fn new(picture: Picture) -> Seen {
        Seen { picture, zoom: Zoom::default(), room: Rc::default() }
    }

    fn at(&mut self) -> (&mut Zoom, Room) {
        let room = self.room.get();
        let side = self.picture.width.max(self.picture.height) as f32;
        let fit = self.picture.fits(room.size);
        (&mut self.zoom, Room { fit, middle: room.center(), side })
    }
}

/// What the open file is, beside its text.
pub(super) enum Face {
    /// Text. Its other face: what it draws.
    Text(Option<Seen>),
    Picture(Seen),
    Other(Unreadable),
}

impl Face {
    pub fn is_text(&self) -> bool {
        matches!(self, Face::Text(_))
    }

    /// The picture that shows, large.
    fn seen(&mut self) -> Option<&mut Seen> {
        match self {
            Face::Picture(seen) | Face::Text(Some(seen)) => Some(seen),
            Face::Text(None) | Face::Other(_) => None,
        }
    }
}

/// The picture of `doc` that a wheel, a drag or a key is for.
fn zoom_of(doc: &mut FileDoc) -> Option<(&mut Zoom, Room)> {
    doc.face.seen().map(Seen::at)
}

impl FileDoc {
    /// The keys of a picture. Whether `e` was one of them.
    pub(super) fn picture_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some((step, (zoom, room))) = Step::of(&e.keystroke).zip(zoom_of(self)) else {
            return false;
        };
        zoom.step(step, &room);
        cx.notify();
        true
    }

    /// The picture over its line: how large it is, and how near it is looked at.
    pub(super) fn render_picture(
        &self,
        seen: &Seen,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let room = seen.room.clone();
        let whole = seen.picture.whole(room.get().size);
        let stage = picture::stage("file-picture", &seen.zoom, zoom_of, cx);
        let stage = stage.debug_selector(|| "file-picture".into()).size_full();
        // Air around what fits; what is nearer goes to the edges.
        let place = div()
            .absolute()
            .inset_0()
            .when(seen.zoom.by.is_none(), |d| d.m(px(EDGE)))
            .child(picture::drawn(&seen.picture, &seen.zoom, t, move |at| room.set(at)));
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(tokens::ROW_H_TWO))
            .pl(px(EDGE))
            .pr(px(tokens::SPACE_SM))
            .child(
                cut_text("file-picture-words", seen.picture.words())
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint)),
            )
            .child(picture::steps("file-zoom", &seen.zoom, whole, zoom_of, &cx.entity(), t));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h(px(0.0)).child(stage.child(place)))
            .child(foot)
    }

    /// A file of a kind that shows elsewhere: what it is, and the ways there.
    pub(super) fn render_other(
        &self,
        why: Unreadable,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.shown_file()?;
        let name = open.path.rsplit('/').next().unwrap_or(&open.path);
        let size = match open.stamp {
            FileStamp::Seen { size, .. } => format_size(size as f64),
            FileStamp::Absent => String::new(),
        };
        let kind = kind_word(name);
        let words = [kind, size].into_iter().filter(|word| !word.is_empty());
        let words = words.collect::<Vec<_>>().join(" \u{b7} ");
        let says = match why {
            Unreadable::TooLarge => "Too large to show here",
            Unreadable::Encoding => "Its text is not in UTF-8",
            _ => "No preview",
        };
        let here = matches!(open.files, Files::Here(_));
        let ways = here.then(|| {
            let button =
                |id: &'static str, label: &'static str, main: bool, out: fn() -> DocOut| {
                    let variant =
                        if main { ButtonVariant::Primary } else { ButtonVariant::Standard };
                    Button::new(id, label)
                        .variant(variant)
                        .size(UiSize::Compact)
                        .on_press(cx.listener(move |_, _: &Pressed, _, cx| cx.emit(out())))
                };
            let outside = opens_outside(name)
                .then(|| button("file-outside", "Open outside", true, || DocOut::Outside));
            div()
                .flex()
                .items_center()
                .gap(px(tokens::SPACE_SM))
                .pt(px(tokens::SPACE_SM))
                .children(outside)
                .child(button("file-folder", "Show in folder", false, || DocOut::Folder))
        });
        let line = |text: String| {
            div()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .whitespace_nowrap()
                .child(text)
        };
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(tokens::SPACE_SM))
            .px(px(EDGE))
            .debug_selector(|| "file-other".into())
            .child(icons::icon(file_icon(name), 40.0).text_color(hsla(t.text_faint)))
            .child(
                div().max_w(gpui::relative(1.0)).pt(px(tokens::SPACE_SM)).child(
                    cut_text("file-other-name", visible_name(name))
                        .text_size(px(tokens::UI_FONT_LG))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.text)),
                ),
            )
            .when(!words.is_empty(), |d| d.child(line(words)))
            .child(line(says.to_owned()))
            .children(ways);
        Some(page.into_any_element())
    }

    /// Frees the pictures that no longer show.
    pub(super) fn drop_face(&mut self, face: Face, cx: &mut Context<Self>) {
        if let Face::Picture(seen) | Face::Text(Some(seen)) =
            std::mem::replace(&mut self.face, face)
        {
            seen.picture.let_go(cx);
        }
    }

    /// Draws the SVG in the text as it is now, off the UI's thread. What cannot be drawn is text
    /// only, which is said where the user `asked` for the drawing.
    pub(super) fn draw_svg(&mut self, asked: bool, cx: &mut Context<Self>) {
        let (text, svg) = (self.text_now(cx), cx.svg_renderer());
        let opened = self.opened;
        let drawn = cx
            .background_executor()
            .spawn(async move { Picture::of(text.as_bytes().to_vec(), svg) });
        self.drawing = Some(cx.spawn(async move |this, cx| {
            let drawn = drawn.await;
            let _ = this.update(cx, |this, cx| {
                if this.opened != opened || !this.face.is_text() {
                    return;
                }
                if drawn.is_none() && this.reading {
                    this.reading = false;
                    if asked {
                        this.problem.set("This drawing cannot be shown");
                    }
                }
                // The same place in a drawing that was only changed a little.
                let zoom = this.face.seen().map(|seen| (seen.zoom.clone(), seen.room.clone()));
                let seen = drawn.map(|picture| {
                    let mut seen = Seen::new(picture);
                    if let Some((zoom, room)) = zoom {
                        (seen.zoom, seen.room) = (zoom, room);
                    }
                    seen
                });
                this.drop_face(Face::Text(seen), cx);
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use gpui::{Entity, VisualTestContext};

    use super::super::tests::{Host, hosted, keys_to, settle, some, stands};
    use super::*;

    fn png(at: &Path, width: u32, height: u32) {
        image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]))
            .save(at)
            .unwrap();
    }

    /// The document with `path` open, and what it shows as.
    fn opened(host: &Entity<Host>, path: &str, cx: &mut VisualTestContext) -> Entity<FileDoc> {
        let panel = cx.update(|_, cx| host.read(cx).panel.clone());
        cx.update(|window, cx| panel.update(cx, |p, cx| p.open_file(path.into(), window, cx)));
        settle(cx);
        assert_eq!(stands(host, cx), (some("Alpha"), some(path), 0));
        cx.update(|_, cx| panel.read(cx).doc.clone())
    }

    /// The size of the picture in front.
    fn size(doc: &Entity<FileDoc>, cx: &mut VisualTestContext) -> Option<(u32, u32)> {
        doc.update(cx, |doc, _| doc.face.seen().map(|seen| seen.picture.size()))
    }

    /// WHEN a picture is opened, THEN it shows and can be looked at from near, and one made anew
    /// takes its place.
    #[gpui::test]
    fn a_picture_opens_and_follows_its_file(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let file = dirs[0].path().join("shot.png");
        png(&file, 40, 30);
        let doc = opened(&host, "shot.png", cx);
        assert_eq!(size(&doc, cx), Some((40, 30)));
        assert!(cx.debug_bounds("file-picture").is_some());
        keys_to(&host, true, cx);
        cx.simulate_keystrokes("+");
        settle(cx);
        assert!(doc.update(cx, |doc, _| doc.face.seen().unwrap().zoom.by.is_some()));
        png(&file, 60, 20);
        let files = Files::Here(dirs[0].path().to_owned());
        let anew = open(&files, "shot.png", cx.update(|_, cx| cx.svg_renderer())).ok().unwrap();
        doc.update(cx, |doc, cx| {
            let looked = doc.shown_file().unwrap().stamp;
            doc.follow_disk("shot.png", looked, anew, cx);
        });
        assert_eq!(size(&doc, cx), Some((60, 20)));
        // One of another size is seen whole.
        assert!(doc.update(cx, |doc, _| doc.face.seen().unwrap().zoom.by.is_none()));
    }

    /// WHEN a drawing made of text is opened, THEN it shows drawn, and its text is one key away;
    /// one that cannot be drawn is its text.
    #[gpui::test]
    fn a_drawing_has_two_faces(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        let svg = |width: u32, height: u32| {
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\">\
                 <rect width=\"9\" height=\"9\"/></svg>"
            )
        };
        fs::write(dirs[0].path().join("mark.svg"), svg(20, 10)).unwrap();
        fs::write(dirs[0].path().join("broken.svg"), "<svg").unwrap();
        let doc = opened(&host, "mark.svg", cx);
        // It has no size of its own.
        assert_eq!(size(&doc, cx), Some((2048, 1024)));
        assert!(doc.read_with(cx, |doc, _| doc.reading && !doc.is_written()));
        let keys = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-e" } else { "ctrl-e" });
            settle(cx);
        };
        keys_to(&host, true, cx);
        keys(cx);
        assert!(doc.read_with(cx, |doc, _| doc.is_written()));
        // What is written shows drawn before it is saved.
        doc.update(cx, |doc, cx| doc.write_text(&svg(10, 20), cx));
        keys(cx);
        assert_eq!(size(&doc, cx), Some((1024, 2048)));
        doc.update(cx, |doc, cx| doc.drop_changes(cx));
        let doc = opened(&host, "broken.svg", cx);
        assert!(doc.read_with(cx, |doc, _| doc.is_written()));
        assert_eq!(size(&doc, cx), None);
    }

    /// WHEN a file is of a kind that shows elsewhere, THEN it says what it is, and where it can be
    /// seen.
    #[gpui::test]
    fn a_file_of_another_kind_says_what_it_is(cx: &mut gpui::TestAppContext) {
        let (host, cx, dirs) = hosted(cx);
        fs::write(dirs[0].path().join("plan.pdf"), b"%PDF-1.7\0\x01").unwrap();
        let doc = opened(&host, "plan.pdf", cx);
        assert!(doc.read_with(cx, |doc, _| matches!(doc.face, Face::Other(Unreadable::Binary))));
        assert!(cx.debug_bounds("file-other").is_some());
        // It is no text: nothing of it can be written over.
        assert!(!doc.read_with(cx, |doc, _| doc.is_written()));
    }
}
