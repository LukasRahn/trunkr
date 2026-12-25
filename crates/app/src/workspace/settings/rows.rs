//! What Settings' pages are drawn from: a page's sections, cards and rows, with the words of the
//! search index (`trunkr_core::settings_index`), and where each indexed row was drawn last.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, Pixels, SharedString, Window, div, prelude::*, px,
};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::row_of;
use trunkr_ui::{chrome, hsla, info_tip};

/// A short, stable number for an element id from an account id.
pub(super) fn hash(id: &str) -> usize {
    id.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(usize::from(b)))
}

/// A category's heading; the ones after a card stand 24 px under it.
pub(in crate::workspace) fn eyebrow(title: &str, first: bool, t: &ChromeTheme) -> Div {
    div()
        .when(!first, |d| d.mt(px(tokens::SPACE_XL)))
        .mb(px(8.0))
        .mx(px(2.0))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.text_faint))
        .child(title.to_owned())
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

/// A label, its description and its ⓘ.
pub(super) fn label_block(
    label: &'static str,
    desc: Option<&'static str>,
    info: Option<(&'static str, &'static str)>,
    t: &ChromeTheme,
) -> Div {
    // A click on the ⓘ is for its tip, not for a row that toggles on a click (#610).
    let tip = info.map(|(id, text)| {
        let stop = |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        // A name of its own: rows like Run on open index their chips by the row's id.
        let info = div().id(SharedString::from(format!("{id}-info")));
        let info = info.debug_selector(move || format!("{id}-info"));
        info.on_click(stop).child(info_tip(id, text))
    });
    let title = div().text_size(px(tokens::UI_FONT_MD)).text_color(hsla(t.text)).child(label);
    // Without a line under it, the ⓘ sits beside the label, not alone on a line of its own. It
    // keeps its own 6 px from the text.
    let Some(desc) = desc else {
        return div().min_w(px(0.0)).flex().items_center().child(title).children(tip);
    };
    // Too narrow for it beside the control, the line ends in "…" and shows whole on hover
    // (#960); the ⓘ stays after it.
    let line = div()
        .min_w(px(0.0))
        .debug_selector(move || format!("desc-{label}"))
        .child(trunkr_ui::cut_text(SharedString::from(format!("desc:{desc}")), desc));
    div().min_w(px(0.0)).flex().flex_col().child(title).child(
        div()
            .mt(px(2.0))
            .min_w(px(0.0))
            .flex()
            .items_center()
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .child(line)
            .children(tip.map(|tip| tip.flex_none())),
    )
}

/// `label` on the left, `ctrl` on the right.
pub(in crate::workspace) fn row(
    label: &'static str,
    desc: Option<&'static str>,
    info: Option<(&'static str, &'static str)>,
    ctrl: impl IntoElement,
    t: &ChromeTheme,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .px(px(14.0))
        .py(px(12.0))
        .child(label_block(label, desc, info, t))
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
    SwitchRow { id, on, title, sub, info, indent: false, disabled: false, toggle: Rc::new(toggle) }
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
    line: Option<&'static str>,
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

/// Row `id`: where it is drawn goes to [`Spots`] (a search scrolls there), and it is tinted
/// while a search just went to it.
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
    div()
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
    sub: Option<&'static str>,
    info: Option<&'static str>,
    indent: bool,
    disabled: bool,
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
            .when(!self.disabled, |d| {
                d.cursor_pointer().on_click(move |_, window, cx| by_label(!on, window, cx))
            })
            .child(label_block(self.title, self.sub, info, &t));
        // `row`'s layout; only the text dims here, the switch greys itself out.
        let row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .px(px(14.0))
            .py(px(12.0))
            .when(self.indent, |d| d.pl(px(38.0)))
            .child(label.when(self.disabled, |d| d.opacity(0.5)))
            .child(div().debug_selector(move || id.into()).child(switch));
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
