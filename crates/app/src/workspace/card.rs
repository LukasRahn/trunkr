//! A pane's card (Electron's `.pane-frame` and `pane-header.ts`): its frame, which says whether
//! it is active, armed to close, blinking or a drop target; its header, with the name, the
//! status parts the other modules draw, and the buttons; what lands on it.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, DragMoveEvent, ElementId, ExternalPaths, FontWeight,
    MouseButton, MouseDownEvent, Pixels, SharedString, Stateful, StyleRefinement, Window, canvas,
    div, prelude::*, px, relative,
};
use manifold_core::chrome::{BACKDROP, ChromeTheme, Rgba};
use manifold_core::flags::Flags;
use manifold_core::frame_size::FrameMetrics;
use manifold_core::keybindings::Action as KeyAction;
use manifold_core::layout::{self, Dir, PaneId, Rect};
use manifold_core::names::{SESSION_COLORS, session_rgba};
use manifold_core::pane_drop::{DropZone, accepts_drop, drop_target_for};
use manifold_core::picker::label_from_cwd;
use manifold_core::tree::{self, Edge};
use manifold_git::status::tag_text;
use manifold_ui::{MenuFamily, MenuItem, Tip, chrome, hsla, open_dropdown};
use serde_json::Value;

use super::{
    CARD_RADIUS, EvenPanes, FlipSplit, PaneDrag, Rename, Renamed, SplitBrowser, Workspace,
    onboarding, ssh_exit,
};
use crate::config::AppConfig;
use crate::icons::{self, icon};

/// How a card looks this frame.
#[derive(Clone, Copy)]
struct CardLook {
    /// Its pane; it names the lines for the window tests.
    pane: PaneId,
    active: bool,
    /// A first close press armed it.
    armed: bool,
    /// What a pane header dragged over it would do there.
    hint: Option<DropZone>,
    /// The colour its frame blinks in while its agent is blocked on the user or done.
    blink: Option<Rgba>,
    /// A card of its agent's waits for the user's click (#557).
    asking: bool,
    /// The pointer is over another pane's card (#557).
    dimmed: bool,
    border: Rgba,
    /// Its line's width: the layout's frame (#1022), else the theme's.
    width: Pixels,
}

impl CardLook {
    fn swap_target(&self) -> bool {
        self.hint == Some(DropZone::Swap)
    }
}

