//! A picture before and after, in place of a diff that would say that it is no text. Both are drawn
//! as large as each other's size allows, and come nearer together: what became smaller shows smaller.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::rc::Rc;

use gpui::{App, Bounds, Context, Div, Pixels, Size as Room2, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_git::both::Version;
use trunkr_git::diff::BINARY;
use trunkr_git::run::Watch;
use trunkr_git::service::{Disk, Git};
use trunkr_ui::{cut_text, hsla};

use super::diff::{Both, DiffDoc, LINE};
use super::rows::PICTURE;
use crate::doc_head::EDGE;
use crate::picture::{self, Picture, Room, Step, Zoom, is_picture};

/// Below this width the two stand one over the other.
const BESIDE: f32 = 560.0;

/// The two versions of a picture. One that was not there, or is not there any more, is left out.
pub(super) struct Pictures {
    before: Option<Shown>,
    after: Option<Shown>,
    /// Of what they were made: whether another read found the same.
    seal: u64,
}

enum Shown {
    Picture(Picture),
    /// No picture this app draws.
    Other,
}

impl Shown {
    fn picture(&self) -> Option<&Picture> {
        match self {
            Shown::Picture(picture) => Some(picture),
            Shown::Other => None,
        }
    }
}

/// Whether the file of `both`, whose diff only says `note`, may have pictures to show.
pub(super) fn has(both: &Both, note: Option<&str>) -> bool {
    note == Some(BINARY) && is_picture(both.path) && both.at.disk == Disk::Here
}

/// The versions of the file of `both` where its diff only says `note`. `None`: it is no picture, or
/// neither can be shown. `last` is taken again when nothing changed. Off the UI thread.
pub(super) fn read(
    both: &Both,
    note: Option<&str>,
    git: &Git,
    last: Option<&Pictures>,
    watch: &Watch,
) -> Option<Found> {
    if !has(both, note) {
        return None;
    }
    let versions = git.versions(both.at, both.side, both.path, both.from, watch);
    let (before, after) = versions.ok()?;
    let mut seal = DefaultHasher::new();
    (&before, &after).hash(&mut seal);
    let seal = seal.finish();
    if last.is_some_and(|last| last.seal == seal) {
        return Some(Found::Same);
    }
    let shown = |version: Version| {
        let read = |bytes| Picture::raster(bytes, both.among);
        version.map(|bytes| read(bytes).map_or(Shown::Other, Shown::Picture))
    };
    let pictures = Pictures { before: shown(before), after: shown(after), seal };
    let any = pictures.each().any(|picture| picture.picture().is_some());
    any.then_some(Found::New(pictures))
}

pub(super) enum Found {
    /// What is on screen.
    Same,
    New(Pictures),
}

impl Pictures {
    fn each(&self) -> impl Iterator<Item = &Shown> {
        self.before.iter().chain(&self.after)
    }

    /// Frees them once no window draws them any more.
    pub(super) fn let_go(&self, cx: &mut App) {
        self.each().filter_map(Shown::picture).for_each(|picture| picture.let_go(cx));
    }

    /// The part of their own size both fit with.
    fn fits(&self, room: Room2<Pixels>) -> f32 {
        let fits = self.each().filter_map(Shown::picture).map(|picture| picture.fits(room));
        fits.fold(1.0, f32::min)
    }

    /// The longest side there is.
    fn side(&self) -> f32 {
        let sizes = self.each().filter_map(Shown::picture).map(Picture::size);
        sizes.map(|(w, h)| w.max(h)).max().unwrap_or(1) as f32
    }
}

impl Pictures {
    /// Row `part` of the rows they get among many files: each draws all of them and shows its own.
    pub(super) fn render_part(&self, part: u8, t: &ChromeTheme) -> Div {
        let high = f32::from(PICTURE) * LINE;
        let both = self.before.is_some() && self.after.is_some();
        let side = |shown: &Shown, word: &'static str| {
            let words = match shown.picture() {
                Some(picture) => format!("{word} \u{b7} {}", picture.words()),
                None => format!("{word} \u{b7} No preview"),
            };
            let words = div()
                .h(px(LINE))
                .px(px(EDGE))
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .truncate()
                .child(words);
            let room = div().relative().flex_1().min_h(px(0.0)).mx(px(EDGE)).mb(px(EDGE));
            let drawn =
                shown.picture().map(|picture| picture::drawn(picture, &Zoom::default(), t, |_| {}));
            let own = div().flex_1().min_w(px(0.0)).h_full().flex().flex_col();
            own.child(words).child(room.children(drawn))
        };
        let before = self.before.as_ref();
        let before = before.map(|shown| side(shown, if both { "Before" } else { "Deleted" }));
        let after = self.after.as_ref();
        let after = after.map(|shown| side(shown, if both { "After" } else { "New" }));
        let all = div()
            .absolute()
            .left_0()
            .top(px(-f32::from(part) * LINE))
            .w_full()
            .h(px(high))
            .pt(px(tokens::SPACE_SM))
            .flex()
            .font_family(trunkr_ui::ui_font())
            .children(before)
            .children(after);
        div().relative().w_full().h(px(LINE)).overflow_hidden().child(all)
    }
}

