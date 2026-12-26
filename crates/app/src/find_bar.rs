//! The bar that searches a terminal or an open file: the field, where the search stands, and its
//! steps. Enter, Shift+Enter and Esc in the field do what the buttons do.

use gpui::{App, Div, Entity, Stateful, Window, div, prelude::*, px};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_ui::{IconButton, IconKind, TextField, Tip, hsla};

use crate::icons;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FindPress {
    Previous,
    Next,
    Close,
}

/// `steps`: whether the arrows have room. `count` is "2/7", empty while nothing is typed.
pub(crate) fn find_bar(
    id: &'static str,
    field: Entity<TextField>,
    count: Option<String>,
    steps: bool,
    t: &ChromeTheme,
    on: impl Fn(FindPress, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let button = |n: usize, icon, tip: &'static str, press| {
        let on = on.clone();
        let button = IconButton::svg((id, n), IconKind::Header, icon)
            .on_press(move |_, window, cx| on(press, window, cx));
        Tip::new((id, n + 10), tip, button).flex_none()
    };
    let count = count.map(|count| {
        div()
            .flex_none()
            .min_w(px(32.0))
            .whitespace_nowrap()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(count)
    });
    div()
        .id(id)
        .absolute()
        .top(px(tokens::SPACE_SM))
        .right(px(tokens::SPACE_LG))
        .flex()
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
        .children(count)
        .when(steps, |d| {
            d.child(button(1, icons::CHEVRON_UP, "Previous (Shift+Enter)", FindPress::Previous))
                .child(button(2, icons::CHEVRON, "Next (Enter)", FindPress::Next))
        })
        .child(button(3, icons::CLOSE, "Close (Esc)", FindPress::Close))
}