impl Workspace {
    /// A pane as Electron's card (`.pane-frame`): the header on top, the terminal under it, one
    /// line around it in the accent while it is the active pane (#754: never its session
    /// colour, which shows on the header's icon only).
    pub(super) fn render_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        // The layout's frame sets the corners of the card and of what is in it (#1022).
        let radius = self.pane_frame(cx).radius;
        manifold_ui::with_radius(radius, || self.render_card_now(id, cx))
    }

    fn render_card_now(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        if self.is_browser(id) {
            return self.render_browser_card(id, cx);
        }
        if self.is_agent(id) {
            return self.render_agent_card(id, cx);
        }
        if self.is_block(id) {
            return self.render_block_card(id, cx);
        }
        let Some(view) = self.panes.get(&id).map(|pane| pane.view.clone()) else {
            return div().into_any_element();
        };
        let spot = self.card_spot(id, cx);
        let t = *chrome(cx);
        let look = self.card_look(id, &t, cx);
        let ended = self
            .ssh_ended_look(id)
            .map(|ended| ssh_exit::render_ssh_ended(ended, id, cx.weak_entity(), &t, cx));
        let card = div()
            .id(("card", id))
            .group("card")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border(look.width)
            .border_color(hsla(look.border))
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            .child(spot)
            .children(self.frame_paint(id, cx))
            // Where the tour frames "the pane".
            .when(look.active, |d| d.child(onboarding::probe(&self.onboarding.spots.pane)));
        let (top, bottom, over) = self.pane_mod_parts(id, &t, cx);
        Self::card_drops(self.hover_for_header(card, id, cx), id, &t, cx)
            .child(self.render_header(id, look, &t, cx))
            .children(top)
            .child(
                div()
                    .debug_selector(move || format!("pane-terminal-{id}"))
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .child(view.cached(StyleRefinement::default().size_full()))
                    .children(ended)
                    .children(over),
            )
            .children(bottom)
            .map(|d| self.card_lines(d, look, &t))
            // A question keeps the default font, whatever the theme sets (#997).
            .children(
                manifold_ui::in_plain_font(|| self.render_ask_at_pane(id, &t, cx))
                    .map(manifold_ui::plain_font),
            )
            .into_any_element()
    }

    /// Records where card `id` is drawn. While a card of its agent is up (#557), a new place
    /// draws the window once more: where that card goes was decided from the place before.
    fn card_spot(&mut self, id: PaneId, cx: &Context<Self>) -> AnyElement {
        let spot = self.drags.pane_bounds.entry(id).or_default().clone();
        let asking = self.asking_pane(id).then(|| cx.entity_id());
        canvas(
            move |area, window, _| {
                if spot.bounds.replace(area) != area {
                    spot.moved.set(Some(std::time::Instant::now()));
                    if let Some(workspace) = asking {
                        // A notify while drawing is dropped; ask for the next frame.
                        window.on_next_frame(move |_, cx| cx.notify(workspace));
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// A browser pane's card (`browser-pane.ts`): the globe and the page's title, the page under
    /// them.
    fn render_browser_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let title = self.browser_title(id, cx);
        let body = self.render_browser_body(id);
        self.render_plain_card(id, icons::GLOBE, title, body, cx)
    }

    /// A browser's or a block's pane card: the frame and a header like a terminal's (`glyph`,
    /// `title`, the close hint, maximize and close; its menu on a right-click; no drag), `body`
    /// under it. The card paints no ground of its own: where a page shows, nothing may.
    pub(super) fn render_plain_card(
        &mut self,
        id: PaneId,
        glyph: &'static [u8],
        title: SharedString,
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let colour = self.session_colour(id).unwrap_or(t.text_faint);
        let frame = crate::theme::frame(cx);
        let look = self.card_look(id, &t, cx);
        // Where a document goes beside a Files or Memory pane (#940).
        let spot = self.card_spot(id, cx);
        let card = div()
            .id(("card", id))
            .group("card")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border(look.width)
            .border_color(hsla(look.border))
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            .child(spot)
            .children(self.frame_paint(id, cx));
        let title = div()
            .ml(px(6.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .font_weight(FontWeight::SEMIBOLD)
            .child(manifold_ui::cut_text(("pane-title-text", id), title));
        let hints = header_group(HINTS_GIVE_WAY, &frame)
            .when(look.armed, |d| d.child(hint_pill("Press again to close", t.danger, &frame)));
        let header = div()
            .id(("header", id))
            .flex()
            .flex_none()
            .items_center()
            .h(px(frame.header_h))
            .px(px(8.0))
            .bg(hsla(t.bg))
            .rounded_t(manifold_ui::inner_rpx(CARD_RADIUS))
            .border_b(manifold_ui::line())
            .border_color(hsla(if look.armed { t.danger } else { t.border_soft() }))
            // A theme's fill (#997) under the header's parts.
            .relative()
            .children(header_fill(cx))
            .text_size(px(frame.font))
            // Every header as bright: the frame alone says which pane is active (#754).
            .text_color(hsla(t.text))
            .on_mouse_down(MouseButton::Right, Self::menu_on_right_click(id, cx))
            .child(icon(glyph, 14.0).text_color(hsla(colour)))
            .child(title)
            .child(div().flex_1().min_w(px(0.0)))
            .child(hints)
            // Maximize and close: a page's address bar has its More, a block its menu on a
            // right-click.
            .child(button_box(
                id,
                look.active,
                &frame,
                Self::header_buttons(id, look.active, &frame, &t, cx).into_iter().skip(1),
            ));
        Self::card_drops(card, id, &t, cx)
            .child(header)
            .child(body)
            .map(|d| self.card_lines(d, look, &t))
            .into_any_element()
    }

    /// An agent pane's card (#360): the frame and a header like a browser pane's (the agent's
    /// mark, its name, the close hint, its status, ⋯, maximize and close), the conversation
    /// under it.
    fn render_agent_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let t = *chrome(cx);
        let colour = self.session_colour(id).unwrap_or(t.text_faint);
        let frame = crate::theme::frame(cx);
        let look = self.card_look(id, &t, cx);
        let card = div()
            .id(("card", id))
            .group("card")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border(look.width)
            .border_color(hsla(look.border))
            .rounded(manifold_ui::rpx(CARD_RADIUS))
            .children(self.frame_paint(id, cx));
        let title = div()
            .ml(px(6.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .font_weight(FontWeight::SEMIBOLD)
            .child(manifold_ui::cut_text(("pane-title-text", id), self.agent_title(id, cx)));
        let status = self.acp_status(id, cx).map(|s| {
            let (word, colour) = agent_status_look(s, &t);
            // The marks and the badge of every other pane (#752).
            use manifold_acp::Status as S;
            use manifold_ui::MarkShape;
            let shape = match s {
                S::Starting | S::Ready => MarkShape::Ring,
                S::Working => MarkShape::Arc,
                S::Waiting => MarkShape::Target,
                S::Ended => MarkShape::Square,
            };
            let label = match s {
                S::Waiting => manifold_ui::badge(colour, t.bg).child(word),
                _ => div().text_color(hsla(colour.readable_on(t.bg))).child(word),
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(label)
                .child(manifold_ui::mark(shape, colour, t.bg, 6.0))
        });
        let hints = header_group(HINTS_GIVE_WAY, &frame)
            .when(look.armed, |d| d.child(hint_pill("Press again to close", t.danger, &frame)));
        let header = div()
            .id(("header", id))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(frame.header_h))
            .px(px(8.0))
            .bg(hsla(t.bg))
            .rounded_t(manifold_ui::inner_rpx(CARD_RADIUS))
            .border_b(manifold_ui::line())
            .border_color(hsla(if look.armed { t.danger } else { t.border_soft() }))
            // A theme's fill (#997) under the header's parts.
            .relative()
            .children(header_fill(cx))
            .text_size(px(frame.font))
            // Every header as bright: the frame alone says which pane is active (#754).
            .text_color(hsla(t.text))
            .on_mouse_down(MouseButton::Right, Self::menu_on_right_click(id, cx))
            .child(icon(self.agent_mark(id, cx), 14.0).text_color(hsla(colour)))
            .child(title)
            .child(div().flex_1().min_w(px(0.0)))
            .child(hints)
            .children(status)
            .child(button_box(
                id,
                look.active,
                &frame,
                Self::header_buttons(id, look.active, &frame, &t, cx),
            ));
        let (top, bottom, over) = self.pane_mod_parts(id, &t, cx);
        Self::card_drops(self.hover_for_header(card, id, cx), id, &t, cx)
            .child(header)
            .children(top)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .flex()
                    .flex_col()
                    .child(self.render_agent_body(id, cx))
                    .children(over),
            )
            .children(bottom)
            .map(|d| self.card_lines(d, look, &t))
            .into_any_element()
    }

    /// The layout's pane header mod on card `id` (#1022) as the card places it: a bar above the
    /// body or below it (`always`), or one lying over the body (`hover`), which keeps its size.
    fn pane_mod_parts(
        &self,
        id: PaneId,
        t: &ChromeTheme,
        cx: &App,
    ) -> (Option<Div>, Option<Div>, Option<Div>) {
        use manifold_core::layout_look::{HeaderAt, HeaderShow};
        let Some((bar, at, show)) = self.pane_mod_bar(id, t, cx) else { return (None, None, None) };
        match (show, at) {
            (HeaderShow::Always, HeaderAt::Top) => (Some(bar), None, None),
            (HeaderShow::Always, HeaderAt::Bottom) => (None, Some(bar), None),
            (HeaderShow::Hover, at) => {
                let over = div().absolute().left_0().right_0().child(bar.w_full());
                let over = match at {
                    HeaderAt::Top => over.top_0(),
                    HeaderAt::Bottom => over.bottom_0(),
                };
                (None, None, Some(over))
            }
        }
    }

    /// `card` telling the workspace when the pointer comes onto it or leaves, while the
    /// layout's pane header shows on hover (#1022).
    fn hover_for_header(
        &self,
        card: Stateful<Div>,
        id: PaneId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use manifold_core::layout_look::HeaderShow;
        let hover = self.layout.frame.header.as_ref().is_some_and(|h| h.show == HeaderShow::Hover);
        if !hover {
            return card;
        }
        card.on_hover(cx.listener(move |this, on: &bool, _, cx| this.hover_pane(id, *on, cx)))
    }

    /// How card `id` looks this frame.
    fn card_look(&self, id: PaneId, t: &ChromeTheme, cx: &App) -> CardLook {
        let active = id == self.active;
        let armed = self.close_arm.pane == Some(id);
        let hint = self.drags.drop_hint.filter(|(p, _)| *p == id).map(|(_, zone)| zone);
        let swap_target = hint == Some(DropZone::Swap);
        // Blocked on the user, or done and not seen yet: the frame blinks in that colour, the
        // active one too.
        let blink = self.blink_color_of(id, cx).filter(|_| !armed && !swap_target);
        let asking = self.asking_pane(id) && !armed;
        // The active pane shows by its frame alone, always in the accent (#754): its session
        // colour stays on its header's icon.
        // The layout's frame (#1022): its border, its focus border for the active pane.
        let frame = self.pane_frame(cx);
        let normal = frame.border;
        let border = if armed {
            t.danger
        } else if swap_target {
            t.accent
        } else if let Some(colour) = blink {
            colour
        } else if asking || active {
            frame.focus_border.and_then(|b| b.colour).unwrap_or(t.accent)
        } else {
            normal.and_then(|b| b.colour).unwrap_or(t.border)
        };
        let theirs = normal.map_or_else(manifold_ui::line, |b| px(b.width));
        let width = match frame.focus_border.filter(|_| active) {
            Some(focus) => px(focus.width),
            // Panes without a line still show which one the keys go to.
            None if active => theirs.max(manifold_ui::line()),
            None => theirs,
        };
        let dimmed = self.dimmed_by_card(id);
        CardLook { pane: id, active, armed, hint, blink, asking, dimmed, border, width }
    }

    /// What lands on card `id`: a press, which looks at it and makes it the active pane before its
    /// buttons act; a dragged header; files from the OS.
    fn card_drops(
        card: Stateful<Div>,
        id: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = hsla(t.accent);
        card.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.pulse_seen(id, cx);
                // A block's own part took the keys with this press (#940): they stay there.
                let took = this.is_block(id) && window.default_prevented();
                let focused = took.then(|| window.focused(cx)).flatten();
                // A press in a document's list beside it leaves the document in front (#940).
                let beside = this.side.front().filter(|_| this.doc_beside(id));
                this.activate(id, window, cx);
                if let Some(kind) = beside {
                    this.side.keep_front(kind);
                }
                if let Some(focused) = focused {
                    window.focus(&focused, cx);
                }
            }),
        )
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<PaneDrag>, _, cx| {
            this.drag_over_pane(id, e, cx)
        }))
        .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
            this.drop_on_pane(drag.pane, id, window, cx)
        }))
        // Files from the OS: the frame wears the swap target's accent while they are over it, and
        // a drop types their paths. A pane drag is another type, so a file drop can neither swap
        // nor split, and a pane drag never types a path.
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(accent))
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            this.drop_files(id, paths, window, cx)
        }))
    }

    /// The lines just inside a card's frame, over the terminal's edge (which is padding).
    fn card_lines(&self, card: Stateful<Div>, look: CardLook, t: &ChromeTheme) -> Stateful<Div> {
        let pane = look.pane;
        card
            // The swap target's 2 px accent line inside its frame (`.is-swap-target`). A pane whose
            // card is up wears it too (#557): the active pane's 1 px frame is not mistaken for it.
            .when(look.swap_target() || look.asking, |d| {
                let ring = inset_line(2.0, t.accent);
                d.child(ring.debug_selector(move || format!("accent-ring-{pane}")))
            })
            // The blink: a line inside the frame swelling from 1 to 2 px and back (`needs-you`);
            // while it does not run (nothing may move), a still 1 px line in its colour.
            .when_some(look.blink, |d, colour| match self.blink_swell() {
                Some(amount) => d.child(inset_line(1.0 + amount, colour.with_alpha(amount))),
                None => d.child(inset_line(1.0, colour)),
            })
            // The half an edge drop would give the dragged pane, tinted (`.is-split-target`).
            .when_some(
                look.hint.and_then(|z| match z {
                    DropZone::Edge(edge) => Some(edge),
                    DropZone::Swap => None,
                }),
                |d, edge| d.child(edge_preview(edge, t)),
            )
            // The armed frame's inner line (`box-shadow: inset 0 0 0 1px`).
            .when(look.armed, |d| d.child(inset_line(1.0, t.danger)))
            // The pointer is over another pane's card: this one steps back.
            .when(look.dimmed, |d| {
                d.child(ask_dim().debug_selector(move || format!("ask-dim-{pane}")))
            })
    }

    /// Files from the OS dropped on pane `id`: the pane types their quoted paths, or says why not.
    fn drop_files(
        &mut self,
        id: PaneId,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.panes.get(&id) else { return };
        pane.view.update(cx, |view, cx| view.drop_paths(paths.paths(), window, cx));
    }

    /// `[icon] Name [branch] (folder) ……… (usage [context] [account] [model] [queue] [connection]) status ● (hints) ⋯ ⤢ ×`
    /// (`pane-header.ts`). What may leave sits in a box of its own ([`header_group`]), and as the
    /// header narrows what the status says after its state is cut first (it takes only the room
    /// left over, #803), then they go in Electron's order: the folder, the agent's box, the hint
    /// pills, the status's state, the branch tag, then the name shrinks; a branch tag that asks for
    /// something outlasts the name, and the status dot never goes. The buttons go right after the folder, unless the pane is
    /// active or under the pointer ([`button_box`], #532). The agent's box
    /// ([`Workspace::render_agent`]) gives way part by part: the plan readout, the context, the
    /// account, the model, the queue, where the pane runs.
    fn render_header(
        &self,
        id: PaneId,
        look: CardLook,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let renaming = self.renaming.is_some();
        let frame = crate::theme::frame(cx);
        let info = self.pulse_of(id, cx);
        // A pane is an agent from its first status on (`paneFacts`).
        let kind = icons::agent_icon(info.as_ref()).unwrap_or(icons::SHELL);
        let drag = PaneDrag { pane: id, label: self.shown_pane_label(id, cx) };
        let workspace = cx.weak_entity();
        // Its folder by name (`labelFromCwd`): the one its shell reported after a `cd`, else the
        // one it started in (Electron's `reportedCwd ?? cwd`, #847: the header only, a split
        // still starts in the start folder). None on an SSH pane: the local folder means nothing
        // over there, and the target is on its connection chip. None in screenshot mode (#762).
        let folder = self.shown_folder(id, cx).map(|place| {
            header_part(&frame)
                .debug_selector(move || format!("pane-folder-{id}"))
                .text_size(px(frame.status_font))
                .text_color(hsla(t.text_faint))
                .child(place)
        });
        let line = if look.armed {
            t.danger
        } else if look.swap_target() {
            t.accent
        } else {
            t.border_soft()
        };
        div()
            .id(("header", id))
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(px(frame.header_h))
            .px(px(8.0))
            .border_b(manifold_ui::line())
            .border_color(hsla(line))
            // A theme's fill (#997) under the header's parts.
            .relative()
            .children(header_fill(cx))
            // Drag the header onto another pane: swap, or dock at an edge; onto a tab row: move
            // there. Not while a name is being typed (`draggable = false`).
            .when(!renaming, |d| {
                d.on_drag(drag, move |drag, grab, window, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        this.start_header_drag(drag.pane, window, cx);
                    });
                    manifold_ui::drag_chip(drag.clone(), grab, cx)
                })
            })
            .text_size(px(frame.font))
            // Every header as bright: the frame alone says which pane is active (#754).
            .text_color(hsla(t.text))
            .on_mouse_down(MouseButton::Right, Self::menu_on_right_click(id, cx))
            // The kind icon wears the session colour when the pane has one.
            .child(
                icon(kind, 14.0).text_color(hsla(self.session_colour(id).unwrap_or(t.text_faint))),
            )
            .child(self.render_title(id, cx))
            .children(self.render_git_tag(id, &frame, t, cx))
            .child(header_group(FOLDER_GIVES_WAY, &frame).children(folder))
            .child(div().flex_1().min_w(px(0.0)))
            .children(self.render_agent(id, info.as_ref(), &frame, t, cx))
            .children(self.render_status(id, info.as_ref(), &frame, t, cx))
            .child(self.render_activity(id, t, cx))
            .child(
                header_group(HINTS_GIVE_WAY, &frame)
                    .when(look.swap_target(), |d| d.child(hint_pill("Swap", t.accent, &frame)))
                    .when(look.armed, |d| {
                        d.child(hint_pill("Press again to close", t.danger, &frame))
                    }),
            )
            .child(button_box(
                id,
                look.active,
                &frame,
                Self::header_buttons(id, look.active, &frame, t, cx),
            ))
    }

    /// A right-click on a pane's header (a terminal's, a browser's, an agent's): the pane comes
    /// first, then its menu at the press.
    fn menu_on_right_click(
        id: PaneId,
        cx: &mut Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            this.activate(id, window, cx);
            this.open_header_menu(id, event.position, window, cx);
            cx.stop_propagation();
        })
    }

    /// The header's ⋯, which opens the menu a right-click on the header opens; its maximize; its
    /// close, a press of Electron's two-press close.
    fn header_buttons(
        id: PaneId,
        active: bool,
        frame: &FrameMetrics,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> [Stateful<Div>; 3] {
        let more = cx.listener(move |this, event: &ClickEvent, window, cx| {
            this.activate(id, window, cx);
            this.open_header_menu(id, event.position(), window, cx);
        });
        let maximize =
            cx.listener(move |this, _: &ClickEvent, window, cx| this.maximize_pane(id, window, cx));
        let close = cx.listener(move |this, event: &ClickEvent, window, cx| {
            // The press did not reach the card (no drag from a button), so it activates here.
            this.activate(id, window, cx);
            // The second click of a double-click is no confirmation.
            if event.click_count() < 2 {
                this.close_press(id, window, cx);
            }
        });
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let maximize_tip = keys.labeled("Maximize pane", KeyAction::Maximize);
        let close_tip = keys.labeled("Close pane", KeyAction::ClosePane);
        [
            header_button(("more", id), icons::MORE, "More", active, frame, t)
                .debug_selector(move || format!("pane-more-{id}"))
                .relative()
                .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
                .on_click(more),
            header_button(("max", id), icons::MAXIMIZE, maximize_tip, active, frame, t)
                .on_click(maximize),
            header_button(("close", id), icons::CLOSE, close_tip, active, frame, t).on_click(close),
        ]
    }

    /// The name in the header: the inline field while it is being renamed, else the label,
    /// which a double-click renames (`pane-title`).
    fn render_title(&self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        if let Some(Rename { field, .. }) =
            self.renaming.as_ref().filter(|r| r.what == Renamed::Pane(id))
        {
            // `.pane-title-edit`: `flex: 0 1 130px`, semibold.
            return div()
                .ml(px(6.0))
                .flex_shrink_1()
                .flex_basis(px(130.0))
                .min_w(px(0.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(field.clone())
                .into_any_element();
        }
        // The one part that shrinks, with an ellipsis.
        div()
            .id(("pane-title", id))
            .debug_selector(move || format!("pane-title-{id}"))
            .ml(px(6.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .font_weight(FontWeight::SEMIBOLD)
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.begin_rename(id, window, cx);
                }
            }))
            .child(manifold_ui::cut_text(("pane-title-text", id), self.shown_pane_label(id, cx)))
            .into_any_element()
    }

    /// Where pane `id` is, by name (`labelFromCwd`): the folder its shell reported after a `cd`,
    /// else the one it started in; an SSH pane's target.
    pub(super) fn folder_label(&self, id: PaneId) -> Option<String> {
        let p = self.panes.get(&id)?;
        Some(match &p.ssh_label {
            Some(target) => target.clone(),
            None => label_from_cwd(&p.git.reported().unwrap_or(&p.cwd).to_string_lossy()),
        })
    }

    /// `pane`'s session colour, if it has one this app can draw.
    pub(super) fn session_colour(&self, pane: PaneId) -> Option<Rgba> {
        self.tabs
            .color_of(pane)
            .or_else(|| self.detached_leaf(pane)?.get("color").and_then(Value::as_str))
            .and_then(session_rgba)
    }

    /// The pane's menu, under its More button or at a right-click on its header
    /// (`showColorMenu`).
    pub(super) fn open_header_menu(
        &mut self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.header_menu_items(pane, at, cx);
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
    }

    /// The pane's menu (#578): what you do with the pane, then the two lists that restart its
    /// terminal (the header's chips open the same), then Close. The shortcuts are the live ones:
    /// the press that opened the menu made this pane the active one they act on.
    pub(super) fn header_menu_items(
        &self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let this = cx.entity().downgrade();
        let chords = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let chord = |action| chords.chord(action).map(str::to_owned);
        // Straight to the workspace, as Rename: an action would need the focus inside it. Only
        // while the pane is on screen, as the layout rows below (#612).
        let on = |f: fn(
            &mut Workspace,
            PaneId,
            gpui::Point<Pixels>,
            &mut Window,
            &mut Context<Workspace>,
        )| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| {
                    if ws.detached.panes.contains_key(&pane)
                        || layout::contains(ws.tabs.active(), pane)
                    {
                        f(ws, pane, at, window, cx);
                    }
                });
            }
        };
        // The layout rows act on this pane, while it is in the tab on screen: a menu takes no
        // focus, so the tab may have changed while it was open.
        let lay = |f: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| {
                    if layout::contains(ws.tabs.active(), pane) {
                        ws.activate(pane, window, cx);
                        f(ws, window, cx);
                    }
                });
            }
        };
        let with_chord = |item: MenuItem, action| match chord(action) {
            Some(c) => item.right(c),
            None => item,
        };
        // The swatches and what they store, side by side, so a click stores the colour it shows.
        let (hexes, colours): (Vec<&'static str>, Vec<Rgba>) =
            SESSION_COLORS.iter().filter_map(|c| Some((*c, session_rgba(c)?))).unzip();
        let pick = {
            let this = this.clone();
            move |index: Option<usize>, _: &mut Window, cx: &mut gpui::App| {
                let colour = index.and_then(|i| hexes.get(i).copied());
                let _ = this.update(cx, |ws, cx| {
                    ws.edit_leaf(pane, |tabs| tabs.set_color(pane, colour));
                    cx.notify();
                });
            }
        };
        let mut items = vec![MenuItem::swatches(colours, pick)];
        // A pane in its own window sits in no tab: it has no tab to lay out, and is out already.
        // Nor has it the header field a rename types into.
        let detached = self.detached.panes.contains_key(&pane);
        // A browser or agent pane's title is the page's or the agent's, and only a terminal tears
        // off into a window of its own.
        let terminal = self.panes.contains_key(&pane);
        if !detached {
            if terminal {
                items.push(MenuItem::item(
                    "Rename",
                    on(|ws, pane, _, window, cx| ws.begin_rename(pane, window, cx)),
                ));
                items.push(MenuItem::item(
                    "Open in new window",
                    on(|ws, pane, at, window, cx| ws.tear_off(pane, at, window, cx)),
                ));
            } else if let Some(place) = self.block_of(pane) {
                // #940: the Office's and SFTP's; every other block's says why it stays.
                let row = MenuItem::item(
                    "Open in new window",
                    on(|ws, pane, at, window, cx| ws.tear_off(pane, at, window, cx)),
                );
                let stays = super::block_pane::stays(&place.block);
                items.push(match stays {
                    Some(why) => row.disabled().tip(why),
                    None => row,
                });
            }
            items.push(MenuItem::Separator);
            let right =
                MenuItem::item("Split right", lay(|ws, window, cx| ws.split(Dir::Row, window, cx)));
            items.push(with_chord(right, KeyAction::SplitRow));
            let down = MenuItem::item(
                "Split down",
                lay(|ws, window, cx| ws.split(Dir::Column, window, cx)),
            );
            items.push(with_chord(down, KeyAction::SplitCol));
            if Flags::this_build().browser_pane {
                let tip = "A local web page, Shorts, TikTok or Reels beside this pane";
                let browser = lay(|ws, window, cx| ws.split_browser(&SplitBrowser, window, cx));
                items.push(MenuItem::item("Browser pane", browser).tip(tip));
            }
            // A block of the window beside this pane (#940).
            let blocks = self.block_pane_items(pane, cx);
            if !blocks.is_empty() {
                items.push(MenuItem::submenu("Open as pane", blocks));
            }
            let even = MenuItem::item(
                "Even out panes",
                lay(|ws, window, cx| ws.even_panes(&EvenPanes, window, cx)),
            )
            .tip("Reset every divider in this tab to an even split");
            items.push(with_chord(even, KeyAction::Even));
            if tree::can_flip_split(self.tabs.active(), &layout::leaf_id(pane)) {
                let tip = "Turn the split this pane sits in: side-by-side \u{2194} stacked";
                let flip = MenuItem::item(
                    "Flip split",
                    lay(|ws, window, cx| ws.flip_split(&FlipSplit, window, cx)),
                )
                .tip(tip);
                items.push(with_chord(flip, KeyAction::FlipSplit));
            }
        }
        let mut agent: Vec<MenuItem> = self.queue_item(pane, cx).into_iter().collect();
        if !detached {
            agent.extend(self.handoff_item(pane, cx));
            // The saved prompts, to put one into this pane (#355).
            if terminal {
                let prompts = MenuItem::item(
                    "Prompts\u{2026}",
                    on(|ws, pane, _, window, cx| ws.show_prompts(pane, window, cx)),
                )
                .tip("Put a saved prompt into this pane");
                agent.push(with_chord(prompts, KeyAction::Prompts));
            }
        }
        if !agent.is_empty() {
            items.push(MenuItem::Separator);
            items.extend(agent);
        }
        // What restarts the terminal, as submenus: the same lists as the header's chips, so a
        // header too narrow for a chip hides nothing for good.
        let mut restarts = Vec::new();
        if let Some(value) = self.account_value(pane) {
            let value = super::screenshot::account(value, cx);
            let mut list = self.account_list(pane, cx);
            // The row says what the list is.
            if matches!(list.first(), Some(MenuItem::Caption(_))) {
                list.remove(0);
            }
            let list = without_note(list);
            restarts.push(MenuItem::submenu("Claude account", list).right(tag_text(&value)));
        }
        if let Some(value) = self.connection_value(pane) {
            let value = super::screenshot::connection(value, cx);
            let list = without_note(self.connection_list(pane, cx));
            restarts.push(MenuItem::submenu("Connection", list).right(tag_text(&value)));
        }
        if !restarts.is_empty() {
            items.push(MenuItem::Separator);
            items.push(MenuItem::Caption("Restarts the terminal".into()));
            items.extend(restarts);
        }
        items.push(MenuItem::Separator);
        let close = MenuItem::item(
            "Close pane",
            on(|ws, pane, _, window, cx| {
                ws.close_press(pane, window, cx);
                // Its arm shows on the card in the main window; out here it says so itself.
                if ws.detached.panes.contains_key(&pane) && ws.close_arm.pane == Some(pane) {
                    manifold_ui::toast(window, cx, "Press again to close");
                }
            }),
        );
        // A torn-off window has none of the workspace's keys: there Alt+W goes to the shell.
        items.push(if detached { close } else { with_chord(close, KeyAction::ClosePane) });
        items
    }

    /// A dragged header moves over pane `target`: the drop zone under the pointer, if the pane
    /// takes this drop (`acceptsSwapDrop`); the hint goes when the pointer leaves the pane.
    fn drag_over_pane(
        &mut self,
        target: PaneId,
        e: &DragMoveEvent<PaneDrag>,
        cx: &mut Context<Self>,
    ) {
        self.move_header_drag(e.event.position, e.event.modifiers.shift);
        let b = e.bounds;
        let over = b.contains(&e.event.position);
        let dragged = e.drag(cx).pane;
        let tree = self.tabs.active();
        let same_tab = layout::contains(tree, dragged) && layout::contains(tree, target);
        self.drags.shift |= e.event.modifiers.shift;
        let takes = accepts_drop(self.drags.shift, Some(dragged), target, same_tab);
        let next = if over && takes {
            let rect = Rect {
                x: b.origin.x.into(),
                y: b.origin.y.into(),
                w: b.size.width.into(),
                h: b.size.height.into(),
            };
            let at = e.event.position;
            Some((target, drop_target_for(rect, at.x.into(), at.y.into())))
        } else if self.drags.drop_hint.is_some_and(|(p, _)| p != target) {
            // Another pane holds the hint; this one leaves it alone.
            return;
        } else {
            None
        };
        if next != self.drags.drop_hint {
            self.drags.drop_hint = next;
            cx.notify();
        }
    }

    /// A header let go on pane `target`: swap the two, or move `dragged` to the edge the preview
    /// showed. The dragged pane stays the active one. A refused drop is not taken, so a Shift-drag
    /// still tears the pane off.
    pub(super) fn drop_on_pane(
        &mut self,
        dragged: PaneId,
        target: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hint = self.drags.drop_hint.take().filter(|(p, _)| *p == target);
        // Shift pressed while the pointer stood still still refuses: no move reported it.
        let Some((_, zone)) = hint.filter(|_| !self.drags.shift && !window.modifiers().shift)
        else {
            cx.notify();
            return;
        };
        self.take_header_drop(dragged);
        self.restore();
        let moved = match zone {
            DropZone::Swap => self.tabs.swap(dragged, target),
            DropZone::Edge(edge) => self.tabs.move_to_edge(dragged, target, edge),
        };
        if moved {
            self.activate(dragged, window, cx);
        }
        cx.notify();
    }
}

