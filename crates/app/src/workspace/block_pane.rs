//! A block's pane (#940): a leaf with `block` shows that block instead of a terminal, and never
//! gets a shell. The main window draws a block in one visible place at a time: the pane "Show
//! here" picked, else the first pane of the tab drawn that shows it. Its place in the layout takes
//! no room meanwhile ([`manifold_core::window_layout::Layout::without`]); a second visible pane of
//! the same block says where it shows. A pane in a tab at the back draws nothing.

use std::collections::HashMap;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use manifold_core::chrome::ChromeTheme;
use manifold_core::layout::{self, Dir, PaneId};
use manifold_core::shell::PaneLaunch;
use manifold_core::window_layout::{Block, Form, Place, is_block_leaf, pane_block};
use manifold_ui::{
    Button, ButtonVariant, MenuItem, Pressed, chrome, cut_text, hsla, toast_refused,
};
use schemars::JsonSchema;
use serde::Deserialize;

use super::Workspace;
use super::side_panel::SideTab;
use crate::icons;

/// The picker's "Open <block> as a pane" (`--actions workspace::OpenBlockPane={"block":"office"}`):
/// the block in a new pane beside the active one.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, gpui::Action)]
#[action(namespace = workspace)]
pub struct OpenBlockPane {
    pub block: String,
}

/// Where the blocks that panes show draw now.
#[derive(Default)]
pub(super) struct BlockPanes {
    /// The pane each block draws in this frame.
    drawing: HashMap<Block, PaneId>,
    /// The pane "Show here" picked for a block, while that pane shows it.
    here: HashMap<Block, PaneId>,
    /// Where the Workspaces pane's list is scrolled to: not the sidebar's.
    scroll: gpui::ScrollHandle,
}

impl Workspace {
    /// Whether `pane` shows a block, one this version knows or not.
    pub(super) fn is_block(&self, pane: PaneId) -> bool {
        self.tabs.leaf(pane).is_some_and(is_block_leaf)
    }

    /// The block `pane` shows; `None` for a terminal and a block this version cannot show.
    pub(super) fn block_of(&self, pane: PaneId) -> Option<Place> {
        self.tabs.leaf(pane).and_then(pane_block)
    }

    /// Before the cards are drawn: which of the panes `drawn` now draws each block. What the side
    /// tabs drew last frame is forgotten here, before a block pane or the body draws one.
    pub(super) fn prepare_block_panes(&mut self, drawn: &[PaneId]) {
        self.side.drawn.clear();
        let mut drawing = HashMap::new();
        // A block this build cannot draw in a pane (a mod, a flag that is off) keeps its place.
        let known = pane_blocks();
        for &id in drawn {
            if let Some(place) = self.block_of(id).filter(|p| known.contains(&p.block)) {
                drawing.entry(place.block).or_insert(id);
            }
        }
        let here = std::mem::take(&mut self.block_panes.here);
        for (block, pane) in here {
            if self.block_of(pane).is_none_or(|p| p.block != block) {
                continue;
            }
            if drawn.contains(&pane) {
                drawing.insert(block.clone(), pane);
            }
            self.block_panes.here.insert(block, pane);
        }
        self.block_panes.drawing = drawing;
    }

    /// The pane the side tabs speak of: the active one, or while a block pane is active the
    /// tab's last active pane that is none (a Files pane shows its terminal's folder).
    pub(super) fn context_pane(&self) -> PaneId {
        if !self.is_block(self.active) {
            return self.active;
        }
        let panes = layout::panes(self.tabs.active()).into_iter().rev();
        let panes = panes.filter(|&id| !self.is_block(id));
        panes.max_by_key(|&id| self.activated.when(id)).unwrap_or(self.active)
    }

    /// The pane that draws `block` now, if one does.
    pub(super) fn block_pane_of(&self, block: &Block) -> Option<PaneId> {
        self.block_panes.drawing.get(block).copied()
    }

    /// Whether a pane of any tab shows `block`.
    pub(super) fn pane_shows(&self, block: &Block) -> bool {
        let mut panes = self.tabs.iter().flat_map(layout::panes);
        panes.any(|p| self.block_of(p).is_some_and(|b| b.block == *block))
    }

    /// The blocks panes draw now: the layout's body leaves them out.
    pub(super) fn blocks_in_panes(&self) -> Vec<Block> {
        self.block_panes.drawing.keys().cloned().collect()
    }

