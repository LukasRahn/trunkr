//! List rows as in Electron: the settings' account rows (`.acct-row`) and the picker's rows
//! (`.launcher-item`).

use gpui::{AnyElement, App, ElementId, Hsla, SharedString, Window, div, prelude::*, px};
use manifold_core::chrome::tokens;

use crate::{Tip, chrome, cut_text, hsla, mono_font, ui_font};

/// A row of a bordered list: a name (cut off with …), an optional faint mono line beside it, and
/// an optional element at the end (a row's ✕). Rows after the first draw the divider above them.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    name: SharedString,
    name_tip: Option<SharedString>,
    meta: Option<SharedString>,
    end: Option<AnyElement>,
    first: bool,
    compact: bool,
}

impl ListRow {
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>) -> Self {
        ListRow {
            id: id.into(),
            name: name.into(),
            name_tip: None,
            meta: None,
            end: None,
            first: false,
            compact: false,
        }
    }

    /// The whole of what the name stands for (a path), on hover.
    pub fn name_tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.name_tip = Some(tip.into());
        self
    }

    /// Cut off with … when the row is short of room; the whole line shows on hover then.
    pub fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end = Some(end.into_any_element());
        self
    }

    /// The list's first row has no divider above it.
    pub fn first(mut self, first: bool) -> Self {
        self.first = first;
        self
    }

    /// The tighter padding of a list inside a dialog (`.wt-list .acct-row`).
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let (py, px_) = if self.compact { (8.0, 12.0) } else { (10.0, 14.0) };
        // The name's own tooltip, or else the name itself while it is cut.
        let cut = self.name_tip.is_none();
        let tip = self.name_tip.unwrap_or_else(|| self.name.clone());
        let name = Tip::new((self.id.clone(), "name"), tip, self.name)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(t.text));
        let name = if cut { name.when_cut() } else { name };
        // `.acct-name`'s floor (12em) keeps a long meta line from squeezing the name away.
        let name = div().flex_1().min_w(px(144.0)).overflow_hidden().child(name);
        let meta = self.meta.map(|meta| {
            let line = div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(mono_font())
                .text_size(px(tokens::UI_FONT_XS))
                .text_color(hsla(t.text_faint))
                .child(meta.clone());
            div().flex_initial().min_w(px(0.0)).overflow_hidden().child(Tip::new(
                (self.id.clone(), "meta"),
                meta,
                line,
            ))
        });
        div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(10.0))
            .py(px(py))
            .px(px(px_))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .when(!self.first, |d| d.border_t_1().border_color(hsla(t.border)))
            .child(name)
            .children(meta)
            .children(self.end)
    }
}

/// A row of the Ctrl+K picker: a label and a faint path under it, and at the end what wants a look
/// (a word and a dot in its colour, as the sidebar's pane rows); the marked one has a fill.
#[derive(IntoElement)]
pub struct PickerRow {
    id: ElementId,
    label: SharedString,
    path: Option<SharedString>,
    badge: Option<(SharedString, Hsla)>,
    /// A mark in front of the lines: what an open pane is.
    lead: Option<AnyElement>,
    selected: bool,
}

impl PickerRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let (id, label) = (id.into(), label.into());
        PickerRow { id, label, path: None, badge: None, lead: None, selected: false }
    }

    pub fn lead(mut self, mark: AnyElement) -> Self {
        self.lead = Some(mark);
        self
    }

    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn badge(mut self, word: impl Into<SharedString>, colour: Hsla) -> Self {
        self.badge = Some((word.into(), colour));
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl RenderOnce for PickerRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
        let id = self.id.clone();
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                cut_text((id.clone(), "label"), self.label)
                    .text_size(px(tokens::UI_FONT_MD))
                    .text_color(hsla(t.text)),
            )
            .children(self.path.map(|path| {
                cut_text((id, "path"), path)
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(hsla(t.text_faint))
            }));
        div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(8.0))
            .py(px(7.0))
            .px(px(10.0))
            .rounded(crate::rpx(6.0))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .when(self.selected, |d| d.bg(hsla(t.bg_active)))
            .children(self.lead.map(|mark| div().flex_none().child(mark)))
            .child(text)
            .children(self.badge.map(|(word, colour)| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(tokens::UI_FONT_XS))
                    .text_color(colour)
                    .child(word)
                    .child(div().flex_none().size(px(6.0)).rounded_full().bg(colour))
            }))
    }
}