/// How readily a header box gives way (`flex-shrink` in `85-pane-header.css`): a thousand or more
/// apart, so a box only starts to shrink once the one before it is gone. Between these two come the
/// buttons of a pane neither active nor hovered ([`button_box`]) and the agent's tags (1e24, #18);
/// after them the status text (1e12, in `pulse`) and the branch tag. A branch tag that asks for
/// something (trust, conflicts) gives way only after the name.
pub(super) const FOLDER_GIVES_WAY: f32 = 1e30;
const BUTTONS_GIVE_WAY: f32 = 1e27;
const HINTS_GIVE_WAY: f32 = 1e18;
pub(super) const GIT_GIVES_WAY: f32 = 1e6;
pub(super) const ASKING_GIVES_WAY: f32 = 1e-6;

/// A chip's list as a submenu of the ⋯ menu, whose caption already says these restart the
/// terminal: without the list's own note saying it again (#608).
fn without_note(mut list: Vec<MenuItem>) -> Vec<MenuItem> {
    if matches!(list.last(), Some(MenuItem::Note(_))) {
        list.pop();
    }
    list
}

/// A box of header parts that may leave (`.pane-group`): one line tall, wrapping what does not
/// fit onto a second line its overflow hides, so a part is all there or gone, never cut to a
/// stub. Its first item is nothing wide, so even its last real part can wrap away.
pub(super) fn header_group(gives_way: f32, frame: &FrameMetrics) -> Div {
    let line = px(frame.header_h - 12.0);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .content_start()
        .flex_shrink(gives_way)
        .min_w(px(0.0))
        .h(line)
        .overflow_hidden()
        .child(div().flex_none().w(px(0.0)).h(line))
}