    /// A block pane's card: the block's glyph and name, the block under them.
    pub(super) fn render_block_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let place = self.block_of(id);
        let (glyph, title) = match &place {
            Some(place) => (block_glyph(&place.block), place.block.name()),
            None => (icons::LAYOUT, "Block".to_owned()),
        };
        let body = self.render_block_body(id, place, &t, cx);
        let body = div().flex_1().min_h(px(0.0)).relative().bg(hsla(t.bg)).child(body);
        self.render_plain_card(id, glyph, title.into(), body, cx)
    }

    /// What a block pane shows: the block, or a line where it draws in another pane.
    fn render_block_body(
        &mut self,
        id: PaneId,
        place: Option<Place>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(place) = place else {
            return note(id, "Not in this version".to_owned(), None, t);
        };
        if let Some(there) = self.block_pane_of(&place.block).filter(|p| *p != id) {
            let text =
                format!("{} shows in pane \"{}\"", place.block.name(), self.pane_label(there));
            let block = place.block.clone();
            let here = Button::new(("block-show-here", id), "Show here")
                .variant(ButtonVariant::Text)
                .on_press(cx.listener(move |ws, _: &Pressed, _, cx| {
                    ws.block_panes.here.insert(block.clone(), id);
                    cx.notify();
                }));
            let here = div().debug_selector(move || format!("block-show-here-{id}")).child(here);
            return note(id, text, Some(here.into_any_element()), t);
        }
        let body = match &place.block {
            Block::Workspaces => {
                let workspaces = [Place::of(Block::Workspaces)];
                let scroll = Some(("block-workspaces".into(), &self.block_panes.scroll));
                Some(self.render_stack(scroll, &workspaces, cx).size_full().into_any_element())
            }
            // Its own form, whatever the layout gives Activity.
            Block::Activity => {
                self.side.drawn.insert(SideTab::Activity);
                Some(match place.form {
                    Some(Form::Board) => self.render_activity_board(t, cx),
                    None => self.render_activity_panel(t, cx),
                })
            }
            block => SideTab::of_block(block).and_then(|tab| {
                self.side.drawn.insert(tab);
                self.side_body(tab, t, cx)
            }),
        };
        let shown = format!("block-pane-{id}");
        let body = body.unwrap_or_else(|| note(id, "Not in this version".to_owned(), None, t));
        div().debug_selector(move || shown).size_full().child(body).into_any_element()
    }

    pub(super) fn open_block_pane_action(
        &mut self,
        action: &OpenBlockPane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match Block::from_id(&action.block).filter(|b| pane_blocks().contains(b)) {
            Some(block) => self.open_block_pane(&Place::of(block), window, cx),
            None => log::error!("workspace::OpenBlockPane: no pane shows {:?}", action.block),
        }
    }

    /// "Open as pane": `place`'s block in a new pane beside the active one, which no shell ever
    /// runs in. Nothing on Home, where no tab has panes.
    pub(super) fn open_block_pane(
        &mut self,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !place.block.can_be_pane() || layout::panes(self.tabs.active()).is_empty() {
            return;
        }
        self.restore();
        let id = self.tabs.next_pane_id();
        if !self.tabs.split(self.active, Dir::Row, id, &PaneLaunch::default()) {
            return manifold_ui::toast_refused(window, cx, super::NO_ROOM);
        }
        self.tabs.set_block(id, place);
        self.activate(id, window, cx);
    }

    /// A block's pane torn off (#940): the Office and SFTP
    /// go into windows of their own and the pane closes; every other block stays here and says
    /// why. An SFTP pane with a file not saved or a transfer running stays too: its window, a new
    /// browser, would have neither.
    pub(super) fn tear_off_block(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.block_of(pane).map(|place| place.block) else {
            return toast_refused(window, cx, "Not in this version");
        };
        if let Some(why) = stays(&block) {
            return toast_refused(window, cx, why);
        }
        let refused = self.sftp_view.as_ref().filter(|_| block == Block::Sftp).and_then(|v| {
            let v = v.read(cx);
            if v.unsaved(cx).is_some() {
                Some("Save the open file first")
            } else {
                (!v.can_go(cx)).then_some("A transfer is still running")
            }
        });
        if let Some(why) = refused {
            return toast_refused(window, cx, why);
        }
        self.close_pane(pane, window, cx);
        match block {
            Block::Office => self.open_office_window(window, cx),
            _ => self.open_sftp_window(None, window, cx),
        }
    }

    /// The pane menu's "Open as pane" rows: every block this build can show in a pane, beside
    /// the menu's pane `pane`.
    pub(super) fn block_pane_items(&self, pane: PaneId, cx: &Context<Self>) -> Vec<MenuItem> {
        let this = cx.weak_entity();
        pane_blocks()
            .into_iter()
            .map(|block| {
                let this = this.clone();
                let place = Place::of(block.clone());
                MenuItem::item(block.name(), move |window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        if layout::contains(ws.tabs.active(), pane) {
                            ws.activate(pane, window, cx);
                            ws.open_block_pane(&place, window, cx);
                        }
                    });
                })
            })
            .collect()
    }
}

