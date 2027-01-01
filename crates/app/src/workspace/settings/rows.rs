//! What Settings' pages are drawn from: a page's sections, cards and rows, with the words of the
//! search index (`trunkr_core::settings_index`), and where each indexed row was drawn last.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, ElementId, FontWeight, Pixels, SharedString, Window, div,
    prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{
    Align, IconButton, IconKind, MenuFamily, MenuItem, Pressable, Tip, chrome, hsla, info_tip,
    menu_anchor, open_dropdown, pressable,
};

use crate::icons;

/// A row's least height: a row of one line stands as high as a row of two.
const ROW_MIN_H: f32 = 56.0;
/// Where a row under a switch begins: further in than the switch's own.
pub(super) const ROW_INDENT: f32 = tokens::SPACE_LG + tokens::SPACE_XL;

/// A short, stable number for an element id from an account id.
pub(super) fn hash(id: &str) -> usize {
    id.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)))
}

/// A section's heading; the ones after a card stand clear of it.
pub(in crate::workspace) fn heading(title: impl IntoElement, first: bool, t: &ChromeTheme) -> Div {
    div()
        .when(!first, |d| d.pt(px(tokens::SPACE_XL)))
        .pb(px(tokens::SPACE_SM))
        .mx(px(tokens::SPACE_XS))
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_dim))
        .child(title)
}

/// [`heading`] of a section the rest of the app leads to: `id`, a `sec-…`, is where it goes
/// ([`super::SettingsPanel::reveal_row`]).
pub(in crate::workspace) fn section(
    id: &'static str,
    title: impl IntoElement,
    first: bool,
    t: &ChromeTheme,
) -> AnyElement {
    spot(id, heading(title, first, t))
}

/// Rows on a raised card.
pub(in crate::workspace) fn card(rows: Vec<AnyElement>, t: &ChromeTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .py(px(tokens::SPACE_XS))
        .bg(hsla(t.bg_elev))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_MD))
        .overflow_hidden()
        .children(rows)
}

/// Cards of one section, one under the other; a group without rows has none.
pub(in crate::workspace) fn cards(groups: Vec<Vec<AnyElement>>, t: &ChromeTheme) -> Div {
    let groups = groups.into_iter().filter(|rows| !rows.is_empty());
    div().flex().flex_col().gap(px(tokens::SPACE_SM)).children(groups.map(|rows| card(rows, t)))
}

/// A row's box: every row is as high and as far from its card's edges as the next one.
pub(in crate::workspace) fn row_box() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(tokens::SPACE_LG))
        .min_h(px(ROW_MIN_H))
        .px(px(tokens::SPACE_LG))
        .py(px(tokens::SPACE_SM))
}

/// A line of its own on a card: an empty list, or one still being read.
pub(in crate::workspace) fn note_row(text: impl Into<SharedString>, t: &ChromeTheme) -> AnyElement {
    row_box()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text_dim))
        .child(text.into())
        .into_any_element()
}

/// What a row says on its right.
pub(in crate::workspace) fn value(text: impl Into<SharedString>, t: &ChromeTheme) -> Div {
    div().text_size(px(tokens::UI_FONT_SM)).text_color(hsla(t.text_dim)).child(text.into())
}

/// An indexed row that unfolds what comes under it: `now` and the arrow on its right. The caller
/// says what a click does.
pub(in crate::workspace) fn fold_row(
    id: &'static str,
    now: impl IntoElement,
    open: bool,
    t: &ChromeTheme,
    press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let r = row_of(id);
    let info = r.tip.map(|tip| (id, tip));
    spot(id, fold_box((id, 0usize), label_block(r.label, r.desc, info, t), now, open, t, press))
}