/// A part in a [`header_group`]: exactly the box's line tall, so one that wraps is out of sight.
pub(super) fn header_part(frame: &FrameMetrics) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .ml(px(6.0))
        .h(px(frame.header_h - 12.0))
        .whitespace_nowrap()
}

/// The header's buttons in one box like a [`header_group`], a button tall: all of them or none. In
/// a header too narrow for the name they give way right after the folder while the pane is neither
/// `active` nor under the pointer, so the name is cut last (#532); a wide header keeps them all.
fn button_box(
    id: PaneId,
    active: bool,
    frame: &FrameMetrics,
    buttons: impl IntoIterator<Item = Stateful<Div>>,
) -> Stateful<Div> {
    // As tall as a button (see `header_button`).
    let line = px(frame.header_h - 8.0);
    div()
        .id(("pane-btns", id))
        .debug_selector(move || format!("pane-btns-{id}"))
        .flex()
        .flex_wrap()
        .items_center()
        .content_start()
        .flex_shrink(if active { 0.0 } else { BUTTONS_GIVE_WAY })
        // gpui keeps a stateful element's group hover between frames, so it reaches the layout.
        .group_hover("card", |s| s.flex_shrink_0())
        .min_w(px(0.0))
        .h(line)
        .overflow_hidden()
        .child(div().flex_none().w(px(0.0)).h(line))
        .child(div().flex().flex_none().items_center().children(buttons))
}

