//! A picture large, over the whole of its chat, with all others of the conversation in a strip
//! under it; and what is done with one: copy, save, take along.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext as _, ClickEvent, ClipboardItem, Context, Image, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels,
    Point, ScrollWheelEvent, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, px,
};
use trunkr_chat::model::Kind;
use trunkr_chat::picture::Data;
use trunkr_chat::text::Block;
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{IconButton, IconKind, Pressed, Tip, cut_text, flash_refused, hsla};

use super::pictures::{Shown, Which, bytes_of, name_of, on_the_web, whole};
use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::{ChatAsks, FileWay};

/// The line under the picture.
const FOOT: f32 = 52.0;
/// So many small ones stand in the strip, around the one that shows.
const STRIP: usize = 9;
/// The closest look, as a part of the picture's own size.
const CLOSEST: f32 = 8.0;

struct One {
    which: Which,
    data: Data,
    /// The entry it belongs to.
    entry: u64,
}

struct Large {
    image: Arc<Image>,
    width: u32,
    height: u32,
}

pub(super) struct Viewer {
    all: Vec<One>,
    at: usize,
    /// `None`: it is read; `Some(None)`: it cannot be shown.
    large: Option<Option<Large>>,
    /// How large, as a part of its own size; `None`: as it fits.
    zoom: Option<f32>,
    moved: Point<Pixels>,
    held: Option<Point<Pixels>>,
}

impl ChatView {
    /// Every picture of the place that shows, in order.
    fn all_pictures(&self) -> Vec<One> {
        let Some(thread) = self.chat().thread_of(self.place.as_deref()) else { return Vec::new() };
        let mut all = Vec::new();
        for e in thread.entries() {
            for (n, picture) in e.pictures().iter().enumerate() {
                if picture.data != Data::Gone {
                    let which = Which::Of { place: self.place.clone(), entry: e.id, n };
                    all.push(One { which, data: picture.data.clone(), entry: e.id });
                }
            }
            let Kind::Text { text, .. } = &e.kind else { continue };
            if !text.contains("![") {
                continue;
            }
            for block in self.page(e.id, text).iter() {
                let Block::Pictures { all: named, .. } = block else { continue };
                for one in named.iter().filter(|p| !on_the_web(&p.target)) {
                    let which = Which::File(one.target.clone());
                    all.push(One { which, data: Data::File(one.target.clone()), entry: e.id });
                }
            }
        }
        all
    }

    /// The pictures `which` stands among: those that go along with the next message are apart.
    fn all_with(&self, which: &Which) -> Vec<One> {
        if !matches!(which, Which::Shot(_)) {
            return self.all_pictures();
        }
        let one = |shot: &super::composer::Shot| {
            let which = Which::Shot(shot.id);
            self.data_of(&which).map(|data| One { which, data, entry: 0 })
        };
        self.shots.iter().filter_map(one).collect()
    }

    fn data_of(&self, which: &Which) -> Option<Data> {
        match which {
            Which::Shot(id) => {
                let shot = self.shots.iter().find(|shot| shot.id == *id)?;
                Some(Data::Bytes(shot.read.as_ref()?.1.bytes().into()))
            }
            Which::File(path) => Some(Data::File(path.clone())),
            Which::Of { place, entry, n } => {
                let thread = self.chat().thread_of(place.as_deref())?;
                thread.entry(*entry)?.pictures().get(*n).map(|p| p.data.clone())
            }
        }
    }

    /// The file it is, where it is one.
    pub(super) fn file_of_picture(&self, which: &Which) -> Option<String> {
        match self.data_by_now(&self.data_of(which)?) {
            Data::File(path) => Some(path),
            _ => None,
        }
    }

    pub(super) fn open_viewer(
        &mut self,
        which: &Which,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = self.all_with(which);
        let Some(at) = all.iter().position(|one| one.which == *which) else { return };
        let none = Point::default();
        self.viewer = Some(Viewer { all, at, large: None, zoom: None, moved: none, held: None });
        self.card = None;
        window.focus(&self.over, cx);
        self.load_large(cx);
    }

