//! A pane's card: its frame, which says whether it is active, needs the user or is a drop target; its header, which is the pane's name and little else, and its menu; what lands on it.

use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, Div, DragMoveEvent, ElementId,
    ExternalPaths, FontWeight, MouseButton, MouseDownEvent, Pixels, SharedString, Stateful,
    StyleRefinement, WeakEntity, Window, canvas, div, point, prelude::*, px, relative, size,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::flags::Flags;
use trunkr_core::frame_size::FrameMetrics;
use trunkr_core::keybindings::Action as KeyAction;
use trunkr_core::layout::{self, Dir, PaneId, Rect, TabKey};
use trunkr_core::pane_drop::{DropZone, accepts_drop, drop_target_for, nearest_edge};
use trunkr_core::picker::label_from_cwd;
use trunkr_core::servers::Room;
use trunkr_core::sftp::visible_name;
use trunkr_core::tree::{self, Edge};
use trunkr_git::status::tag_text;
use trunkr_ui::{MenuFamily, MenuItem, Tile, Tip, chrome, hsla, open_dropdown};

use super::hints::HintKind;
use super::pulse::mark_room;
use super::sidebar::DraggedTab;
use super::tearoff::InHand;
use super::{
    CARD_RADIUS, EvenPanes, FlipSplit, PaneDrag, Rename, RenameAt, Renamed, SplitBrowser,
    Workspace, ssh_exit,
};
use crate::config::AppConfig;
use crate::icons::{self, PaneMark, icon};

/// Between two of a header's buttons.
const BUTTON_GAP: f32 = 2.0;
/// The least width of the button that brings back the panes a maximized one hides.
const BACK_W: f32 = 72.0;

/// The room between a header's edge and what is in it.
const HEADER_PAD: f32 = 8.0;
/// A header's icon, and the room between it and the name.
const HEADER_ICON: f32 = 14.0;
const ICON_GAP: f32 = 6.0;
/// The mark on the title of a pane's menu.
const TITLE_MARK: f32 = 22.0;
/// The header's group: its buttons show while the pointer is on it.
const HEADER: &str = "pane-header";

/// How a card looks this frame.
#[derive(Clone, Copy)]
struct CardLook {
    /// Its pane; it names the lines for the window tests.
    pane: PaneId,
    active: bool,
    /// What a pane header or a tab dragged over it would do there.
    hint: Option<DropZone>,
    /// The colour its frame blinks in while its agent needs the user, a question of its tools
    /// included.
    blink: Option<Rgba>,
    /// Such a question waits for the user's click (#557).
    asking: bool,
    /// The pointer is over another pane's card (#557).
    dimmed: bool,
    /// A part of a file, a diff or a note lies over it.
    covered: bool,
    border: Rgba,
}

impl CardLook {
    fn swap_target(&self) -> bool {
        self.hint == Some(DropZone::Swap)
    }
}

/// `card` with the shine a theme gives the pane in use (`style.glow`), as strong as its frame is
/// quiet: not while the frame says something else, nor while the card lies under a document.
fn shining(card: AnyElement, look: CardLook, open: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    if look.active && !look.covered && look.blink.is_none() && !look.swap_target() {
        crate::ground::shine(card, trunkr_ui::rpx(CARD_RADIUS), open, t, cx)
    } else {
        card
    }
}

impl Workspace {
    /// A pane as a card: the header on top, the terminal under it, one brighter line around it
    /// while it is the active pane (#754).
    pub(super) fn render_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        if self.is_browser(id) {
            return self.render_browser_card(id, cx);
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
        let ended = self.ssh_ended_look(id);
        let (ws, keys) = (cx.weak_entity(), view.read(cx).focus_handle().clone());
        let terminal = ssh_exit::with_ended_keys(div(), ended.as_ref(), id, ws);
        let ended = ended
            .map(|ended| ssh_exit::render_ssh_ended(ended, id, keys, cx.weak_entity(), &t, cx));
        let limit = self.limit_bar(id, &t, cx).or_else(|| self.come_back_bar(id, &t, cx));
        let taken = self.taken_bar(id, &t, cx);
        let kind = self.pane_mark(id, cx);
        let header = self.render_header(id, look, kind, self.pane_label(id, cx), &t, cx);
        let card = div()
            .id(("card", id))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(hsla(t.bg))
            .border(trunkr_ui::line())
            .border_color(hsla(look.border))
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .child(spot);
        let card = Self::card_drops(card, id, &t, cx)
            .child(header)
            .child(
                terminal
                    .debug_selector(move || format!("pane-terminal-{id}"))
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .child(view.cached(StyleRefinement::default().size_full()))
                    .children(ended),
            )
            .children(taken)
            .children(limit)
            .map(|d| self.card_lines(d, look, &t))
            // A question keeps the default font, whatever the theme sets (#997).
            .children(
                trunkr_ui::in_plain_font(|| self.render_ask_at_pane(id, &t, cx))
                    .map(trunkr_ui::plain_font),
            )
            .into_any_element();
        shining(card, look, false, &t, cx)
    }

