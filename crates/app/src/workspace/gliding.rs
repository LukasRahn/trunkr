//! The panes and the two side columns glide to where they belong (`trunkr_core::glide`): a pane
//! that opens, closes, is maximized or changes places, panes made even, the sidebar and the right
//! panel. While they do, the panes are drawn each at its own place; at rest the window's body is
//! laid out as ever (`areas`, [`Workspace::render_node`]).
//!
//! What a pane shows is told where the glide ends, so a program hears of its new size once and a web
//! page is moved once (`pane`, `browser_pane`).

use std::time::Instant;

use gpui::{AnyElement, Context, Div, StyleRefinement, Window, div, prelude::*, px};
use trunkr_core::chrome::ChromeTheme;
use trunkr_core::glide::{self, Column, Edges, Frame, GLIDE_MS, Glide, Slide};
use trunkr_core::layout::{self, PaneId, Rect};
use trunkr_core::sidebar::fit_side_columns;
use trunkr_ui::{hsla, motion};

use super::parts::Part;
use super::{CARD_RADIUS, GUTTER, Workspace};

/// Narrower or lower than this a card is not drawn.
const THIN: f32 = 2.0;

/// What of the window's body is on its way.
pub(super) struct Gliding {
    #[cfg_attr(test, allow(dead_code))]
    since: Instant,
    /// Seconds a test sets. Without one nothing glides in a test: the others look at what stands.
    #[cfg(test)]
    pub(super) clock: Option<f64>,
    left: Slide,
    right: Slide,
    panes: Glide,
    /// Something was on its way in the last frame.
    moves: bool,
    /// Its panes know that they are ([`Workspace::tell_ways`]).
    told: bool,
    /// The next frame is asked for.
    asked: bool,
    /// The workspace is notified for that frame alone: a part that stands is not drawn again.
    pub(super) step: bool,
}

impl Default for Gliding {
    fn default() -> Self {
        Gliding {
            since: Instant::now(),
            #[cfg(test)]
            clock: None,
            left: Slide::default(),
            right: Slide::default(),
            panes: Glide::default(),
            moves: false,
            told: false,
            asked: false,
            step: false,
        }
    }
}

impl Gliding {
    /// The time in seconds, and whether nothing glides at all.
    #[cfg(not(test))]
    fn now(&self) -> (f64, bool) {
        (self.since.elapsed().as_secs_f64(), false)
    }

    #[cfg(test)]
    fn now(&self) -> (f64, bool) {
        (self.clock.unwrap_or_default(), self.clock.is_none())
    }
}

/// How the window's body stands in a frame.
#[derive(Default)]
pub(super) struct Stand {
    /// The sidebar and the panel beside the panes.
    pub(super) left: Column,
    pub(super) right: Column,
    /// What they leave the panes, and where the panes begin.
    pub(super) middle: f32,
    /// The panes one by one, while something of the body is on its way.
    pub(super) panes: Option<(Rect, Frame)>,
}

impl Workspace {
    /// Where the columns and the panes are in this frame. Before the panes are made ready for it.
    pub(super) fn body_stands(&mut self, window: &Window, cx: &mut Context<Self>) -> Stand {
        let (now, still) = self.gliding.now();
        let pull = glide::pull(motion::ms(cx, GLIDE_MS)).filter(|_| !still);
        let wide = Self::row_width(window);
        let (page, whole) = (self.page.is_some(), self.on_first_steps() || self.on_overview());
        let sidebar = self.sidebar.visible.then_some(self.sidebar.width());
        if page {
            self.side.under_page();
        } else {
            let (across, keys) = (self.panes_across(), self.side.has_keys(window, cx));
            let over = self.side.over_at();
            self.side.lay_out(wide, sidebar, across, keys);
            if self.side.over_at() != over {
                // The agents' questions have their places already: the next frame gives them those
                // beside it.
                let workspace = cx.entity_id();
                window.on_next_frame(move |_, cx| cx.notify(workspace));
            }
        }
        let panel = self.side.beside();
        let (left, right) = fit_side_columns(wide, sidebar, panel, GUTTER);
        let (left, right) = (sidebar.map(|_| left + GUTTER), panel.map(|_| right + GUTTER));
        // Nothing slides in beside what was not there before: the panes, after a page.
        if whole {
            self.gliding.left = Slide::default();
        }
        if page || self.side.shown_width().is_some() && panel.is_none() {
            self.gliding.right = Slide::default();
        }
        let mut stand = Stand {
            left: self.gliding.left.frame(left.filter(|_| !whole), now, pull),
            right: self.gliding.right.frame(right, now, pull),
            ..Stand::default()
        };
        stand.middle = wide - stand.left.room - stand.right.room;
        let columns = stand.left.moves || stand.right.moves;
        let (at, key) = (self.panes_area(), self.tabs.tab_key(self.tabs.active_index()));
        let Some(key) = key.filter(|_| !page && !self.on_empty_place() && !at.is_empty()) else {
            self.gliding.panes.forget();
            return self.glides_on(stand, columns, window, cx);
        };
        let top = f32::from(at.origin.y);
        let h = (self.window_size.1 - GUTTER - top).max(0.0);
        let area =
            |left: f32, right: f32| Rect { x: GUTTER + left, y: top, w: wide - left - right, h };
        let (tree, alone) = (self.tabs.active(), self.maximized_in_tab());
        let held = self.drags.divider.is_some();
        let moves = self.gliding.panes.begin(key.number(), (tree, alone), held, now, pull);
        let here = area(stand.left.room, stand.right.room);
        let frame = self.gliding.panes.place(&glide::places(tree, here, GUTTER, alone), GUTTER);
        if moves || columns {
            let end = area(left.unwrap_or_default(), right.unwrap_or_default());
            let end = glide::places(tree, end, GUTTER, alone);
            let ways = frame.panes.iter().zip(&end).map(|(now, end)| (now.pane, now.at.to(end.at)));
            self.tell_ways(&ways.collect::<Vec<_>>(), cx);
            stand.panes = Some((here, frame));
        }
        self.glides_on(stand, moves || columns, window, cx)
    }

