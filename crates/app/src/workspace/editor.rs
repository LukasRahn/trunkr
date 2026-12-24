//! The layout's editor block (#996): the files opened from Files, one tab each, in a place of
//! their own, the panes beside it. Files keeps the documents (`FilesPanel::tabs`); this draws
//! them and tells the window where the keys are. Without an editor block a file opens over the
//! panes, as before.

use gpui::{App, Context, Div, MouseButton, Window, div, prelude::*, px};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::doc_tabs::DocKind;
use manifold_core::window_layout::Block;
use manifold_ui::{IconButton, IconKind, Tip, hsla};

use super::Workspace;
use super::side_panel::{SideTab, side_card};

/// What the editor block says while no file is open.
pub(super) const EMPTY: &str = "No file open";

impl Workspace {
    /// The layout in use has an editor block: a file opens there, never over the panes.
    pub(super) fn has_editor(&self) -> bool {
        self.body_draws(&Block::Editor)
    }

    /// The keyboard is in the editor block's file.
    pub(super) fn editor_has_keys(&self, window: &Window, cx: &App) -> bool {
        self.has_editor()
            && self
                .side_doc_focus(SideTab::Files, cx)
                .is_some_and(|focus| focus.contains_focused(window, cx))
    }

    /// The editor block: a tab per open file over the one shown, or one short line.
    pub(super) fn render_editor(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let card = side_card(t)
            .id("editor-block")
            .debug_selector(|| "editor-block".into())
            .size_full()
            .text_size(px(tokens::UI_FONT_MD));
        let files = self.files.clone();
        let tabs = files.as_ref().map(|f| f.read(cx).tabs(cx)).unwrap_or_default();
        let (Some(files), false) = (files, tabs.is_empty()) else {
            let empty = div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(hsla(t.text_dim))
                .child(EMPTY);
            return div().size_full().child(card.child(empty));
        };
        let mut strip = div()
            .id("editor-tabs")
            .flex()
            .flex_none()
            .h(px(30.0))
            .overflow_x_scroll()
            .border_b_1()
            .border_color(hsla(t.border))
            .text_size(px(tokens::UI_FONT_SM));
        for (ix, (path, dirty, shown)) in tabs.into_iter().enumerate() {
            let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let (select, close) = (files.clone(), files.clone());
            let (select_path, close_path) = (path.clone(), path.clone());
            let dot =
                dirty.then(|| div().flex_none().size(px(6.0)).rounded_full().bg(hsla(t.accent)));
            let x = IconButton::new(("editor-tab-close", ix), IconKind::Header, "\u{2715}")
                .on_press(move |_: &manifold_ui::Pressed, window, cx| {
                    close.update(cx, |f, cx| f.close_tab(&close_path, window, cx));
                });
            // The name, cut with "…" when long; the whole path on hover.
            let label = Tip::new(("editor-tab-tip", ix), path, name)
                .max_w(px(180.0))
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis();
            let tab = div()
                .id(("editor-tab", ix))
                .debug_selector(move || format!("editor-tab-{ix}"))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .h_full()
                .border_r_1()
                .border_color(hsla(t.border))
                .text_color(hsla(if shown { t.text } else { t.text_dim }))
                .when(shown, |d| d.bg(hsla(t.bg_active)))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    select.update(cx, |f, cx| f.select_tab(&select_path, cx));
                })
                .child(label)
                .children(dot)
                .child(x);
            strip = strip.child(tab);
        }
        let doc = self.side_doc_view(SideTab::Files, cx);
        let body = div().flex_1().min_h(px(0.0)).flex().flex_col().children(doc);
        div().size_full().child(card.child(strip).child(body))
    }

    /// A file report in a layout with an editor block: the file never comes over the panes; one
    /// the user opened takes the keyboard there (#996).
    pub(super) fn editor_kind(&self, kind: DocKind) -> bool {
        kind == DocKind::File && self.has_editor()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::doc_tabs::DocKind;

    use super::super::Workspace;
    use super::super::agent_asks::tests::setup_with;
    use super::super::areas::tests::{draw, use_file};

    /// A layout with the editor over the panes (#996).
    const WITH_EDITOR: &str = r#"{"name": "Editor", "body": {"column": ["editor", "panes"]}}"#;

    /// A window of one tab, workspace `w1` on `dir`, its pane 1 a shell (#996); `data` holds the
    /// agent tools' plugin.
    fn window<'a>(
        cx: &'a mut TestAppContext,
        dir: &Path,
        data: &Path,
    ) -> (Entity<Workspace>, &'a mut VisualTestContext) {
        let (view, cx) = setup_with(cx, data, false, 1, Some(dir));
        cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(900.0)));
        draw(cx);
        (view, cx)
    }

    /// A file the user clicked in pane 1's output (#848): it opens in Files.
    fn open(view: &Entity<Workspace>, rel: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.open_path(1, "w1", rel.into(), None, None, window, cx))
        });
        // The file is read off the UI thread.
        cx.run_until_parked();
        draw(cx);
    }

    /// The editor's tabs: each file's path, unsaved, shown.
    fn tabs(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, bool, bool)> {
        cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).tabs(cx))
    }

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "two\n").unwrap();
        dir
    }

    /// #996: WHEN the layout in use has an `editor` block and the user opens a file from Files
    /// THEN the file shows in the editor block and the panes stay on screen.
    #[gpui::test]
    fn a_file_opens_in_the_editor_block_and_the_panes_stay(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        use_file(&view, WITH_EDITOR, cx);
        assert!(cx.debug_bounds("editor-block").is_some(), "no editor block");
        open(&view, "a.txt", cx);
        assert_eq!(tabs(&view, cx), [("a.txt".into(), false, true)]);
        assert!(cx.debug_bounds("editor-tab-0").is_some(), "its tab is not drawn");
        assert!(cx.debug_bounds("doc-cover").is_none(), "the file covers the panes");
        cx.update(|window, cx| {
            let ws = view.read(cx);
            assert!(ws.panes_in_front(), "the panes went behind the file");
            assert!(ws.editor_has_keys(window, cx), "the file did not take the keyboard");
        });
    }

    /// #996: WHEN the user opens a second file THEN it gets a tab of its own beside the first,
    /// and the first keeps its unsaved changes.
    #[gpui::test]
    fn a_second_file_gets_a_tab_and_the_first_keeps_its_changes(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        use_file(&view, WITH_EDITOR, cx);
        open(&view, "a.txt", cx);
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update(cx, |doc, cx| doc.type_text("mine ", cx));
        open(&view, "b.txt", cx);
        assert_eq!(tabs(&view, cx), [("a.txt".into(), true, false), ("b.txt".into(), false, true)]);
        assert!(cx.debug_bounds("editor-tab-1").is_some(), "the second tab is not drawn");
        cx.update(|_, cx| assert!(doc.read(cx).text(cx).starts_with("mine ")));
        // Its tab shows it again, as it was.
        let files = cx.update(|_, cx| view.read(cx).files.clone().unwrap());
        files.update(cx, |f, cx| f.select_tab("a.txt", cx));
        assert_eq!(tabs(&view, cx)[0], ("a.txt".into(), true, true));
    }

    /// #996: WHEN the user closes a tab with unsaved changes THEN they are asked first, as today.
    #[gpui::test]
    fn closing_a_tab_with_unsaved_changes_asks_first(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        use_file(&view, WITH_EDITOR, cx);
        open(&view, "a.txt", cx);
        open(&view, "b.txt", cx);
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update(cx, |doc, cx| doc.type_text("mine ", cx));
        let before = cx.update(|_, cx| view.read(cx).tabs.count());
        // The close-tab chord while the file has the keys closes the file, not the tab under it.
        cx.dispatch_action(crate::workspace::CloseTab);
        draw(cx);
        assert!(cx.debug_bounds("button:dialog-choice-0").is_some(), "nothing asked");
        assert_eq!(tabs(&view, cx).len(), 2, "closed without asking");
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), before, "the tab closed");
    }

    /// #996: the last file closed in the editor gives the keyboard back to the pane.
    #[gpui::test]
    fn closing_the_last_file_gives_the_keys_back(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        use_file(&view, WITH_EDITOR, cx);
        open(&view, "a.txt", cx);
        cx.dispatch_action(crate::workspace::CloseTab);
        draw(cx);
        assert!(tabs(&view, cx).is_empty(), "the file stayed open");
        cx.update(|window, cx| {
            let ws = view.read(cx);
            let pane = ws.panes[&1].view.read(cx).focus_handle();
            assert!(pane.is_focused(window), "the keyboard went nowhere");
        });
    }

    /// #996: leaving the editor's layout, the file comes over the panes only while it has the
    /// keyboard: a terminal the user types in stays in front.
    #[gpui::test]
    fn leaving_the_editor_pulls_no_file_over_a_terminal(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        use_file(&view, WITH_EDITOR, cx);
        open(&view, "a.txt", cx);
        let leave = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.show_layout(None, cx)));
            draw(cx);
        };
        // The user typed in the file: it stays drawn, over the panes now.
        leave(cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).side.front(), Some(DocKind::File)));
        // Back to the editor, then into the terminal: the file stays behind.
        use_file(&view, WITH_EDITOR, cx);
        // As a switch of layouts does it (`show_layout`).
        cx.update(|_, cx| view.update(cx, |ws, _| ws.file_to_editor()));
        cx.update(|_, cx| assert_eq!(view.read(cx).side.front(), None));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.activate(1, window, cx));
        });
        leave(cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).side.front(), None, "over the terminal"));
    }

    /// #996: WHEN the layout in use has no `editor` block THEN a file opens over the panes, as
    /// today.
    #[gpui::test]
    fn without_an_editor_block_a_file_opens_over_the_panes(cx: &mut TestAppContext) {
        let (dir, data) = (folder(), tempfile::tempdir().unwrap());
        let (view, cx) = window(cx, dir.path(), data.path());
        open(&view, "a.txt", cx);
        open(&view, "b.txt", cx);
        assert_eq!(tabs(&view, cx), [("b.txt".into(), false, true)], "a second tab");
        assert!(cx.debug_bounds("editor-block").is_none());
        assert!(cx.debug_bounds("doc-cover").is_some(), "the file is not over the panes");
        cx.update(|_, cx| assert_eq!(view.read(cx).side.front(), Some(DocKind::File)));
    }
}
