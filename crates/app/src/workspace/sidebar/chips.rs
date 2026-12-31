//! The open panes of a row that does not list them, at its end: a small button each, with what runs
//! there and its state at the corner. Where there is no room for all of them the last one says how
//! many more there are ([`trunkr_core::sidebar::chips`]).

use trunkr_core::sidebar::{self, CHIP_GAP, CHIP_H, CHIP_W, chips_width};

use super::*;

/// Before the first chip, and before the word that stands there.
pub(super) const BEFORE: f32 = 6.0;

/// The mark in a chip, and that at its corner with the ring that parts the two.
const GLYPH: f32 = 15.0;
const RING: f32 = 2.0;

/// The chips of a row, and how wide they are with what is before them.
pub(super) struct Chips {
    pub(super) row: Div,
    pub(super) width: f32,
}

/// How wide `text` is in the app's font at `size`, near enough to tell what has room beside it.
pub(super) fn text_width(text: &str, size: f32, weight: FontWeight, cx: &App) -> f32 {
    let fonts = cx.text_system();
    let font = fonts.resolve_font(&gpui::Font { weight, ..gpui::font(ui_font()) });
    let wide = |c| fonts.advance(font, px(size), c).map_or(size * 0.6, |by| by.width.into());
    text.chars().map(wide).sum()
}

/// The ground of a chip that the pointer is on, or its menu.
const LIT: f32 = 0.24;

/// A chip before what stands in it; `chosen`: the active pane's. It is a step from its row's ground,
/// that under the pointer too.
fn chip(id: String, chosen: bool, t: &ChromeTheme) -> Stateful<Div> {
    let id = SharedString::from(id);
    let on = |alpha| hsla(t.text.with_alpha(alpha));
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(CHIP_W))
        .h(px(CHIP_H))
        .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
        .cursor_pointer()
        .bg(on(if chosen { 0.18 } else { 0.08 }))
        .hover(|s| s.bg(on(LIT)))
}

impl Workspace {
    /// The mark of `state` at the corner of a chip in a row on `ground`, which is `under` the
    /// pointer.
    fn corner_mark(state: AgentState, ground: Rgba, under: Rgba, rail: &Rail) -> Div {
        let ring = div()
            .absolute()
            .right(px(-3.0 - RING))
            .bottom(px(-3.0 - RING))
            .p(px(RING))
            .rounded_full()
            .child(state_mark(state, ground, MARK, &rail.t));
        if rail.filled {
            return ring;
        }
        ring.bg(hsla(ground)).group_hover(ROW, |s| s.bg(hsla(under)))
    }

    /// `panes` as the chips of the row `row`, on `ground`, in a place `room` wide. How long the one
    /// has waited that has done so longest is before them, else how long a command has been quiet.
    pub(super) fn row_chips(
        &self,
        row: &RowIs,
        panes: &[PaneId],
        room: f32,
        ground: Rgba,
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Option<Chips> {
        if panes.is_empty() {
            return None;
        }
        let t = &rail.t;
        let under = hover_on(Some(ground), t);
        let now = trunkr_ui::mono_ms();
        let longest = |held: &dyn Fn(PaneId) -> Option<u64>| {
            let held = panes.iter().filter_map(|&id| Some((held(id)?, id)));
            held.max_by_key(|(held, _)| *held).map(|(_, id)| id)
        };
        let waits = longest(&|id| self.waits_ms(id, now, cx));
        let quiet = || longest(&|id| self.quiet_of(id, cx).map(|(ms, _)| ms));
        let one = waits.or_else(quiet);
        let age = |brief| {
            let (age, width) = self.waiting_for(one?, brief, ground, t, cx)?;
            Some((age, width + tokens::SPACE_SM))
        };
        let wants: Vec<_> =
            panes.iter().map(|&id| (self.state_shown(id, cx), self.is_active_row(id))).collect();
        let chips = |before: f32| sidebar::chips(&wants, room - BEFORE - before);
        // A chip is a way to its pane: no word takes its room.
        let whole = age(false).filter(|(_, width)| chips(*width).len() == chips(0.0).len());
        let age = whole.or_else(|| age(true));
        let before = age.as_ref().map_or(0.0, |(_, width)| *width);
        let shown = chips(before);
        let rest: Vec<PaneId> =
            (0..panes.len()).filter(|at| !shown.contains(at)).map(|at| panes[at]).collect();
        let count = shown.len() + usize::from(!rest.is_empty());
        let mut all: Vec<AnyElement> = Vec::new();
        for at in shown {
            all.push(self.pane_chip(panes[at], (ground, under), rail, cx).into_any_element());
        }
        if !rest.is_empty() {
            // With no other chip beside it, it is no "more".
            let plus = if all.is_empty() { "" } else { "+" };
            let says = format!("{plus}{}", rest.len());
            let more = self.rest_chip(row, &rest, says, (ground, under), rail, cx);
            all.push(more.into_any_element());
        }
        let chips = div().flex().flex_none().gap(px(CHIP_GAP)).children(all);
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(tokens::SPACE_SM))
            .pl(px(BEFORE))
            .children(age.map(|(age, _)| age))
            .child(chips);
        Some(Chips { row, width: BEFORE + before + chips_width(count) })
    }