/// [`fold_row`] around any `label`.
pub(in crate::workspace) fn fold_box(
    id: impl Into<ElementId>,
    label: impl IntoElement,
    now: impl IntoElement,
    open: bool,
    t: &ChromeTheme,
    press: impl Fn(&mut Window, &mut App) + 'static,
) -> Pressable {
    let id = id.into();
    let arrow = icons::icon(if open { icons::CHEVRON } else { icons::RIGHT }, tokens::ICON)
        .text_color(hsla(t.text_dim));
    let right = div().flex_none().flex().items_center().gap(px(tokens::SPACE_SM));
    let selector = id.to_string();
    let row = row_box()
        .justify_between()
        .id(id.clone())
        .debug_selector(move || selector)
        .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
        .child(label)
        .child(right.child(now).child(arrow));
    pressable(id, row, tokens::RADIUS_MD, move |_, window, cx| press(window, cx))
}

/// The last row of a list that grows: what a press adds, after a plus, with the words of the search
/// index.
pub(in crate::workspace) fn add_row(
    id: &'static str,
    t: &ChromeTheme,
    press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let r = row_of(id);
    let row = row_box()
        .id((id, 0usize))
        .debug_selector(move || id.into())
        .gap(px(tokens::SPACE_MD))
        .hover(|s| s.bg(hsla(t.hover_on(t.bg_elev))))
        .child(icons::icon(icons::PLUS, tokens::ICON).flex_none().text_color(hsla(t.text_dim)))
        .child(label_block(r.label, r.desc, r.tip.map(|tip| (id, tip)), t));
    spot(
        id,
        pressable((id, 0usize), row, tokens::RADIUS_MD, move |_, window, cx| press(window, cx)),
    )
}

/// A row's ⋯: what else there is to do with it, in a menu made when it opens.
pub(in crate::workspace) fn more(
    id: impl Into<ElementId>,
    items: impl Fn(&App) -> Vec<MenuItem> + 'static,
) -> Tip {
    let id = id.into();
    let button = IconButton::svg((id.clone(), "button"), IconKind::Close, icons::MORE).on_press(
        move |_, window, cx| {
            let (at, items) = (window.mouse_position(), items(cx));
            // A row that says what it does needs the room for its sentence.
            let says = |item: &MenuItem| matches!(item, MenuItem::Item { aligned: true, .. });
            let wide = items.iter().any(says);
            let family = if wide { MenuFamily::Wide } else { MenuFamily::Floating };
            open_dropdown(window, cx, family, at, items);
        },
    );
    let button = div().relative().child(button).child(menu_anchor(Align::Right));
    Tip::new(id, "More", button).flex_none()
}

/// The line under a row's label. The search index's as it is; else what holds now, in the warning's
/// colour where something is wrong: with why on hover, or whole, however long, without one.
pub(in crate::workspace) struct Line {
    text: SharedString,
    wrong: bool,
    why: Option<SharedString>,
}

impl From<&'static str> for Line {
    fn from(text: &'static str) -> Self {
        Line { text: text.into(), wrong: false, why: None }
    }
}

impl From<String> for Line {
    fn from(text: String) -> Self {
        Line { text: text.into(), wrong: false, why: None }
    }
}

impl Line {
    pub(super) fn wrong(text: impl Into<SharedString>, why: impl Into<SharedString>) -> Self {
        Line { text: text.into(), wrong: true, why: Some(why.into()) }
    }

    pub(super) fn wrong_whole(text: impl Into<SharedString>) -> Self {
        Line { text: text.into(), wrong: true, why: None }
    }

    /// It breaks into rows, so it takes the room there is beside the control.
    fn is_whole(&self) -> bool {
        self.wrong && self.why.is_none()
    }
}