/// A theme's `paneHeader` fill (#997), the header's first child: its top corners are the
/// card's inside ones.
fn header_fill(cx: &gpui::App) -> Option<Div> {
    let fill = crate::theme::style(cx).pane_header.as_ref()?;
    let top = manifold_ui::inner_rpx(CARD_RADIUS);
    let corners = gpui::Corners { top_left: top, top_right: top, ..gpui::Corners::default() };
    Some(manifold_ui::fill_layer(fill, corners).debug_selector(|| "pane-header-fill".into()))
}

/// A hint in the header (`.pane-close-hint`, `.pane-swap-hint`): the colour at 16 % behind its
/// text, a 40 % line round it.
fn hint_pill(text: &'static str, colour: Rgba, frame: &FrameMetrics) -> Div {
    header_part(frame)
        .px(px(6.0))
        .rounded(manifold_ui::rpx(8.0))
        .text_size(px(frame.status_font))
        .text_color(hsla(colour))
        .bg(hsla(colour.with_alpha(0.16)))
        .border_1()
        .border_color(hsla(colour.with_alpha(0.4)))
        .child(text)
}

/// What dims a card while the pointer is over another pane's question (#557): the dialogs'
/// backdrop colour. It takes no mouse: the pane under it works as ever.
fn ask_dim() -> Div {
    div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .rounded(manifold_ui::inner_rpx(CARD_RADIUS))
        .bg(hsla(BACKDROP))
}

/// A line just inside a card's frame (`box-shadow: inset 0 0 0 <w>px`).
fn inset_line(width: f32, colour: Rgba) -> Div {
    div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .rounded(manifold_ui::inner_rpx(CARD_RADIUS))
        .border(px(width))
        .border_color(hsla(colour))
}

/// The half of a pane an edge drop gives the dragged pane: accent at 30 %, a 2 px accent line,
/// the card's radius on the corners it shares with it.
pub(super) fn edge_preview(edge: Edge, t: &ChromeTheme) -> Div {
    let r = manifold_ui::inner_rpx(CARD_RADIUS);
    let half = div()
        .absolute()
        .bg(hsla(t.accent.with_alpha(0.3)))
        .border(px(2.0))
        .border_color(hsla(t.accent));
    match edge {
        Edge::Left => half.left_0().top_0().bottom_0().w(relative(0.5)).rounded_l(r),
        Edge::Right => half.right_0().top_0().bottom_0().w(relative(0.5)).rounded_r(r),
        Edge::Top => half.left_0().right_0().top_0().h(relative(0.5)).rounded_t(r),
        Edge::Bottom => half.left_0().right_0().bottom_0().h(relative(0.5)).rounded_b(r),
    }
}