    /// The chip of pane `id`: a click goes there, a right-click has its menu, a drag takes the pane
    /// along, and one let go on it moves into this one's tab, as on its row.
    fn pane_chip(
        &self,
        id: PaneId,
        (ground, under): (Rgba, Rgba),
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Tip {
        let t = &rail.t;
        let key = SharedString::from(format!("pane-chip-{id}"));
        let ended = !self.no_shell(id) && !self.is_live(id);
        let glyph = if ended { t.text_faint } else { t.text_dim };
        let mark = self.state_shown(id, cx).map(|state| {
            let mark = Self::corner_mark(state, ground, under, rail);
            mark.debug_selector(move || format!("pane-chip-mark-{id}"))
        });
        let own = self.panes_beside(id);
        let lit = hsla(t.text.with_alpha(LIT));
        let menu = key.clone();
        let chip = chip(key.to_string(), self.is_active_row(id), t)
            .when(self.has_row_menu(&key, cx), |d| d.bg(lit))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.pick_pane_row(id, false, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let items = this.row_menu_items(id, e.position, cx);
                    this.open_row_menu(menu.clone(), e.position, items, window, cx);
                }),
            )
            .when(!self.detached.panes.contains_key(&id), |d| {
                let label = self.pane_label(id, cx);
                d.on_drag(PaneDrag { pane: id, label }, Self::pane_in_hand(cx))
            })
            .on_drop(cx.listener(move |this, dragged: &PaneDrag, window, cx| {
                this.move_pane_to_tab_of(dragged.pane, id, window, cx)
            }))
            .drag_over::<PaneDrag>(
                move |s, drag, _, _| {
                    if own.contains(&drag.pane) { s } else { s.bg(lit) }
                },
            )
            .child(self.mark_in_list(id, cx).draw_own(GLYPH, glyph, t))
            .when(self.pointed_pane() == Some(id), |d| {
                d.child(pointed_ring(("pane-chip-lit", id as usize), t))
            })
            .children(mark);
        rail.look(("pane-chip-tip", id), vec![id], chip, cx)
    }

    /// The chip that says how many more `rest` there are: a click lists all of the row's.
    fn rest_chip(
        &self,
        row: &RowIs,
        rest: &[PaneId],
        says: String,
        (ground, under): (Rgba, Rgba),
        rail: &Rail,
        cx: &mut Context<Self>,
    ) -> Tip {
        let t = &rail.t;
        let key = format!("more-panes-{}", rest[0]);
        let state = roll_up(rest.iter().map(|&id| self.state_shown(id, cx)));
        let row = row.clone();
        let pointed = self.pointed_pane().is_some_and(|id| rest.contains(&id));
        let chip = chip(key.clone(), false, t)
            .text_size(px(tokens::UI_FONT_XS))
            .text_color(hsla(t.text_dim))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.fold_row(&row, cx);
            }))
            .child(says)
            .when(pointed, |d| d.child(pointed_ring(("more-panes-lit", rest[0] as usize), t)))
            .children(state.map(|state| Self::corner_mark(state, ground, under, rail)));
        rail.look(SharedString::from(format!("{key}-tip")), rest.to_vec(), chip, cx)
    }

    /// How long pane `id` has waited for the user; `None`: it does not need them.
    fn waits_ms(&self, id: PaneId, now: u64, cx: &App) -> Option<u64> {
        let needs = self.state_shown(id, cx) == Some(AgentState::NeedsYou);
        needs.then(|| self.held_ms(id, now)).flatten()
    }

    /// The same as a row says it, only from the first minute on: before that the mark says all there
    /// is to say. Of one at work how long its command has been quiet, a `brief` one without that word.
    /// And how wide that is.
    pub(super) fn waiting_for(
        &self,
        id: PaneId,
        brief: bool,
        on: Rgba,
        t: &ChromeTheme,
        cx: &App,
    ) -> Option<(Stateful<Div>, f32)> {
        let now = trunkr_ui::mono_ms();
        let quiet = self.quiet_of(id, cx).map(|(ms, _)| match brief {
            true => trunkr_pulse::display::age(ms),
            false => trunkr_pulse::quiet::short(ms),
        });
        let (age, colour) = match quiet {
            Some(quiet) => (gpui::SharedString::from(quiet), t.text_dim),
            None => {
                self.waits_ms(id, now, cx).filter(|held| *held >= 60_000)?;
                let colour = t.state(AgentState::NeedsYou.color()).readable_on(on);
                (self.state_age(id, now)?.into(), colour)
            }
        };
        let width = text_width(&age, tokens::UI_FONT_SM, FontWeight::NORMAL, cx);
        let age = div()
            .id(("pane-row-age", id))
            .debug_selector(move || format!("pane-row-age-{id}"))
            .flex_none()
            .whitespace_nowrap()
            .text_size(px(tokens::UI_FONT_SM))
            .text_color(hsla(colour))
            .child(age);
        Some((age, width))
    }

    /// The panes in the tab of pane `id`.
    pub(super) fn panes_beside(&self, id: PaneId) -> Vec<PaneId> {
        self.tab_index_of_pane(id).map(|tab| self.panes_in_tab(tab)).unwrap_or_default()
    }
}