    pub(super) fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer.take().is_some() {
            window.focus(&gpui::Focusable::focus_handle(self, cx), cx);
            cx.notify();
        }
    }

    fn load_large(&mut self, cx: &mut Context<Self>) {
        let Some(viewer) = &mut self.viewer else { return };
        (viewer.large, viewer.zoom, viewer.moved) = (None, None, Point::default());
        let Some(one) = viewer.all.get(viewer.at) else { return };
        let (which, data) = (one.which.clone(), one.data.clone());
        let (data, folder) = (self.data_by_now(&data), self.folder.clone());
        let read = cx.background_spawn(async move {
            let (image, width, height) = whole(&bytes_of(&data, &folder)?)?;
            Some(Large { image, width, height })
        });
        cx.spawn(async move |this, cx| {
            let large = read.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(viewer) = &mut this.viewer
                    && viewer.all.get(viewer.at).is_some_and(|one| one.which == which)
                {
                    viewer.large = Some(large);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn turn_to(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(viewer) = &mut self.viewer
            && at < viewer.all.len()
            && at != viewer.at
        {
            viewer.at = at;
            self.load_large(cx);
        }
    }

    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        let to = self.viewer.as_ref().and_then(|v| v.at.checked_add_signed(by));
        if let Some(to) = to {
            self.turn_to(to, cx);
        }
    }

    /// The room for the picture, and the size it fits there with.
    fn fits(&self) -> Option<f32> {
        let Large { width, height, .. } = self.viewer.as_ref()?.large.as_ref()?.as_ref()?;
        let room = self.body.get().size;
        let (w, h) = (f32::from(room.width) - 112.0, f32::from(room.height) - FOOT - 32.0);
        let fit = (w / *width as f32).min(h / *height as f32).min(1.0);
        Some(fit.max(0.01))
    }

    /// Larger or smaller by `by`, what lies under `at` (from the middle) staying there.
    fn zoom_by(&mut self, by: f32, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(fit) = self.fits() else { return };
        let Some(viewer) = &mut self.viewer else { return };
        let was = viewer.zoom.unwrap_or(fit);
        let now = (was * by).clamp(fit.min(1.0), CLOSEST);
        if (now - fit).abs() < 0.001 {
            (viewer.zoom, viewer.moved) = (None, Point::default());
        } else {
            let keep = |m: Pixels, at: Pixels| at - (at - m) * (now / was);
            viewer.moved = Point { x: keep(viewer.moved.x, at.x), y: keep(viewer.moved.y, at.y) };
            viewer.zoom = Some(now);
        }
        cx.notify();
    }

    fn fit(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &mut self.viewer {
            (viewer.zoom, viewer.moved) = (None, Point::default());
            cx.notify();
        }
    }

    pub(super) fn viewer_key(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let here = self.viewer.as_ref().and_then(|v| v.all.get(v.at)).map(|one| one.which.clone());
        let middle = Point::default();
        let held = e.keystroke.modifiers.secondary();
        match e.keystroke.key.as_str() {
            "escape" => self.close_viewer(window, cx),
            "left" | "up" => self.turn(-1, cx),
            "right" | "down" => self.turn(1, cx),
            "+" | "=" => self.zoom_by(1.25, middle, cx),
            "-" => self.zoom_by(0.8, middle, cx),
            "0" => self.fit(cx),
            "c" if held => {
                if let Some(which) = here {
                    self.copy_picture(&which, window, cx);
                }
            }
            "s" if held => {
                if let Some(which) = here {
                    self.save_picture(&which, window, cx);
                }
            }
            _ => {}
        }
    }

    /// Reads the bytes of `which` and hands them to `then`.
    fn with_bytes(
        &mut self,
        which: &Which,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Arc<[u8]>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(data) = self.data_of(which) else { return };
        let (data, folder) = (self.data_by_now(&data), self.folder.clone());
        let read = cx.background_spawn(async move { bytes_of(&data, &folder) });
        cx.spawn_in(window, async move |this, cx| {
            let bytes = read.await;
            let _ = this.update_in(cx, |this, window, cx| match bytes {
                Some(bytes) => then(this, bytes, window, cx),
                None => flash_refused(window, cx, "Could not read the picture"),
            });
        })
        .detach();
    }

    pub(super) fn copy_picture(
        &mut self,
        which: &Which,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_bytes(which, window, cx, |_, bytes, _, cx| {
            if let Some((image, ..)) = whole(&bytes) {
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                cx.emit(ChatEvent::Copied);
            }
        });
    }

    pub(super) fn save_picture(
        &mut self,
        which: &Which,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.file_of_picture(which).map(|p| name_of(&Data::File(p)));
        self.with_bytes(which, window, cx, move |this, bytes, window, cx| {
            let ending = image::guess_format(&bytes).ok().and_then(|f| f.extensions_str().first());
            let name = name.unwrap_or_else(|| format!("picture.{}", ending.unwrap_or(&"png")));
            let picked = cx.prompt_for_new_path(&this.folder, Some(&name));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(path))) = picked.await else { return };
                let write = cx.background_spawn(async move { std::fs::write(path, &bytes) });
                if write.await.is_err() {
                    let _ = this.update_in(cx, |_, window, cx| {
                        flash_refused(window, cx, "Could not save the picture");
                    });
                }
            })
            .detach();
        });
    }

    /// It goes along with the next message.
    pub(super) fn take_picture(
        &mut self,
        which: &Which,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.file_of_picture(which);
        let Some(data) = self.data_of(which) else { return };
        let (data, folder) = (self.data_by_now(&data), self.folder.clone());
        self.add_shot(move || Some(bytes_of(&data, &folder)?.to_vec()), path, window, cx);
    }

    // ---- drawing -------------------------------------------------------------------------------

    pub(super) fn render_viewer(
        &mut self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let viewer = self.viewer.as_ref()?;
        let (at, count) = (viewer.at, viewer.all.len());
        let one = viewer.all.get(at)?;
        let (which, data) = (one.which.clone(), one.data.clone());
        // The strip: some before and some behind, a gap where a message ends.
        let from = at.saturating_sub(STRIP / 2).min(count.saturating_sub(STRIP));
        let near: Vec<(usize, Which, Data, u64)> = viewer.all[from..(from + STRIP).min(count)]
            .iter()
            .enumerate()
            .map(|(i, one)| (from + i, one.which.clone(), one.data.clone(), one.entry))
            .collect();
        let (zoom, moved, holds) = (viewer.zoom, viewer.moved, viewer.held.is_some());
        let size = zoom.or(self.fits());
        let mut strip = Vec::new();
        let mut last = None;
        for (i, which, data, entry) in near {
            let shown = self.picture(&which, &data, cx);
            let gap = last.is_some_and(|l| l != entry);
            last = Some(entry);
            strip.push((i, shown, gap));
        }
        let wide = self.body.get().size.width > px(640.0);
        let viewer = self.viewer.as_ref()?;
        let large = viewer.large.as_ref();
        let words = match large {
            Some(Some(l)) => format!("{} \u{d7} {}", l.width, l.height),
            _ => String::new(),
        };
        let body = match (large, size) {
            (Some(Some(l)), Some(size)) => {
                let (w, h) = (l.width as f32 * size, l.height as f32 * size);
                div()
                    .absolute()
                    .left(gpui::relative(0.5))
                    .top(gpui::relative(0.5))
                    .ml(px(-w / 2.0) + moved.x)
                    .mt(px(-h / 2.0) + moved.y)
                    .w(px(w))
                    .h(px(h))
                    .child(img(l.image.clone()).size_full().object_fit(gpui::ObjectFit::Contain))
                    .into_any_element()
            }
            (Some(None), _) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(t.text_dim))
                .child("Could not read the picture")
                .into_any_element(),
            _ => div().into_any_element(),
        };
        let button = |id: &'static str, tip: &'static str, icon| {
            (id, tip, IconButton::svg(id, IconKind::Nav, icon))
        };
        let tipped = |(id, tip, button): (&'static str, &'static str, IconButton)| {
            Tip::new((id, 1_u64), tip, button).above()
        };
        let name = Some(name_of(&data)).filter(|n| !n.is_empty()).unwrap_or("Picture".into());
        let arrow = |left: bool| {
            let icon = if left { icons::LEFT } else { icons::RIGHT };
            let id = if left { "viewer-before" } else { "viewer-after" };
            let by = if left { -1 } else { 1 };
            div()
                .absolute()
                .top(gpui::relative(0.5))
                .mt(px(-14.0))
                .map(|d| if left { d.left(px(14.0)) } else { d.right(px(14.0)) })
                .child(
                    IconButton::svg(id, IconKind::Nav, icon)
                        .on_press(cx.listener(move |this, _: &Pressed, _, cx| this.turn(by, cx))),
                )
        };
        let (copied, saved) = (which.clone(), which.clone());
        let file = match self.data_by_now(&data) {
            Data::File(path) => Some(path),
            _ => None,
        };
        let (_, _, less) = button("viewer-less", "", icons::MINUS);
        let (_, _, more) = button("viewer-more", "", icons::PLUS);
        let (a, b, copy) = button("viewer-copy", "Copy", icons::COPY);
        let copy =
            copy.on_press(cx.listener(move |this, _: &Pressed, window, cx| {
                this.copy_picture(&copied, window, cx)
            }));
        let (c, d, save) = button("viewer-save", "Save as\u{2026}", icons::DOWN);
        let save =
            save.on_press(cx.listener(move |this, _: &Pressed, window, cx| {
                this.save_picture(&saved, window, cx)
            }));
        let foot = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(tokens::SPACE_MD))
            .h(px(FOOT))
            .px(px(tokens::SPACE_MD))
            .border_t_1()
            .border_color(hsla(t.border))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(cut_text("viewer-name", name).text_size(px(tokens::UI_FONT_SM)))
                    .child(
                        div()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_faint))
                            .child(words),
                    ),
            )
            .child(if wide && count > 1 {
                div().flex().flex_none().items_center().gap(px(6.0)).children(
                    strip.into_iter().map(|(i, shown, gap)| {
                        let here = i == at;
                        div()
                            .id(("viewer-small", i))
                            .relative()
                            .h(px(28.0))
                            .w(px(38.0))
                            .when(gap, |d| d.ml(px(tokens::SPACE_MD)))
                            .cursor_pointer()
                            .when(!here, |d| d.opacity(0.5).hover(|s| s.opacity(0.8)))
                            .on_click(cx.listener(move |this, _, _, cx| this.turn_to(i, cx)))
                            .when_some(
                                match shown {
                                    Shown::Here { small, .. } => Some(small),
                                    _ => None,
                                },
                                |d, small| {
                                    // A tall one keeps to the strip as well.
                                    d.child(
                                        img(small)
                                            .absolute()
                                            .inset_0()
                                            .w(px(38.0))
                                            .h(px(28.0))
                                            .rounded(trunkr_ui::rpx(3.0))
                                            .object_fit(gpui::ObjectFit::Cover),
                                    )
                                },
                            )
                            .when(here, |d| {
                                d.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom(px(-6.0))
                                        .h(px(super::marks::THICK))
                                        .bg(hsla(t.accent)),
                                )
                            })
                    }),
                )
            } else {
                div()
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
                    .when(count > 1, |d| d.child(format!("{} of {count}", at + 1)))
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(2.0))
                    .child(less.on_press(cx.listener(|this, _: &Pressed, _, cx| {
                        this.zoom_by(0.8, Point::default(), cx)
                    })))
                    .child(
                        div()
                            .id("viewer-fit")
                            .min_w(px(40.0))
                            .text_center()
                            .text_size(px(tokens::UI_FONT_XS))
                            .text_color(hsla(t.text_dim))
                            .cursor_pointer()
                            .hover(|s| s.text_color(hsla(t.text)))
                            .child(match zoom {
                                Some(zoom) => format!("{:.0} %", zoom * 100.0),
                                None => "Fit".to_owned(),
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.fit(cx))),
                    )
                    .child(more.on_press(cx.listener(|this, _: &Pressed, _, cx| {
                        this.zoom_by(1.25, Point::default(), cx)
                    })))
                    .child(tipped((a, b, copy)))
                    .child(tipped((c, d, save)))
                    .children(file.map(|path| {
                        let (a, b, folder) =
                            button("viewer-folder", "Show in folder", icons::FOLDER);
                        tipped((
                            a,
                            b,
                            folder.on_press(cx.listener(move |_, _: &Pressed, _, cx| {
                                let show = ChatAsks::File(path.clone(), FileWay::Show);
                                cx.emit(ChatEvent::Asks(show));
                            })),
                        ))
                    }))
                    .child(tipped((
                        "viewer-close",
                        "Close (Esc)",
                        IconButton::close("viewer-close", IconKind::Nav).on_press(cx.listener(
                            |this, _: &Pressed, window, cx| this.close_viewer(window, cx),
                        )),
                    ))),
            );
        let area = self.body.clone();
        Some(
            div()
                .id("chat-viewer")
                .debug_selector(|| "chat-viewer".into())
                .track_focus(&self.over)
                .on_key_down(cx.listener(Self::viewer_key))
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .bg(hsla(t.bg))
                .rounded_b(trunkr_ui::inner_rpx(tokens::RADIUS_MD))
                .child(
                    gpui::canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .child(
                    div()
                        .id("viewer-body")
                        .relative()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .when(zoom.is_some(), |d| {
                            if holds { d.cursor_grabbing() } else { d.cursor_grab() }
                        })
                        .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, window, cx| {
                            cx.stop_propagation();
                            let y = f32::from(e.delta.pixel_delta(window.line_height()).y);
                            let mut middle = this.body.get();
                            middle.size.height -= px(FOOT);
                            let at = e.position - middle.center();
                            this.zoom_by((y / 240.0).exp(), at, cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, e: &MouseDownEvent, _, _| {
                                if let Some(viewer) = &mut this.viewer {
                                    viewer.held = Some(e.position - viewer.moved);
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                            let Some(viewer) = &mut this.viewer else { return };
                            if e.pressed_button != Some(MouseButton::Left) {
                                viewer.held = None;
                            }
                            if let Some(from) = viewer.held.filter(|_| viewer.zoom.is_some()) {
                                viewer.moved = e.position - from;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            let whole = this.viewer.as_ref().is_some_and(|v| v.zoom.is_none());
                            if e.click_count() == 2 {
                                match this.fits().filter(|_| whole) {
                                    Some(fit) => this.zoom_by(1.0 / fit, Point::default(), cx),
                                    None => this.fit(cx),
                                }
                            }
                        }))
                        .child(body)
                        .when(at > 0, |d| d.child(arrow(true)))
                        .when(at + 1 < count, |d| d.child(arrow(false))),
                )
                .child(foot)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};

    use super::super::standing::chat;

    /// WHEN a picture that goes along is clicked THEN it shows large, and the arrows go through the
    /// others that do.
    #[gpui::test]
    fn an_attached_picture_opens(cx: &mut TestAppContext) {
        let mut chat = chat(cx);
        for name in ["one.png", "two.png"] {
            let path = chat.folder.path().join(name);
            image::DynamicImage::new_rgb8(40, 30).save(&path).unwrap();
            chat.with(|view, window, cx| {
                view.add_shot(move || std::fs::read(path).ok(), None, window, cx)
            });
        }
        chat.with(|view, window, _| {
            assert_eq!(view.shots.len(), 2);
            window.refresh();
        });
        // The last one drawn.
        let at = chat.cx.debug_bounds("chat-shot").expect("the picture");
        chat.cx.simulate_click(at.center(), Modifiers::none());
        chat.cx.run_until_parked();
        assert!(chat.cx.debug_bounds("chat-viewer").is_some(), "it opened");
        chat.with(|view, _, _| {
            let viewer = view.viewer.as_ref().unwrap();
            assert_eq!((viewer.all.len(), viewer.at), (2, 1));
        });
        chat.keys("escape");
        assert!(chat.with(|view, _, _| view.viewer.is_none() && view.shots.len() == 2));
    }
}
