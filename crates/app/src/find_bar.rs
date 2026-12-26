//! The bar that searches a terminal or an open file: the field, where the search stands, and its
//! steps. Enter, Shift+Enter and Esc in the field do what the buttons do.

use gpui::{App, Div, Entity, Stateful, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::find_text::count_label;
use trunkr_ui::{IconButton, IconKind, TextField, Tip, hsla};

use crate::icons;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FindPress {
    Previous,
    Next,
    Close,
}

/// Who shows it places it; in little room its field gives way. `steps`: whether the arrows have
/// room; they go nowhere while there is no more than one match. `count` is `query`'s: the match it
/// stands on, and how many there are.
pub(crate) fn find_bar(
    id: &'static str,
    field: Entity<TextField>,
    query: &str,
    count: (Option<usize>, usize),
    steps: bool,
    t: &ChromeTheme,
    on: impl Fn(FindPress, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let button = |n: usize, icon, tip: &'static str, press, acts: bool| {
        let on = on.clone();
        let button = IconButton::svg((id, n), IconKind::Header, icon)
            .disabled(!acts)
            .on_press(move |_, window, cx| on(press, window, cx));
        Tip::new((id, n + 10), tip, button).flex_none()
    };
    let (at, len) = count;
    let label = count_label(query, at, len);
    let count = div()
        .flex_none()
        .min_w(px(32.0))
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .child(label);
    div()
        .id(id)
        .flex()
        .min_w(px(0.0))
        .items_center()
        .gap(px(tokens::SPACE_XS))
        .p(px(tokens::SPACE_XS))
        .bg(hsla(t.bg_elev))
        .border(trunkr_ui::line())
        .border_color(hsla(t.border))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .shadow(vec![trunkr_ui::shadow(tokens::SHADOW_POPOVER)])
        .font_family(trunkr_ui::ui_font())
        // Clicks on the bar stay on it, never reach the text under it.
        .occlude()
        .child(div().w(px(220.0)).min_w(px(0.0)).mr(px(tokens::SPACE_XS)).child(field))
        .child(count)
        .when(steps, |d| {
            let (up, down) = (icons::CHEVRON_UP, icons::CHEVRON);
            d.child(button(1, up, "Previous (Shift+Enter)", FindPress::Previous, len > 1))
                .child(button(2, down, "Next (Enter)", FindPress::Next, len > 1))
        })
        .child(button(3, icons::CLOSE, "Close (Esc)", FindPress::Close, true))
}