    /// Records where card `id` is drawn. While a card of its agent is up (#557), a new place
    /// draws the window once more: where that card goes was decided from the place before. So does
    /// a width at which the header's buttons begin to stay, or no longer do.
    fn card_spot(&mut self, id: PaneId, cx: &Context<Self>) -> AnyElement {
        let spot = self.drags.pane_bounds.entry(id).or_default().clone();
        let (workspace, asking) = (cx.entity_id(), self.asking_pane(id));
        canvas(
            move |area, window, _| {
                let before = spot.bounds.replace(area);
                if before != area {
                    spot.moved.set(Some(std::time::Instant::now()));
                    let room = |area: Bounds<Pixels>| (has_room(area), server_room(area));
                    if asking || room(before) != room(area) {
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

    /// A browser pane's card: its sign and the page's title, the page under them.
    fn render_browser_card(&mut self, id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        let title = self.pane_label(id, cx);
        let body = self.render_browser_body(id);
        self.render_plain_card(id, self.browser_glyph(id), title, body, cx)
    }

    /// A browser's or a block's pane card: the frame, a terminal's header with `glyph` and `title`
    /// (no state), `body` under it. The card paints no ground of its own: where a page
    /// shows, nothing may.
    pub(super) fn render_plain_card(
        &mut self,
        id: PaneId,
        glyph: &'static [u8],
        title: SharedString,
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = *chrome(cx);
        let look = self.card_look(id, &t, cx);
        // Where a document goes beside a Files or Memory pane (#940).
        let spot = self.card_spot(id, cx);
        let card = div()
            .id(("card", id))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .border(trunkr_ui::line())
            .border_color(hsla(look.border))
            .rounded(trunkr_ui::rpx(CARD_RADIUS))
            .child(spot);
        let header = self
            .render_header(id, look, PaneMark::Icon(glyph), title, &t, cx)
            .bg(hsla(t.bg))
            .rounded_t(trunkr_ui::inner_rpx(CARD_RADIUS));
        let card = Self::card_drops(card, id, &t, cx)
            .child(header)
            .child(body)
            .map(|d| self.card_lines(d, look, &t))
            .into_any_element();
        shining(card, look, true, &t, cx)
    }

    /// How card `id` looks this frame.
    fn card_look(&self, id: PaneId, t: &ChromeTheme, cx: &App) -> CardLook {
        let active = id == self.active;
        let hint = self.drags.drop_hint.filter(|(p, _)| *p == id).map(|(_, zone)| zone);
        let swap_target = hint == Some(DropZone::Swap);
        // It needs the user: the frame blinks in that colour, the active one too. The light frame
        // is the active pane's alone.
        let blink = self.blink_color_of(id, cx).filter(|_| !swap_target);
        let asking = self.question_of(id).is_some();
        let border = if swap_target {
            t.ring()
        } else if let Some(colour) = blink {
            colour
        } else if active {
            t.active_frame()
        } else {
            t.border
        };
        let dimmed = self.dimmed_by_card(id);
        let covered = self.side.front().is_some() && !self.doc_beside(id);
        CardLook { pane: id, active, hint, blink, asking, dimmed, covered, border }
    }

    /// What lands on card `id`: a press, which looks at it and makes it the active pane before its
    /// buttons act; a dragged header or tab; files from the OS.
    fn card_drops(
        card: Stateful<Div>,
        id: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let over = hsla(t.ring());
        // A field in the pane (a chat's, an address) keeps the press to itself: the pane is the
        // active one before the field takes the keys.
        card.capture_any_mouse_down(cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            let chat = |p: &super::Pane| p.view.read(cx).chat().is_some();
            let fields = this.panes.get(&id).is_some_and(chat) || this.is_browser(id);
            if fields && e.button == MouseButton::Left && id != this.active {
                this.activate(id, window, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.pulse_seen(id, cx);
                // A block's own part (#940) or a page's address took the keys with this press:
                // they stay there.
                let chat = this.panes.get(&id).is_some_and(|p| p.view.read(cx).chat().is_some());
                let own = chat || this.is_block(id) || this.is_browser(id);
                let took = own && window.default_prevented();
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
                // Else the window's own focus takes the keys from the pane once this is over.
                window.prevent_default();
            }),
        )
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<PaneDrag>, _, cx| {
            this.drag_over_pane(id, e, cx)
        }))
        .on_drop(cx.listener(move |this, drag: &PaneDrag, window, cx| {
            this.drop_on_pane(drag.pane, id, window, cx)
        }))
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedTab>, _, cx| {
            this.drag_tab_over_pane(id, e, cx)
        }))
        .on_drop(cx.listener(move |this, tab: &DraggedTab, window, cx| {
            this.drop_tab_on_pane(tab.key, id, window, cx)
        }))
        // Files from the OS: the frame wears the swap target's look while they are over it, and
        // a drop types their paths. A pane drag is another type, so a file drop can neither swap
        // nor split, and a pane drag never types a path.
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(over))
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            this.drop_files(id, paths, window, cx)
        }))
    }

    /// The lines just inside a card's frame, over the terminal's edge (which is padding).
    fn card_lines(&self, card: Stateful<Div>, look: CardLook, t: &ChromeTheme) -> Stateful<Div> {
        let pane = look.pane;
        card
            // The swap target's 2 px line inside its frame.
            .when(look.swap_target(), |d| d.child(inset_line(2.0, t.ring())))
            // The blink: a line inside the frame swelling from 1 to 2 px and back (`needs-you`);
            // while it does not run (nothing may move), a still 1 px line in its colour.
            .when_some(look.blink, |d, colour| {
                let line = match self.blink_swell() {
                    Some(amount) => inset_line(1.0 + amount, colour.with_alpha(amount)),
                    None => inset_line(1.0, colour),
                };
                let asks = look.asking;
                d.child(line.when(asks, |d| d.debug_selector(move || format!("ask-ring-{pane}"))))
            })
            // The half an edge drop would give the dragged pane, tinted.
            .when_some(
                look.hint.and_then(|z| match z {
                    DropZone::Edge(edge) => Some(edge),
                    DropZone::Swap => None,
                }),
                |d, edge| d.child(edge_preview(edge, t)),
            )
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

    /// `[icon] Name … hint … ●`: a terminal's header as a page's, and nothing more at rest. The rest
    /// of what there is to say is the tooltip's ([`Workspace::header_tip`]) and the menu's. Its
    /// buttons show while the pointer is on it or its menu is open, over what lies there, so
    /// neither the name nor the state's mark moves; the active pane's stay, with a place of their
    /// own ([`Self::keeps_buttons`]). In a narrow header the name is cut, and gives way to a hint.
    /// While its name is typed there is no button and no hint beside the field.
    fn render_header(
        &self,
        id: PaneId,
        look: CardLook,
        kind: PaneMark,
        title: SharedString,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let frame = crate::theme::frame(cx);
        let drag = PaneDrag { pane: id, label: title.clone() };
        let mark = self.render_mark(id, &frame, t, cx);
        let beside = if mark.is_some() { mark_room(&frame) } else { 0.0 };
        let notes = self.header_notes(id, t, cx);
        let room = self.buttons_room(id, &frame);
        let named = self.render_name(id, kind, title, room + beside, t, cx);
        // Over a server's address the buttons would hide what is to be clicked.
        let stays = (self.keeps_buttons(id) || self.has_server(id)) && !self.renames(id);
        let (name, notes) = name_and_hint(named, notes);
        div()
            .id(("header", id))
            .group(HEADER)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(frame.header_h))
            .px(px(HEADER_PAD))
            // A theme's fill (#997) under the header's parts.
            .children(header_fill(cx))
            // Drag the header onto another pane: swap, or dock at an edge; onto a tab row: move
            // there; out of the window: one of its own. Not while a name is being typed.
            .when(self.renaming.is_none(), |d| d.on_drag(drag, Self::pane_in_hand(cx)))
            .text_size(px(frame.font))
            .text_color(hsla(if look.active { t.text } else { t.text_dim }))
            .on_mouse_down(MouseButton::Right, Self::menu_on_right_click(id, cx))
            .child(name)
            .child(notes)
            .when(stays, |d| d.child(div().flex_none().w(px(ICON_GAP + room))))
            .children(mark)
            .when(!self.renames(id), |d| d.child(self.header_buttons(id, beside, t, cx)))
    }

    /// Whether pane `id`'s name is being typed.
    pub(super) fn renames(&self, id: PaneId) -> bool {
        let here = |r: &Rename| r.what == Renamed::Pane(id) && r.at == RenameAt::Header;
        self.renaming.as_ref().is_some_and(here)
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

    /// How many other panes the tab on screen has: only beside them a header maximizes its pane.
    fn others_in_tab(&self) -> usize {
        layout::panes(self.tabs.active()).len().saturating_sub(1)
    }

    /// Whether pane `id`'s header buttons show with the pointer elsewhere: the active pane's, while
    /// its header has room for them beside the name.
    fn keeps_buttons(&self, id: PaneId) -> bool {
        let spot = self.drags.pane_bounds.get(&id);
        id == self.active && spot.is_some_and(|spot| has_room(spot.bounds.get()))
    }

    /// What pane `id`'s header buttons take.
    fn buttons_room(&self, id: PaneId, frame: &FrameMetrics) -> f32 {
        let side = header_side(frame);
        let maximize = match self.others_in_tab() {
            0 => 0.0,
            _ if self.maximized_in_tab() == Some(id) => BACK_W + BUTTON_GAP,
            _ => side + BUTTON_GAP,
        };
        2.0 * side + BUTTON_GAP + maximize
    }

    /// What a header says after its name: the pane's hint, with a × where it can be stopped.
    pub(super) fn header_notes(
        &self,
        id: PaneId,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let hint = self.hint_of(id);
        let servers = self.server_chips(id, self.server_room(id), t, cx);
        if hint.is_none() && servers.is_none() {
            return None;
        }
        let side = header_side(&crate::theme::frame(cx));
        let stop = hint.as_ref().is_some_and(|hint| hint.1 == HintKind::Handoff).then(|| {
            let cross = icon(icons::CLOSE, 14.0).text_color(hsla(t.text_dim));
            let button = div()
                .id(("pane-hint-stop", id))
                .debug_selector(move || format!("pane-hint-stop-{id}"))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(side))
                .ml(px(2.0))
                .rounded(trunkr_ui::rpx(tokens::RADIUS_XS))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.stop_handoff(id, cx)))
                .child(cross);
            Tip::new(("pane-hint-stop-tip", id), "Stop: nobody goes on", button).flex_none()
        });
        let notes = div().flex().items_center().min_w(px(0.0));
        let hint = hint.map(|hint| render_hint(id, hint, t));
        Some(notes.children(servers).children(hint).children(stop))
    }

    /// The header's buttons, left of the state's mark: ⋯, which opens the menu a right-click on the
    /// header opens; maximize, where the tab has other panes, which stays while the pane hides them,
    /// with how many; close. In a box with the header's own ground, over the name where that is long.
    /// It leaves `beside` px of the header's end to the mark.
    fn header_buttons(
        &self,
        id: PaneId,
        beside: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let frame = &crate::theme::frame(cx);
        let keys = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let open = self.header_menu_open(id, cx);
        let maximized = self.maximized_in_tab() == Some(id);
        let stays = open || self.keeps_buttons(id);
        // Beside a button that stays, the others come and go in their places.
        let on_hover = |button: Stateful<Div>, alone: bool| {
            let hides = |d: Div| d.invisible().group_hover(HEADER, |s| s.visible());
            div().flex_none().when(alone, hides).child(button)
        };
        let alone = maximized && !stays;
        // A browser pane's page has a menu button of its own, just under this one.
        let twice = stays && !open && self.is_browser(id);
        let more = header_button(("more", id), icons::MORE, "Menu", frame, t)
            .debug_selector(move || format!("pane-more-{id}"))
            .relative()
            .child(trunkr_ui::menu_anchor(trunkr_ui::Align::Right))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.activate(id, window, cx);
                this.open_header_menu(id, event.position(), window, cx);
            }));
        let others = self.others_in_tab();
        let maximize = (others > 0).then(|| {
            let tip = if maximized { "Show all panes" } else { "Maximize pane" };
            let tip = keys.labeled(tip, KeyAction::Maximize);
            let button = match maximized {
                true => back_to_all(id, others, tip.into(), frame, t),
                false => header_button(("max", id), icons::MAXIMIZE, tip, frame, t),
            };
            button.debug_selector(move || format!("pane-max-{id}")).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.maximize_pane(id, window, cx),
            ))
        });
        let tip = keys.labeled("Close pane", KeyAction::ClosePane);
        let close = header_button(("close", id), icons::CLOSE, tip, frame, t)
            .debug_selector(move || format!("pane-close-{id}"))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.close_pane_of(id, window, cx);
            }));
        let right = HEADER_PAD + beside;
        // The theme's fill as it lies under the whole header, seen through this box.
        let card = self.drags.pane_bounds.get(&id).map(|spot| spot.bounds.get().size.width);
        let ground = header_fill(cx).zip(card).map(|(fill, card)| {
            let line = trunkr_ui::line();
            div().absolute().top_0().right(px(-right)).w(card - line - line).h_full().child(fill)
        });
        div()
            .debug_selector(move || format!("pane-btns-{id}"))
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(right))
            .pl(px(ICON_GAP))
            .flex()
            .items_center()
            .gap(px(BUTTON_GAP))
            .overflow_hidden()
            .bg(hsla(t.bg))
            .children(ground)
            .when(!stays && !maximized, |d| d.invisible().group_hover(HEADER, |s| s.visible()))
            .child(on_hover(more, alone || twice))
            .children(maximize)
            .child(on_hover(close, alone))
    }

    /// Whether the menu open now is pane `id`'s.
    fn header_menu_open(&self, id: PaneId, cx: &App) -> bool {
        let open = self.overlay.read(cx).open_menu_id();
        open.is_some_and(|menu| self.menu_of == Some((id, menu)))
    }

    /// The window's overlay changed: once a pane's menu is no longer the open one, its header's
    /// buttons go again.
    pub(super) fn header_menu_closed(&mut self, cx: &mut Context<Self>) {
        let Some((pane, menu)) = self.menu_of else { return };
        if self.overlay.read(cx).open_menu_id() != Some(menu) {
            self.menu_of = None;
            self.redraw_header(pane, cx);
        }
    }

    /// The icon and the name: the inline field while it is being renamed, else `title`, which a
    /// double-click on a terminal's renames. Resting on them says what the header leaves out. While
    /// the header's buttons show, which they always do on a maximized pane and on the active one,
    /// the name is cut before them: they and the mark take `buttons` px of the
    /// header's end.
    fn render_name(
        &self,
        id: PaneId,
        kind: PaneMark,
        title: SharedString,
        buttons: f32,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = header_icon(kind, t);
        if let Some(Rename { field, .. }) = self.renaming.as_ref().filter(|_| self.renames(id)) {
            // Room for a long name, less where the header has none.
            let field = div()
                .debug_selector(move || format!("pane-rename-{id}"))
                .ml(px(ICON_GAP))
                .w(px(240.0))
                .min_w(px(0.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(field.clone());
            return row.child(field).into_any_element();
        }
        let card = self.drags.pane_bounds.get(&id).map(|spot| spot.bounds.get().size.width);
        let taken = 2.0 * HEADER_PAD + HEADER_ICON + 2.0 * ICON_GAP + buttons;
        let most = card
            .map_or(px(f32::MAX), |card| (card - trunkr_ui::line() * 2.0 - px(taken)).max(px(0.0)));
        let back = self.maximized_in_tab() == Some(id) && self.others_in_tab() > 0;
        let shown = back || self.keeps_buttons(id) || self.header_menu_open(id, cx);
        let whole = cut_line(title.clone());
        let short = cut_line(title.clone()).absolute().top_0().left_0().w_full().max_w(most);
        let name = header_name(id)
            .relative()
            .child(match shown {
                true => whole.invisible(),
                false => whole.group_hover(HEADER, |s| s.invisible()),
            })
            .child(match shown {
                true => short,
                false => short.invisible().group_hover(HEADER, |s| s.visible()),
            });
        let name = name.when(self.panes.contains_key(&id), |d| {
            d.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.begin_rename(id, window, cx);
                }
            }))
        });
        header_named(id, title, row.child(name), cx.weak_entity()).into_any_element()
    }

    /// Where pane `id` is, by name (`labelFromCwd`): the folder it works in; an SSH pane's target.
    pub(super) fn folder_label(&self, id: PaneId) -> Option<String> {
        let p = self.panes.get(&id)?;
        Some(match &p.ssh_label {
            Some(target) => target.clone(),
            None => label_from_cwd(&p.git.works_in(&p.cwd).to_string_lossy()),
        })
    }

    /// The menu key, Shift+F10: the menu of the pane with the keyboard, where its button is; over
    /// marked text in a terminal the text's. In a list it is the list's own key.
    pub(super) fn open_pane_menu(
        &mut self,
        _: &super::OpenPaneMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let beside = self.open.settings.is_some()
            || self.list_has_keys(window).is_some()
            || self.side.has_keys(window, cx);
        if !beside && self.overview_menu(window, cx) {
            return;
        }
        if beside || !self.panes_in_front() || !self.on_screen.contains(&self.active) {
            return cx.propagate();
        }
        if let Some(pane) = self.panes.get(&self.active)
            && pane.view.update(cx, |view, cx| view.open_menu_of_marked(window, cx))
        {
            return;
        }
        self.list_off_header(window, cx, |ws, at, cx| ws.header_menu_items(ws.active, at, cx));
    }

    /// `items` as a list off the header of the pane with the keyboard, at its right. Whether it
    /// opened.
    pub(super) fn list_off_header(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        items: impl FnOnce(&Self, gpui::Point<Pixels>, &mut Context<Self>) -> Vec<MenuItem>,
    ) -> bool {
        let spot = self.drags.pane_bounds.get(&self.active);
        let Some(spot) = spot.filter(|_| self.on_screen.contains(&self.active)) else {
            return false;
        };
        let (card, high) = (spot.bounds.get(), px(crate::theme::frame(cx).header_h));
        let header = gpui::Bounds::new(card.origin, gpui::size(card.size.width, high));
        let items = items(self, header.bottom_right(), cx);
        if items.is_empty() {
            return false;
        }
        let under = (header, trunkr_ui::Align::Right);
        trunkr_ui::open_dropdown_off(window, cx, MenuFamily::Floating, under, items);
        self.note_header_menu(self.active, cx);
        true
    }

    /// The pane's menu, under its More button or at a right-click on its header.
    pub(super) fn open_header_menu(
        &mut self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.header_menu_items(pane, at, cx);
        open_dropdown(window, cx, MenuFamily::Floating, at, items);
        self.note_header_menu(pane, cx);
    }

    /// `pane`'s header in this window keeps its buttons while its menu is open.
    fn note_header_menu(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let open = self.overlay.read(cx).open_menu_id();
        let here = !self.detached.panes.contains_key(&pane);
        self.menu_of = open.filter(|_| here).map(|menu| (pane, menu));
        self.redraw_header(pane, cx);
    }

    /// The pane's menu (#578): what pane it is, the ways to split it as pictures, then the pane
    /// itself, its agent, its checkout, what restarts its terminal, and Close. What could not do
    /// anything here is left out. The shortcuts are the live
    /// ones: the press that opened the menu made this pane the active one they act on.
    pub(super) fn header_menu_items(
        &self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        self.pane_menu(pane, at, false, cx)
    }

    /// [`Self::header_menu_items`] for the pane's row in the sidebar, whose tab may not be on screen:
    /// what is done to the pane brings it up first, and it is renamed in its row.
    pub(super) fn row_menu_items(
        &self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        self.pane_menu(pane, at, true, cx)
    }

    fn pane_menu(
        &self,
        pane: PaneId,
        at: gpui::Point<Pixels>,
        in_row: bool,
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
                    if in_row {
                        ws.pick_pane_row(pane, false, window, cx);
                    }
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
                    if in_row {
                        ws.pick_pane_row(pane, false, window, cx);
                    }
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
        // A pane in its own window sits in no tab: it has no tab to lay out, and is out already.
        // Its header there takes no name either, only its row here does.
        let detached = self.detached.panes.contains_key(&pane);
        let terminal = self.panes.contains_key(&pane);
        let mut items = vec![self.menu_title(pane, cx)];
        if !detached {
            let right = lay(|ws, window, cx| ws.split(Dir::Row, window, cx));
            let down = lay(|ws, window, cx| ws.split(Dir::Column, window, cx));
            let tip = |text, action| chords.labeled(text, action);
            let mut tiles = vec![
                Tile::new(
                    icons::ART_RIGHT,
                    "Right",
                    tip("Split right", KeyAction::SplitRow),
                    right,
                ),
                Tile::new(icons::ART_DOWN, "Down", tip("Split down", KeyAction::SplitCol), down),
            ];
            if Flags::this_build().browser_pane {
                let browser = lay(|ws, window, cx| ws.split_browser(&SplitBrowser, window, cx));
                let tip = "A web page beside this pane";
                tiles.push(Tile::new(icons::ART_BROWSER, "Browser", tip, browser));
            }
            // A terminal's, and a block's that has a window of its own (#940): a browser pane has
            // none.
            let block = self.block_of(pane);
            if terminal || block.is_some_and(|block| super::block_pane::stays(block).is_none()) {
                let out = on(|ws, pane, at, window, cx| ws.tear_off(pane, at, window, cx));
                tiles.push(Tile::new(icons::ART_WINDOW, "Window", "Move to a new window", out));
            }
            items.push(MenuItem::Tiles(tiles));
        }
        items.push(MenuItem::Separator);
        // What holds its agent up.
        let quiet = self.quiet_items(pane, cx);
        if !quiet.is_empty() {
            items.extend(quiet);
            items.push(MenuItem::Separator);
        }
        // What it waits for, while it has ended.
        if let Some(label) = self.starts_again(pane) {
            let again = on(|ws, pane, _, window, cx| ws.start_again(pane, window, cx));
            items.push(MenuItem::item(label, again).icon(icons::RELOAD));
        }
        if detached {
            let back = on(|ws, pane, _, _, cx| ws.bring_back(pane, cx));
            items.push(MenuItem::item("Bring back to the tab", back).icon(icons::BRING_BACK));
        }
        // A browser pane's title is the page's.
        if terminal && (in_row || !detached) {
            let this = this.clone();
            let in_its_row = move |window: &mut Window, cx: &mut gpui::App| {
                let _ = this.update(cx, |ws, cx| {
                    // The overview has no row to type a name into: its header does, or, of one out
                    // in a window of its own, the row beside the panes.
                    if ws.on_overview() && ws.detached.panes.contains_key(&pane) {
                        ws.leave_overview(window, cx);
                    } else if ws.on_overview() {
                        ws.pick_pane_row(pane, false, window, cx);
                        return ws.begin_rename(pane, window, cx);
                    }
                    ws.rename_in_row(pane, window, cx)
                });
            };
            let rename = match in_row {
                true => MenuItem::item("Rename\u{2026}", in_its_row),
                false => MenuItem::item(
                    "Rename\u{2026}",
                    on(|ws, pane, _, window, cx| ws.begin_rename(pane, window, cx)),
                ),
            };
            items.push(rename.icon(icons::PENCIL));
        }
        if !detached {
            let mut arrange = Vec::new();
            let tab = self.tabs.tab_of(pane).and_then(|index| self.tabs.tab(index));
            let tree = tab.map_or(self.tabs.active(), |tab| &tab.tree);
            if layout::panes(tree).len() > 1 {
                let even = MenuItem::item(
                    "Even out panes",
                    lay(|ws, window, cx| ws.even_panes(&EvenPanes, window, cx)),
                )
                .tip("Reset every divider in this tab to an even split");
                arrange.push(with_chord(even.icon(icons::EVEN), KeyAction::Even));
            }
            if tree::can_flip_split(tree, &layout::leaf_id(pane)) {
                let tip = "Turn the split this pane sits in: side-by-side \u{2194} stacked";
                let flip = MenuItem::item(
                    "Flip split",
                    lay(|ws, window, cx| ws.flip_split(&FlipSplit, window, cx)),
                )
                .tip(tip);
                arrange.push(with_chord(flip.icon(icons::TURN), KeyAction::FlipSplit));
            }
            if !arrange.is_empty() {
                items.push(MenuItem::submenu("Arrange", arrange).icon(icons::LAYOUT));
            }
        }
        // Its agent.
        items.extend(self.later_items(pane, cx));
        items.extend(self.view_item(pane, cx));
        items.extend(self.model_item(pane, cx));
        if terminal && !detached {
            // The saved prompts, to put one into this pane (#355).
            let prompts = MenuItem::item(
                "Prompts\u{2026}",
                on(|ws, pane, _, window, cx| ws.show_prompts(pane, window, cx)),
            )
            .tip("Put a saved prompt into this pane");
            items.push(with_chord(prompts.icon(icons::PROMPT), KeyAction::Prompts));
        }
        // Where its conversation goes on: under another account, or with another agent.
        if let Some(agent) = self.agent_of(pane, cx)
            && let Some(value) = self.account_value(pane, cx)
        {
            let row = self.account_menu("Switch account", agent.id, pane, cx);
            items.push(row.icon(icons::PERSON).right(tag_text(&value)));
        }
        if terminal && !detached {
            items.extend(self.continue_item(pane, cx));
        }
        // Its checkout.
        let folder = self.local_folder(pane).map(|folder| {
            let this = this.clone();
            let copy = move |_: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(folder.clone()));
                let _ = this.update(cx, |ws, cx| ws.hint(pane, "Copied", false, cx));
            };
            MenuItem::item("Copy path", copy).icon(icons::COPY)
        });
        let project = self.make_project_item(pane, cx);
        let mut rows: Vec<MenuItem> =
            [project, self.git_item(pane, cx), folder].into_iter().flatten().collect();
        // What restarts the terminal, after a question that says so.
        if let Some(value) = self.connection_value(pane) {
            let list = self.connection_list(pane, cx);
            let row = MenuItem::submenu("Connection", list).icon(icons::SERVER);
            rows.push(row.right(tag_text(&value)));
        }
        let first = on(|ws, pane, _, window, cx| ws.close_pane_of(pane, window, cx));
        let close = {
            let this = this.clone();
            move |window: &mut Window, cx: &mut gpui::App| {
                // From the overview it goes without a visit: the others stay in view.
                let wall = this.upgrade().is_some_and(|ws| ws.read(cx).on_overview());
                match this.upgrade().filter(|_| wall) {
                    Some(ws) => ws.update(cx, |ws, cx| ws.close_pane_of(pane, window, cx)),
                    None => first(window, cx),
                }
            }
        };
        let close = MenuItem::item("Close pane", close);
        let close = close.icon(icons::CLOSE).danger();
        // A torn-off window has none of the workspace's keys: there Alt+W goes to the shell.
        let close = if detached { close } else { with_chord(close, KeyAction::ClosePane) };
        for section in [rows, vec![close]] {
            // Nothing of its own above: the line under the title is there.
            if !section.is_empty() && !matches!(items.last(), Some(MenuItem::Separator)) {
                items.push(MenuItem::Separator);
            }
            items.extend(section);
        }
        items
    }

    /// What pane `pane` is, over its menu's rows: its mark and its name, and faint what the name
    /// leaves out: its agent with the model and the account, else the folder it is in; a page's
    /// address.
    fn menu_title(&self, pane: PaneId, cx: &App) -> MenuItem {
        let mark = self.pane_mark(pane, cx);
        let name = self.pane_label(pane, cx);
        let mut said: Vec<String> = Vec::new();
        if let (Some(agent), Some(p)) = (self.agent_of(pane, cx), self.panes.get(&pane)) {
            said.push(agent.name.to_owned());
            if agent.id == trunkr_pulse::Agent::Claude.name() {
                said.extend(p.agent.model.clone());
            }
            said.extend(self.account_value(pane, cx).or_else(|| p.ssh_label.clone()));
        }
        let says = |part: &String| !part.is_empty() && part.as_str() != name.as_ref();
        said.retain(says);
        if said.is_empty() {
            let page = self.browser_view_of(pane).map(|page| page.read(cx).url().to_owned());
            said.extend(page.or_else(|| self.place_in(pane)).filter(says));
        }
        let title = MenuItem::title(name, move |t| mark.draw_own(TITLE_MARK, t.text, t));
        match said.is_empty() {
            true => title,
            false => title.under(said.join(" \u{b7} ")),
        }
    }

    /// The folder terminal pane `pane` is in, as its menu says it, and on a server that one's name.
    fn place_in(&self, pane: PaneId) -> Option<String> {
        let p = self.panes.get(&pane)?;
        Some(match &p.ssh_label {
            Some(server) => match p.launch.ssh_folder.as_deref() {
                Some(folder) => format!("{server} \u{b7} {}", visible_name(folder)),
                None => server.clone(),
            },
            // The program in the pane says it, so it may hold what would draw lines of its own.
            None => self.shown_folder(&p.git.works_in(&p.cwd).to_string_lossy()),
        })
    }

    /// The folder terminal pane `pane` is in, as text: `None` on an SSH pane, whose folder is not
    /// on this machine, and for one no line of text can hold (a shell may name any folder).
    fn local_folder(&self, pane: PaneId) -> Option<String> {
        self.panes.get(&pane).filter(|p| p.launch.ssh.is_none())?;
        let folder = self.pane_folder(pane)?.to_str()?.to_owned();
        (!folder.is_empty() && !folder.contains(char::is_control)).then_some(folder)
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
        let over = e.bounds.contains(&e.event.position);
        let dragged = e.drag(cx).pane;
        let tree = self.tabs.active();
        let same_tab = layout::contains(tree, dragged) && layout::contains(tree, target);
        self.drags.shift |= e.event.modifiers.shift;
        let takes = accepts_drop(self.drags.shift, Some(dragged), target, same_tab);
        let at = e.event.position;
        let zone = match over && takes {
            true => Some(drop_target_for(rect_of(e.bounds), at.x.into(), at.y.into())),
            // One of another tab, by its row: it joins at a side, as a whole tab does.
            false if over && !self.drags.shift && self.is_elsewhere(dragged) => {
                nearest_edge(rect_of(e.bounds), at.x.into(), at.y.into()).map(DropZone::Edge)
            }
            false => None,
        };
        self.hint_drop(target, zone, cx);
    }

    /// Whether `pane` is in a tab that is not the one on screen.
    fn is_elsewhere(&self, pane: PaneId) -> bool {
        self.tabs.tab_of(pane).is_some_and(|tab| tab != self.tabs.active_index())
    }

    /// How a pane goes with the mouse, by its header or its row. The pages of the browser panes make
    /// room meanwhile.
    pub(super) fn pane_in_hand(
        cx: &mut Context<Self>,
    ) -> impl Fn(
        &PaneDrag,
        gpui::Point<Pixels>,
        &mut Window,
        &mut App,
    ) -> gpui::Entity<trunkr_ui::AtPointer>
    + 'static {
        let workspace = cx.weak_entity();
        move |drag, grab, window, cx| {
            let _ = workspace.update(cx, |this, cx| {
                this.start_header_drag(InHand::Pane(drag.pane), window);
                cx.notify();
            });
            trunkr_ui::drag_chip(drag.clone(), grab, cx)
        }
    }

    /// What is dragged would do `zone` on pane `target`, or nothing.
    fn hint_drop(&mut self, target: PaneId, zone: Option<DropZone>, cx: &mut Context<Self>) {
        if zone.is_none() && self.drags.drop_hint.is_some_and(|(p, _)| p != target) {
            // Another pane holds the hint; this one leaves it alone.
            return;
        }
        let next = zone.map(|zone| (target, zone));
        if next != self.drags.drop_hint {
            self.drags.drop_hint = next;
            cx.notify();
        }
    }

    /// How a tab goes with the mouse. The pages of the browser panes make room meanwhile.
    pub(super) fn tab_chip_in_hand(
        cx: &mut Context<Self>,
    ) -> impl Fn(
        &DraggedTab,
        gpui::Point<Pixels>,
        &mut Window,
        &mut App,
    ) -> gpui::Entity<trunkr_ui::AtPointer>
    + 'static {
        let workspace = cx.weak_entity();
        move |tab, grab, window, cx| {
            let _ = workspace.update(cx, |this, cx| {
                this.drags.tab = true;
                this.start_header_drag(InHand::Tab(tab.key), window);
                cx.notify();
            });
            trunkr_ui::drag_chip(tab.clone(), grab, cx)
        }
    }

    /// A dragged tab moves over pane `target`: the side its panes would join at. The tab in front
    /// has nowhere to go on its own panes, nor has one whose panes are all out in windows of theirs.
    fn drag_tab_over_pane(
        &mut self,
        target: PaneId,
        e: &DragMoveEvent<DraggedTab>,
        cx: &mut Context<Self>,
    ) {
        let at = e.event.position;
        let from = self.tabs.index_of_key(e.drag(cx).key);
        let joins = from.filter(|&from| from != self.tabs.active_index());
        let joins = joins.and_then(|from| self.tabs.tab(from));
        let joins = joins.is_some_and(|tab| !layout::panes(&tab.tree).is_empty());
        let zone = (joins && e.bounds.contains(&at))
            .then(|| nearest_edge(rect_of(e.bounds), at.x.into(), at.y.into()))
            .flatten();
        self.hint_drop(target, zone.map(DropZone::Edge), cx);
    }

    /// A tab let go on pane `target`: its panes join at the side the preview showed, their programs
    /// running on, and the tab is gone. The one that was active in it is the active one here.
    pub(super) fn drop_tab_on_pane(
        &mut self,
        key: TabKey,
        target: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let hint = self.drags.drop_hint.take().filter(|(p, _)| *p == target);
        let Some((_, DropZone::Edge(edge))) = hint else { return };
        let Some(from) = self.tabs.index_of_key(key) else { return };
        let Some(tab) = self.tabs.tab(from) else { return };
        let (moved, first) = (layout::panes(&tab.tree), self.last_active(&tab.tree));
        let place = self.place_of_tab(from);
        if !self.tabs.join_tab(from, target, edge) {
            return trunkr_ui::flash_refused(window, cx, super::NO_ROOM);
        }
        // It stayed for a pane that is out in its own window: no longer what was saved, which would
        // else lose the panes that joined.
        if let Some(left) = self.tabs.index_of_key(key)
            && self.tabs.tab(left).is_some_and(|tab| tab.workspace_id.is_some())
        {
            self.tabs.set_place(left, place);
            self.tabs.set_workspace(left, None);
        }
        for pane in &moved {
            self.maximized.remove(pane);
        }
        self.restore();
        if let Some(first) = first {
            self.activate(first, window, cx);
        }
        self.tab_went(cx);
    }

    /// A pane let go on pane `target`: swap the two, or move `dragged` to the edge the preview
    /// showed, out of another tab too. The dragged pane stays the active one. A refused drop is not
    /// taken, so a Shift-drag still tears the pane off.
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
        let comes = self.is_elsewhere(dragged);
        let moved = match zone {
            DropZone::Swap => self.tabs.swap(dragged, target),
            DropZone::Edge(edge) => {
                (!comes || self.tabs.move_pane(dragged, self.tabs.active_index(), target))
                    && self.tabs.move_to_edge(dragged, target, edge)
            }
        };
        if moved {
            if comes {
                self.maximized.remove(&dragged);
                self.tab_went(cx);
            }
            self.activate(dragged, window, cx);
        }
        cx.notify();
    }
}

