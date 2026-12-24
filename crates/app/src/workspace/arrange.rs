//! Arrange (#940): the layout in use rearranged by hand. "Arrange" in the layouts menu turns it
//! on: a bar under the header says what is arranged, and every block of the body and every item
//! of the header wears a head with its name and a grip. A head dragged shows where it would land
//! before it is let go, by the rules of `manifold_core::layout_edit` (an edge: beside that
//! block; the middle: the two share the place; the header: an item there; the bar's Remove: out
//! of the layout), and the drop writes the layout file as a divider's drag does
//! ([`Workspace::edit_layout`]). The middle of the panes makes the block a pane of the active
//! tab, which changes no file. Arranging the default goes on in a copy of it.
//!
//! While it is on, the body's areas take no click of their own (each lies under its cover) and
//! show whatever a toggle hides, so every block can be reached; the dividers rest until Done.

use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, DragMoveEvent, ElementId, Pixels, Point, SharedString, Size,
    Stateful, Window, actions, div, prelude::*, px,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::header_fit::SPACE_MIN;
use manifold_core::layout::{self, Dir, PaneId, Rect};
use manifold_core::layout_edit::{Landing, Piece, arrange, check, default_copy};
use manifold_core::pane_drop::{DropZone, drop_target_for};
use manifold_core::tree;
use manifold_core::window_layout::{Block, HeaderItem, Kind, Layout, Node, Place};
use manifold_ui::{Button, ButtonVariant, Pressed, Tip, cut_text, hsla, toast_refused};

use super::side_panel::SideTab;
use super::{CARD_RADIUS, GUTTER, Workspace};
use crate::window_chrome::{self, TITLE_BAR_HEIGHT};
use crate::{icons, layout_files};

actions!(workspace, [Arrange]);

/// The height of the bar under the header while Arrange is on.
pub(super) const BAR: f32 = 36.0;
/// The height of a head.
const HEAD: f32 = 22.0;

/// Arrange while it is on.
#[derive(Default)]
pub(super) struct Arranging {
    /// Where the head dragged now would land, and the target under the pointer that says so:
    /// what the preview shows and the drop does.
    hint: Option<(Over, Lands)>,
}

/// A target of a drop.
#[derive(Clone, Debug, PartialEq)]
enum Over {
    /// The body's node with this key.
    Node(String),
    /// The header's item at this place.
    Item(usize),
    /// Free room of the header, where a drop lands before this place.
    Room(usize),
    Remove,
}

/// What a drop does.
#[derive(Clone, Debug, PartialEq)]
enum Lands {
    /// It changes the layout file.
    File(Landing),
    /// The block becomes a pane of the active tab; the file stays. The panes' area's size.
    Pane(Size<Pixels>),
}

/// A head being dragged, and the chip that follows the pointer.
#[derive(Clone)]
pub(super) struct Arranged {
    piece: Piece,
    name: SharedString,
    /// Its block, if it is one: what a pane of it shows.
    place: Option<Place>,
    /// The layout it began on: over another (the file changed meanwhile) it lands nowhere.
    layout: Rc<Layout>,
}

impl Render for Arranged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::drag_label(self.name.clone(), cx)
    }
}

/// A head: a grip and the name of what it moves. `key` tells it from the other heads.
fn head(key: &str, drag: Arranged, t: &ChromeTheme) -> Stateful<Div> {
    let selector = format!("arrange-head-{key}");
    let name = cut_text(ElementId::Name(format!("arrange-name-{key}").into()), drag.name.clone());
    div()
        .id(ElementId::Name(selector.clone().into()))
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .gap(px(4.0))
        .h(px(HEAD))
        .min_w(px(24.0))
        .max_w(px(180.0))
        .pl(px(4.0))
        .pr(px(8.0))
        .rounded(manifold_ui::rpx(6.0))
        .bg(hsla(t.bg_active))
        .border_1()
        .border_color(hsla(t.border_active))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text))
        .cursor_grab()
        .child(icons::icon(icons::GRIP, 12.0).text_color(hsla(t.text_faint)))
        .child(name)
        .on_drag(drag, |drag, grab, _, cx| manifold_ui::drag_chip(drag.clone(), grab, cx))
}