/// Why `block`'s pane stays in the main window when torn off (#940); `None` for the Office and
/// SFTP, which have windows of their own. The others act on this window's panes and tabs.
pub(super) fn stays(block: &Block) -> Option<&'static str> {
    match block {
        Block::Office | Block::Sftp => None,
        Block::Memory | Block::Files => Some("Stays here: its editor is in this window"),
        _ => Some("Stays here: it controls this window"),
    }
}

/// The blocks a pane can show in this build, in the layout files' order.
pub(crate) fn pane_blocks() -> Vec<Block> {
    let ids = [
        "memory",
        "files",
        "workspaces",
        "activity",
        "office",
        "sftp",
        "forwards",
        "smoke",
        "prompts",
    ];
    ids.into_iter()
        .filter_map(Block::from_id)
        .filter(|b| *b == Block::Workspaces || SideTab::of_block(b).is_some())
        .collect()
}

/// A block's glyph, as its header button has it.
pub(super) fn block_glyph(block: &Block) -> &'static [u8] {
    match block {
        Block::Memory => icons::NOTE,
        Block::Files => icons::FILE,
        Block::Prompts => icons::PROMPT,
        Block::Workspaces => icons::FOLDER,
        Block::Activity => icons::ACTIVITY,
        Block::Office => icons::OFFICE,
        Block::Sftp => icons::TRANSFER,
        Block::Forwards => icons::NAV_FORWARDS,
        Block::Smoke => icons::CHECKLIST,
        _ => icons::LAYOUT,
    }
}