fn rect_of(b: Bounds<Pixels>) -> Rect {
    Rect {
        x: b.origin.x.into(),
        y: b.origin.y.into(),
        w: b.size.width.into(),
        h: b.size.height.into(),
    }
}

/// A theme's `paneHeader` fill (#997), the header's first child: its top corners are the
/// card's inside ones.
fn header_fill(cx: &gpui::App) -> Option<Div> {
    let fill = crate::theme::style(cx).pane_header.as_ref()?;
    let top = trunkr_ui::inner_rpx(CARD_RADIUS);
    let corners = gpui::Corners { top_left: top, top_right: top, ..gpui::Corners::default() };
    Some(trunkr_ui::fill_layer(fill, corners).debug_selector(|| "pane-header-fill".into()))
}

/// The left end of a pane's header: its icon.
pub(super) fn header_icon(kind: PaneMark, t: &ChromeTheme) -> Div {
    let icon = div().flex_none().child(kind.draw_own(HEADER_ICON, t.text_faint, t));
    div().flex().items_center().min_w(px(0.0)).child(icon)
}

/// The place of the name after a header's icon.
pub(super) fn header_name(id: PaneId) -> Stateful<Div> {
    div()
        .id(("pane-title", id))
        .debug_selector(move || format!("pane-title-{id}"))
        .ml(px(ICON_GAP))
        .min_w(px(0.0))
}

