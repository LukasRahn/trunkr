//! The tabs in the header (#940, `tabs` as a header item): a chip per tab as the sidebar lists
//! them, with its title and its state's mark, its menu the row's; the documents after them, and
//! Put away as one chip with a menu. The chips that do not fit go into `+n` (`header_fit`).

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, MouseButton, MouseDownEvent,
    Stateful, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::doc_tabs::{DocKind, DocRow};
use manifold_core::layout::PaneId;
use manifold_core::window_layout::Block;
use manifold_pulse::PulseInfo;
use manifold_pulse::display;
use manifold_ui::{Align, MenuFamily, MenuItem, cut_text, hsla, menu_anchor, open_dropdown};

use super::{RowMenu, dot, hover_on, tab_fill};
use crate::icons::{self, icon};
use crate::workspace::Workspace;

/// One chip of the tabs in the header.
pub(in crate::workspace) enum Chip {
    /// A tab, named by its first pane.
    Tab {
        index: usize,
        first: PaneId,
    },
    Doc(DocRow),
    /// Put away, with its tabs.
    Away(Vec<usize>),
}

impl Workspace {
    /// The chips of the tabs in the header, in the sidebar's order: the open tabs (a saved
    /// workspace's too while the layout has no `workspaces`), the documents, Put away.
    pub(in crate::workspace) fn header_chips(&self, cx: &gpui::App) -> Vec<Chip> {
        let all = !self.layout.has(&Block::Workspaces);
        let mut chips = Vec::new();
        let mut away = Vec::new();
        for index in 0..self.tabs.count() {
            let Some(&first) = self.panes_in_tab(index).first() else { continue };
            // Nor a private workspace's in screenshot mode (#762).
            if self.tab_left_out(index, cx) {
                continue;
            }
            if self.tabs.is_away(index) {
                away.push(index);
            } else if all || self.saved_workspace_of(index, cx).is_none() {
                chips.push(Chip::Tab { index, first });
            }
        }
        chips.extend(self.side.doc_rows().into_iter().map(Chip::Doc));
        if !away.is_empty() {
            chips.push(Chip::Away(away));
        }
        chips
    }

    /// `chip`, at most `width` wide.
    pub(in crate::workspace) fn header_chip(
        &self,
        chip: &Chip,
        width: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match chip {
            Chip::Tab { index, first } => {
                let (index, first) = (*index, *first);
                let shown = self.side.front().is_none() && self.page.is_none();
                let active = shown && index == self.tabs.active_index();
                let pulses: Vec<Option<PulseInfo>> =
                    self.panes_in_tab(index).iter().map(|&id| self.pulse_of(id, cx)).collect();
                let status = display::row_status(pulses.iter().map(Option::as_ref));
                let title = self.shown_tab_title(index, cx);
                chip_box(("tab-chip", index), width, active, t, cx)
                    .debug_selector(move || format!("tab-chip-{index}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_tab_of(first, window, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_row_menu(&RowMenu::Tab(first), e.position, window, cx);
                        }),
                    )
                    .child(dot(status, tab_fill(active, t, cx).unwrap_or(t.bg), t))
                    .child(cut_text(("tab-chip-title", index), title).flex_1())
                    .into_any_element()
            }
            Chip::Doc(doc) => {
                let kind = doc.kind;
                let key = doc_key(kind);
                let glyph = if kind == DocKind::File { icons::FILE } else { icons::NOTE };
                chip_box(("doc-chip", key), width, doc.active, t, cx)
                    .debug_selector(move || format!("doc-chip-{key}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_doc(kind, window, cx)
                    }))
                    .child(icon(glyph, 14.0).flex_none().text_color(hsla(t.text_faint)))
                    .child(cut_text(("doc-chip-title", key), doc.info.title.clone()).flex_1())
                    .into_any_element()
            }
            Chip::Away(away) => {
                let label = format!("Put away ({})", away.len());
                let away = away.clone();
                chip_box("away-chip", width, false, t, cx)
                    .debug_selector(|| "away-chip".into())
                    .child(menu_anchor(Align::Left))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        let items = this.away_menu(&away, cx);
                        open_dropdown(window, cx, MenuFamily::Context, e.position(), items);
                    }))
                    .child(cut_text("away-chip-title", label).flex_1())
                    .into_any_element()
            }
        }
    }

    /// `+n`: the chips that do not fit, in a menu.
    pub(in crate::workspace) fn more_chip(
        &self,
        folded: Vec<Chip>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = format!("+{}", folded.len());
        chip_box("more-chip", manifold_core::header_fit::MORE, false, t, cx)
            .debug_selector(|| "more-chip".into())
            .justify_center()
            .child(menu_anchor(Align::Left))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let items = folded.iter().map(|chip| this.chip_row(chip, cx)).collect();
                open_dropdown(window, cx, MenuFamily::Context, e.position(), items);
            }))
            .child(label)
            .into_any_element()
    }

    /// A chip as a row of `+n`'s menu.
    fn chip_row(&self, chip: &Chip, cx: &mut Context<Self>) -> MenuItem {
        let this = cx.entity().downgrade();
        match chip {
            Chip::Tab { index, first } => {
                let first = *first;
                let shown = self.side.front().is_none() && self.page.is_none();
                let current = shown && *index == self.tabs.active_index();
                MenuItem::item(self.shown_tab_title(*index, cx), move |window, cx| {
                    let _ = this.update(cx, |ws, cx| ws.show_tab_of(first, window, cx));
                })
                .current(current)
            }
            Chip::Doc(doc) => {
                let kind = doc.kind;
                MenuItem::item(doc.info.title.clone(), move |window, cx| {
                    let _ = this.update(cx, |ws, cx| ws.show_doc(kind, window, cx));
                })
                .current(doc.active)
            }
            Chip::Away(away) => {
                let label = format!("Put away ({})", away.len());
                MenuItem::submenu(label, self.away_menu(away, cx))
            }
        }
    }

    /// Put away's tabs: a click brings one back.
    fn away_menu(&self, away: &[usize], cx: &mut Context<Self>) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        away.iter()
            .filter_map(|&index| {
                let first = *self.panes_in_tab(index).first()?;
                let this = this.clone();
                Some(MenuItem::item(self.shown_tab_title(index, cx), move |window, cx| {
                    let _ = this.update(cx, |ws, cx| ws.bring_back_shown(first, window, cx));
                }))
            })
            .collect()
    }
}