/// A label with its ⓘ, and its line under it.
pub(super) fn label_block(
    label: impl Into<SharedString>,
    line: Option<impl Into<Line>>,
    info: Option<(&'static str, &'static str)>,
    t: &ChromeTheme,
) -> Div {
    let label = label.into();
    // A click on the ⓘ is for its tip, not for a row that toggles on a click (#610).
    let tip = info.map(|(id, text)| {
        let stop = |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        // A name of its own: rows like Run on open index their chips by the row's id.
        let info = div().id(SharedString::from(format!("{id}-info")));
        let info = info.debug_selector(move || format!("{id}-info"));
        info.flex_none().on_click(stop).child(info_tip(id, text).of_row(id))
    });
    let title = div()
        .flex()
        .items_center()
        .text_size(px(tokens::UI_FONT_MD))
        .text_color(hsla(t.text))
        // Beside a wide control in a narrow window it is cut, and its ⓘ stays in reach.
        .min_w(px(0.0))
        .child(trunkr_ui::cut_text(SharedString::from(format!("label:{label}")), label.clone()))
        .children(tip);
    // Too narrow for it beside the control, the line ends in "…" and shows whole on hover (#960).
    let line = line.map(Into::into).map(|Line { text, wrong, why }| {
        let id = SharedString::from(format!("desc:{text}"));
        let text = match why {
            Some(why) => Tip::new(id, why, div().text_ellipsis().child(text)).into_any_element(),
            None if wrong => div().child(text).into_any_element(),
            None => trunkr_ui::cut_text(id, text).into_any_element(),
        };
        div()
            .mt(px(2.0))
            .min_w(px(0.0))
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(if wrong { t.warning } else { t.text_dim }))
            .debug_selector(move || format!("{}-{label}", if wrong { "wrong" } else { "desc" }))
            .child(text)
    });
    div().min_w(px(0.0)).flex().flex_col().child(title).children(line)
}

/// `label` on the left, `ctrl` on the right.
pub(in crate::workspace) fn row(
    label: impl Into<SharedString>,
    line: Option<impl Into<Line>>,
    info: Option<(&'static str, &'static str)>,
    ctrl: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    let label = label.into();
    let name = info.map(|(id, _)| id);
    let line: Option<Line> = line.map(Into::into);
    let whole = line.as_ref().is_some_and(Line::is_whole);
    row_box()
        .when_some(name, trunkr_ui::explained_row)
        .justify_between()
        .gap(px(tokens::SPACE_XL))
        .child(label_block(label.clone(), line, info, t).when(whole, |d| d.flex_1()))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .debug_selector(move || format!("ctrl-{label}"))
                .child(ctrl),
        )
        .into_any_element()
}

/// An on/off row: title, under-line and ⓘ left, the switch right (#580).
pub(in crate::workspace) fn check(
    id: &'static str,
    on: bool,
    title: &'static str,
    sub: Option<&'static str>,
    info: Option<&'static str>,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> SwitchRow {
    let (toggle, line) = (Rc::new(toggle), sub.map(Into::into));
    SwitchRow { id, on, title, line, info, indent: false, disabled: false, beside: None, toggle }
}

