//! The card that asks where a link or a file opens, in a chat and in a terminal: the address with
//! where it leads bright, the ways as large choices with their keys, and the box that keeps the
//! answer.

use gpui::prelude::FluentBuilder;
use gpui::{
    Div, ElementId, InteractiveElement, IntoElement, ParentElement, Stateful, Styled, div, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::markdown::around_host;
use trunkr_ui::{hsla, mono_font};

/// How wide the card is.
pub(crate) const WIDE: f32 = 348.0;
/// The click that takes the first way without asking.
pub(crate) const OTHER_CLICK: &str =
    if cfg!(target_os = "macos") { "\u{2318}+Click" } else { "Ctrl+Click" };

/// `url` in three parts: the way to its host, the host as a browser reads it, and the rest.
pub(crate) fn parts(url: &str) -> (String, String, String) {
    around_host(url).unwrap_or_else(|| (url.trim().to_owned(), String::new(), String::new()))
}

/// Where it leads, on one line: the middle part bright and never cut.
pub(crate) fn address((before, bright, after): (String, String, String), t: &ChromeTheme) -> Div {
    div()
        .flex()
        .px(px(tokens::SPACE_MD))
        .pt(px(10.0))
        .pb(px(7.0))
        .font_family(mono_font())
        .text_size(px(tokens::UI_FONT_XS))
        .line_height(px(16.0))
        .text_color(hsla(t.text_faint))
        .whitespace_nowrap()
        .overflow_hidden()
        .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().child(before))
        .child(div().flex_none().text_color(hsla(t.text)).child(bright))
        .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().child(after))
}

/// One way, `on` while the keys stand on it, over the key that takes it.
pub(crate) fn choice(
    id: impl Into<ElementId>,
    name: &'static str,
    key: &'static str,
    on: bool,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let marked = hsla(t.bg_active);
    div()
        .id(id)
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .p(px(6.0))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .when(on, |d| d.bg(marked))
        .hover(move |s| s.bg(marked))
        .cursor_pointer()
        .child(div().whitespace_nowrap().text_size(px(tokens::UI_FONT_SM)).child(name))
        .child(
            div()
                .text_size(px(tokens::UI_FONT_XS))
                .line_height(px(16.0))
                .text_color(hsla(t.text_faint))
                .child(key),
        )
}

/// The ways beside each other.
pub(crate) fn choices(all: impl IntoIterator<Item = impl IntoElement>) -> Div {
    div().flex().gap(px(2.0)).p(px(6.0)).children(all)
}

/// The card's foot, with the box that keeps the answer.
pub(crate) fn foot(keep: impl IntoElement, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(34.0))
        .px(px(tokens::SPACE_MD))
        .border_t_1()
        .border_color(hsla(t.border))
        .child(keep)
}