/// A name on one line, cut where it does not fit.
pub(super) fn cut_line(name: SharedString) -> Div {
    div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(name)
}

/// A header's icon and name (`row`). Resting on them says what the header leaves out
/// ([`Workspace::header_tip`]), the whole `title` first where it is cut.
pub(super) fn header_named(
    id: PaneId,
    title: SharedString,
    row: Div,
    workspace: WeakEntity<Workspace>,
) -> Tip {
    Tip::made(("pane-name", id), row, move |at, window, cx| {
        let icon = px(HEADER_ICON + ICON_GAP);
        let room = Bounds::new(at.origin + point(icon, px(0.0)), at.size - size(icon, px(0.0)));
        let cut = trunkr_ui::overflows(&title, room, window).then(|| title.to_string());
        let said = workspace.read_with(cx, |ws, cx| ws.header_tip(id, cut, cx));
        said.unwrap_or_default().into()
    })
    // The weight here: the tooltip measures the name in it.
    .font_weight(FontWeight::SEMIBOLD)
    .min_w(px(0.0))
}

/// A header's `name` and the slot after it with what the pane has to say. That shows for a moment
/// and may want an answer, so where both do not fit it is the name that is cut, down to its icon.
pub(super) fn name_and_hint(name: impl IntoElement, hint: Option<Div>) -> (Div, Div) {
    let said = hint.is_some();
    let name = div().flex().min_w(px(HEADER_ICON)).when(said, |d| d.flex_shrink(1e6)).child(name);
    let slot = div().flex().flex_1().min_w(px(0.0)).when(said, |d| d.flex_auto()).children(hint);
    (name, slot)
}

