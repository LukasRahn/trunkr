//! A page of an answer as the chat draws it ([`super::stills`] says what there is of it): its still
//! picture, and under it its foot. That has its title, which version it is, what is wrong with it and
//! the one thing to do about that, and the ways to it. Of an older version, and of one of too many,
//! the foot is all there is.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Focusable, InteractiveElement, IntoElement, MouseButton, ObjectFit,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
    linear_color_stop, linear_gradient, px,
};
use trunkr_chat::page::wrong::{Around, Way as Does};
use trunkr_core::chrome::tokens;
use trunkr_core::flags::Flags;
use trunkr_ui::{
    Align, Button, ButtonVariant, IconButton, IconKind, MenuFamily, Tip, cut_text, hsla,
    menu_anchor, open_dropdown,
};

use super::menus::About;
use super::rich::Paper;
use super::stills::{FOOT, Older, Picture, Shown, Still, There};
use super::{ChatEvent, ChatView};
use crate::icons;
use crate::pane::{ChatAsks, PageWay};

/// Under so much room a foot has no more than it needs, and none of the words that only help.
const NARROW: f32 = 520.0;
const SLIM: f32 = 380.0;
/// How high the end of a page that goes on fades.
const FADES: f32 = 72.0;

/// What a foot says of a page that is not all in its picture.
fn goes_on(below: bool, right: Option<u32>) -> Option<String> {
    let columns = match right {
        None => None,
        Some(0) => Some("Goes on to the right".to_owned()),
        Some(1) => Some("1 more column".to_owned()),
        Some(n) => Some(format!("{n} more columns")),
    };
    match (below, columns) {
        (true, Some(columns)) if right != Some(0) => Some(format!("Goes on, {columns}")),
        (true, _) => Some("Goes on".to_owned()),
        (false, columns) => columns,
    }
}