/// The line where a drop in the header would put the piece: at its target's left, or right.
fn drop_mark(left: bool, t: &ChromeTheme) -> Div {
    let mark = div()
        .debug_selector(|| "arrange-mark".into())
        .absolute()
        .top(px(-3.0))
        .bottom(px(-3.0))
        .w(px(2.0))
        .bg(hsla(t.accent));
    if left { mark.left(px(-3.0)) } else { mark.right(px(-3.0)) }
}

/// The whole of an area as the place a drop on its middle shares: the edge preview's look.
fn whole_preview(t: &ChromeTheme) -> Div {
    preview_look(t).inset_0()
}

/// A drop's preview, placed by the caller.
fn preview_look(t: &ChromeTheme) -> Div {
    div()
        .absolute()
        .bg(hsla(t.accent.with_alpha(0.3)))
        .border(px(2.0))
        .border_color(hsla(t.accent))
        .rounded(manifold_ui::inner_rpx(CARD_RADIUS))
}

impl Workspace {
    /// "Arrange" in the layouts menu: on, or off again. Arranging the default first writes a
    /// copy of it, a layout file of the user's own, picks it and goes on there.
    pub(super) fn toggle_arrange(
        &mut self,
        _: &Arrange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.arrange.take().is_some() {
            return cx.notify();
        }
        if self.layout_id.is_none() {
            // The sidebar and the panel as they are, so the copy draws as the default did.
            let left = (self.sidebar.width, self.sidebar.setting());
            let right = self.side.as_set();
            match layout_files::create(cx, |name| default_copy(name, left, right)) {
                Ok(id) => self.use_layout(Some(id), window, cx),
                Err(why) => toast_refused(window, cx, format!("Layout not saved: {why}")),
            }
            if self.layout_id.is_none() {
                return;
            }
        } else if self
            .layout_id
            .as_deref()
            .is_some_and(|id| crate::shipped::is_shipped(crate::shipped::Kind::Layouts, id))
            && self.own_copy(window, cx).is_none()
        {
            // #1024: Manifold's own layout is arranged in a copy of the user's.
            return;
        }
        self.arrange = Some(Arranging::default());
        cx.notify();
    }

    /// Where a block dropped on the panes opens, in their area of `area`: the new pane's box in
    /// the split "Open as pane" makes of the active pane.
    fn pane_preview(&self, area: Size<Pixels>, t: &ChromeTheme) -> Option<Div> {
        // An id no pane has: only its box is looked at.
        let new = layout::leaf_id(PaneId::MAX);
        let active = layout::leaf_id(self.active);
        let tree = tree::split_leaf(self.tabs.active(), &active, Dir::Row, "preview", &new, None);
        let area = Rect { x: 0.0, y: 0.0, w: area.width.into(), h: area.height.into() };
        let rects = layout::rects(&tree, area);
        let (_, r) = rects.into_iter().find(|(id, _)| *id == PaneId::MAX)?;
        Some(preview_look(t).left(px(r.x)).top(px(r.y)).w(px(r.w)).h(px(r.h)))
    }

    pub(super) fn arranging(&self) -> bool {
        self.arrange.is_some()
    }

    /// Done, the way back, or another layout shows: Arrange is over.
    pub(super) fn end_arrange(&mut self, cx: &mut Context<Self>) {
        if self.arrange.take().is_some() {
            cx.notify();
        }
    }

    /// A drag that ended on no target leaves no preview behind.
    pub(super) fn forget_arrange_hint(&mut self) {
        if let Some(arranging) = self.arrange.as_mut() {
            arranging.hint = None;
        }
    }

