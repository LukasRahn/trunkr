//! A look at a picture whose path the pointer rests on: read off the UI's thread, once for as long
//! as the pointer stays, and only where it is on this disk.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, AppContext as _, Context, Entity, Image, IntoElement, ObjectFit, ParentElement,
    Render, Styled, StyledImage, Window, div, img, px,
};
use trunkr_chat::picture::Data;
use trunkr_core::chrome::tokens;
use trunkr_ui::{LinkTip, chrome, hsla};

use super::ChatView;
use super::composer::is_picture;
use super::menus::popover;
use super::pictures::{Shown, bytes_of, fitted, name_of, small};

/// The most room it takes.
const WIDE: f32 = 360.0;
const HIGH: f32 = 260.0;
/// Asked for again so long after the last time, it is read again: the agent may have drawn it anew.
const OLD: Duration = Duration::from_secs(2);

/// What a tooltip shows of one.
struct Look {
    image: Arc<Image>,
    width: u32,
    height: u32,
    name: String,
}

impl Render for Look {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let (w, h) = fitted((self.width, self.height), (WIDE, HIGH));
        let words = format!("{} \u{b7} {} \u{d7} {}", self.name, self.width, self.height);
        popover(&t)
            .p(px(tokens::SPACE_XS))
            .child(
                div().w(px(w)).h(px(h)).child(
                    img(self.image.clone())
                        .size_full()
                        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
                        .object_fit(ObjectFit::Contain),
                ),
            )
            .child(
                div()
                    .max_w(px(w.max(160.0)))
                    .px(px(tokens::SPACE_XS))
                    .pt(px(tokens::SPACE_XS))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_dim))
                    .child(words),
            )
    }
}

/// The one that was asked for last.
pub(super) struct Seen {
    path: String,
    /// `None`: it is read, or there is no picture.
    look: Option<Entity<Look>>,
    asked: Instant,
}

/// The tooltip of a link to the file `path`: a picture shows itself, any other file says nothing.
pub(super) fn tip_of(path: &str, view: &gpui::WeakEntity<ChatView>) -> LinkTip {
    if !is_picture(std::path::Path::new(path)) {
        return LinkTip::None;
    }
    let (path, view) = (path.to_owned(), view.clone());
    LinkTip::look(move |_: &mut Window, cx: &mut App| {
        view.update(cx, |view, cx| view.peek_at(&path, cx)).ok().flatten()
    })
}

impl ChatView {
    /// The picture in the file `path`, once it is read.
    fn peek_at(&mut self, path: &str, cx: &mut Context<Self>) -> Option<AnyView> {
        let now = Instant::now();
        let was = self.look.take().filter(|seen| seen.path == path);
        let old = was.as_ref().is_none_or(|seen| now.duration_since(seen.asked) > OLD);
        // The one from before stays up until the new one is there.
        let look = was.and_then(|seen| seen.look);
        self.look = Some(Seen { path: path.to_owned(), look, asked: now });
        if old {
            let (data, folder) = (Data::File(path.to_owned()), self.folder.clone());
            let read = cx.background_spawn(async move { small(&bytes_of(&data, &folder)?) });
            let path = path.to_owned();
            cx.spawn(async move |this, cx| {
                let read = read.await;
                let _ = this.update(cx, |this, cx| {
                    let Some(seen) = this.look.as_mut().filter(|seen| seen.path == path) else {
                        return;
                    };
                    let Some(Shown::Here { small, width, height }) = read else {
                        seen.look = None;
                        return;
                    };
                    let name = name_of(&Data::File(path));
                    let new = Look { image: small, width, height, name };
                    match &seen.look {
                        Some(look) => look.update(cx, |look, cx| {
                            *look = new;
                            cx.notify();
                        }),
                        None => seen.look = Some(cx.new(|_| new)),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.look.as_ref()?.look.clone().map(AnyView::from)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::super::standing::chat;
    use super::*;

    /// WHEN the pointer rests on the path of a picture THEN it is read once and shows; what is no
    /// picture, or is not there, shows nothing.
    #[gpui::test]
    fn a_pictures_path_shows_it(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        let shot = chat.folder.path().join("shot.png");
        image::DynamicImage::new_rgb8(40, 30).save(&shot).unwrap();
        std::fs::write(chat.folder.path().join("fake.png"), "no picture").unwrap();
        for (path, there) in [("shot.png", true), ("fake.png", false), ("gone.png", false)] {
            assert!(chat.with(|view, _, cx| view.peek_at(path, cx).is_none()), "it is read first");
            let first = chat.with(|view, _, cx| view.peek_at(path, cx).map(|v| v.entity_id()));
            assert_eq!(first.is_some(), there, "{path}");
            let again = chat.with(|view, _, cx| view.peek_at(path, cx).map(|v| v.entity_id()));
            assert_eq!(first, again, "the same one while it is up");
        }
        chat.with(|_, _, cx| {
            let view = cx.weak_entity();
            assert!(matches!(tip_of("src/a.rs", &view), LinkTip::None));
            assert!(!matches!(tip_of("out/a.PNG", &view), LinkTip::None));
        });
    }
}