/// A pane header's button (`.pane-btn`): faint until its pane is hovered or active. A press on
/// it is a click, never the start of a header drag.
pub(super) fn header_button(
    id: impl Into<ElementId>,
    glyph: &'static [u8],
    tip: impl Into<SharedString>,
    active: bool,
    frame: &FrameMetrics,
    t: &ChromeTheme,
) -> Stateful<Div> {
    // The header's buttons are its height less 8 px (#1189).
    let side = frame.header_h - 8.0;
    let id = id.into();
    let tip_id = ElementId::Name(format!("{id:?}-tip").into());
    div()
        .id(id)
        .group("pane-btn")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .ml(px(6.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(manifold_ui::rpx(5.0))
        .cursor_pointer()
        .when(!active, |d| d.opacity(0.5).group_hover("card", |s| s.opacity(1.0)))
        .hover(|s| s.bg(hsla(t.hover)))
        .child(
            Tip::new(
                tip_id,
                tip,
                div().size_full().flex().items_center().justify_center().child(
                    icon(glyph, 14.0)
                        .text_color(hsla(t.text_dim))
                        .group_hover("pane-btn", |s| s.text_color(hsla(t.text))),
                ),
            )
            .size_full(),
        )
}

/// What an agent pane's header says of its status, and in which colour (Pulse's).
pub(super) fn agent_status_look(
    status: manifold_acp::Status,
    t: &ChromeTheme,
) -> (&'static str, Rgba) {
    use manifold_acp::Status as S;
    use manifold_pulse::Status as P;
    match status {
        S::Starting => ("Starting", t.text_faint),
        S::Ready => ("Ready", t.state(P::Idle.color())),
        S::Working => ("Working", t.state(P::Working.color())),
        S::Waiting => (manifold_pulse::INPUT_LABEL, t.state(P::Waiting.color())),
        S::Ended => ("Ended", t.state(P::Exited.color())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use gpui::{Bounds, Entity, Modifiers, TestAppContext, VisualTestContext};
    use manifold_core::layout::Tabs;
    use manifold_core::shell::PaneLaunch;

    /// Two panes side by side, both named `abcdefghij`, whose shells never started.
    fn two_panes(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        two_panes_with(cx, Value::Null)
    }

    /// [`two_panes`] with these `claudeAccounts` in the config (none for `Null`).
    fn two_panes_with(
        cx: &mut TestAppContext,
        accounts: Value,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        if !accounts.is_null() {
            file.config.insert("claudeAccounts".into(), accounts);
        }
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The panes' ptys have threads of their own (see the title bar's tests).
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                vec![(1, PaneLaunch::default()), (2, PaneLaunch::default())];
            let mut tabs = Tabs::new(&ids, 1);
            let shells: Vec<_> = ids
                .into_iter()
                .map(|(id, launch)| {
                    assert!(tabs.rename(id, "abcdefghij"));
                    // Runs on: a shell's end comes from a thread, in the middle of a test, and its
                    // status would take the place of the one the test set.
                    let (shell, runs) = Shell::silent("");
                    std::mem::forget(runs);
                    (id, launch, shell)
                })
                .collect();
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (view, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// Where `<what>-<pane>` was last drawn.
    fn bounds(what: &str, pane: PaneId, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        // gpui's selectors are 'static; a few leaked bytes per lookup.
        cx.debug_bounds(format!("{what}-{pane}").leak()).expect("it is drawn")
    }

    /// A layout file whose panes' frame is `frame` (JSON), in use.
    fn frame_layout(view: &Entity<Workspace>, frame: &str, cx: &mut VisualTestContext) {
        let text = format!(r#"{{"body": {{"block": "panes", "frame": {frame}}}}}"#);
        super::super::areas::tests::use_file(view, &text, cx);
        draw(cx);
    }

    /// The colour and width of pane `id`'s frame this frame.
    fn frame_of(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) -> (Rgba, f32) {
        cx.update(|_, cx| {
            let t = *chrome(cx);
            let look = view.read(cx).card_look(id, &t, cx);
            (look.border, f32::from(look.width))
        })
    }

    const FRAMED: &str = r##"{"gap": 20, "radius": 14, "border": "#334155",
        "focusBorder": {"width": 3, "colour": "#38bdf8"}}"##;

    /// #1022: a layout that frames its panes with a radius, a gap and a focus border: every
    /// pane of the tab is such a card, the focused one with the focus border.
    #[gpui::test]
    fn a_layouts_frame_makes_every_pane_its_card(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        frame_layout(&view, FRAMED, cx);
        let active = cx.update(|_, cx| view.read(cx).active);
        let other = if active == 1 { 2 } else { 1 };
        assert_eq!(frame_of(&view, active, cx), (Rgba::hex(0x38bdf8), 3.0));
        assert_eq!(frame_of(&view, other, cx), (Rgba::hex(0x334155), 1.0));
        let radius = cx.update(|_, cx| view.read(cx).pane_frame(cx).radius);
        assert_eq!(radius, Some(14.0));
        // The room between the two terminals: the gap and each frame's line.
        let (one, two) = (bounds("pane-terminal", 1, cx), bounds("pane-terminal", 2, cx));
        let between = f32::from(two.origin.x - (one.origin.x + one.size.width));
        assert!((between - (20.0 + 3.0 + 1.0)).abs() < 0.5, "{between}");
    }

    /// #1022: with no line round the panes and no `focusBorder`, the pane the keys go
    /// to still has the accent's line; a lone pane without a frame has none.
    #[gpui::test]
    fn panes_without_a_line_still_show_the_focused_one(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let active = cx.update(|_, cx| view.read(cx).active);
        let other = if active == 1 { 2 } else { 1 };
        frame_layout(&view, r#"{"border": "none"}"#, cx);
        let accent = cx.update(|_, cx| chrome(cx).accent);
        assert_eq!(frame_of(&view, active, cx), (accent, 1.0));
        assert_eq!(frame_of(&view, other, cx).1, 0.0);
        // A wider line stays as wide, and `focusBorder` says what it says.
        frame_layout(&view, r#"{"border": {"width": 3}}"#, cx);
        assert_eq!(frame_of(&view, active, cx), (accent, 3.0));
        frame_layout(&view, r#"{"focusBorder": "none"}"#, cx);
        assert_eq!(frame_of(&view, active, cx).1, 0.0);
        frame_layout(&view, r#"{"border": "none", "lone": false}"#, cx);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.maximize_pane(active, window, cx)));
        assert_eq!(frame_of(&view, active, cx).1, 0.0, "a lone pane is framed");
    }

    /// #1022: the frame's background lies under an agent pane's card too.
    #[gpui::test]
    fn a_frames_background_lies_under_an_agent_pane(cx: &mut TestAppContext) {
        use super::super::areas::tests::{use_file, window};
        let (view, cx) = window(cx);
        assert!(cx.update(|_, cx| view.read(cx).is_agent(1)), "pane 1 is no agent pane");
        let text = r##"{"body": {"block": "panes", "frame": {"background": "#102030"}}}"##;
        use_file(&view, text, cx);
        assert!(cx.debug_bounds("pane-frame-bg-1").is_some(), "not under the agent pane");
    }

    /// #1022: a header whose mod is missing or off takes no room from the terminal.
    #[gpui::test]
    fn a_header_without_its_mod_draws_no_bar(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = two_panes(cx);
        frame_layout(&view, "{}", cx);
        let plain = bounds("pane-terminal", 1, cx);
        frame_layout(&view, r#"{"header": {"mod": "nope"}}"#, cx);
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("pane-mod-1").is_none(), "an empty bar");
        assert_eq!(bounds("pane-terminal", 1, cx), plain);
        let _said = header_mod(&view, tmp.path(), r#""at": "top""#, cx);
        assert!(cx.debug_bounds("pane-mod-1").is_some(), "its room is kept while it starts");
        cx.update(|_, cx| crate::mods::switch(cx, "bar", false)).unwrap();
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("pane-mod-1").is_none(), "an empty bar of a mod that is off");
        assert_eq!(bounds("pane-terminal", 1, cx), plain);
    }

    /// #1022: two layouts that frame panes differently: switching layouts switches the frames.
    #[gpui::test]
    fn switching_layouts_switches_the_frames(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let active = cx.update(|_, cx| view.read(cx).active);
        frame_layout(&view, FRAMED, cx);
        assert_eq!(frame_of(&view, active, cx), (Rgba::hex(0x38bdf8), 3.0));
        let gap = |cx: &mut VisualTestContext| {
            let (one, two) = (bounds("pane-terminal", 1, cx), bounds("pane-terminal", 2, cx));
            f32::from(two.origin.x - (one.origin.x + one.size.width))
        };
        let wide = gap(cx);
        frame_layout(
            &view,
            r##"{"gap": 4, "focusBorder": {"width": 1, "colour": "#ff00ff"}}"##,
            cx,
        );
        assert_eq!(frame_of(&view, active, cx), (Rgba::hex(0xff00ff), 1.0));
        assert!(gap(cx) < wide, "{} then {wide}", gap(cx));
    }

    /// The mod `bar` of `main` switched on, and a layout that draws it on each pane as its
    /// header `at` and `show`; what it says comes in by the receiver.
    fn header_mod(
        view: &Entity<Workspace>,
        data: &std::path::Path,
        how: &str,
        cx: &mut VisualTestContext,
    ) -> std::sync::mpsc::Receiver<manifold_mods::runner::Out> {
        let main = "const draw = () => manifold.show('on ' + manifold.props().pane?.id);
            draw();
            manifold.on('props', draw);";
        let said = cx.update(|_, cx| crate::mods::test_mod_on(cx, data, "bar", main));
        frame_layout(view, &format!(r#"{{"header": {{"mod": "bar", {how}}}}}"#), cx);
        said
    }

    /// Takes in what the mods say until mod `bar`'s copy on each of `panes` shows something,
    /// waiting at most 20 seconds.
    fn copies_shown(
        said: &std::sync::mpsc::Receiver<manifold_mods::runner::Out>,
        panes: &[PaneId],
        cx: &mut VisualTestContext,
    ) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| panes.iter().all(|&p| crate::mods::copy_view(cx, "bar", p).is_some()))
        };
        while !shown(cx) {
            let left = end.saturating_duration_since(std::time::Instant::now());
            let out = said.recv_timeout(left).expect("the copies showed nothing within 20 s");
            cx.update(|_, cx| crate::mods::take_out(out, cx));
            draw(cx);
            cx.run_until_parked();
        }
        draw(cx);
    }

    /// #1022: a layout that gives the panes a header mod: each pane shows its own copy, which
    /// knows its pane.
    #[gpui::test]
    fn each_pane_shows_its_own_copy_of_the_header_mod(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = two_panes(cx);
        let said = header_mod(&view, tmp.path(), r#""at": "top""#, cx);
        // The copies start once the frame that named them is drawn.
        cx.run_until_parked();
        copies_shown(&said, &[1, 2], cx);
        let text = |pane: PaneId, cx: &mut VisualTestContext| {
            let view = cx.update(|_, cx| crate::mods::copy_view(cx, "bar", pane));
            match view {
                Some(manifold_mods::view::Node::Text { text, .. }) => text,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(text(1, cx), format!("on {}", layout::leaf_id(1)));
        assert_eq!(text(2, cx), format!("on {}", layout::leaf_id(2)));
        for pane in [1, 2] {
            let (bar, card) = (bounds("pane-mod", pane, cx), bounds("pane-terminal", pane, cx));
            assert!(bar.bottom() <= card.top() + px(0.5), "at the top, over the terminal");
        }
        // A layout without it: the copies end.
        frame_layout(&view, "{}", cx);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| crate::mods::copy_view(cx, "bar", 1).is_none()));
        assert!(cx.debug_bounds("pane-mod-1").is_none());
    }

    /// #1022: a header that reveals on hover shows over the terminal while the pointer is on the
    /// pane, and the terminal keeps its size.
    #[gpui::test]
    fn a_hover_header_lies_over_the_terminal_while_the_pointer_is_on_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = two_panes(cx);
        let _said = header_mod(&view, tmp.path(), r#""at": "bottom", "show": "hover""#, cx);
        cx.run_until_parked();
        draw(cx);
        let terminal = bounds("pane-terminal", 1, cx);
        assert!(cx.debug_bounds("pane-mod-1").is_none(), "not while the pointer is away");
        cx.simulate_mouse_move(terminal.center(), None, Modifiers::none());
        draw(cx);
        let bar = bounds("pane-mod", 1, cx);
        assert_eq!(bounds("pane-terminal", 1, cx), terminal, "the terminal keeps its size");
        assert!(terminal.contains(&bar.origin) && bar.bottom() <= terminal.bottom() + px(0.5));
        assert!((bar.bottom() - terminal.bottom()).abs() < px(0.5), "at its bottom");
        assert!(cx.debug_bounds("pane-mod-2").is_none(), "only on the pane under the pointer");
    }

    /// #754: the active pane shows by its frame alone, in the accent even when it has a session
    /// colour; the other pane's frame is the plain border. Its session colour stays on its icon.
    #[gpui::test]
    fn the_active_pane_shows_by_an_accent_frame_alone(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let active = ws.active;
                let other = if active == 1 { 2 } else { 1 };
                ws.tabs.set_color(active, Some("#d98a8a"));
                let t = *chrome(cx);
                assert!(ws.session_colour(active).is_some(), "the colour is set");
                assert_eq!(ws.card_look(active, &t, cx).border, t.accent);
                assert_eq!(ws.card_look(other, &t, cx).border, t.border);
            })
        });
    }

    /// #532: in a narrow header the buttons of a pane neither active nor hovered give way before
    /// its name; the active pane's stay, and a hovered pane's come back. A wide header keeps all.
    #[gpui::test]
    fn a_narrow_header_cuts_the_buttons_before_the_name(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let active = cx.update(|_, cx| view.read(cx).active);
        let other = if active == 1 { 2 } else { 1 };
        draw(cx);
        let all = bounds("pane-btns", active, cx).size.width;
        assert_eq!(bounds("pane-btns", other, cx).size.width, all, "wide: all of them");
        cx.simulate_resize(gpui::size(px(400.0), px(400.0)));
        draw(cx);
        assert_eq!(bounds("pane-btns", active, cx).size.width, all, "the active pane's stay");
        assert!(bounds("pane-btns", other, cx).size.width < all, "the other's gave way");
        let name = bounds("pane-title", other, cx);
        assert!(
            name.size.width > bounds("pane-title", active, cx).size.width,
            "its name got the room"
        );
        cx.simulate_mouse_move(name.center(), None, Modifiers::none());
        draw(cx);
        assert_eq!(bounds("pane-btns", other, cx).size.width, all, "back under the pointer");
    }

    /// #803: a status too long for its header (a program asking for approval, and what for) is
    /// cut with "…" before the folder or the account chip give way, down to its start, which
    /// stays when they go; it is whole on hover; with room, it is whole.
    #[gpui::test]
    fn a_long_status_is_cut_before_the_folder_and_the_account_go(cx: &mut TestAppContext) {
        let work = serde_json::json!([{"id": "w", "name": "Work", "kind": "login"}]);
        let (view, cx) = two_panes_with(cx, work);
        let id = cx.update(|_, cx| view.read(cx).active);
        let asking = manifold_pulse::PulseInfo {
            status: manifold_pulse::Status::Waiting,
            needs_approval: true,
            label: "x".into(),
            // Shorter than the words' 240 px at most, so that with room they are whole.
            detail: Some("Delete 3 files?".into()),
            ..Default::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(asking, cx));
        });
        cx.run_until_parked();
        let width_at = |w: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(w), px(400.0)));
            draw(cx);
        };
        let rest = |cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(format!("pane-status-rest-{id}").leak());
            at.map_or(px(0.0), |b| b.size.width)
        };
        // On the header's line: a part that gave way wrapped onto the line its box hides.
        let shown = |what: &str, cx: &mut VisualTestContext| {
            let line = bounds("pane-title", id, cx).center().y;
            let at = cx.debug_bounds(format!("{what}-{id}").leak());
            at.is_some_and(|b| (b.center().y - line).abs() < px(3.0))
        };
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let tip_on_rest = |cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(format!("pane-status-rest-{id}").leak()).expect("drawn");
            cx.simulate_mouse_move(at.center(), None, Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay = std::time::Duration::from_millis(
                manifold_core::timers::TooltipClock::DELAY_MS + 20,
            );
            std::thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            let owner = cx.update(|_, cx| overlay.read(cx).tip_owner().cloned());
            cx.simulate_mouse_move(gpui::point(px(1.0), px(399.0)), None, Modifiers::none());
            cx.run_until_parked();
            owner
        };
        let tip = gpui::ElementId::from(("pane-status-rest", id));

        width_at(3000.0, cx);
        let whole = rest(cx);
        assert!(whole > px(40.0), "the status's words are not drawn: {whole:?}");
        assert!(shown("pane-folder", cx) && shown("account-tag", cx), "wide: not all of it");
        assert_eq!(tip_on_rest(cx), None, "a whole status shows a tooltip");

        let floor = px(super::super::pulse::STATUS_REST_MIN);
        assert!(whole > floor + px(20.0), "the test's status is too short to be cut: {whole:?}");
        let (mut cut_at, mut gone, mut below) = (None, false, false);
        for w in (100..3000).rev().step_by(20) {
            width_at(w as f32, cx);
            let now = rest(cx);
            if shown("pane-folder", cx) && shown("account-tag", cx) {
                // Cut by more than the half pixel the tooltip lets pass (`overflows`).
                if now > floor + px(1.0) && now < whole - px(2.0) {
                    cut_at.get_or_insert(w);
                }
            } else if !gone {
                // They went only once the words were cut to their start, which stays.
                let at_floor = (now - floor).abs() < px(1.0);
                assert!(at_floor, "at {w} px the folder or the account went first: {now:?}");
                gone = true;
            }
            // Cut below their start, the words still follow the state: it outlasts them.
            if now > px(0.5) && now < floor - px(1.0) {
                let state = shown("pane-status-badge", cx);
                assert!(state, "at {w} px the state went before the words: {now:?}");
                below = true;
            }
        }
        assert!(gone, "nothing gave way down to 100 px");
        assert!(below, "the words were never cut below their start");
        let cut_at = cut_at.expect("the words were never cut while the folder and account show");
        width_at(cut_at as f32, cx);
        assert_eq!(tip_on_rest(cx), Some(tip), "the cut words are not whole on hover");
    }

    fn labels(items: &[MenuItem]) -> Vec<String> {
        let label = |i: &MenuItem| match i {
            MenuItem::Item { label, .. } | MenuItem::Submenu { label, .. } => {
                Some(label.to_string())
            }
            _ => None,
        };
        items.iter().filter_map(label).collect()
    }

    fn checked(items: &[MenuItem]) -> Vec<String> {
        let on = |i: &MenuItem| match i {
            MenuItem::Item { label, current: true, .. } => Some(label.to_string()),
            _ => None,
        };
        items.iter().filter_map(on).collect()
    }

    /// #578: a pane on System shows the account chip too (its tag used to vanish there), and its
    /// list offers every account with the check on System; an SSH pane runs no account at all.
    #[gpui::test]
    fn the_account_and_connection_lists(cx: &mut TestAppContext) {
        let work = serde_json::json!([{"id": "w", "name": "Work", "kind": "login"}]);
        let (view, cx) = two_panes_with(cx, work);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                assert_eq!(ws.account_value(1).as_deref(), Some("System"));
                let list = ws.account_list(1, cx);
                assert_eq!(labels(&list), ["System", "Work", "Claude account settings"]);
                assert_eq!(checked(&list), ["System"]);
                assert_eq!(ws.connection_value(1).as_deref(), Some("Local"));
                ws.panes.get_mut(&1).unwrap().launch.shell = Some("pwsh".into());
                assert_eq!(ws.connection_value(1).as_deref(), Some("Local \u{b7} pwsh"));
                ws.panes.get_mut(&1).unwrap().launch.ssh = Some(serde_json::json!({"host": "h"}));
                assert_eq!(ws.account_value(1), None, "an SSH pane runs no account");
                assert!(ws.account_list(1, cx).is_empty());
                assert!(ws.connection_value(1).unwrap().starts_with('\u{21c5}'));
            })
        });
        // A deleted account runs as System: its ticked row is no switch, and asks nothing.
        let system = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let p = ws.panes.get_mut(&2).unwrap();
                p.launch.account = Some("gone".into());
                let list = ws.account_list(2, cx);
                assert_eq!(checked(&list), ["System"]);
                list.into_iter().find_map(|i| match i {
                    MenuItem::Item { label, on_select, .. } if label.as_ref() == "System" => {
                        Some(on_select)
                    }
                    _ => None,
                })
            })
        });
        cx.update(|window, cx| (system.expect("a System row"))(window, cx));
        cx.run_until_parked();
        let asked = cx.update(|window, cx| {
            manifold_ui::OverlayHost::for_window(window, cx).map(|h| h.read(cx).dialog_count())
        });
        assert_eq!(asked, Some(0), "picking the account it runs asked to restart");
    }

    /// #944: WHEN screenshot mode hides user names THEN the Claude account list names each
    /// account by its place, never by its name (often an email).
    #[gpui::test]
    fn screenshot_mode_names_the_accounts_by_their_place(cx: &mut TestAppContext) {
        let two = serde_json::json!([
            {"id": "w", "name": "ann@example.com", "kind": "login"},
            {"id": "p", "name": "Private", "kind": "login"}
        ]);
        let (view, cx) = two_panes_with(cx, two);
        cx.update(|_, cx| cx.set_global(crate::workspace::screenshot::ScreenshotMode(true)));
        let list = cx.update(|_, cx| view.update(cx, |ws, cx| ws.account_list(1, cx)));
        assert_eq!(labels(&list), ["System", "Account 1", "Account 2", "Claude account settings"]);
    }

    /// #608: a pane whose account was removed runs as System, and Hand off ▸ ticks System as
    /// Claude account ▸ does.
    #[gpui::test]
    fn hand_off_ticks_system_for_a_removed_account(cx: &mut TestAppContext) {
        let work = serde_json::json!([{"id": "w", "name": "Work", "kind": "login"}]);
        let (view, cx) = two_panes_with(cx, work);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.panes.get_mut(&2).unwrap().launch.account = Some("gone".into());
                let list = ws.handoff_choices(2, cx).unwrap();
                assert_eq!(checked(&list), ["System"]);
                ws.panes.get_mut(&2).unwrap().launch.account = Some("w".into());
                assert_eq!(checked(&ws.handoff_choices(2, cx).unwrap()), ["Work"]);
            })
        });
    }

    /// #610: the connection chip cuts a long target name with "…"; its tooltip names it whole.
    #[test]
    fn the_connection_chips_tip_names_the_target_whole() {
        let long = "\u{21c5} a-very-long-target-name-in-the-datacenter";
        assert!(manifold_git::status::tag_text(long).ends_with('\u{2026}'), "the chip cuts it");
        assert!(super::super::ssh_menu::connection_tip(long).contains(long));
    }

    /// #608: the chips' lists end in "Switching restarts the terminal."; as the ⋯ menu's
    /// submenus, under its "Restarts the terminal" caption, they do not say it twice.
    #[gpui::test]
    fn the_restart_submenus_say_it_once(cx: &mut TestAppContext) {
        let work = serde_json::json!([{"id": "w", "name": "Work", "kind": "login"}]);
        let (view, cx) = two_panes_with(cx, work);
        let note = |list: &[MenuItem]| list.iter().any(|i| matches!(i, MenuItem::Note(_)));
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                for list in [ws.account_list(1, cx), ws.connection_list(1, cx)] {
                    assert!(note(&list), "the chip's own list says it");
                    let rows = labels(&list);
                    let sub = without_note(list);
                    assert!(!note(&sub), "the submenu says it again");
                    assert_eq!(labels(&sub), rows, "only the note goes");
                }
            })
        });
    }

    /// #612: the menu takes no focus, so the tab can change while it is open; then Rename and
    /// Close pane do nothing to the pane now out of sight, as the layout rows do.
    #[gpui::test]
    fn rename_and_close_leave_a_pane_whose_tab_left_the_screen(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let row = |name: &str, cx: &mut VisualTestContext| {
            let items = cx.update(|_, cx| {
                view.update(cx, |ws, cx| ws.header_menu_items(1, gpui::point(px(0.), px(0.)), cx))
            });
            items.into_iter().find_map(|i| match i {
                MenuItem::Item { label, on_select, .. } if label.as_ref() == name => {
                    Some(on_select)
                }
                _ => None,
            })
        };
        let (rename, close) = (row("Rename", cx).unwrap(), row("Close pane", cx).unwrap());
        // Ctrl+Tab while the menu is open: another tab is on screen.
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.open_tab(3, &PaneLaunch::default())));
        cx.update(|window, cx| {
            rename(window, cx);
            close(window, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let ws = view.read(cx);
            assert!(ws.renaming.is_none(), "Rename typed into a header out of sight");
            assert_eq!(ws.close_arm.pane, None, "Close pane armed a pane out of sight");
        });
    }

    /// #578 part b: a browser or agent pane (no terminal of the workspace's) gets the layout rows
    /// and Close, but no Rename, no window of its own and nothing that restarts a terminal.
    #[gpui::test]
    fn a_pane_that_is_no_terminal_gets_the_layout_rows(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.header_menu_items(99, gpui::point(px(0.0), px(0.0)), cx))
        });
        let mut want = vec!["Split right", "Split down"];
        if Flags::this_build().browser_pane {
            want.push("Browser pane");
        }
        // #940: a block of the window beside it.
        want.push("Open as pane");
        want.extend(["Even out panes", "Close pane"]);
        assert_eq!(labels(&items), want);
    }

    /// #578: the pane's menu, in its order, with the live shortcuts; without accounts there is no
    /// Claude account row.
    #[gpui::test]
    fn the_header_menu_in_its_order(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.header_menu_items(1, gpui::point(px(0.0), px(0.0)), cx))
        });
        let mut want = vec!["Rename", "Open in new window", "Split right", "Split down"];
        if Flags::this_build().browser_pane {
            want.push("Browser pane");
        }
        // #940: a block of the window beside it.
        want.push("Open as pane");
        want.extend([
            "Even out panes",
            "Flip split",
            "Prompts\u{2026}",
            "Connection",
            "Close pane",
        ]);
        assert_eq!(labels(&items), want);
        let right_of = |name: &str| {
            items.iter().find_map(|i| match i {
                MenuItem::Item { label, right, .. } if label.as_ref() == name => right.clone(),
                _ => None,
            })
        };
        assert!(right_of("Split right").is_some(), "no shortcut on Split right");
        assert!(right_of("Close pane").is_some(), "no shortcut on Close pane");
        assert!(right_of("Rename").is_none());
    }

    /// #674: a header chip's list and the More button's menu hang off them (they opened at the
    /// pointer, over the chip); a right-click opens the pane's menu at the pointer, also on More
    /// and on the chip right after their own menus.
    #[gpui::test]
    fn the_header_menus_hang_off_their_buttons(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(0.5);
        draw(cx);
        let chip = bounds("connection-tag", pane, cx);
        cx.simulate_click(chip.center(), Modifiers::none());
        draw(cx);
        let menu = cx.debug_bounds("menu").expect("the chip's list");
        assert!(near(menu.left(), chip.left()), "not on the chip's left edge: {menu:?}");
        assert!(near(menu.top(), chip.bottom() + px(4.0)), "not just below the chip: {menu:?}");
        // More is the header's last but two: its menu's right edge is the button's.
        let more = bounds("pane-more", pane, cx);
        cx.simulate_click(more.center(), Modifiers::none());
        draw(cx);
        let name = bounds("pane-title", pane, cx);
        let menu = cx.debug_bounds("menu").expect("the pane's menu");
        assert!(near(menu.right(), more.right()), "not on More's right edge: {menu:?}");
        assert!(near(menu.top(), more.bottom() + px(4.0)), "not just below More: {menu:?}");
        // The same menu from a right-click: at the pointer, wherever on the header it is.
        for (what, on) in [("More", more), ("the chip", chip), ("the name", name)] {
            // Esc first.
            cx.update(|window, cx| {
                let host = manifold_ui::OverlayHost::for_window(window, cx).expect("an overlay");
                host.update(cx, |h, cx| h.close_menu(cx));
            });
            draw(cx);
            let at = gpui::point(on.center().x.round(), on.center().y.round());
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            draw(cx);
            let menu = cx.debug_bounds("menu").expect("the pane's menu");
            // At the pointer, or as far towards it as the window's edge lets a menu go.
            let view = cx.update(|window, _| window.viewport_size());
            let x = at.x.min(view.width - px(8.0) - menu.size.width);
            let y = at.y.min(view.height - px(8.0) - menu.size.height);
            assert!(
                near(menu.left(), x) && near(menu.top(), y),
                "a right-click on {what}: its menu left the pointer: {menu:?}"
            );
        }
    }
}