/// How near the pictures are looked at, and where each was drawn last.
#[derive(Default)]
pub(super) struct Looks {
    zoom: Zoom,
    rooms: [Rc<Cell<Bounds<Pixels>>>; 2],
}

#[cfg(test)]
impl Pictures {
    /// What stands there, by its side and its size.
    pub(super) fn says(&self) -> Vec<String> {
        let words = match (&self.before, &self.after) {
            (Some(_), Some(_)) => ["Before", "After"],
            _ => ["Deleted", "New"],
        };
        let sides = [&self.before, &self.after].into_iter().zip(words);
        let says =
            sides.filter_map(|(side, word)| {
                let size = side.as_ref()?.picture().map(Picture::size);
                Some(size.map_or(format!("{word} no preview"), |(w, h)| {
                    format!("{word} {w} \u{d7} {h}")
                }))
            });
        says.collect()
    }
}

#[cfg(test)]
impl Looks {
    pub(super) fn is_near(&self) -> bool {
        self.zoom.by.is_some()
    }
}

/// The zoom of both, asked for over the picture `at`.
fn zoom_over(doc: &mut DiffDoc, at: usize) -> Option<(&mut Zoom, Room)> {
    let pictures = doc.sheet.as_ref()?.pictures.as_ref()?;
    let room = doc.looks.rooms[at].get();
    let (fit, side) = (pictures.fits(room.size), pictures.side());
    Some((&mut doc.looks.zoom, Room { fit, middle: room.center(), side }))
}

fn zoom_of(doc: &mut DiffDoc) -> Option<(&mut Zoom, Room)> {
    let pictures = doc.sheet.as_ref()?.pictures.as_ref()?;
    let at = usize::from(pictures.before.is_none());
    zoom_over(doc, at)
}

impl DiffDoc {
    /// A key that comes nearer or goes back.
    pub(super) fn picture_key(&mut self, k: &gpui::Keystroke) -> bool {
        let (Some(step), Some((zoom, room))) = (Step::of(k), zoom_of(self)) else { return false };
        zoom.step(step, &room);
        true
    }