    /// The panes of `ways`, each with how far its edges still have to go.
    fn tell_ways(&mut self, ways: &[(PaneId, [f32; 4])], cx: &mut Context<Self>) {
        self.gliding.told = true;
        for (pane, way) in ways {
            if let Some(pane) = self.panes.get(pane) {
                pane.view.read(cx).set_way(Some(*way));
            } else if let Some(page) = self.browser_view_of(*pane) {
                page.read(cx).set_way(Some(*way));
            }
        }
    }

    /// Asks for the next frame while something `moves`, and for the one after it.
    fn glides_on(
        &mut self,
        stand: Stand,
        moves: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stand {
        self.gliding.moves = moves;
        if !moves && self.gliding.told {
            // This frame has them where they belong; the one after it tells their programs.
            self.panes.values().for_each(|pane| pane.view.read(cx).arrive());
            self.browser_views().for_each(|page| page.read(cx).arrive());
        }
        if (moves || self.gliding.told) && !std::mem::replace(&mut self.gliding.asked, true) {
            let this = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |this, cx| this.glide_step(cx));
            });
        }
        stand
    }

    /// The next frame of a glide. After its last one the panes are where they belong: they take
    /// their sizes now.
    pub(super) fn glide_step(&mut self, cx: &mut Context<Self>) {
        self.gliding.asked = false;
        self.gliding.step = self.gliding.moves;
        if !self.gliding.moves && std::mem::take(&mut self.gliding.told) {
            for pane in self.panes.values() {
                if pane.view.read(cx).set_way(None) {
                    pane.view.update(cx, |_, cx| cx.notify());
                }
            }
            for page in self.browser_views() {
                page.read(cx).set_way(None);
            }
        }
        cx.notify();
    }

    /// The panes of a frame, each where it is on its way; `area`: where they all lie.
    pub(super) fn render_on_way(
        &mut self,
        (area, frame): (Rect, Frame),
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let place = |at: Edges| {
            let Rect { x, y, w, h } = at.rect();
            let place = div().absolute().left(px(x - area.x)).top(px(y - area.y));
            (w > THIN && h > THIN).then(|| place.w(px(w)).h(px(h)))
        };
        // What is left of a pane that closed.
        let gone = frame.gone.iter().filter_map(|at| {
            let card = place(*at)?.bg(hsla(t.bg)).rounded(trunkr_ui::rpx(CARD_RADIUS));
            Some(card.border(trunkr_ui::line()).border_color(hsla(t.border)))
        });
        let mut row = div().relative().size_full().overflow_hidden().children(gone);
        // The active one last: two that change places pass each other.
        let mut panes = frame.panes;
        panes.sort_by_key(|spot| spot.pane == self.active);
        for spot in panes {
            if let Some(card) = place(spot.at) {
                row = row.child(card.child(self.render_leaf(spot.pane, cx)));
            }
        }
        row.into_any_element()
    }

    /// Pane `id`'s card, as large as what holds it.
    pub(super) fn render_leaf(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        // A page leaves its hole in the ground at every frame: its card is never cached.
        if self.no_shell(id) {
            return self.render_card(id, cx);
        }
        self.cached_part(Part::Card(id), StyleRefinement::default().size_full(), cx)
    }

    /// The panes this frame draws: all of the tab's while one of them is on its way to being the
    /// only one, or back.
    pub(super) fn panes_drawn(&self, stand: &Stand) -> Vec<PaneId> {
        match &stand.panes {
            Some(_) => layout::panes(self.tabs.active()),
            None => self.panes_in_view(),
        }
    }
}