    /// `to` as what a drop of `piece` does, if the layout takes it. A block this build does not
    /// draw in the body (a mod's; port forwards or smoke checks with their flag off) moves only
    /// in the header, or out.
    fn lands(&self, drag: &Arranged, to: Landing) -> Option<Lands> {
        if !self.began_here(drag) {
            return None;
        }
        let piece = &drag.piece;
        let block = match piece {
            Piece::Body(block) => Some(block),
            Piece::Header(i) => match self.layout.header.get(*i) {
                Some(HeaderItem::Block(place)) => Some(&place.block),
                _ => None,
            },
        };
        let offered = |b: &Block| {
            !matches!(b, Block::Forwards | Block::Smoke | Block::Mod(_))
                || SideTab::of_block(b).is_some()
        };
        let body = matches!(to, Landing::Beside(..) | Landing::Onto(_));
        if body && block.is_some_and(|b| !offered(b)) {
            return None;
        }
        check(&self.layout, piece, &to).is_ok().then_some(Lands::File(to))
    }

    /// The target `over` says where the dragged head would land on it now. `None`: the pointer
    /// is not on it, which takes its own hint back and leaves another target's alone.
    fn arrange_over(&mut self, over: Over, lands: Option<Lands>, cx: &mut Context<Self>) {
        let Some(arranging) = self.arrange.as_mut() else { return };
        let next = match lands {
            Some(lands) => Some((over, lands)),
            None if arranging.hint.as_ref().is_some_and(|(held, _)| *held != over) => return,
            None => None,
        };
        if next != arranging.hint {
            arranging.hint = next;
            cx.notify();
        }
    }

    /// Whether `drag` began on the layout that shows.
    fn began_here(&self, drag: &Arranged) -> bool {
        Rc::ptr_eq(&drag.layout, &self.layout) || *drag.layout == *self.layout
    }

    /// A head let go on a target: it lands where the preview showed. A drop the file cannot
    /// take (it changed on disk, the result nests too deep) says why and changes nothing.
    fn drop_arranged(&mut self, drag: &Arranged, window: &mut Window, cx: &mut Context<Self>) {
        if !self.began_here(drag) {
            self.forget_arrange_hint();
            return cx.notify();
        }
        let Some((_, lands)) = self.arrange.as_mut().and_then(|a| a.hint.take()) else { return };
        cx.notify();
        match lands {
            Lands::Pane(_) => {
                if let Some(place) = &drag.place {
                    self.open_block_pane(place, window, cx);
                }
            }
            Lands::File(to) => {
                let piece = &drag.piece;
                if !self.edit_layout(|id, text| arrange(id, text, piece, &to), window, cx) {
                    return;
                }
                // A node without an id is known by where the file has it, and that moved: what
                // this run kept of such nodes would now be another node's.
                if let Some(id) = &self.layout_id
                    && let Some(runs) = self.nodes.get_mut(id)
                {
                    runs.retain(|key, _| key.starts_with('#'));
                }
            }
        }
    }

    /// What a drop at `at` on the body's node `key`, drawn in `bounds`, does: an edge puts the
    /// head beside the node, the middle makes the two share its place. The middle of the panes
    /// (`panes`) makes a block a pane of the active tab.
    fn lands_on_node(
        &self,
        key: &str,
        panes: bool,
        bounds: Bounds<Pixels>,
        at: Point<Pixels>,
        drag: &Arranged,
    ) -> Option<Lands> {
        if !bounds.contains(&at) || !self.began_here(drag) {
            return None;
        }
        let rect = Rect {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            w: bounds.size.width.into(),
            h: bounds.size.height.into(),
        };
        match drop_target_for(rect, at.x.into(), at.y.into()) {
            DropZone::Edge(edge) => self.lands(drag, Landing::Beside(key.to_owned(), edge)),
            DropZone::Swap if panes => {
                let block = &drag.place.as_ref()?.block;
                let can = super::pane_blocks().contains(block)
                    && self.block_pane_of(block).is_none()
                    && !layout::panes(self.tabs.active()).is_empty();
                can.then_some(Lands::Pane(bounds.size))
            }
            DropZone::Swap => self.lands(drag, Landing::Onto(key.to_owned())),
        }
    }