    /// The pictures beside each other, or over each other where there is less room, and under them how
    /// near they are looked at.
    pub(super) fn render_pictures(
        &self,
        pictures: &Pictures,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let width = f32::from(self.width());
        let beside = width == 0.0 || width >= BESIDE;
        let both = pictures.before.is_some() && pictures.after.is_some();
        let side = |at: usize, shown: &Shown, cx: &mut Context<Self>| {
            let word = match (at, both) {
                (0, true) => "Before",
                (_, true) => "After",
                (0, false) => "Deleted",
                (_, false) => "New",
            };
            self.render_side(at, word, pictures, shown, t, cx)
        };
        let before = pictures.before.as_ref().map(|shown| side(0, shown, cx));
        let after = pictures.after.as_ref().map(|shown| side(1, shown, cx));
        let line = both.then(|| {
            let line = div().flex_none().bg(hsla(t.border));
            let thick = trunkr_ui::line();
            if beside { line.w(thick).h_full() } else { line.h(thick).w_full() }
        });
        let sides = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .when(!beside, |d| d.flex_col())
            .children(before)
            .children(line)
            .children(after);
        let steps = picture::steps("diff-zoom", &self.looks.zoom, 1.0, zoom_of, &cx.entity(), t);
        let foot = div()
            .flex()
            .flex_none()
            .justify_end()
            .items_center()
            .h(px(tokens::ROW_H_TWO))
            .pr(px(tokens::SPACE_SM))
            .child(steps);
        div().size_full().flex().flex_col().child(sides).child(foot)
    }

    fn render_side(
        &self,
        at: usize,
        word: &'static str,
        pictures: &Pictures,
        shown: &Shown,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        const NAMES: [&str; 2] = ["diff-picture-before", "diff-picture-after"];
        let words = match shown.picture() {
            Some(picture) => format!("{word} \u{b7} {}", picture.words()),
            None => word.to_owned(),
        };
        let words = cut_text(("diff-picture-words", at), words)
            .flex_none()
            .px(px(EDGE))
            .pb(px(tokens::SPACE_XS))
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint));
        let room = self.looks.rooms[at].clone();
        let body = match shown.picture() {
            Some(picture) => {
                let mut zoom = self.looks.zoom.clone();
                let near = zoom.by.is_some();
                zoom.by.get_or_insert(pictures.fits(room.get().size));
                let of: picture::ZoomOf<Self> = match at {
                    0 => |doc| zoom_over(doc, 0),
                    _ => |doc| zoom_over(doc, 1),
                };
                let stage = picture::stage(NAMES[at], &self.looks.zoom, of, cx);
                let known = room.get();
                let heard = move |now: Bounds<Pixels>| room.set(now);
                let view = cx.entity_id();
                let place = div()
                    .absolute()
                    .inset_0()
                    .when(!near, |d| d.m(px(EDGE)))
                    .child(picture::drawn(picture, &zoom, t, heard))
                    .child(
                        gpui::canvas(
                            move |now, window, _| {
                                // Both fit by the room they have, which is known once it was drawn.
                                if now.size != known.size {
                                    window.on_next_frame(move |_, cx| cx.notify(view));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    );
                stage
                    .debug_selector(move || NAMES[at].into())
                    .size_full()
                    .child(place)
                    .into_any_element()
            }
            None => super::middle()
                .size_full()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(t.text_faint))
                .child("No preview")
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .pt(px(tokens::SPACE_XS))
            .child(words)
            .child(div().flex_1().min_h(px(0.0)).child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32) -> Shown {
        let mut out = std::io::Cursor::new(Vec::new());
        let pixels = image::RgbaImage::from_pixel(width, height, image::Rgba([9, 9, 9, 255]));
        pixels.write_to(&mut out, image::ImageFormat::Png).unwrap();
        Shown::Picture(Picture::raster(out.into_inner(), false).unwrap())
    }

    /// WHEN a picture became twice as large, THEN it shows twice as large.
    #[test]
    fn both_are_drawn_by_the_same_measure() {
        let room = gpui::size(px(100.0), px(100.0));
        let both =
            Pictures { before: Some(picture(100, 50)), after: Some(picture(200, 100)), seal: 0 };
        assert_eq!((both.fits(room), both.side()), (0.5, 200.0));
        let small = Pictures { before: None, after: Some(picture(10, 10)), seal: 0 };
        assert_eq!(small.fits(room), 1.0, "never larger than it is");
    }
}