/// A header's hint, plain text after the name, whole on hover where it is cut.
pub(super) fn render_hint(
    id: PaneId,
    (text, kind): (SharedString, HintKind),
    t: &ChromeTheme,
) -> Div {
    let colour = match kind {
        HintKind::Plain | HintKind::Handoff => t.text_dim,
        HintKind::Refused => t.warning,
    };
    div()
        .debug_selector(move || format!("pane-hint-{id}"))
        .flex()
        .min_w(px(0.0))
        .pl(px(12.0))
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(colour))
        .child(trunkr_ui::cut_text(("pane-hint", id), text))
}

/// What dims a card while the pointer is over another pane's question (#557): the dialogs'
/// backdrop colour. It takes no mouse: the pane under it works as ever.
fn ask_dim() -> Div {
    div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .rounded(trunkr_ui::inner_rpx(CARD_RADIUS))
        .bg(hsla(trunkr_ui::backdrop()))
}

/// A line just inside a card's frame (`box-shadow: inset 0 0 0 <w>px`).
fn inset_line(width: f32, colour: Rgba) -> Div {
    div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .rounded(trunkr_ui::inner_rpx(CARD_RADIUS))
        .border(px(width))
        .border_color(hsla(colour))
}

/// The half of a pane an edge drop gives the dragged pane: tinted, a 2 px line round it, the
/// card's radius on the corners it shares with it.
fn edge_preview(edge: Edge, t: &ChromeTheme) -> Div {
    let r = trunkr_ui::inner_rpx(CARD_RADIUS);
    let half = div()
        .absolute()
        .bg(hsla(t.text.with_alpha(0.14)))
        .border(px(2.0))
        .border_color(hsla(t.ring()));
    match edge {
        Edge::Left => half.left_0().top_0().bottom_0().w(relative(0.5)).rounded_l(r),
        Edge::Right => half.right_0().top_0().bottom_0().w(relative(0.5)).rounded_r(r),
        Edge::Top => half.left_0().right_0().top_0().h(relative(0.5)).rounded_t(r),
        Edge::Bottom => half.left_0().right_0().bottom_0().h(relative(0.5)).rounded_b(r),
    }
}