/// An indexed on/off row (#581): `check` with the index's words.
pub(in crate::workspace) fn icheck(
    id: &'static str,
    on: bool,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> SwitchRow {
    let r = row_of(id);
    check(id, on, r.label, r.desc, r.tip, toggle)
}

/// `el` as it looks under a switch that is off (#1188): dimmed, as a row `under` one is.
pub(super) fn off_while(on: bool, el: impl IntoElement) -> Div {
    div().child(el).when(!on, |d| d.opacity(0.5))
}

/// An indexed row (#581): `row` with the index's words, at its spot. Its ⓘ takes the row's id.
pub(in crate::workspace) fn irow(
    id: &'static str,
    ctrl: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    irow_with(id, row_of(id).desc, ctrl, t)
}

/// [`irow`] with `line` under its label in place of the index's.
pub(super) fn irow_with(
    id: &'static str,
    line: Option<impl Into<Line>>,
    ctrl: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    let r = row_of(id);
    spot(id, row(r.label, line, r.tip.map(|tip| (id, tip)), ctrl, t))
}

/// Where each Settings row was drawn last, and the row a search just went to (#581).
#[derive(Default)]
pub(super) struct Spots {
    pub(super) at: RefCell<HashMap<&'static str, Bounds<Pixels>>>,
    pub(super) lit: Cell<Option<&'static str>>,
}

impl gpui::Global for Spots {}

/// Row `id`: where it is drawn goes to [`Spots`] (a search scrolls there), it is tinted while a
/// search just went to it, and its ⓘ shows while the keys are in it.
pub(in crate::workspace) fn spot(id: &'static str, el: impl IntoElement) -> AnyElement {
    let probe = gpui::canvas(
        move |bounds, _, cx| {
            if let Some(spots) = cx.try_global::<Spots>() {
                spots.at.borrow_mut().insert(id, bounds);
            }
        },
        move |bounds, _, window, cx| {
            if cx.try_global::<Spots>().is_some_and(|s| s.lit.get() == Some(id)) {
                let tint = chrome(cx).text.with_alpha(0.1);
                window.paint_quad(gpui::fill(bounds, hsla(tint)));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    trunkr_ui::explained_row(div(), id)
        .relative()
        .debug_selector(move || format!("row-{id}"))
        .child(el)
        .child(probe)
        .into_any_element()
}

type Toggle = Rc<dyn Fn(bool, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(in crate::workspace) struct SwitchRow {
    id: &'static str,
    on: bool,
    title: &'static str,
    line: Option<Line>,
    info: Option<&'static str>,
    indent: bool,
    disabled: bool,
    beside: Option<AnyElement>,
    toggle: Toggle,
}

impl SwitchRow {
    /// A row that depends on the switch above it: indented under it, off-limits while it is off.
    pub(in crate::workspace) fn under(mut self, parent_on: bool) -> Self {
        self.indent = true;
        self.disabled |= !parent_on;
        self
    }

    pub(in crate::workspace) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled |= disabled;
        self
    }

    /// `line` in place of its own, where there is one.
    pub(super) fn line(mut self, line: Option<Line>) -> Self {
        self.line = line.or(self.line);
        self
    }

    /// `el` on the left of the switch.
    pub(super) fn beside(mut self, el: Option<impl IntoElement>) -> Self {
        self.beside = el.map(IntoElement::into_any_element);
        self
    }
}

impl RenderOnce for SwitchRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let (toggle, by_label, on) = (self.toggle.clone(), self.toggle, self.on);
        // The switch's id differs from the ⓘ's, which takes the row's own.
        let switch = trunkr_ui::Switch::new((self.id, 0usize), self.on)
            .disabled(self.disabled)
            .on_toggle(move |on, window, cx| toggle(*on, window, cx));
        let id = self.id;
        let info = self.info.map(|text| (id, text));
        // A click on the words toggles too, as the checkbox's whole row did (#610).
        let label = div()
            .id(SharedString::from(format!("{id}-label")))
            .debug_selector(move || format!("{id}-label"))
            .min_w(px(0.0))
            .when(self.line.as_ref().is_some_and(Line::is_whole), |d| d.flex_1())
            .when(!self.disabled, |d| {
                d.cursor_pointer().on_click(move |_, window, cx| by_label(!on, window, cx))
            })
            .child(label_block(self.title, self.line, info, &t));
        // `row`'s layout; only the text dims here, the switch greys itself out.
        let row = row_box()
            .justify_between()
            .gap(px(tokens::SPACE_XL))
            .when(self.indent, |d| d.pl(px(ROW_INDENT)))
            .child(label.when(self.disabled, |d| d.opacity(0.5)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(tokens::SPACE_SM))
                    .children(self.beside)
                    .child(div().debug_selector(move || id.into()).child(switch)),
            );
        spot(id, row)
    }
}

/// Settings' segmented controls ([`trunkr_ui::segmented`]); a press picks that index.
pub(super) fn seg(
    id: &'static str,
    options: &[(&'static str, bool)],
    t: &ChromeTheme,
    pick: impl Fn(usize, &mut App) + 'static,
) -> trunkr_ui::Segmented {
    trunkr_ui::segmented(id, options, t, move |i, _, cx| pick(i, cx))
}
