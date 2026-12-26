//! The bar that searches a terminal or an open file: the field, where the search stands, and its
//! steps. Enter, Shift+Enter and Esc in the field do what the buttons do.

use std::cell::RefCell;

use gpui::{
    App, Bounds, Div, Entity, Global, Pixels, Stateful, WeakEntity, Window, WindowId, canvas, div,
    prelude::*, px,
};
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

/// What a find bar searches, and lies over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Over {
    Terminal,
    Document,
}

/// Where each find bar was drawn last, by its field: a closed one's is gone.
#[derive(Default)]
struct Drawn(RefCell<Vec<Bar>>);

/// An open bar by its field: what it is over, in which window, and where.
type Bar = (WeakEntity<TextField>, Over, WindowId, Bounds<Pixels>);

impl Global for Drawn {}

/// Where the find bars over `over` are in `window`, so what comes up unasked keeps clear of them.
pub(crate) fn drawn_at(over: Over, window: &Window, cx: &App) -> Vec<Bounds<Pixels>> {
    let Some(drawn) = cx.try_global::<Drawn>() else { return Vec::new() };
    let mut drawn = drawn.0.borrow_mut();
    drawn.retain(|(field, ..)| field.upgrade().is_some());
    let here = window.window_handle().window_id();
    drawn.iter().filter(|(_, at, w, _)| (*at, *w) == (over, here)).map(|(.., at)| *at).collect()
}

/// Notes where the bar of `field` is drawn, and draws the window once more when that is news.
fn note(field: &Entity<TextField>, over: Over) -> impl IntoElement + use<> {
    let field = field.downgrade();
    let note = move |at: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        let here = window.window_handle().window_id();
        let mut drawn = cx.default_global::<Drawn>().0.borrow_mut();
        let old = drawn.iter().position(|(f, ..)| *f == field);
        let new = (field, over, here, at);
        match old {
            Some(i) if drawn[i] == new => return,
            Some(i) => drawn[i] = new,
            None => drawn.push(new),
        }
        window.on_next_frame(|window, _| window.refresh());
    };
    canvas(note, |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

/// Who shows it places it; in little room its field gives way. `steps`: whether the arrows have
/// room; they go nowhere while there is no more than one match. `count` is `query`'s: the match it
/// stands on, and how many there are.
pub(crate) fn find_bar(
    over: Over,
    field: Entity<TextField>,
    query: &str,
    count: (Option<usize>, usize),
    steps: bool,
    t: &ChromeTheme,
    on: impl Fn(FindPress, &mut Window, &mut App) + Clone + 'static,
) -> Stateful<Div> {
    let id = if over == Over::Terminal { "find" } else { "file-find" };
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
        .child(note(&field, over))
        .child(div().w(px(220.0)).min_w(px(0.0)).mr(px(tokens::SPACE_XS)).child(field))
        .child(count)
        .when(steps, |d| {
            let (up, down) = (icons::CHEVRON_UP, icons::CHEVRON);
            d.child(button(1, up, "Previous (Shift+Enter)", FindPress::Previous, len > 1))
                .child(button(2, down, "Next (Enter)", FindPress::Next, len > 1))
        })
        .child(button(3, icons::CLOSE, "Close (Esc)", FindPress::Close, true))
}
