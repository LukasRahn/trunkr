//! List rows: the settings' account rows and the picker's rows.

use gpui::{AnyElement, App, ElementId, SharedString, Window, div, prelude::*, px};
use trunkr_core::chrome::tokens;

use crate::{Tip, chrome, cut_text, hsla, mono_font, ui_font};

/// A row of a list: a name (cut off with …), an optional faint mono line beside it, and an
/// optional element at the end (a row's ✕).
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    name: SharedString,
    name_tip: Option<SharedString>,
    meta: Option<SharedString>,
    end: Option<AnyElement>,
}

impl ListRow {
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>) -> Self {
        ListRow { id: id.into(), name: name.into(), name_tip: None, meta: None, end: None }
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
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = *chrome(cx);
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
        // The name's floor (12em) keeps a long meta line from squeezing the name away.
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
            .gap(px(tokens::SPACE_SM))
            .min_h(px(tokens::ROW_H))
            .py(px(2.0))
            .px(px(tokens::SPACE_SM))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .child(name)
            .children(meta)
            .children(self.end)
    }
}

/// As wide as a project's picture, the widest there is.
const LEAD: f32 = trunkr_core::project_picture::SIDE;

/// A row of the Ctrl+K picker: a label and a faint path under it, and at the end a state's mark, as
/// the sidebar's pane rows have it; the marked one has a fill.
#[derive(IntoElement)]
pub struct PickerRow {
    id: ElementId,
    label: SharedString,
    path: Option<SharedString>,
    /// What stands in front of the lines, in a place as wide in every row.
    lead: Option<AnyElement>,
    /// Its agent's state.
    end: Option<AnyElement>,
    selected: bool,
}

impl PickerRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let (id, label) = (id.into(), label.into());
        PickerRow { id, label, path: None, lead: None, end: None, selected: false }
    }

    pub fn lead(mut self, mark: AnyElement) -> Self {
        self.lead = Some(mark);
        self
    }

    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn end(mut self, mark: AnyElement) -> Self {
        self.end = Some(mark);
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
        let height = if self.path.is_some() { tokens::ROW_H_TWO } else { tokens::ROW_H };
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                cut_text((id.clone(), "label"), self.label)
                    .text_size(px(tokens::UI_FONT_SM))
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
            .gap(px(tokens::SPACE_SM))
            .min_h(px(height))
            .py(px(tokens::SPACE_XS))
            .px(px(tokens::SPACE_SM))
            .rounded(crate::rpx(tokens::RADIUS_XS))
            .font_family(ui_font())
            .line_height(gpui::relative(tokens::LINE_HEIGHT))
            .when(self.selected, |d| d.bg(hsla(t.bg_active)))
            .children(
                self.lead
                    .map(|mark| div().flex().flex_none().justify_center().w(px(LEAD)).child(mark)),
            )
            .child(text)
            .children(self.end.map(|mark| div().flex_none().child(mark)))
    }
}