    /// The bar under the header while Arrange is on: what is arranged, where a dragged head
    /// leaves the layout, and Done.
    pub(super) fn render_arrange_bar(
        &self,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let arranging = self.arrange.as_ref()?;
        let over = matches!(arranging.hint, Some((Over::Remove, _)));
        let colour = if over { t.danger } else { t.border_active };
        let remove = div()
            .debug_selector(|| "arrange-remove".into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.0))
            .px(px(12.0))
            .rounded(manifold_ui::rpx(6.0))
            .border_1()
            .border_color(hsla(colour))
            .when(over, |d| d.bg(hsla(t.danger.with_alpha(0.15))))
            .text_color(hsla(if over { t.danger } else { t.text_dim }))
            .child(Tip::new(
                "arrange-remove-tip",
                "Drop a block here to take it out of the layout",
                "Remove",
            ))
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Arranged>, _, cx| {
                let drag = e.drag(cx).clone();
                let on = e.bounds.contains(&e.event.position);
                let lands = on.then_some(Landing::Remove).and_then(|to| this.lands(&drag, to));
                this.arrange_over(Over::Remove, lands, cx);
            }))
            .on_drop(cx.listener(|this, drag: &Arranged, window, cx| {
                this.drop_arranged(drag, window, cx)
            }));
        let done = Button::new("arrange-done", "Done")
            .variant(ButtonVariant::Primary)
            .size(manifold_ui::Size::Compact)
            .on_press(cx.listener(|this, _: &Pressed, window, cx| {
                this.end_arrange(cx);
                // The button goes with the bar: the keys must not stay on it, or the title bar's
                // tools, which act through what has the keys, do nothing until a click (#992).
                // A page or a document over the panes stays in front, as an activation would
                // close or hide it: the keys go to the document, or to the window.
                if this.panes_in_front() {
                    this.activate(this.active, window, cx);
                } else {
                    // Under a page no document is drawn, even one still in front of the panes.
                    let doc = this.page.is_none().then(|| this.front_doc_focus(cx)).flatten();
                    let focus = doc.unwrap_or_else(|| this.focus.clone());
                    window.focus(&focus, cx);
                }
            }));
        let done = div().debug_selector(|| "arrange-done".into()).flex_none().child(done);
        let name = format!("Arranging \"{}\"", self.layout.name);
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(BAR))
            .px(px(GUTTER + 4.0))
            .pb(px(GUTTER))
            .text_size(px(tokens::UI_FONT_SM))
            .child(cut_text("arrange-name", name).flex_1().text_color(hsla(t.text)))
            .child(remove)
            .child(done);
        Some(bar)
    }

    /// The header while Arrange is on: each of its items as a head, in the layout's order. The
    /// room after a `space` (at the end in a header without one) still moves the window.
    pub(super) fn render_arrange_header(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let (left, right) = window_chrome::insets(10.0);
        let layout = self.layout.clone();
        let mut items: Vec<AnyElement> = Vec::new();
        let mut room = false;
        for (i, item) in layout.header.iter().enumerate() {
            let place = match item {
                HeaderItem::Block(place) => Some(place.clone()),
                _ => None,
            };
            let (name, layout) = (item.name().into(), layout.clone());
            let drag = Arranged { piece: Piece::Header(i), name, place, layout };
            let item_head = head(&format!("item-{i}"), drag, t)
                // The strip under it moves the window: the press is the head's.
                .occlude()
                .relative()
                .children(self.header_mark(&Over::Item(i), t))
                .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Arranged>, _, cx| {
                    let drag = e.drag(cx).clone();
                    let at = e.event.position;
                    // Its left half: before it; its right half: after it.
                    let after = usize::from(at.x > e.bounds.center().x);
                    let to = e.bounds.contains(&at).then_some(Landing::Header(i + after));
                    let lands = to.and_then(|to| this.lands(&drag, to));
                    this.arrange_over(Over::Item(i), lands, cx);
                }))
                .on_drop(cx.listener(|this, drag: &Arranged, window, cx| {
                    this.drop_arranged(drag, window, cx)
                }));
            items.push(item_head.into_any_element());
            if *item == HeaderItem::Space {
                items.push(self.arrange_room(i + 1, !room, t, cx));
                room = true;
            }
        }
        if !room {
            items.push(self.arrange_room(layout.header.len(), true, t, cx));
        }
        div()
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(px(4.0))
            .h(px(TITLE_BAR_HEIGHT))
            .pl(px(left))
            .pr(px(right))
            .bg(hsla(t.ground))
            .children(items)
    }

    /// Free room of the header in Arrange: it moves the window, and a drop on it lands before
    /// the item `at`. `cat`: it is the first, where the cat walks.
    fn arrange_room(
        &self,
        at: usize,
        cat: bool,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_w(px(SPACE_MIN))
            .h_full()
            .relative()
            .when(cat, |d| d.child(super::onboarding::probe(self.cat_room())))
            .children(self.header_mark(&Over::Room(at), t))
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Arranged>, _, cx| {
                let drag = e.drag(cx).clone();
                let on = e.bounds.contains(&e.event.position);
                let lands = on.then_some(Landing::Header(at)).and_then(|to| this.lands(&drag, to));
                this.arrange_over(Over::Room(at), lands, cx);
            }))
            .on_drop(
                cx.listener(|this, drag: &Arranged, window, cx| {
                    this.drop_arranged(drag, window, cx)
                }),
            )
            .into_any_element()
    }

    /// The mark on the header's target `over` while a drop on it would land beside it.
    fn header_mark(&self, over: &Over, t: &ChromeTheme) -> Option<Div> {
        let (held, lands) = self.arrange.as_ref()?.hint.as_ref()?;
        let Lands::File(Landing::Header(at)) = lands else { return None };
        if held != over {
            return None;
        }
        let left = match over {
            Over::Item(i) => at == i,
            // The room after a `space` is that item's stretch: the piece lands at its far end.
            _ => {
                at.checked_sub(1).and_then(|i| self.layout.header.get(i))
                    != Some(&HeaderItem::Space)
            }
        };
        Some(drop_mark(left, t))
    }

    /// What lies over the body's area of `node` while Arrange is on: its blocks' heads, the
    /// preview of a drop on it, and the drop. It takes every press, so nothing under it acts.
    pub(super) fn arrange_cover(
        &self,
        node: &Node,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let arranging = self.arrange.as_ref()?;
        let places: Vec<&Place> = match &node.kind {
            Kind::Block(place) => vec![place],
            Kind::Tabs(places) | Kind::Stack(places) => places.iter().collect(),
            Kind::Row(_) | Kind::Column(_) => return None,
        };
        let heads: Vec<Stateful<Div>> = places
            .into_iter()
            .map(|place| {
                let piece = Piece::Body(place.block.clone());
                let name = place.block.name().into();
                let layout = self.layout.clone();
                let drag = Arranged { piece, name, place: Some(place.clone()), layout };
                head(&format!("block-{}", place.block.id()), drag, t)
            })
            .collect();
        let preview = match &arranging.hint {
            Some((Over::Node(key), lands)) if *key == node.key => Some(match lands {
                Lands::File(Landing::Beside(_, edge)) => super::card::edge_preview(*edge, t),
                Lands::Pane(area) => {
                    self.pane_preview(*area, t).unwrap_or_else(|| whole_preview(t))
                }
                _ => whole_preview(t),
            }),
            _ => None,
        };
        let preview = preview.map(|p| p.debug_selector(|| "arrange-preview".into()));
        let panes = matches!(&node.kind, Kind::Block(place) if place.block == Block::Panes);
        let key = node.key.clone();
        let heads = div()
            .absolute()
            .top(px(6.0))
            .left(px(6.0))
            .right(px(6.0))
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .children(heads);
        let cover = div()
            .absolute()
            .inset_0()
            .occlude()
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            .border_1()
            .border_color(hsla(t.border_active))
            .bg(hsla(t.ground.with_alpha(0.35)))
            .children(preview)
            .child(heads)
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Arranged>, _, cx| {
                let drag = e.drag(cx).clone();
                let lands = this.lands_on_node(&key, panes, e.bounds, e.event.position, &drag);
                this.arrange_over(Over::Node(key.clone()), lands, cx);
            }))
            .on_drop(cx.listener(|this, drag: &Arranged, window, cx| {
                this.drop_arranged(drag, window, cx)
            }));
        Some(cover)
    }
}