/// The place of page `n` of a text, `room` wide: its picture and its foot.
pub(super) fn sheet(n: usize, title: &str, still: &Still, room: f32, p: &Paper<'_>) -> AnyElement {
    let t = p.t;
    let there = match still {
        Still::There(there) => Some(&**there),
        Still::Writes(_) => None,
    };
    let folded = there.is_some_and(|there| there.older == Some(Older::Folded));
    let edge = match there {
        Some(there) if there.at => t.accent,
        Some(there) if p.about.as_ref() == Some(&About::Page(there.key.clone())) => t.text,
        _ => t.border,
    };
    let frame = div()
        .id(("page", n))
        .debug_selector(|| "chat-page".into())
        .group(group(n))
        .relative()
        .w_full()
        .rounded(trunkr_ui::rpx(tokens::RADIUS_SM))
        .border_1()
        .border_color(hsla(edge))
        .overflow_hidden();
    let foot = div()
        .w_full()
        .h(px(FOOT))
        .pl(px(tokens::SPACE_MD))
        .pr(px(tokens::SPACE_XS))
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_SM))
        .child(
            div().flex_1().min_w(px(0.0)).child(
                cut_text(("page-title", n), title.to_owned())
                    .text_size(px(tokens::UI_FONT_SM))
                    .text_color(hsla(t.text_dim)),
            ),
        );
    let Some(there) = there else {
        let Still::Writes(high) = still else { unreachable!("it is there or not") };
        let place = empty(*high, "Writing\u{2026}", p);
        return frame.child(place).child(foot.map(|d| under(d, p))).into_any_element();
    };
    let (seen, its) = (p.view.clone(), there.key.clone());
    let place = gpui::canvas(
        move |bounds, _, cx| {
            let _ = seen.update(cx, |v, _| v.stills.places.push((bounds, its)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    let picture = (there.high > 0.0).then(|| match &there.shown {
        Shown::Here(picture) => drawn(n, there, picture, (room - 2.0).max(1.0), p),
        _ => empty(there.high, "Drawing the page\u{2026}", p),
    });
    let foot =
        foot.when(picture.is_some(), |d| under(d, p)).children(words(n, title, there, room, p));
    let foot = if folded { foot } else { foot.children(ways(n, there, room, p)) };
    let key = there.key.clone();
    frame
        .when(folded, |d| {
            let turn = does(p, move |v, _, cx| v.fold_page(&key, cx));
            d.cursor_pointer()
                .hover(|d| d.bg(hsla(t.hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| turn(window, cx))
        })
        .children(picture)
        .child(foot)
        .child(place)
        .into_any_element()
}

fn group(n: usize) -> SharedString {
    format!("page-{n}").into()
}

/// The foot's line to what stands over it.
fn under(foot: gpui::Div, p: &Paper<'_>) -> gpui::Div {
    foot.border_t_1().border_color(hsla(p.t.border))
}

/// Does `act` in the chat, and leaves the keys at the message field: they are at none of the buttons
/// a page has, or Enter would press that again.
fn does(
    p: &Paper<'_>,
    act: impl Fn(&mut ChatView, &mut Window, &mut gpui::Context<ChatView>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let view = p.view.clone();
    move |window, cx| {
        let _ = view.update(cx, |v, cx| {
            act(v, window, cx);
            window.focus(&v.focus_handle(cx), cx);
        });
    }
}

/// A place without a picture, and why.
fn empty(high: f32, words: &'static str, p: &Paper<'_>) -> AnyElement {
    div()
        .w_full()
        .h(px(high))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(p.t.text_faint))
        .child(words)
        .into_any_element()
}

/// Its picture from the top on, as far as its place goes; a click opens the page.
fn drawn(n: usize, there: &There, picture: &Picture, wide: f32, p: &Paper<'_>) -> AnyElement {
    let whole = there.shown.high(wide);
    let left = (whole - there.high).max(0.0);
    let ends = if picture.around.below { 1.0 } else { (left / FADES).min(1.0) };
    let ground = picture.ground_at((there.high / whole).min(1.0)).unwrap_or(p.t.bg);
    let round = trunkr_ui::inner_rpx(tokens::RADIUS_SM);
    let open = goes(there, if beside() { PageWay::Beside } else { PageWay::Browser }, p);
    let over = div()
        .id(("page-picture", n))
        .debug_selector(|| "chat-page-picture".into())
        .relative()
        .w_full()
        .h(px(there.high))
        .overflow_hidden()
        .cursor_pointer()
        // The press would begin a selection.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| open(window, cx))
        .child(
            div().absolute().top_0().left_0().w_full().h(px(whole)).opacity(there.clear).child(
                img(picture.image.clone())
                    .debug_selector(|| "chat-page-image".into())
                    .size_full()
                    // The frame's corners are round, and it cuts nothing off there.
                    .rounded_tl(round)
                    .rounded_tr(round)
                    // Else it takes its own and leaves its place.
                    .aspect_ratio(wide / whole)
                    .object_fit(ObjectFit::Fill),
            ),
        )
        .when(ends > 0.0, |d| {
            let clear = ground.with_alpha(0.0);
            let down = linear_gradient(
                180.0,
                linear_color_stop(hsla(clear), 0.0),
                linear_color_stop(hsla(ground.with_alpha(ends)), 1.0),
            );
            let high = FADES.min(there.high);
            d.child(div().absolute().bottom_0().left_0().w_full().h(px(high)).bg(down))
        });
    // The title is the agent's word; which file opens is this.
    match &there.from {
        Some(from) => Tip::new(("page-tip", n), format!("Open {from}"), over).into_any_element(),
        None => over.into_any_element(),
    }
}

fn beside() -> bool {
    Flags::this_build().browser_pane
}

fn goes(there: &There, way: PageWay, p: &Paper<'_>) -> impl Fn(&mut Window, &mut App) + 'static {
    let file = there.file.clone();
    does(p, move |_, _, cx| {
        if let Some(file) = file.clone() {
            cx.emit(ChatEvent::Asks(ChatAsks::Page(file, way)));
        }
    })
}

/// What the foot says beside the title, and the one thing to do about what is wrong.
fn words(
    n: usize,
    title: &str,
    there: &There,
    room: f32,
    p: &Paper<'_>,
) -> impl Iterator<Item = AnyElement> + use<> {
    let t = p.t;
    let quiet = |words: SharedString| {
        div()
            .flex_none()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_faint))
            .child(words)
    };
    let mut all = Vec::new();
    let version = there.version.map(|[number, of]| quiet(format!("{number} of {of}").into()));
    if there.older == Some(Older::Folded) {
        // It is there for whoever looks at the line; that it can be clicked it shows by itself.
        let show = quiet("Show".into()).text_color(hsla(t.text));
        let show = show.when(!there.at, |d| d.invisible().group_hover(group(n), |d| d.visible()));
        all.push(show.into_any_element());
        all.extend(version.map(|d| d.pr(px(tokens::SPACE_SM)).into_any_element()));
        return all.into_iter();
    }
    all.extend(version.map(IntoElement::into_any_element));
    let gone = match there.shown {
        Shown::Gone => Some("Not there"),
        Shown::Held => Some("Cannot be shown"),
        _ => None,
    };
    if let Some(wrong) = there.wrong().filter(|_| !there.line) {
        let said = quiet(wrong.words().into()).text_color(hsla(t.warning));
        // The first error, in the page's own words.
        all.push(match wrong.detail() {
            Some(what) => Tip::new(("page-wrong", n), what.to_owned(), said).into_any_element(),
            None => said.into_any_element(),
        });
        let (key, told, way) = (there.key.clone(), wrong.told(title), wrong.way());
        let act = does(p, move |v, _, cx| match way {
            // It waits in the message field for the user to send it.
            Does::Tell => v.insert(&told, cx),
            Does::Again => v.page_again(&key, cx),
        });
        let button = Button::new(("page-wrong-way", n), way.words()).variant(ButtonVariant::Text);
        let button = button.on_press(move |_, window, cx| act(window, cx));
        all.push(button.into_any_element());
    } else if let Some(gone) = gone {
        all.push(quiet(gone.into()).pr(px(tokens::SPACE_SM)).into_any_element());
    } else if let Shown::Here(picture) = &there.shown
        && room >= SLIM
    {
        let Around { below, right, .. } = picture.around;
        all.extend(goes_on(below || there.cut, right).map(|w| quiet(w.into()).into_any_element()));
    }
    all.into_iter()
}

/// The ways to the page: beside the chat, and the rest behind a `…`.
fn ways(n: usize, there: &There, room: f32, p: &Paper<'_>) -> Vec<AnyElement> {
    let mut all = Vec::new();
    if there.older == Some(Older::Open) {
        let key = there.key.clone();
        let hide = does(p, move |v, _, cx| v.fold_page(&key, cx));
        let button = Button::new(("page-hide", n), "Hide").variant(ButtonVariant::Text);
        all.push(button.on_press(move |_, window, cx| hide(window, cx)).into_any_element());
    }
    if there.file.is_none() {
        return all;
    }
    // What is wrong comes first where there is no room for all.
    let wrong = there.wrong().is_some() && !there.line;
    if beside() && !(wrong && room < NARROW) {
        let go = goes(there, PageWay::Beside, p);
        let label = match (there.beside, room < SLIM) {
            (true, _) => "Beside",
            (false, true) => "Open",
            (false, false) => "Open beside",
        };
        let button = Button::new(("page-beside", n), label).variant(ButtonVariant::Text);
        let button = button.on_press(move |_, window, cx| go(window, cx));
        all.push(match &there.from {
            Some(from) => {
                Tip::new(("page-opens", n), format!("Open {from}"), button).into_any_element()
            }
            None => button.into_any_element(),
        });
    }
    let key = there.key.clone();
    // First the keys go to the field, where the menu leaves them again.
    let focus = does(p, |_, _, _| {});
    let view = p.view.clone();
    let menu = move |window: &mut Window, cx: &mut App| {
        focus(window, cx);
        let _ = view.update(cx, |v, cx| {
            let rows = v.page_menu(&key, cx);
            v.about = Some(About::Page(key.clone()));
            open_dropdown(window, cx, MenuFamily::Floating, window.mouse_position(), rows);
            cx.notify();
        });
    };
    let more = IconButton::svg(("page-more", n), IconKind::Nav, icons::MORE);
    let more = more.on_press(move |_, window, cx| menu(window, cx));
    let more = div().relative().flex_none().child(more).child(menu_anchor(Align::Right));
    all.push(more.into_any_element());
    all
}