/// Whether a pane drawn at `card` is wide enough for its header to have its buttons beside the name.
fn has_room(card: Bounds<Pixels>) -> bool {
    card.size.width >= px(260.0)
}

/// What a pane drawn at `card` has room for of its servers' addresses.
fn server_room(card: Bounds<Pixels>) -> Room {
    Room::of(f32::from(card.size.width))
}

/// How wide and high a pane header's button is: the header's height less 8 px (#1189), 20 at least.
fn header_side(frame: &FrameMetrics) -> f32 {
    (frame.header_h - 8.0).max(20.0)
}

/// The maximize button of a pane that hides the `others` of its tab: it says so, and stays.
fn back_to_all(
    id: PaneId,
    others: usize,
    tip: SharedString,
    frame: &FrameMetrics,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let row = div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(BACK_W))
        .gap(px(5.0))
        .px(px(6.0))
        .h_full()
        .text_size(px(tokens::UI_FONT_XS))
        .text_color(hsla(t.text_dim))
        .group_hover("pane-btn", |s| s.text_color(hsla(t.text)))
        .child(
            icon(icons::MAXIMIZE, 14.0)
                .text_color(hsla(t.text_dim))
                .group_hover("pane-btn", |s| s.text_color(hsla(t.text))),
        )
        .child(format!("{others} more"));
    div()
        .id(("max", id))
        .group("pane-btn")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex_none()
        .h(px(header_side(frame)))
        .rounded(trunkr_ui::rpx(5.0))
        .cursor_pointer()
        .hover(|s| s.bg(hsla(t.hover)))
        .child(Tip::new(("max-tip", id), tip, row).h_full())
}
/// A pane header's button. A press on it is a click, never the start of a header drag.
pub(super) fn header_button(
    id: impl Into<ElementId>,
    glyph: &'static [u8],
    tip: impl Into<SharedString>,
    frame: &FrameMetrics,
    t: &ChromeTheme,
) -> Stateful<Div> {
    let side = header_side(frame);
    let id = id.into();
    let tip_id = ElementId::Name(format!("{id:?}-tip").into());
    div()
        .id(id)
        .group("pane-btn")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(trunkr_ui::rpx(5.0))
        .cursor_pointer()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::pane::Shell;
    use gpui::{Bounds, Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::Value;
    use trunkr_core::layout::Tabs;
    use trunkr_core::own_login::OWN_LOGIN;
    use trunkr_core::shell::PaneLaunch;

    /// Two panes side by side, both named `abcdefghij`, whose shells never started.
    fn two_panes(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        two_panes_with(cx, Value::Null)
    }

    /// [`two_panes`] with these `claudeAccounts` in the config (none for `Null`).
    fn two_panes_with(
        cx: &mut TestAppContext,
        accounts: Value,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let mut file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        if !accounts.is_null() {
            file.config.insert("claudeAccounts".into(), accounts);
        }
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The panes' ptys have threads of their own (see the title bar's tests).
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> =
                vec![(1, PaneLaunch::default()), (2, PaneLaunch::default())];
            let mut tabs = Tabs::new(&ids);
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

    /// WHEN the user clicks into the field of a chat beside the active pane THEN that chat's pane is
    /// the active one, and what they type goes into that field.
    #[gpui::test]
    fn a_click_into_another_chats_field_makes_its_pane_the_active_one(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let folder = tempfile::tempdir().unwrap();
        let claude = trunkr_core::agents::find("claude").unwrap();
        let chats = [1, 2].map(|id| {
            cx.update(|_, cx| {
                let cwd = folder.path().to_path_buf();
                let chat =
                    cx.new(|cx| crate::chat_pane::ChatView::new(claude, cwd, None, 13.0, cx));
                let pane = view.read(cx).panes[&id].view.clone();
                pane.update(cx, |pane, cx| pane.show_chat(chat.clone(), cx));
                chat
            })
        });
        change_active(&view, 1, cx);
        draw(cx);
        // The last one drawn is the right pane's.
        let send = cx.debug_bounds("chat-send").expect("no field");
        let right = bounds("pane-title", 2, cx).left();
        assert!(send.left() > right, "it is the left pane's");
        let field = gpui::point((right + send.left()) / 2.0, send.top() - px(16.0));
        cx.simulate_click(field, NONE);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| view.read(cx).active), 2);
        cx.simulate_input("here");
        let typed = chats.map(|chat| cx.update(|_, cx| chat.read(cx).unsent(cx).draft.text));
        assert_eq!(typed, ["", "here"]);
    }

    /// Where `<what>-<pane>` was last drawn.
    fn bounds(what: &str, pane: PaneId, cx: &mut VisualTestContext) -> Bounds<Pixels> {
        // gpui's selectors are 'static; a few leaked bytes per lookup.
        cx.debug_bounds(format!("{what}-{pane}").leak()).expect("it is drawn")
    }

    const NONE: Modifiers =
        Modifiers { control: false, alt: false, shift: false, platform: false, function: false };

    /// Where pane `pane`'s header button `what` is drawn; `None` while it does not show.
    fn button(what: &str, pane: PaneId, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.debug_bounds(format!("pane-{what}-{pane}").leak())
    }

    /// Pane `id`'s agent works.
    fn set_working(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        let works = trunkr_pulse::PulseInfo {
            status: trunkr_pulse::Status::Working,
            label: "Editing".into(),
            detail: Some("main.rs".into()),
            ..Default::default()
        };
        cx.update(|_, cx| {
            let pane = view.read(cx).panes[&id].view.clone();
            pane.update(cx, |pane, cx| pane.set_status(works, cx));
        });
        cx.run_until_parked();
    }

    /// #754: the active pane shows by its frame alone; the other pane's is the plain border.
    #[gpui::test]
    fn the_active_pane_shows_by_its_frame_alone(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let active = ws.active;
                let other = if active == 1 { 2 } else { 1 };
                let t = *chrome(cx);
                assert_eq!(ws.card_look(active, &t, cx).border, t.active_frame());
                assert_eq!(ws.card_look(other, &t, cx).border, t.border);
            })
        });
    }

    /// WHEN the pointer is elsewhere THEN the active pane's header shows its buttons, left of the
    /// state's mark, and a hint ends before them; WHEN the pane is too narrow for them, or not the
    /// active one, THEN it shows none.
    #[gpui::test]
    fn the_active_panes_buttons_stay_where_there_is_room(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let id = cx.update(|_, cx| view.read(cx).active);
        set_working(&view, id, cx);
        let drawn = |w: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(w), px(400.0)));
            let below = bounds("pane-terminal", id, cx).center();
            cx.simulate_mouse_move(below, None, NONE);
            // Whether there is room is known once the pane was drawn at its new width.
            draw(cx);
            draw(cx);
        };
        drawn(1000.0, cx);
        for what in ["more", "max", "close"] {
            assert!(button(what, id, cx).is_some(), "no {what} at rest");
            assert_eq!(button(what, 3 - id, cx), None, "{what} of the other pane");
        }
        let long = "a hint that is a good deal longer than all of the header it stands in has room";
        view.update(cx, |ws, cx| ws.hint(id, format!("{long}, {long}"), false, cx));
        draw(cx);
        let (more, close) = (button("more", id, cx).unwrap(), button("close", id, cx).unwrap());
        assert!(bounds("pane-hint", id, cx).right() <= more.left(), "the hint is under them");
        assert!(close.right() <= bounds("pane-mark", id, cx).left(), "over the mark");
        drawn(260.0, cx);
        assert_eq!(button("more", id, cx), None, "in a narrow pane");
        drawn(1000.0, cx);
        change_active(&view, 3 - id, cx);
        assert_eq!(button("more", id, cx), None, "of the pane that was active");
        assert!(button("more", 3 - id, cx).is_some(), "the active pane has none");
        // A page's address has a menu button at its end already.
        if trunkr_core::flags::Flags::this_build().browser_pane {
            cx.simulate_resize(gpui::size(px(2000.0), px(400.0)));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.split_browser(&super::super::SplitBrowser, window, cx))
            });
            cx.run_until_parked();
            draw(cx);
            draw(cx);
            let page = cx.update(|_, cx| view.read(cx).active);
            assert!(cx.update(|_, cx| view.read(cx).is_browser(page)));
            assert_eq!(button("more", page, cx), None, "two menu buttons");
            assert!(button("close", page, cx).is_some(), "a page has no close at rest");
        }
    }

    /// Pane `id` becomes the active one.
    fn change_active(view: &Entity<Workspace>, id: PaneId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.activate(id, window, cx)));
        draw(cx);
    }

    /// WHEN the pointer is elsewhere THEN a header shows its icon, its name and its state's mark
    /// and no button; WHEN it comes onto the header THEN the buttons are there, over what lies
    /// there, and neither the name nor the mark moves.
    #[gpui::test]
    fn a_header_shows_its_buttons_under_the_pointer(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let id = cx.update(|_, cx| 3 - view.read(cx).active);
        set_working(&view, id, cx);
        for w in [1000.0, 260.0] {
            cx.simulate_resize(gpui::size(px(w), px(400.0)));
            let below = bounds("pane-terminal", id, cx).center();
            cx.simulate_mouse_move(below, None, NONE);
            draw(cx);
            assert_eq!(button("more", id, cx), None, "at {w} px a button at rest");
            let at_rest = (bounds("pane-title", id, cx), bounds("pane-mark", id, cx));
            cx.simulate_mouse_move(at_rest.0.center(), None, NONE);
            draw(cx);
            let more = button("more", id, cx).expect("no button under the pointer");
            let close = button("close", id, cx).expect("no close under the pointer");
            assert!(more.right() <= close.left(), "at {w} px: {more:?} {close:?}");
            assert!(close.right() <= at_rest.1.left(), "at {w} px the close covers the mark");
            let now = (bounds("pane-title", id, cx), bounds("pane-mark", id, cx));
            assert_eq!(now, at_rest, "at {w} px the hover moved something");
        }
    }

    /// WHEN a pane's header is pressed THEN the pane has the keyboard, and WHEN its name is being
    /// typed THEN a press into the field leaves the keys there.
    #[gpui::test]
    fn a_press_on_a_header_gives_its_pane_the_keys(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        draw(cx);
        let has_keys = |id: PaneId, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let handle = view.read(cx).panes[&id].view.read(cx).focus_handle().clone();
                handle.is_focused(window)
            })
        };
        for id in [1, 2] {
            let header = bounds("pane-title", id, cx).center();
            cx.simulate_click(header, NONE);
            draw(cx);
            assert!(has_keys(id, cx), "pane {id} is active without the keys");
        }
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename(2, window, cx)));
        draw(cx);
        let field = bounds("pane-rename", 2, cx).center();
        cx.simulate_click(field, NONE);
        draw(cx);
        assert!(!has_keys(2, cx), "the press took the keys from the name being typed");
        assert!(cx.update(|_, cx| view.read(cx).renames(2)), "the press ended the typing");
    }

    /// WHEN a double-click on a pane's name renames it THEN the field has room to type in, and the
    /// header has no button and no hint beside it.
    #[gpui::test]
    fn a_name_being_typed_has_the_header_to_itself(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let id = cx.update(|_, cx| view.read(cx).active);
        draw(cx);
        let name = bounds("pane-title", id, cx).center();
        cx.simulate_mouse_move(name, None, NONE);
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.begin_rename(id, window, cx)));
        view.update(cx, |ws, cx| ws.hint(id, "Copied", false, cx));
        draw(cx);
        let field = bounds("pane-rename", id, cx);
        assert_eq!(field.size.width, px(240.0));
        assert_eq!(button("more", id, cx), None, "a button beside the field");
        assert!(cx.debug_bounds(format!("pane-hint-{id}").leak()).is_none(), "a hint beside it");
        cx.simulate_resize(gpui::size(px(260.0), px(400.0)));
        draw(cx);
        let narrow = bounds("pane-rename", id, cx);
        assert!(
            narrow.right() <= bounds("pane-terminal", id, cx).right(),
            "{narrow:?} leaves its pane"
        );
    }

    /// WHEN × is pressed on a pane and the question's Close THEN it is gone, the pane in front stays
    /// that, and the way back is offered. A double click on × asks as one does.
    #[gpui::test]
    fn a_close_asks_and_offers_the_way_back(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::pulse::tests::setup(cx, 2);
        let front = cx.update(|_, cx| view.read(cx).active);
        let id = 3 - front;
        draw(cx);
        let name = bounds("pane-title", id, cx).center();
        cx.simulate_mouse_move(name, None, NONE);
        draw(cx);
        let close = button("close", id, cx).expect("no close under the pointer");
        cx.simulate_click(close.center(), NONE);
        draw(cx);
        cx.simulate_event(gpui::MouseDownEvent {
            position: close.center(),
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_mouse_up(close.center(), gpui::MouseButton::Left, NONE);
        draw(cx);
        let asked = cx.update(|_, cx| view.read(cx).overlay.read(cx).dialog_count());
        assert_eq!(asked, 1, "a double click took the question away");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                let mut panes = ws.panes_in_tab(0);
                panes.sort_unstable();
                (panes, ws.active, ws.messages().len())
            })
        };
        assert_eq!(state(cx), (vec![front], front, 1));
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.reopen_tab(&crate::workspace::ReopenTab, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(state(cx).0.len(), 2, "it did not come back");
    }

    /// WHEN the user keeps a pane after all THEN its × asks again, the pointer still on it.
    #[gpui::test]
    fn a_pane_kept_can_be_closed_after_all(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::pulse::tests::setup(cx, 2);
        draw(cx);
        let name = bounds("pane-title", 2, cx).center();
        cx.simulate_mouse_move(name, None, NONE);
        draw(cx);
        let close = button("close", 2, cx).expect("no close under the pointer").center();
        for (key, left) in [("escape", vec![1, 2]), ("enter", vec![1])] {
            cx.simulate_mouse_move(close, None, NONE);
            draw(cx);
            cx.simulate_click(close, NONE);
            cx.simulate_keystrokes(key);
            draw(cx);
            let mut panes = cx.update(|_, cx| view.read(cx).panes_in_tab(0));
            panes.sort_unstable();
            assert_eq!(panes, left, "after {key}");
        }
    }

    /// WHEN an agent begins to work while its pane is asked about THEN the yes asks again and says so.
    #[gpui::test]
    fn what_begins_while_it_asks_is_asked_about(cx: &mut TestAppContext) {
        use crate::workspace::pulse::tests::{set_status, setup};
        let (view, cx) = setup(cx, 2);
        draw(cx);
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                ws.ssh_panes.clear();
                ws.panes.get_mut(&2).unwrap().refusal = None;
                ws.close_pane_of(2, window, cx);
            })
        });
        let body = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_body(cx))
        };
        assert_eq!(body(cx), None);
        set_status(&view, 2, trunkr_pulse::Status::Working, cx);
        draw(cx);
        cx.simulate_keystrokes("enter");
        let said = body(cx).expect("it closed over the agent's work");
        assert!(said.contains("working"), "{said}");
        assert!(cx.update(|_, cx| view.read(cx).panes.contains_key(&2)));
    }

    /// WHEN a pane's name fills its header THEN what the pane has to say still shows whole, and the
    /// name is cut meanwhile.
    #[gpui::test]
    fn a_long_name_gives_way_to_a_hint(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        view.update(cx, |ws, cx| ws.hint(1, "No image in the clipboard", true, cx));
        draw(cx);
        let whole = bounds("pane-hint", 1, cx).size.width;
        cx.update(|_, cx| view.update(cx, |ws, _| ws.tabs.rename(1, &"long name ".repeat(9))));
        cx.simulate_resize(gpui::size(px(700.0), px(400.0)));
        draw(cx);
        let (name, hint) = (bounds("pane-title", 1, cx), bounds("pane-hint", 1, cx));
        assert_eq!(hint.size.width, whole, "the hint is cut");
        assert!(name.size.width > px(10.0) && name.right() <= hint.left(), "{name:?} {hint:?}");
    }

    /// WHEN a pane has something to say THEN its header says it for its reading time, a refusal
    /// apart from the rest; an answer goes before what still goes on, which stays until it is over.
    #[gpui::test]
    fn a_hint_shows_for_its_reading_time(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let hint = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).hint_of(1));
        view.update(cx, |ws, cx| ws.hint_while(1, "Copying image\u{2026}", cx));
        view.update(cx, |ws, cx| ws.hint(1, "Copied", false, cx));
        view.update(cx, |ws, cx| ws.hint(1, "No image there", true, cx));
        assert_eq!(hint(cx), Some(("No image there".into(), HintKind::Refused)));
        draw(cx);
        assert!(cx.debug_bounds("pane-hint-1").is_some(), "the header does not show it");
        assert!(cx.debug_bounds("pane-hint-2").is_none(), "the other pane says it too");
        cx.executor().advance_clock(std::time::Duration::from_secs(20));
        cx.run_until_parked();
        let going = Some(("Copying image\u{2026}".into(), HintKind::Plain));
        assert_eq!(hint(cx), going, "what goes on is lost");
        view.update(cx, |ws, cx| ws.drop_hint(1, cx));
        assert_eq!(hint(cx), None);
    }

    /// The header shows a state as one mark, never a word, at every width; nothing while there is
    /// none.
    #[gpui::test]
    fn the_header_keeps_the_mark_at_every_width(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let id = cx.update(|_, cx| view.read(cx).active);
        let mark = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.debug_bounds(format!("pane-mark-{id}").leak())
        };
        assert!(mark(cx).is_none(), "a mark for a plain shell");
        set_working(&view, id, cx);
        let wide = mark(cx).expect("no mark").size;
        assert!(wide.width < px(20.0), "more than a mark: {wide:?}");
        for w in (200..1000).step_by(100) {
            cx.simulate_resize(gpui::size(px(w as f32), px(400.0)));
            assert_eq!(mark(cx).expect("no mark").size, wide, "at {w} px");
        }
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

    /// The names under the pictures.
    fn tiles(items: &[MenuItem]) -> Vec<String> {
        let names = |i: &MenuItem| match i {
            MenuItem::Tiles(tiles) => tiles.iter().map(|tile| tile.label.to_string()).collect(),
            _ => Vec::new(),
        };
        items.iter().flat_map(names).collect()
    }

    fn checked(items: &[MenuItem]) -> Vec<String> {
        let on = |i: &MenuItem| match i {
            MenuItem::Item { label, current: Some(true), .. } => Some(label.to_string()),
            _ => None,
        };
        items.iter().filter_map(on).collect()
    }

    /// #578: a pane on System says so in its menu, whose list offers every account with the check
    /// on System; an SSH pane runs no account at all.
    #[gpui::test]
    fn the_account_and_connection_lists(cx: &mut TestAppContext) {
        let work = serde_json::json!([{"id": "w", "name": "Work", "kind": "login"}]);
        let (view, cx) = two_panes_with(cx, work);
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                assert_eq!(ws.account_value(1, cx).as_deref(), Some(OWN_LOGIN));
                let list = ws.account_list(1, cx);
                assert_eq!(labels(&list), [OWN_LOGIN, "Work", "Agent settings"]);
                assert_eq!(checked(&list), [OWN_LOGIN]);
                assert_eq!(ws.connection_value(1).as_deref(), Some(trunkr_core::here!(Begin)));
                ws.panes.get_mut(&1).unwrap().launch.shell = Some("pwsh".into());
                assert_eq!(
                    ws.connection_value(1).as_deref(),
                    Some(concat!(trunkr_core::here!(Begin), " \u{b7} pwsh"))
                );
                let pane = ws.panes.get_mut(&1).unwrap();
                pane.launch.ssh = Some(serde_json::json!({"host": "h"}));
                pane.ssh_label = Some("h".into());
                assert_eq!(ws.account_value(1, cx), None, "an SSH pane runs no account");
                assert!(ws.account_list(1, cx).is_empty());
                assert_eq!(ws.connection_value(1).as_deref(), Some("h"));
            })
        });
        // A deleted account runs as System: its ticked row is no switch, and asks nothing.
        let system = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let p = ws.panes.get_mut(&2).unwrap();
                p.launch.account = Some("gone".into());
                let list = ws.account_list(2, cx);
                assert_eq!(checked(&list), [OWN_LOGIN]);
                list.into_iter().find_map(|i| match i {
                    MenuItem::Item { label, on_select, .. } if label.as_ref() == OWN_LOGIN => {
                        Some(on_select)
                    }
                    _ => None,
                })
            })
        });
        cx.update(|window, cx| (system.expect("a System row"))(window, cx));
        cx.run_until_parked();
        let asked = cx.update(|window, cx| {
            trunkr_ui::OverlayHost::for_window(window, cx).map(|h| h.read(cx).dialog_count())
        });
        assert_eq!(asked, Some(0), "picking the account it runs asked to restart");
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
        let (rename, close) = (row("Rename\u{2026}", cx).unwrap(), row("Close pane", cx).unwrap());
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
            assert!(ws.panes.contains_key(&1), "Close pane closed a pane out of sight");
        });
    }

    /// #578 part b: a browser pane (no terminal of the workspace's) gets the layout rows and Close,
    /// but no Rename, no window of its own and nothing that restarts a terminal.
    #[gpui::test]
    fn a_pane_that_is_no_terminal_gets_the_layout_rows(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.header_menu_items(99, gpui::point(px(0.0), px(0.0)), cx))
        });
        let mut want = vec!["Right", "Down"];
        want.extend(Flags::this_build().browser_pane.then_some("Browser"));
        assert_eq!(tiles(&items), want);
        assert_eq!(labels(&items), ["Arrange", "Close pane"]);
    }

    /// #578: the pane's menu, in its order, with the live shortcuts; what a plain shell without
    /// accounts and outside a repository cannot do is not in it.
    #[gpui::test]
    fn the_header_menu_in_its_order(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let items = cx.update(|_, cx| {
            view.update(cx, |ws, cx| ws.header_menu_items(1, gpui::point(px(0.0), px(0.0)), cx))
        });
        let mut want = vec!["Right", "Down"];
        want.extend(Flags::this_build().browser_pane.then_some("Browser"));
        want.push("Window");
        assert_eq!(tiles(&items), want);
        let want = [
            "Rename\u{2026}",
            "Arrange",
            "Prompts\u{2026}",
            "Copy path",
            "Connection",
            "Close pane",
        ];
        // The shell runs in this checkout, and git may have told of it already.
        let mut shown = labels(&items);
        shown.retain(|row| *row != "Git");
        assert_eq!(shown, want);
        let right_of = |name: &str| {
            items.iter().find_map(|i| match i {
                MenuItem::Item { label, right, .. } if label.as_ref() == name => right.clone(),
                _ => None,
            })
        };
        assert!(right_of("Prompts\u{2026}").is_some(), "no shortcut on Prompts");
        assert!(right_of("Close pane").is_some(), "no shortcut on Close pane");
        assert!(right_of("Rename\u{2026}").is_none());
        // Every row says what it does by an icon, and the menu begins with what it is about.
        assert!(matches!(&items[0], MenuItem::Title { under: Some(_), .. }), "no title");
        let bare = items.iter().filter(|i| !labels(std::slice::from_ref(i)).is_empty());
        let bare: Vec<_> = bare.filter(|i| !i.has_lead()).cloned().collect();
        assert_eq!(labels(&bare), Vec::<String>::new(), "rows without an icon");
    }

    /// #674: the ⋯ button's menu hangs off it, and the button stays while the menu is open,
    /// wherever the pointer went; a right-click opens the menu at the pointer, also on ⋯.
    #[gpui::test]
    fn the_header_menu_hangs_off_its_button(cx: &mut TestAppContext) {
        let (view, cx) = two_panes(cx);
        let pane = cx.update(|_, cx| view.read(cx).active);
        let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(0.5);
        draw(cx);
        let name = bounds("pane-title", pane, cx);
        cx.simulate_mouse_move(name.center(), None, NONE);
        draw(cx);
        let more = button("more", pane, cx).expect("no ⋯ under the pointer");
        cx.simulate_click(more.center(), NONE);
        draw(cx);
        let menu = cx.debug_bounds("menu").expect("the pane's menu");
        assert!(near(menu.right(), more.right()), "not on ⋯'s right edge: {menu:?}");
        assert!(near(menu.top(), more.bottom() + px(4.0)), "not just below ⋯: {menu:?}");
        cx.simulate_mouse_move(menu.center(), None, NONE);
        draw(cx);
        assert!(button("more", pane, cx).is_some(), "⋯ went from under its menu");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        change_active(&view, 3 - pane, cx);
        assert_eq!(button("more", pane, cx), None, "⋯ stayed after its menu closed");
        // The same menu from a right-click: at the pointer, wherever on the header it is.
        for (what, on) in [("\u{22ef}", more), ("the name", name)] {
            // Esc first.
            cx.update(|window, cx| {
                let host = trunkr_ui::OverlayHost::for_window(window, cx).expect("an overlay");
                host.update(cx, |h, cx| h.close_menu(cx));
            });
            draw(cx);
            let at = gpui::point(on.center().x.round(), on.center().y.round());
            cx.simulate_mouse_down(at, MouseButton::Right, NONE);
            cx.simulate_mouse_up(at, MouseButton::Right, NONE);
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