/// `content`, a side column with its grip, sliding out through the window's edge on its side
/// (`left`): laid out as wide as it is when all of it shows.
pub(super) fn sliding(column: Column, left: bool, content: Div) -> Div {
    let whole = content.absolute().top_0().h_full().w(px(column.wide)).flex();
    let room = div().relative().flex_none().h_full().w(px(column.room + GUTTER)).overflow_hidden();
    if left {
        room.ml(px(-GUTTER)).child(whole.right_0())
    } else {
        room.mr(px(-GUTTER)).child(whole.left_0())
    }
}

#[cfg(test)]
mod tests {
    use super::super::areas::tests::at;
    use super::super::{ClosePane, EvenPanes, ToggleMaximize, ToggleSidebar};
    use super::*;
    use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, size};
    use trunkr_core::layout::Dir;

    /// The window as it is at `now`, everything in it painted that is to be.
    fn frame(view: &Entity<Workspace>, now: f64, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.gliding.clock = Some(now);
                if ws.gliding.asked {
                    ws.glide_step(cx);
                }
            })
        });
        cx.run_until_parked();
    }

    fn glides(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| view.read(cx).gliding.moves)
    }

    /// Frames from `now` until all is over, at most a second of them.
    fn settle(view: &Entity<Workspace>, mut now: f64, cx: &mut VisualTestContext) -> f64 {
        for _ in 0..100 {
            now += 0.01;
            frame(view, now, cx);
            let over =
                cx.update(|_, cx| !view.read(cx).gliding.asked && !view.read(cx).gliding.told);
            if over {
                return now;
            }
        }
        panic!("it never ends");
    }

    fn grid(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) -> (u16, u16) {
        cx.update(|_, cx| view.read(cx).panes[&pane].view.read(cx).drawn_size())
    }

    /// The card of `pane`, with the line around it.
    fn card(view: &Entity<Workspace>, pane: PaneId, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        let inner = cx.update(|_, cx| view.read(cx).drags.pane_bounds[&pane].bounds.get());
        inner.dilate(px(1.0))
    }

    /// Two terminals side by side, at rest at second 1.
    fn two(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (view, cx) = super::super::tearoff::tests::setup(cx);
        cx.simulate_resize(size(px(1400.0), px(900.0)));
        frame(&view, 0.9, cx);
        settle(&view, 0.9, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(1, window, cx)));
        // The programs take the window's size a moment after it.
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        frame(&view, 1.0, cx);
        assert!(!glides(&view, cx), "a window that opens glides");
        (view, cx)
    }

    /// WHEN a pane is maximized THEN it grows over the other one, whose card is squeezed out, both
    /// programs keep their size on the way and take the new one at its end; back again likewise.
    #[gpui::test]
    fn a_maximized_pane_grows_and_its_program_hears_once(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        let (small, before) = (grid(&view, 1, cx), card(&view, 1, cx));
        cx.dispatch_action(ToggleMaximize);
        frame(&view, 1.05, cx);
        assert!(glides(&view, cx));
        let (one, other) = (card(&view, 1, cx), card(&view, 2, cx));
        assert!(one.size.width > before.size.width, "{one:?}");
        assert!((f32::from(other.left() - one.right()) - GUTTER).abs() < 1.5, "{one:?} {other:?}");
        assert_eq!(grid(&view, 1, cx), small, "it is told on the way");
        let end = settle(&view, 1.05, cx);
        let area = at("area-panes", cx);
        assert_eq!(card(&view, 1, cx), area, "it has not all of it");
        let large = grid(&view, 1, cx);
        assert!(large.0 > small.0 * 3 / 2, "{small:?} {large:?}");
        assert_eq!(grid(&view, 2, cx), small, "the hidden one is told of nothing");
        // Back: the other one shows from the first frame on.
        cx.dispatch_action(ToggleMaximize);
        frame(&view, end + 0.05, cx);
        assert!(card(&view, 2, cx).size.width > px(20.0));
        assert_eq!(grid(&view, 1, cx), large);
        let end = settle(&view, end + 0.05, cx);
        assert_eq!((grid(&view, 1, cx), card(&view, 1, cx)), (small, before));
        // A frame that comes so late that nothing is on its way any more.
        cx.dispatch_action(ToggleMaximize);
        settle(&view, end + 1.0, cx);
        assert_eq!((grid(&view, 1, cx), card(&view, 1, cx)), (large, area));
    }

    /// WHEN a pane closes THEN the one beside it grows into its room; WHEN the sidebar goes THEN it
    /// slides out through the window's edge and the panes follow it.
    #[gpui::test]
    fn a_closed_pane_and_the_sidebar_glide(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        cx.update(|_, cx| view.update(cx, |ws, cx| (ws.sidebar.visible = true, cx.notify()).1));
        let now = settle(&view, 1.0, cx);
        let (bar, before) = (at("area-left", cx), card(&view, 1, cx));
        let small = grid(&view, 1, cx);
        cx.dispatch_action(ToggleSidebar);
        frame(&view, now + 0.04, cx);
        let (moved, on_way) = (at("area-left", cx), card(&view, 1, cx));
        assert!(moved.left() < bar.left() && moved.size == bar.size, "{bar:?} {moved:?}");
        assert!(on_way.left() < before.left() && on_way.left() > px(GUTTER), "{on_way:?}");
        assert!((f32::from(on_way.left() - moved.right()) - GUTTER).abs() < 1.5);
        assert_eq!(grid(&view, 1, cx), small);
        let now = settle(&view, now + 0.04, cx);
        assert_eq!(card(&view, 1, cx).left(), px(GUTTER));
        let wide = grid(&view, 1, cx);
        assert!(wide.0 > small.0, "{wide:?} {small:?}");

        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(2, window, cx)));
        frame(&view, now + 1.0, cx);
        cx.dispatch_action(ClosePane);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        frame(&view, now + 1.04, cx);
        assert_eq!(cx.update(|_, cx| layout::panes(view.read(cx).tabs.active())), [1]);
        let area = at("area-panes", cx);
        assert!(card(&view, 1, cx).size.width < area.size.width - px(40.0));
        assert_eq!(grid(&view, 1, cx), wide);
        settle(&view, now + 1.04, cx);
        assert_eq!(card(&view, 1, cx), area);
        assert!(grid(&view, 1, cx).0 > wide.0);
    }

    /// WHEN panes are made even, all or the two beside a divider, THEN they glide; WHEN nothing may move, another tab comes or a
    /// divider is dragged THEN all stand at once.
    #[gpui::test]
    fn a_drag_and_reduced_motion_glide_nothing(cx: &mut TestAppContext) {
        let (view, cx) = two(cx);
        let split =
            cx.update(|_, cx| trunkr_core::tree::id_of(view.read(cx).tabs.active()).to_owned());
        let sizes = |a: f64, held: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                view.update(cx, |ws, cx| {
                    ws.drags.divider = held.then(|| super::super::Drag::Split {
                        split: split.clone(),
                        index: 0,
                        dir: Dir::Row,
                        from: 0.0,
                        sizes: (0.5, 0.5),
                        room: 1000.0,
                        children: Vec::new(),
                    });
                    ws.tabs.set_sizes(&split, 0, a, 1.0 - a);
                    cx.notify();
                })
            })
        };
        sizes(0.3, true, cx);
        frame(&view, 2.0, cx);
        assert!(!glides(&view, cx), "a dragged divider glides");
        let narrow = card(&view, 1, cx);
        sizes(0.3, false, cx);
        frame(&view, 2.5, cx);
        assert!(!glides(&view, cx), "a divider let go glides");
        cx.dispatch_action(EvenPanes);
        frame(&view, 2.54, cx);
        assert!(glides(&view, cx), "panes made even jump");
        settle(&view, 2.54, cx);
        let even = card(&view, 1, cx);
        assert!(even.size.width > narrow.size.width);
        // A double click on the divider makes the two beside it even.
        sizes(0.3, true, cx);
        frame(&view, 3.5, cx);
        sizes(0.3, false, cx);
        frame(&view, 3.6, cx);
        let position = gpui::point(narrow.right() + px(GUTTER / 2.0), narrow.center().y);
        for click_count in [1, 2] {
            let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::none());
            let down = gpui::MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                ..Default::default()
            };
            cx.simulate_event(down);
            cx.simulate_event(gpui::MouseUpEvent { button, position, modifiers, click_count });
        }
        frame(&view, 3.64, cx);
        assert!(glides(&view, cx), "a double click does nothing");
        settle(&view, 3.64, cx);
        assert_eq!(card(&view, 1, cx), even);
        cx.update(|_, cx| motion::set_os_reduced(cx, true));
        sizes(0.3, false, cx);
        frame(&view, 5.0, cx);
        assert!(!glides(&view, cx), "it moves though nothing may");
        assert_eq!(card(&view, 1, cx), narrow);
    }
}
