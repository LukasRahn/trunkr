//! The few line icons the controls draw themselves (a 24px grid, a 2px round stroke): the app's own
//! set (`icons.rs` there) shows the same ones. gpui paints an SVG as a mask in the element's
//! `text_color`.

use gpui::{Svg, prelude::*, px, svg};

pub const CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>"#;
/// Points down: what is under it, or a menu, opens.
pub const CHEVRON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#;
pub const CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"#;
/// Points right: a row that opens something beside or under it.
pub const RIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 6 6 6-6 6"/></svg>"#;

/// `data`, `size` px square, in the `text_color` its caller sets.
pub(crate) fn icon(data: &'static [u8], size: f32) -> Svg {
    svg().data(data).flex_none().size(px(size))
}