/// A document's key in ids: one chip per kind.
fn doc_key(kind: DocKind) -> usize {
    match kind {
        DocKind::File => 0,
        DocKind::Note => 1,
    }
}

/// A chip's box: as tall as the title bar's buttons, at most `width` wide, filled while it is
/// the one on screen.
fn chip_box(
    id: impl Into<ElementId>,
    width: f32,
    active: bool,
    t: &ChromeTheme,
    cx: &App,
) -> Stateful<Div> {
    let fill = tab_fill(active, t, cx);
    div()
        .id(id)
        // A chip in the drag area must not move the window.
        .occlude()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .max_w(px(width))
        .min_w(px(0.0))
        .h(px(28.0))
        .px(px(8.0))
        .rounded(manifold_ui::rpx(7.0))
        .cursor_pointer()
        .whitespace_nowrap()
        .text_size(px(tokens::UI_FONT_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(if active { t.text } else { t.text_dim }))
        .when_some(fill, |d, fill| d.bg(hsla(fill)))
        .when(!active, |d| d.hover(|s| s.bg(hsla(hover_on(fill, t))).text_color(hsla(t.text))))
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

    use crate::workspace::Workspace;
    use crate::workspace::areas::tests::{at, draw, use_file, window};

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let center = at(id, cx).center();
        cx.simulate_click(center, Modifiers::none());
        draw(cx);
    }

    fn shown(id: &'static str, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(id).is_some()
    }

    fn active(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| view.read(cx).tabs.active_index())
    }

    /// #940: WHEN the tabs are in the header THEN each tab shows as a chip there
    /// and a click selects it.
    #[gpui::test]
    fn a_tab_chip_selects_its_tab(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"header":["brand","tabs","space"],"body":{"row":["panes"]}}"#, cx);
        assert!(shown("tab-chip-0", cx) && shown("tab-chip-1", cx), "a tab has no chip");
        click("tab-chip-1", cx);
        assert_eq!(active(&view, cx), 1, "the chip did not select its tab");
        click("tab-chip-0", cx);
        assert_eq!(active(&view, cx), 0);
    }

    /// #940: WHEN the tabs are in the header and the layout has no workspaces
    /// block THEN the open tabs of saved workspaces are chips there too; with one (here in the
    /// header), they are its.
    #[gpui::test]
    fn saved_workspace_tabs_are_chips_without_a_workspaces_block(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"header":["brand","tabs","space"],"body":{"row":["panes"]}}"#, cx);
        assert!(shown("tab-chip-1", cx), "the saved workspace's tab is no chip");
        let text = r#"{"header":["brand","tabs","space","workspaces"],"body":{"row":["panes"]}}"#;
        use_file(&view, text, cx);
        assert!(!shown("tab-chip-1", cx), "the saved workspace's tab is listed twice");
        assert!(shown("tab-chip-0", cx), "the plain tab lost its chip");
    }

    /// #940: the tabs that do not fit go into `+n`, and the free stretch keeps
    /// its least, so the window still moves by its header.
    #[gpui::test]
    fn tabs_that_do_not_fit_go_into_more(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        use_file(&view, r#"{"header":["tabs","space"],"body":{"row":["panes"]}}"#, cx);
        let (left, right) = crate::window_chrome::insets(10.0);
        // Room for one chip at its least and `+1`, not for two chips; and for Ctrl+K's icon
        // (#986) and the drawer's button (#1035) where they show.
        let customise = manifold_core::flags::Flags::this_build().customise;
        let search = if customise {
            use manifold_core::header_fit::{ASK_BUTTON, GAP, SEARCH_ICON};
            SEARCH_ICON + ASK_BUTTON + 2.0 * GAP
        } else {
            0.0
        };
        cx.simulate_resize(size(px(left + right + 180.0 + search), px(600.0)));
        draw(cx);
        assert!(shown("tab-chip-0", cx) && !shown("tab-chip-1", cx), "the chips did not fold");
        assert!(shown("more-chip", cx), "no +n for the tab that does not fit");
        let room = cx.update(|_, cx| view.read(cx).cat_room().get());
        assert!(room.size.width >= px(47.5), "the free stretch is gone: {room:?}");
    }
}