/// One line in the middle of a block pane, with a button under it.
fn note(id: PaneId, text: String, button: Option<AnyElement>, t: &ChromeTheme) -> AnyElement {
    let line = div().max_w_full().px(px(12.0)).child(cut_text(("block-note", id), text));
    div()
        .debug_selector(move || format!("block-note-{id}"))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .text_color(hsla(t.text_dim))
        .child(line)
        .children(button)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use manifold_core::layout::PaneId;
    use manifold_core::window_layout::{Block, Place};

    use super::super::Workspace;
    use super::super::areas::tests::{draw, use_file, window};
    use super::{OpenBlockPane, pane_blocks, stays};
    use manifold_ui::MenuItem;

    fn drawn(selector: String, cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds(Box::leak(selector.into_boxed_str())).is_some()
    }

    /// The prompts as a pane beside the active one, by the menu's way; the new pane.
    fn open(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> PaneId {
        let place = Place::of(Block::Prompts);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        cx.update(|_, cx| view.read(cx).active)
    }

    /// #940: WHEN the user opens a block as a pane THEN it shows in the tab like a
    /// pane, and its place in the layout takes no room while that pane shows.
    #[gpui::test]
    fn a_block_opened_as_a_pane_shows_there_and_its_place_takes_no_room(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",{"id":"tools","block":"prompts","size":300}]}}"#;
        use_file(&view, text, cx);
        assert!(drawn("area-tools".into(), cx), "its place shows first");
        // The picker's way: the action, from the workspace's keys.
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.dispatch_action(OpenBlockPane { block: "prompts".into() });
        draw(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert_eq!(ws.block_of(pane), Some(Place::of(Block::Prompts)));
            assert!(ws.no_shell(pane) && !ws.panes.contains_key(&pane), "it has a terminal");
            let saved = ws.session_state().0.to_string();
            assert!(saved.contains(r#""block":"prompts""#), "not saved with the session");
        });
        assert!(drawn(format!("block-pane-{pane}"), cx), "the pane shows the block");
        assert!(!drawn("area-tools".into(), cx), "its place takes room");
        // Closed, the block is back in its place.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        draw(cx);
        assert!(drawn("area-tools".into(), cx), "its place is not back");
    }

    /// #940: a second visible pane of a block says where it shows, and Show here moves it there.
    #[gpui::test]
    fn a_second_pane_of_a_block_says_where_it_shows(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let first = open(&view, cx);
        let second = open(&view, cx);
        assert!(drawn(format!("block-pane-{first}"), cx));
        assert!(drawn(format!("block-note-{second}"), cx), "the second says nothing");
        assert!(!drawn(format!("block-pane-{second}"), cx), "two of it on screen");
        let here = cx.debug_bounds(Box::leak(format!("block-show-here-{second}").into_boxed_str()));
        let here = here.expect("Show here is drawn").center();
        cx.simulate_click(here, Modifiers::none());
        draw(cx);
        assert!(drawn(format!("block-pane-{second}"), cx), "Show here did not move it");
        assert!(drawn(format!("block-note-{first}"), cx));
    }

    /// #940: the Office opened as a pane draws its view there with no layout file, and the view
    /// goes with the pane.
    #[gpui::test]
    fn the_office_as_a_pane_has_its_view(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let place = Place::of(Block::Office);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        assert!(cx.debug_bounds("office-view").is_some(), "the office is not in its pane");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.close_pane(pane, window, cx)));
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).office_view.is_none()), "the view stays");
    }

    /// #940: a click inside the Office's pane leaves the keys with the Office (its + - 0).
    #[gpui::test]
    fn a_click_in_the_office_pane_leaves_it_the_keys(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let place = Place::of(Block::Office);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(1, window, cx)));
        draw(cx);
        let office = cx.debug_bounds("office-view").expect("the office is in its pane");
        // Its floor's corner, away from the desks.
        let corner =
            office.origin + gpui::point(gpui::px(12.0), office.size.height - gpui::px(12.0));
        cx.simulate_click(corner, Modifiers::none());
        draw(cx);
        let keys = cx.update(|window, cx| {
            let office = view.read(cx).office_view.clone().expect("the office's view");
            office.read(cx).focus.is_focused(window)
        });
        assert!(keys, "the click gave the keys to the window, not the Office");
    }

    /// #940: a block pane in a tab at the back gives its place back to the layout, and the
    /// Office's view stays for it.
    #[gpui::test]
    fn a_block_pane_at_the_back_gives_its_place_back(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let text = r#"{"body":{"row":["panes",{"id":"tools","block":"office","size":300}]}}"#;
        use_file(&view, text, cx);
        let place = Place::of(Block::Office);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        assert!(!drawn("area-tools".into(), cx), "its place takes room");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(2, window, cx)));
        draw(cx);
        assert!(drawn("area-tools".into(), cx), "its place is not back");
        assert!(cx.debug_bounds("office-view").is_some(), "the office is not in its place");
        assert!(cx.update(|_, cx| view.read(cx).office_view.is_some()));
    }

    fn last_toast(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|window, cx| {
            let host = manifold_ui::OverlayHost::for_window(window, cx)?;
            host.read(cx).last_toast().map(|text| text.to_string())
        })
    }

    /// The pane menu's "Open in new window" row of `pane`: whether it is off, and its tip.
    fn window_row(
        view: &Entity<Workspace>,
        pane: PaneId,
        cx: &mut VisualTestContext,
    ) -> Option<(bool, Option<String>)> {
        let at = gpui::point(gpui::px(0.0), gpui::px(0.0));
        let items = cx.update(|_, cx| view.update(cx, |ws, cx| ws.header_menu_items(pane, at, cx)));
        items.into_iter().find_map(|item| match item {
            MenuItem::Item { label, disabled, tip, .. }
                if label.as_ref() == "Open in new window" =>
            {
                Some((disabled, tip.map(|tip| tip.to_string())))
            }
            _ => None,
        })
    }

    fn tear_off(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) {
        let at = gpui::point(gpui::px(10.0), gpui::px(10.0));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.tear_off(pane, at, window, cx)));
        draw(cx);
    }

    /// #940: WHEN the user tears off the Office's or SFTP's
    /// pane THEN it goes into a window of its own, and the pane closes.
    #[gpui::test]
    fn the_office_and_sftp_panes_tear_off_into_their_own_windows(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        for (block, n) in [(Block::Office, 1), (Block::Sftp, 2)] {
            let place = Place::of(block.clone());
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx))
            });
            draw(cx);
            let pane = cx.update(|_, cx| view.read(cx).active);
            assert_eq!(window_row(&view, pane, cx), Some((false, None)), "{block:?}");
            tear_off(&view, pane, cx);
            assert_eq!(cx.update(|_, cx| cx.windows().len()), windows + n, "{block:?}: no window");
            assert!(cx.update(|_, cx| view.read(cx).block_of(pane).is_none()), "the pane stays");
        }
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.open.office.is_some() && ws.sftp_window().is_some());
        });
    }

    /// #940: every other block's pane stays in the main
    /// window when torn off, and one short line says why.
    #[gpui::test]
    fn every_other_block_pane_stays_and_says_why(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        let staying = pane_blocks().into_iter().filter_map(|b| stays(&b).map(|why| (b, why)));
        let staying: Vec<_> = staying.collect();
        assert!(staying.iter().any(|(b, _)| *b == Block::Memory), "no block stays");
        assert!(staying.iter().any(|(b, _)| *b == Block::Prompts), "no list block stays");
        for (block, why) in staying {
            let place = Place::of(block.clone());
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx))
            });
            draw(cx);
            let pane = cx.update(|_, cx| view.read(cx).active);
            // The menu's row, the only way in a release build: off, its tip the line.
            assert_eq!(window_row(&view, pane, cx), Some((true, Some(why.into()))), "{block:?}");
            tear_off(&view, pane, cx);
            assert_eq!(last_toast(cx).as_deref(), Some(why), "{block:?}");
            assert_eq!(cx.update(|_, cx| view.read(cx).block_of(pane)), Some(place));
        }
        assert_eq!(cx.update(|_, cx| cx.windows().len()), windows, "a window opened");
    }

    /// #940: an SFTP pane whose editor has unsaved changes stays, and says so: the new window
    /// would not have that file.
    #[gpui::test]
    fn an_sftp_pane_with_an_unsaved_file_stays(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let windows = cx.update(|_, cx| cx.windows().len());
        let place = Place::of(Block::Sftp);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        let sftp = cx.update(|_, cx| view.read(cx).sftp_view()).expect("the pane's browser");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        sftp.update_in(cx, |w, window, cx| w.edit_for_test(path, window, cx));
        cx.run_until_parked();
        sftp.update(cx, |w, cx| w.type_for_test("x", cx));
        tear_off(&view, pane, cx);
        assert_eq!(last_toast(cx).as_deref(), Some("Save the open file first"));
        assert_eq!(cx.update(|_, cx| view.read(cx).block_of(pane)), Some(place));
        assert_eq!(cx.update(|_, cx| cx.windows().len()), windows, "a window opened");
    }

    /// #940: a document opened from a Memory or Files pane shows
    /// over the other panes only, beside that pane, and a click in its list leaves it in front.
    #[gpui::test]
    fn a_document_shows_beside_the_pane_of_its_list(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(800.0)));
        let place = Place::of(Block::Memory);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.dispatch_action(crate::workspace::side_panel::OpenTestDoc);
        draw(cx);
        draw(cx);
        let selector = Box::leak(format!("block-pane-{pane}").into_boxed_str());
        let list = cx.debug_bounds(selector).expect("the list is drawn");
        let doc = cx.debug_bounds("doc-cover").expect("the document is drawn");
        assert!(!doc.intersects(&list), "the document covers its list: {doc:?} over {list:?}");
        assert!(doc.size.width > gpui::px(0.0), "the document has no room");
        cx.simulate_click(list.center(), Modifiers::none());
        draw(cx);
        let front = cx.update(|_, cx| view.read(cx).side.front().is_some());
        assert!(front, "a click in the list sent the document back");
        assert!(cx.debug_bounds("doc-cover").is_some(), "the document is gone");
        // Any other way to the pane (the tab's row) brings the panes back, as for every pane.
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(pane, window, cx)));
        draw(cx);
        let front = cx.update(|_, cx| view.read(cx).side.front().is_some());
        assert!(!front, "selecting the tab left the document over its terminal");
    }

    /// #940: a pane of a block this build cannot draw (a mod's, from a newer build or written by
    /// hand) says so and leaves the block's place in the layout.
    #[gpui::test]
    fn a_pane_of_a_block_this_build_cannot_draw_keeps_its_place(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let place = Place::of(Block::Mod("clock".into()));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_block_pane(&place, window, cx)));
        draw(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        assert!(drawn(format!("block-note-{pane}"), cx), "it does not say it cannot draw it");
        let taken = cx.update(|_, cx| view.read(cx).blocks_in_panes());
        assert!(taken.is_empty(), "its place takes no room: {taken:?}");
    }

    /// #940: a header button of a block a pane shows makes that pane the active one; nothing
    /// drops down.
    #[gpui::test]
    fn the_header_button_of_a_block_a_pane_shows_goes_to_that_pane(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        let pane = open(&view, cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.activate(1, window, cx);
                ws.press_block(&Place::of(Block::Prompts), window, cx);
            })
        });
        draw(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).active), pane);
        assert!(!drawn("dropdown-prompts".into(), cx), "it dropped down too");
    }
}
