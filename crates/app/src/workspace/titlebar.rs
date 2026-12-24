//! The title bar (Electron's `#tabs`, `styles/05-titlebar.css`): the brand, +, and on Windows the
//! window's own buttons, drawn here because the window has no frame. The rest of the bar moves
//! the window. After +, the update pill (#34), and the screenshot mode chip while that is on
//! (#762); the agent inbox's pill went into Activity (#687).
//! Electron's offline pill is not here: it counted down to a sign-out this app no longer has
//! (#547), and offline is the account button's line. At its two ends, over their columns, the
//! buttons that hide and show the sidebar and the side panel (#437; Electron has none). Under the
//! update pill, once per start, the card that says an update is ready (#685).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, PathBuilder, Pixels,
    SharedString, StyleRefinement, Window, WindowControlArea, actions, canvas, div, point,
    prelude::*, px, relative,
};
use manifold_core::chrome::{ChromeTheme, Rgba, tokens};
use manifold_core::dialog::{quit_question, unsaved_line};
use manifold_core::flags::Flags;
use manifold_core::header_fit;
use manifold_core::keybindings::{Action as KeyAction, ResolvedBindings};
use manifold_core::window_layout::{Block, HeaderItem, Kind, Node, Place};
use manifold_ui::motion::{self, Curve, Side};
use manifold_ui::{
    Button, ButtonVariant, HoverLook, IconButton, IconKind, Tip, confirm, hovering, hsla, shadow,
    ui_font,
};
use manifold_update::status::Phase;

// The update pill's and Settings' "Restart & install".
actions!(workspace, [RestartToUpdate]);

use super::parts::Part;
use super::{NewTab, ToggleSidePanel, ToggleSidebar, Workspace};
use crate::config::AppConfig;
use crate::icons::{self, Mark};
use crate::window_chrome::{self, TITLE_BAR_HEIGHT};

/// How often the SFTP badge looks at the transfers ([`Workspace::watch_sftp`]).
const SFTP_LOOK: Duration = Duration::from_secs(1);

/// The SFTP transfers not finished yet: the badge's count.
fn sftp_running(cx: &App) -> usize {
    let engine = cx.try_global::<crate::sftp::SftpEngine>();
    engine.map_or(0, |e| e.0.snapshot().iter().filter(|s| !s.state.finished()).count())
}

/// The update card (Electron's `.un-pop`): its width, the room it keeps from the window's edges,
/// and how far below the pill it hangs.
const NOTICE_WIDTH: f32 = 268.0;
const NOTICE_EDGE: f32 = 12.0;
const NOTICE_GAP: f32 = 8.0;
/// Its arrow (`.un-arrow`, a 12 px square on its corner): half its base, and its height.
const ARROW_HALF: f32 = 9.0;
const ARROW_H: f32 = 9.0;
/// What the restart does, under the card's title.
const NOTICE_BODY: &str = "Manifold will close every running session, install it, and reopen.";
/// The same while terminals run in their holders (#765): an update leaves them running.
const NOTICE_BODY_KEPT: &str = "Manifold will install it and reopen. Terminals run on.";

/// The card under the update pill (#685, Electron's update notice): up while an update is staged,
/// until its ✕ or its button; then only the pill stays, for the rest of the app start. Read from
/// the status as it is, so an update staged before the window came opens it too.
#[derive(Default)]
pub(super) struct UpdateNotice {
    /// Closed or acted on this start.
    closed: bool,
    /// Where the pill was drawn last ([`pill_probe`]).
    pill: Rc<Cell<Bounds<Pixels>>>,
    /// Where the card was drawn last: it covers the browser pages it reaches.
    at: Rc<Cell<Bounds<Pixels>>>,
}

/// `Files & Memory`: the blocks of `node`, as its toggle's tip names them.
fn blocks_named(node: &Node) -> String {
    fn walk(node: &Node, out: &mut Vec<String>) {
        match &node.kind {
            Kind::Block(p) => out.push(p.block.name()),
            Kind::Tabs(p) | Kind::Stack(p) => out.extend(p.iter().map(|p| p.block.name())),
            Kind::Row(c) | Kind::Column(c) => c.iter().for_each(|n| walk(n, out)),
        }
    }
    let mut names = Vec::new();
    walk(node, &mut names);
    names.join(" & ")
}

impl Workspace {
    /// The title bar in its place in the window: a cached part ([`super::parts`]) in the strip
    /// that moves the window. The strip lies outside the part: gpui drops a cached view's window
    /// control areas on every frame that reuses it (#248).
    pub(super) fn title_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let part = self.cached_part(Part::TitleBar, StyleRefinement::default().size_full(), cx);
        div()
            .flex_none()
            .w_full()
            .h(px(TITLE_BAR_HEIGHT))
            .window_control_area(WindowControlArea::Drag)
            .child(part)
    }

    pub(super) fn render_title_bar(
        &self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // Arrange (#940): the items as heads to drag.
        if self.arranging() {
            return self.render_arrange_header(t, cx);
        }
        // macOS keeps its traffic lights at the left; Windows gets our buttons at the right.
        let (left, right) = window_chrome::insets(10.0);
        let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        // The layout's header, left to right (#940); the default's is today's bar.
        let layout = self.layout.clone();
        let is_tabs =
            |item: &HeaderItem| matches!(item, HeaderItem::Block(p) if p.block == Block::Tabs);
        let chips =
            if layout.header.iter().any(is_tabs) { self.header_chips(cx) } else { Vec::new() };
        // Each item's elements and natural width, but the free stretch's and the tabs'.
        let mut drawn: Vec<(usize, Vec<AnyElement>, f32)> = Vec::new();
        for (i, item) in layout.header.iter().enumerate() {
            if *item == HeaderItem::Space || is_tabs(item) {
                continue;
            }
            let elements = self.header_item(item, i == 0, t, &bindings, cx);
            // What draws nothing here (a block its flag hides) takes no room and never folds.
            if !elements.is_empty() {
                drawn.push((i, elements, item_width(item, i == 0, cx)));
            }
        }
        // Too full: the chips shrink and fold into +n, then the items fold from the right.
        let widths: Vec<f32> = drawn.iter().map(|(_, _, w)| *w).collect();
        let mut avail = f32::from(window.viewport_size().width) - left - right;
        // Ctrl+K's button (#986) keeps at least the icon's room; the pill where the stretch has
        // room for it.
        let search = Flags::this_build().customise;
        if search {
            // And the drawer's button beside it (#1035).
            avail -= header_fit::SEARCH_ICON + header_fit::ASK_BUTTON + 2.0 * header_fit::GAP;
        }
        let fit = header_fit::fit(&widths, chips.len(), avail);
        let search =
            search.then(|| header_fit::search_pill(header_fit::space(&widths, fit, avail)));
        let shown = drawn.len() - fit.folded;
        let folded: Vec<HeaderItem> =
            drawn[shown..].iter().map(|(i, _, _)| layout.header[*i].clone()).collect();
        let mut by_item: Vec<Option<Vec<AnyElement>>> =
            std::iter::repeat_with(|| None).take(layout.header.len()).collect();
        for (i, elements, _) in drawn.into_iter().take(shown) {
            by_item[i] = Some(elements);
        }
        let mut chips = chips.into_iter();
        let mut room = false;
        let mut items = Vec::new();
        for (i, item) in layout.header.iter().enumerate() {
            if *item == HeaderItem::Space && !room {
                room = true;
                // The cat's room, then the pill in the stretch's middle (the icon at its end).
                items.push(self.cat_room_element(!folded.is_empty()));
                if let Some(pill) = search {
                    items.push(self.search_button(pill, t, &bindings, cx));
                    items.push(self.ask_button(t, cx));
                    if pill {
                        items.push(div().flex_1().h_full().into_any_element());
                    }
                }
            } else if *item == HeaderItem::Space {
                items.push(div().flex_1().h_full().into_any_element());
            } else if is_tabs(item) {
                let shown: Vec<_> = chips.by_ref().take(fit.chips).collect();
                items.extend(shown.iter().map(|c| self.header_chip(c, fit.chip_width, t, cx)));
                let more: Vec<_> = chips.by_ref().collect();
                if !more.is_empty() {
                    items.push(self.more_chip(more, t, cx));
                }
            } else if let Some(elements) = by_item[i].take() {
                items.extend(elements);
            }
        }
        // A header without a free stretch gets one at its end: the window must stay movable.
        if !room {
            if let Some(pill) = search {
                items.push(self.search_button(pill, t, &bindings, cx));
                items.push(self.ask_button(t, cx));
            }
            items.push(self.cat_room_element(!folded.is_empty()));
        }
        if !folded.is_empty() {
            items.push(self.fold_button(folded, t, cx));
        }
        div()
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(px(2.0))
            .h(px(TITLE_BAR_HEIGHT))
            .pl(px(left))
            .pr(px(right))
            .bg(hsla(t.ground))
            // A theme's fill (#997) under the items.
            .relative()
            .children(crate::theme::style(cx).title_bar.as_ref().map(|fill| {
                let square = gpui::Corners::all(px(0.0));
                manifold_ui::fill_layer(fill, square).debug_selector(|| "title-bar-fill".into())
            }))
            .children(items)
    }

    /// Ctrl+K's button (#986): a pill that reads like a field, "Search or ask…" and the chord, or
    /// in a narrow bar its icon with the chord in its tip. A click opens Ctrl+K; only its own box
    /// takes the mouse, the stretch around it still moves the window.
    fn search_button(
        &self,
        pill: bool,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "search-pill";
        let chord = bindings.chord(KeyAction::Launcher).map(str::to_owned);
        let button = div()
            .id(id)
            .debug_selector(move || id.into())
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.0))
            .rounded(manifold_ui::rpx(7.0))
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_picker(&super::OpenPicker::default(), window, cx)
            }))
            .child(icons::icon(icons::SEARCH, 13.0).text_color(hsla(t.text_faint)));
        let button = if pill {
            let key = chord.clone().map(|chord| {
                div()
                    .flex_none()
                    .px(px(5.0))
                    .rounded(manifold_ui::rpx(4.0))
                    .border_1()
                    .border_color(hsla(t.border))
                    .text_size(px(tokens::UI_FONT_XS))
                    .child(chord)
            });
            button
                .w(px(header_fit::SEARCH_PILL))
                .gap(px(7.0))
                .px(px(9.0))
                .bg(hsla(t.bg))
                .border_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .child(div().flex_1().min_w(px(0.0)).child("Search or ask\u{2026}"))
                .children(key)
        } else {
            button.justify_center().size(px(header_fit::SEARCH_ICON))
        };
        let look = if pill {
            HoverLook::bg(t.bg, t.hover)
        } else {
            HoverLook::bg(Rgba::hexa(0, 0.0), t.hover)
        };
        let button = hovering(id, button, look);
        let tip = match chord {
            Some(chord) => format!("Search or ask Manifold ({chord})"),
            None => "Search or ask Manifold".to_owned(),
        };
        Tip::new("search-pill-tip", tip, button).flex_none().into_any_element()
    }

    /// The Customise drawer's button (#1035): Claude's mark, lit while the drawer is open; a
    /// click opens or closes it.
    fn ask_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = "ask-btn";
        let open = self.customise.open;
        let colour = if open { t.accent } else { t.text_dim };
        let rest = if open { t.bg_active } else { Rgba::hexa(0, 0.0) };
        let button = div()
            .id(id)
            .debug_selector(move || id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(header_fit::ASK_BUTTON))
            .rounded(manifold_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_drawer(window, cx)),
            )
            .child(icons::icon(icons::CLAUDE, 14.0).text_color(hsla(colour)));
        let button = hovering(id, button, HoverLook::bg(rest, t.hover));
        let tip = if open { "Close Ask Manifold" } else { "Ask Manifold" };
        Tip::new("ask-btn-tip", tip, button).flex_none().into_any_element()
    }

    /// `…`: the header items that do not fit (#940), in a menu, from the left.
    fn fold_button(
        &self,
        folded: Vec<HeaderItem>,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "fold-chip";
        let button = div()
            .id(id)
            .debug_selector(move || id.into())
            .occlude()
            .relative()
            .child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(manifold_core::header_fit::FOLD))
            .rounded(manifold_ui::rpx(7.0))
            .cursor_pointer()
            .text_color(hsla(t.text_dim))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                let rows = folded.iter().flat_map(|item| this.fold_rows(item, cx)).collect();
                manifold_ui::open_dropdown(
                    window,
                    cx,
                    manifold_ui::MenuFamily::Context,
                    e.position(),
                    rows,
                );
            }))
            .child("\u{2026}");
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new("fold-chip-tip", "More", button).flex_none().into_any_element()
    }

    /// A folded header item's rows in the `…` menu: none for one with nothing to do there.
    fn fold_rows(&self, item: &HeaderItem, cx: &mut Context<Self>) -> Vec<manifold_ui::MenuItem> {
        let rows: Vec<(String, Fold)> = match item {
            HeaderItem::Brand => vec![("Home".to_owned(), Fold::Home)],
            HeaderItem::NewTab => vec![("New tab".to_owned(), Fold::NewTab)],
            HeaderItem::Layouts => vec![("Layouts".to_owned(), Fold::Layouts)],
            HeaderItem::Toggle(id) => {
                let toggle = self.toggle_state(id).map(|(_, shown, name)| {
                    let verb = if shown { "Hide" } else { "Show" };
                    (format!("{verb} {name}"), Fold::Toggle(id.clone()))
                });
                toggle.into_iter().collect()
            }
            HeaderItem::Block(place) => vec![(place.block.name(), Fold::Show(place.block.id()))],
            // The update's pill and the screenshot mode chip, while they show.
            HeaderItem::Update => {
                let pill = crate::updates::status(cx).pill_title().is_some();
                let pill = pill.then(|| ("Restart & install".to_owned(), Fold::Update));
                let chip = super::screenshot::on(cx);
                let chip = chip.then(|| ("Screenshot mode".to_owned(), Fold::Screenshot));
                pill.into_iter().chain(chip).collect()
            }
            HeaderItem::Space => Vec::new(),
        };
        let this = cx.entity().downgrade();
        let row = |(label, act): (String, Fold)| {
            let (this, on) = (this.clone(), matches!(act, Fold::Screenshot));
            manifold_ui::MenuItem::item(label, move |window, cx| {
                let _ = this.update(cx, |ws, cx| act.run(ws, window, cx));
            })
            .current(on)
        };
        rows.into_iter().map(row).collect()
    }

    /// The free middle of the bar: the cat's room (#748), which moves the window.
    fn cat_room_element(&self, cramped: bool) -> AnyElement {
        // A bar that folds items into `…` has no room for her, whatever a fold freed (#1035).
        self.set_cat_cramped(cramped);
        let room = super::onboarding::probe(self.cat_room());
        // At least its least, so the window stays movable by its header (#940).
        let least = px(manifold_core::header_fit::SPACE_MIN);
        div().flex_1().min_w(least).h_full().relative().child(room).into_any_element()
    }

    /// What one item of the header draws (#940). `first`: it is the bar's first item.
    fn header_item(
        &self,
        item: &HeaderItem,
        first: bool,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match item {
            HeaderItem::Toggle(id) => {
                let Some(button) = self.toggle_button(id, t, bindings, cx) else {
                    return Vec::new();
                };
                // A thin line between the tools and a toggle after them, while that one shows.
                let line = (!first && self.page.is_none()).then(|| {
                    let line = div().flex_none().w(px(1.0)).h(px(16.0)).mx(px(4.0));
                    line.bg(hsla(t.border)).into_any_element()
                });
                line.into_iter().chain([button.into_any_element()]).collect()
            }
            HeaderItem::Brand => vec![self.brand(t, bindings, cx)],
            HeaderItem::NewTab => vec![self.new_tab_button(t, bindings, cx)],
            HeaderItem::Update => {
                let pill = update_pill(t, &self.update_notice.pill, cx);
                let chip = self.screenshot_chip(t, bindings, cx);
                let both = pill.into_iter().chain(chip);
                both.map(IntoElement::into_any_element).collect()
            }
            HeaderItem::Space => vec![div().flex_1().h_full().into_any_element()],
            // The layouts menu (#940).
            HeaderItem::Layouts => {
                let menu = Box::new(super::LayoutsMenu);
                vec![tool_button("tool-layouts", icons::LAYOUT, "Layouts".into(), 0, menu, t)]
            }
            HeaderItem::Block(place) => self.header_block(place, t, cx).into_iter().collect(),
        }
    }

    /// The brand, which opens Home.
    fn brand(
        &self,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Tip::new(
            "brand-tip",
            // The chords as bound now, as in the menus.
            bindings.labeled("Home: workspaces & recent folders", KeyAction::Home),
            // The brand opens Home. Its fill eases in (`.brand`'s transition).
            hovering(
                "brand",
                div()
                    .id("brand")
                    .debug_selector(|| "brand".into())
                    .occlude()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.show_home(window, cx)),
                    )
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .mr(px(6.0))
                    .rounded(manifold_ui::rpx(7.0))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text))
                    .child(icons::mark(Mark::Brand, t))
                    .child("Manifold"),
                HoverLook::bg(Rgba::hexa(0, 0.0), t.hover),
            ),
        )
        .flex_none()
        .into_any_element()
    }

    /// The + of a new tab.
    fn new_tab_button(
        &self,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Tip::new(
            "new-tab-tip",
            bindings.labeled("New tab", KeyAction::NewTab),
            hovering(
                "new-tab",
                div()
                    .id("new-tab")
                    .debug_selector(|| "new-tab".into())
                    // A button in the drag area must not move the window.
                    .occlude()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(32.0))
                    .ml(px(2.0))
                    .rounded(manifold_ui::rpx(8.0))
                    .cursor_pointer()
                    .text_size(px(20.0))
                    .line_height(px(20.0))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.new_tab(&NewTab, window, cx)
                    }))
                    .child("+"),
                HoverLook::bg(Rgba::hexa(0, 0.0), t.hover).fg(t.text_dim, t.text),
            ),
        )
        .flex_none()
        .into_any_element()
    }

    /// A toggle's glyph, whether its node shows, and what its button and its fold row name.
    fn toggle_state(&self, node: &str) -> Option<(&'static [u8], bool, String)> {
        Some(match (&self.layout_id, node) {
            (None, "left") => (icons::PANEL_LEFT, self.sidebar.visible, "sidebar".to_owned()),
            (None, "right") => {
                (icons::PANEL_RIGHT, self.side.shown_width().is_some(), "Memory & Files".to_owned())
            }
            (None, _) => return None,
            (Some(_), _) => {
                // A node with nothing this version draws has no toggle yet.
                let found = self.layout.node(node).filter(|n| super::areas::drawable(n))?;
                let left = self.layout.before_panes(node);
                let glyph = if left { icons::PANEL_LEFT } else { icons::PANEL_RIGHT };
                (glyph, self.node_shown(found), blocks_named(found))
            }
        })
    }

    /// A header toggle's button (#437, #940): a click hides the node `node` of the body, or shows
    /// it again. The default's `left` and `right` are the sidebar and the panel; a layout file's
    /// node is marked by its side of the panes and named by its blocks. None while a page covers
    /// the body, or for a node the layout does not have.
    fn toggle_button(
        &self,
        node: &str,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> Option<Tip> {
        if self.page.is_some() {
            return None;
        }
        let (glyph, shown, name) = self.toggle_state(node)?;
        let (id, chord): (SharedString, _) = match node {
            "left" => ("sidebar-btn".into(), Some(KeyAction::Sidebar)),
            "right" => ("side-panel-btn".into(), Some(KeyAction::SidePanel)),
            _ => (format!("toggle-{node}").into(), None),
        };
        let verb = if shown { "Hide" } else { "Show" };
        let text = format!("{verb} {name}");
        let tip = chord.map_or_else(|| text.clone(), |chord| bindings.labeled(&text, chord));
        let glyph = icons::icon(glyph, 16.0)
            .text_color(hsla(t.text_dim))
            .group_hover(id.clone(), |s| s.text_color(hsla(t.text)));
        let node = node.to_owned();
        let selector = id.to_string();
        let panel = node == "right";
        let button = div()
            .id(id.clone())
            .group(id.clone())
            .debug_selector(move || selector)
            // A button in the drag area must not move the window.
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(manifold_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| match node.as_str() {
                "left" => this.toggle_sidebar(&ToggleSidebar, window, cx),
                "right" => this.toggle_side_panel(&ToggleSidePanel, window, cx),
                other => this.toggle_node(other, window, cx),
            }))
            .child(glyph)
            // The tour's Memory & Files step points here.
            .when(panel, |d| {
                d.relative().child(super::onboarding::probe(&self.onboarding.spots.panel))
            });
        let button = hovering(id.clone(), button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Some(Tip::new(SharedString::from(format!("{id}-tip")), tip, button).flex_none())
    }

    /// The SFTP badge follows the transfers: they run on threads that tell no window, and the
    /// SFTP window, which looks at them, may be closed (#612). A look a second, a draw only when
    /// the count moved.
    pub(super) fn watch_sftp(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (mut seen, mut shown) = (0, 0);
            loop {
                cx.background_executor().timer(SFTP_LOOK).await;
                let alive = this.update(cx, |_, cx| {
                    let Some(engine) = cx.try_global::<crate::sftp::SftpEngine>() else { return };
                    let changes = engine.0.changes();
                    if changes == seen {
                        return;
                    }
                    seen = changes;
                    let running = sftp_running(cx);
                    if running != shown {
                        shown = running;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// A block's button in the header (#940): today's tools (Activity, Office, SFTP, port
    /// forwards, smoke checks), each behind the flag that offers it, the account's avatar, and
    /// a button for Memory, Files, the prompts and the workspaces. A click opens the block as
    /// the item's `open` says ([`super::ShowBlock`]); today's tools keep their own click while
    /// it is theirs. The tabs' header form comes later.
    fn header_block(
        &self,
        place: &Place,
        t: &ChromeTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let flags = Flags::this_build();
        let block = &place.block;
        let own = place.open.is_none_or(|open| open == block.default_open());
        let show = || -> Box<dyn Action> { Box::new(super::ShowBlock { block: block.id() }) };
        let pick = |action: Box<dyn Action>| if own { action } else { show() };
        let tool: Tool = match block {
            Block::Activity => return Some(self.activity_button(own, t, cx)),
            Block::Account => {
                return Some(super::sidebar::header_account_button(own, t, cx));
            }
            Block::Memory => ("tool-memory", icons::NOTE, "Memory".into(), 0, show()),
            Block::Files => ("tool-files", icons::FILE, "Files".into(), 0, show()),
            Block::Prompts => ("tool-prompts", icons::PROMPT, "Prompts".into(), 0, show()),
            Block::Workspaces => ("tool-workspaces", icons::FOLDER, "Workspaces".into(), 0, show()),
            Block::Office => {
                let action = pick(Box::new(super::OpenOffice));
                ("tool-office", icons::OFFICE, "Office".into(), 0, action)
            }
            Block::Sftp => {
                let running = sftp_running(cx);
                let label = manifold_core::sftp::menu_label(running);
                let action = pick(Box::new(crate::sftp::OpenSftp));
                ("tool-sftp", icons::TRANSFER, label, running, action)
            }
            Block::Forwards if flags.port_forwards => {
                let forwards = cx.try_global::<crate::port_forward::PortForwards>();
                let on = forwards.map_or(0, |p| p.on_count());
                let label = manifold_core::port_forward::menu_label(on);
                let action = pick(Box::new(crate::port_forward::PortForwardsMenu));
                ("tool-forwards", icons::NAV_FORWARDS, label, on, action)
            }
            Block::Smoke if super::smoke_checks_offered() => {
                let open = super::SmokeChecks::open_count(cx);
                let label = manifold_core::smoke_checks::menu_label(open);
                let action = pick(Box::new(super::OpenSmokeChecks));
                ("tool-smoke", icons::CHECKLIST, label, open, action)
            }
            _ => return None,
        };
        let (id, glyph, tip, count, action) = tool;
        Some(tool_button(id, glyph, tip, count, action, t))
    }

    /// "Restart & install" (Electron's `promptInstallUpdate`): asked first, since it ends every
    /// session; then the session is saved, the app quits, and the staged installer starts it again.
    pub(super) fn restart_to_update(
        &mut self,
        _: &RestartToUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(body) = self.restart_question(cx) else { return };
        let this = cx.entity().downgrade();
        let answer = move |ok: bool, _: &mut Window, cx: &mut App| {
            if !ok {
                return;
            }
            crate::updates::relaunch_after_quit(cx);
            let _ = this.update(cx, |ws, cx| {
                ws.quit.under_way = true;
                ws.flush(cx);
            });
            cx.quit();
        };
        confirm(window, cx, "Restart to update", body, "Restart & update", "Later", answer);
    }

    /// What an update's restart does to the running sessions: with holders, terminals run on.
    fn notice_body(&self) -> &'static str {
        if self.launcher.holders().is_some() { NOTICE_BODY_KEPT } else { NOTICE_BODY }
    }

    /// What "Restart to update" says while an update is staged: the quit skips `should_close`, so
    /// an open document with unsaved changes is named here (#414), as "Quit Manifold?" names it.
    fn restart_question(&self, cx: &App) -> Option<String> {
        let status = crate::updates::status(cx);
        if status.phase != Phase::Downloaded {
            return None;
        }
        let version = status.new_version.map_or(String::new(), |v| format!(" {v}"));
        let unsaved = self.unsaved_docs(cx);
        let lost: String = unsaved.iter().map(|name| format!(" {}", unsaved_line(name))).collect();
        let body = self.notice_body();
        // #765: sessions outside a holder end with the restart all the same.
        let ending = match self.launcher.holders() {
            Some(_) => quit_question(self.live_outside_holders(cx), &[]).map(|s| format!(" {s}")),
            None => None,
        };
        let ending = ending.unwrap_or_default();
        Some(format!("Update{version} is ready. {body}{ending}{lost} Continue?"))
    }

    /// The running sessions that end with the app: those in no holder (#765), agent panes mid-
    /// session among them (#859).
    pub(super) fn live_outside_holders(&self, cx: &App) -> usize {
        let panes = self.panes.iter();
        let terminals =
            panes.filter(|(id, p)| self.is_live(**id) && !p.view.read(cx).on_holder()).count();
        terminals + self.running_agents(cx).len()
    }

    /// The card's title while it is up: not closed this start, with an update staged.
    fn update_notice_title(&self, cx: &App) -> Option<String> {
        if self.update_notice.closed {
            return None;
        }
        crate::updates::status(cx).notice_title()
    }

    /// Where the card lay in the last frame while it is up, for the browser pages under it.
    pub(super) fn update_notice_at(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.update_notice_title(cx).map(|_| self.update_notice.at.get())
    }

    /// The card under the update pill (Electron's `update-notice.ts`), with an arrow pointing at
    /// it. Not modal: it takes no focus, and the pill stays when it is gone.
    pub(super) fn render_update_notice(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let title = self.update_notice_title(cx)?;
        let pill = self.update_notice.pill.get();
        // The pill is not drawn yet: its probe draws the window again once it is.
        if pill.size.width <= px(0.0) {
            return None;
        }
        let (left, top, arrow) = notice_place(pill, f32::from(window.viewport_size().width));
        let (fill, line) = (hsla(t.bg_elev), hsla(t.border_active));
        let close = IconButton::new("update-notice-close", IconKind::Close, "✕").on_press(
            cx.listener(|ws, _, _, cx| {
                ws.update_notice.closed = true;
                cx.notify();
            }),
        );
        let install = Button::new("update-notice-install", "Restart & install")
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|ws, _, window, cx| {
                ws.update_notice.closed = true;
                cx.notify();
                ws.restart_to_update(&RestartToUpdate, window, cx);
            }));
        // Its right end clear of the close button.
        let title = div()
            .mb(px(6.0))
            .pr(px(28.0))
            .text_size(px(tokens::UI_FONT_LG))
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(relative(1.35))
            .text_color(hsla(t.text))
            .child(title);
        let body = div()
            .text_size(px(tokens::UI_FONT_SM))
            .line_height(relative(1.45))
            .text_color(hsla(t.text_dim))
            .child(self.notice_body());
        let install = div().debug_selector(|| "update-notice-install".into()).child(install);
        let close = div()
            .absolute()
            .top(px(10.0))
            .right(px(10.0))
            .debug_selector(|| "update-notice-close".into())
            .child(close);
        // Nothing under it gets the mouse, and a press never takes the keyboard from where the
        // user types. The click still acts.
        let card = div()
            .debug_selector(|| "update-notice".into())
            .occlude()
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .relative()
            .w(px(NOTICE_WIDTH))
            .px(px(16.0))
            .py(px(14.0))
            .bg(fill)
            .border_1()
            .border_color(line)
            .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .child(title)
            .child(body)
            .child(div().mt(px(14.0)).flex().justify_end().child(install))
            .child(close);
        // `.un-arrow`: the tip of a square on its corner, over the card's edge, so the edge
        // runs on into the arrow's two sides.
        let tip = canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                let at = |x: f32, y: f32| b.origin + point(px(x), px(y));
                let mut inside = PathBuilder::fill();
                inside.move_to(at(0.0, ARROW_H + 1.0));
                inside.line_to(at(ARROW_HALF, 0.0));
                inside.line_to(at(2.0 * ARROW_HALF, ARROW_H + 1.0));
                inside.close();
                if let Ok(path) = inside.build() {
                    window.paint_path(path, fill);
                }
                let mut sides = PathBuilder::stroke(px(1.0));
                sides.move_to(at(0.0, ARROW_H + 0.5));
                sides.line_to(at(ARROW_HALF, 0.5));
                sides.line_to(at(2.0 * ARROW_HALF, ARROW_H + 0.5));
                if let Ok(path) = sides.build() {
                    window.paint_path(path, line);
                }
            },
        )
        .absolute()
        .top_0()
        .left(px(arrow - ARROW_HALF))
        .w(px(2.0 * ARROW_HALF))
        .h(px(ARROW_H + 1.0));
        // Where it lies, for the browser pages it covers: one it comes to reach, or no longer
        // does, is told so in the next frame (as the notices do, `render_notices`).
        let at = self.update_notice.at.clone();
        let pages = self.pages_under(|page| super::browser::reaches(at.get(), page), cx);
        let probe = canvas(
            move |area, window, _| {
                at.set(area);
                let reaches = |page: Bounds<Pixels>| super::browser::reaches(area, page);
                if pages.iter().any(|(page, over)| reaches(page.get()) != *over) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        // Padding, not the card's margin, makes the arrow's room: a block's first child's top
        // margin would pass through it, and the arrow would land on the card.
        let notice = div().relative().pt(px(ARROW_H)).w(px(NOTICE_WIDTH));
        let notice = notice.child(probe).child(card).child(tip);
        let notice = motion::card_in(
            notice,
            "update-notice-in",
            super::pulse::NOTICE_IN_MS,
            Side::Above,
            Curve::EASE,
            cx,
        );
        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top - ARROW_H))
                .font_family(ui_font())
                .child(notice),
        )
    }
}

/// Where the update card goes for a pill at `pill` in a window `width` wide (Electron's
/// `noticeLayout`): its left and top, and its arrow's middle from the card's left. The card ends
/// just past the pill where the window has room; the arrow points at the pill's middle, within
/// the card's straight edge.
fn notice_place(pill: Bounds<Pixels>, width: f32) -> (f32, f32, f32) {
    let (l, r) = (f32::from(pill.left()), f32::from(pill.right()));
    let max_left = (width - NOTICE_WIDTH - NOTICE_EDGE).max(NOTICE_EDGE);
    let left = (r + 4.0 - NOTICE_WIDTH).max(NOTICE_EDGE).min(max_left);
    let reach = NOTICE_EDGE + 6.0;
    let arrow = ((l + r) / 2.0 - left).clamp(reach, NOTICE_WIDTH - reach);
    (left, f32::from(pill.bottom()) + NOTICE_GAP, arrow)
}

/// Where the update pill lies, for its card: a new place draws the window again, so the card,
/// built before the title bar is laid out, follows in the next frame.
fn pill_probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> gpui::Canvas<()> {
    let cell = cell.clone();
    canvas(
        move |b, window, _| {
            if cell.replace(b) != b {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The update pill (`#update-btn`), once an update is staged: a click asks to restart and install.
/// `at` learns where it lies, for its card.
fn update_pill(
    t: &ChromeTheme,
    at: &Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<Workspace>,
) -> Option<Tip> {
    let title = crate::updates::status(cx).pill_title()?;
    let pill = div()
        .id("update-btn")
        .debug_selector(|| "update-btn".into())
        // A button in the drag area must not move the window.
        .occlude()
        .relative()
        .child(pill_probe(at))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.0))
        .ml(px(4.0))
        .rounded(manifold_ui::rpx(8.0))
        .cursor_pointer()
        .text_size(px(19.0))
        .line_height(px(19.0))
        .text_color(hsla(t.accent))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.restart_to_update(&RestartToUpdate, window, cx)
        }))
        .child("\u{27f3}");
    let pill = hovering("update-btn", pill, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
    Some(Tip::new("update-btn-tip", title, pill))
}

/// A title bar tool: id, icon, tip, count, what a click dispatches.
type Tool = (&'static str, &'static [u8], String, usize, Box<dyn Action>);

/// The small count at the top right of title bar tool `id`, in `fill` with its number in `text`.
pub(super) fn count_badge(id: &'static str, count: usize, fill: Rgba, text: Rgba) -> Div {
    div()
        .debug_selector(move || format!("{id}-count"))
        .absolute()
        .top(px(1.0))
        .right(px(0.0))
        .min_w(px(13.0))
        .h(px(13.0))
        .px(px(3.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(hsla(fill))
        .text_color(hsla(text))
        .text_size(px(9.0))
        .font_weight(FontWeight::BOLD)
        .child(count.to_string())
}

/// What a row of the `…` menu does: its item's click.
enum Fold {
    Home,
    NewTab,
    Layouts,
    Toggle(String),
    Show(String),
    Update,
    Screenshot,
}

impl Fold {
    fn run(&self, ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        match self {
            Fold::Home => ws.show_home(window, cx),
            Fold::NewTab => ws.new_tab(&NewTab, window, cx),
            Fold::Layouts => ws.layouts_menu(&super::LayoutsMenu, window, cx),
            Fold::Toggle(id) => match id.as_str() {
                "left" => ws.toggle_sidebar(&ToggleSidebar, window, cx),
                "right" => ws.toggle_side_panel(&ToggleSidePanel, window, cx),
                other => ws.toggle_node(other, window, cx),
            },
            Fold::Show(block) => {
                ws.show_block_action(&super::ShowBlock { block: block.clone() }, window, cx)
            }
            Fold::Update => ws.restart_to_update(&RestartToUpdate, window, cx),
            Fold::Screenshot => ws.toggle_screenshot_mode(&super::ToggleScreenshotMode, window, cx),
        }
    }
}

/// A header item's natural width in the bar, about (#940): its buttons; the brand's mark, name
/// and padding; the update pill and the screenshot chip, as they show. `first`: the bar's first.
fn item_width(item: &HeaderItem, first: bool, cx: &App) -> f32 {
    match item {
        HeaderItem::Brand => 125.0,
        HeaderItem::NewTab => 34.0,
        // The pill with its margin, the chip with its text, and the gap between them.
        HeaderItem::Update => {
            let pill = crate::updates::status(cx).pill_title().is_some();
            let chip = super::screenshot::on(cx);
            let (pill, chip) = (if pill { 36.0 } else { 0.0 }, if chip { 150.0 } else { 0.0 });
            pill + chip + if pill > 0.0 && chip > 0.0 { 2.0 } else { 0.0 }
        }
        // With the line and the gap before it.
        HeaderItem::Toggle(_) if !first => 39.0,
        _ => 28.0,
    }
}

/// A tool's button in the title bar: its icon, and a small accent count while something runs.
fn tool_button(
    id: &'static str,
    glyph: &'static [u8],
    tip: String,
    count: usize,
    action: Box<dyn Action>,
    t: &ChromeTheme,
) -> AnyElement {
    let glyph = icons::icon(glyph, 16.0)
        .text_color(hsla(t.text_dim))
        .group_hover(id, |s| s.text_color(hsla(t.text)));
    let badge = (count > 0).then(|| count_badge(id, count, t.accent, t.accent_contrast));
    let button = div()
        .id(id)
        .group(id)
        .debug_selector(move || id.into())
        // A button in the drag area must not move the window.
        .occlude()
        .relative()
        // The tools with a menu hang it below the bar, right edges in line. No other tool is
        // marked: its press would stay noted for a menu a key opens later.
        .when(matches!(id, "tool-forwards" | "tool-layouts"), |d| {
            d.child(manifold_ui::menu_anchor(manifold_ui::Align::Right))
        })
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(manifold_ui::rpx(7.0))
        .cursor_pointer()
        .on_click(move |_: &ClickEvent, window, cx| {
            window.dispatch_action(action.boxed_clone(), cx)
        })
        .child(glyph)
        .children(badge);
    let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
    Tip::new(SharedString::from(format!("{id}-tip")), tip, button).flex_none().into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Shell;

    /// #765: the update's restart says terminals run on only in a run with holders.
    #[gpui::test]
    fn an_update_says_terminals_run_on_only_with_holders(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let dir = tempfile::tempdir().unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, _| {
                assert_eq!(ws.notice_body(), NOTICE_BODY);
                ws.launcher.keep_terminals(Some(crate::holders::tests::fake(dir.path())));
                assert_eq!(ws.notice_body(), NOTICE_BODY_KEPT);
            })
        });
    }
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use manifold_core::layout::{PaneId, Tabs};
    use manifold_core::palette::ThemeId;
    use manifold_core::shell::PaneLaunch;

    /// One pane whose shell never started, in a drawn window.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file = manifold_config::store::ConfigFile::detached(
            manifold_config::repair::Platform::current(),
        );
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            manifold_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> = vec![(1, PaneLaunch::default())];
            let tabs = Tabs::new(&ids, 1);
            let none = || "none".to_owned();
            let shell = Shell::start_pane(
                Err(none()),
                Some(none()),
                manifold_core::theme_file::Palette::builtin(ThemeId::default()),
            )
            .unwrap();
            let shells = vec![(1, PaneLaunch::default(), shell)];
            let mut ws = Workspace::new(tabs, shells, launcher, false, window, cx);
            ws.boot = super::super::Boot::Gone;
            ws
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (view, cx)
    }

    /// A click on the title bar's button `id`, as the window last drew it.
    fn click(id: &'static str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let at = cx.debug_bounds(id).expect("the button is drawn");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    /// Acceptance (#1183): a title-bar button, which takes the mouse from the window's drag area,
    /// shows its tooltip (name and shortcut) once the mouse rests on it; a press hides it.
    #[gpui::test]
    fn a_title_bar_button_shows_its_tooltip(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.simulate_resize(gpui::size(px(1400.0), px(600.0)));
        draw(cx);
        let overlay = cx.update(|_, cx| view.read(cx).overlay.clone());
        let tip = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            cx.update(|_, cx| overlay.read(cx).tip_text().map(|t| t.to_string()))
        };
        for (id, name) in [("tool-office", "office"), ("tool-activity", "activity")] {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay = std::time::Duration::from_millis(
                manifold_core::timers::TooltipClock::DELAY_MS + 20,
            );
            std::thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
            let shown = tip(cx).unwrap_or_else(|| panic!("{id} shows no tooltip"));
            assert!(shown.to_lowercase().contains(name), "{id}: {shown}");
        }
        let at = cx.debug_bounds("tool-activity").unwrap().center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(tip(cx), None, "a press leaves the tooltip over what it opens");
    }

    /// #986: the title bar's search pill opens Ctrl+K; in a narrow window it is the icon, which
    /// opens it too.
    #[gpui::test]
    fn the_search_pill_opens_ctrl_k_and_shrinks_to_an_icon(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut widths = Vec::new();
        for width in [1400.0, 420.0] {
            cx.simulate_resize(gpui::size(px(width), px(600.0)));
            draw(cx);
            let at = cx.debug_bounds("search-pill").expect("no search button");
            widths.push(f32::from(at.size.width));
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| assert!(view.read(cx).open.picker.is_some(), "no Ctrl+K at {width}"));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| ws.open_picker(&Default::default(), window, cx))
            });
        }
        assert_eq!(widths, [header_fit::SEARCH_PILL, header_fit::SEARCH_ICON]);
    }

    /// #940: WHEN the header holds more than fits THEN the window can still be
    /// moved by its header, and what does not fit folds into one menu, from the right.
    #[gpui::test]
    fn a_full_header_folds_from_the_right_into_a_menu(cx: &mut TestAppContext) {
        let (view, cx) = crate::workspace::areas::tests::window(cx);
        let text = r#"{"header":["brand","newTab","space","activity","office","sftp","memory",
            "files","layouts"],"body":{"row":["panes"]}}"#;
        crate::workspace::areas::tests::use_file(&view, text, cx);
        assert!(cx.debug_bounds("fold-chip").is_none(), "folded at 1400");
        let (left, right) = window_chrome::insets(10.0);
        cx.simulate_resize(gpui::size(px(left + right + 300.0), px(600.0)));
        draw(cx);
        assert!(cx.debug_bounds("fold-chip").is_some(), "nothing folded");
        assert!(cx.debug_bounds("brand").is_some(), "the first item folded");
        assert!(cx.debug_bounds("tool-layouts").is_none(), "the last item did not fold");
        let room = cx.update(|_, cx| view.read(cx).cat_room().get());
        assert!(room.size.width >= px(47.5), "the free stretch is gone: {room:?}");
        // The menu names each folded item as its click.
        let folded = [HeaderItem::Block(Place::of(Block::Files)), HeaderItem::Layouts];
        let labels: Vec<String> = cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let rows = folded.iter().flat_map(|item| ws.fold_rows(item, cx));
                rows.filter_map(|row| match row {
                    manifold_ui::MenuItem::Item { label, .. } => Some(label.to_string()),
                    _ => None,
                })
                .collect()
            })
        });
        assert_eq!(labels, ["Files", "Layouts"]);
    }

    /// #940: the `…` opens its menu, and a row does what its item does. A folded
    /// toggle of the default layout names what its button names.
    #[gpui::test]
    fn the_fold_menu_runs_its_rows(cx: &mut TestAppContext) {
        // The new tab's pty has threads of its own.
        cx.executor().allow_parking();
        let (view, cx) = crate::workspace::areas::tests::window(cx);
        let label = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
            let rows = ws.fold_rows(&HeaderItem::Toggle("left".into()), cx);
            match rows.first() {
                Some(manifold_ui::MenuItem::Item { label, .. }) => label.to_string(),
                _ => String::new(),
            }
        };
        let left = cx.update(|_, cx| view.update(cx, label));
        assert!(left.ends_with(" sidebar"), "the default's left toggle reads {left:?}");
        let text = r#"{"header":["brand","space","activity","office","sftp","memory","files",
            "layouts","newTab"],"body":{"row":["panes"]}}"#;
        crate::workspace::areas::tests::use_file(&view, text, cx);
        let (left, right) = window_chrome::insets(10.0);
        cx.simulate_resize(gpui::size(px(left + right + 300.0), px(600.0)));
        draw(cx);
        let tabs = cx.update(|_, cx| view.read(cx).tabs.count());
        let fold = cx.debug_bounds("fold-chip").expect("nothing folded");
        cx.simulate_click(fold.center(), gpui::Modifiers::none());
        draw(cx);
        let open = cx.update(|window, cx| {
            manifold_ui::OverlayHost::for_window(window, cx).is_some_and(|o| o.read(cx).menu_open())
        });
        assert!(open, "the … opened no menu");
        // The rows go from the left: New tab, the header's last item, is the last one.
        const ROWS: [&str; 8] = [
            "menu-row-0",
            "menu-row-1",
            "menu-row-2",
            "menu-row-3",
            "menu-row-4",
            "menu-row-5",
            "menu-row-6",
            "menu-row-7",
        ];
        let last = ROWS.iter().rev().find_map(|id| cx.debug_bounds(id)).expect("no rows");
        cx.simulate_click(last.center(), gpui::Modifiers::none());
        draw(cx);
        assert_eq!(cx.update(|_, cx| view.read(cx).tabs.count()), tabs + 1, "no new tab");
    }

    /// #940: with no layout file the header is today's bar, its buttons in today's order.
    #[gpui::test]
    fn the_default_header_draws_todays_buttons_in_order(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx);
        draw(cx);
        // #940: and the layouts menu before the panel's button.
        const ORDER: [&str; 8] = [
            "sidebar-btn",
            "brand",
            "new-tab",
            "tool-activity",
            "tool-office",
            "tool-sftp",
            "tool-layouts",
            "side-panel-btn",
        ];
        let mut last = f32::NEG_INFINITY;
        for id in ORDER {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
            let x = f32::from(at.origin.x);
            assert!(x > last, "{id} is not right of the one before");
            last = x;
        }
    }

    /// #940: a header draws what its layout names, and nothing it leaves out.
    #[gpui::test]
    fn a_header_draws_only_its_items(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let text = r#"{"header":["brand","space","sftp"],"body":"panes"}"#;
        let layout = manifold_core::window_layout::parse("x", text).layout.unwrap();
        cx.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.layout = Rc::new(layout);
                cx.notify();
            })
        });
        draw(cx);
        assert!(cx.debug_bounds("brand").is_some());
        assert!(cx.debug_bounds("tool-sftp").is_some());
        for gone in ["tool-office", "sidebar-btn", "side-panel-btn", "new-tab"] {
            assert!(cx.debug_bounds(gone).is_none(), "{gone} is drawn");
        }
    }

    /// #612: the SFTP badge follows the transfers with nothing else drawing the window: a
    /// started transfer and a finished one each draw the title bar again within a look, and a
    /// quiet look draws nothing.
    #[gpui::test]
    fn the_sftp_badge_follows_the_transfers(cx: &mut TestAppContext) {
        use manifold_sftp::engine::{Ask, ConflictAction, Endpoint, Question};
        use manifold_ui::motion::{self, Mode, Motion};
        use std::sync::{Arc, Mutex, mpsc};
        let (view, cx) = setup(cx);
        // Nothing else draws it: the pane's exit is in, and no fade asks for frames (they run
        // on the real clock, the looks on the test's).
        super::super::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        let draws = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.update(|_, cx| view.read(cx).parts.0[&Part::TitleBar].read(cx).draws)
        };
        let look = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(SFTP_LOOK);
            cx.run_until_parked();
            draws(cx)
        };
        let engine = crate::sftp::SftpEngine::default();
        let transfers = engine.0.clone();
        cx.update(|window, cx| {
            cx.set_global(engine);
            window.refresh();
            window.draw(cx).clear(cx);
        });
        // A frame a fade asked for before motion went off may still come.
        look(cx);
        let quiet = look(cx);
        assert_eq!(look(cx), quiet, "nothing ran, yet the title bar was drawn again");
        // A copy onto a name that is taken waits for its question: it runs until that is answered.
        let dir = tempfile::tempdir().unwrap();
        for side in ["from", "to"] {
            std::fs::create_dir(dir.path().join(side)).unwrap();
            std::fs::write(dir.path().join(side).join("a.txt"), side).unwrap();
        }
        let (answer, answered) = mpsc::channel::<()>();
        let (asking, asked) = mpsc::channel::<()>();
        let answered = Mutex::new((asking, answered));
        let ask: Ask = Arc::new(move |_: Question| {
            let ends = answered.lock().unwrap();
            let _ = ends.0.send(());
            let _ = ends.1.recv();
            (ConflictAction::Skip, false)
        });
        let end = |id: &str| Endpoint {
            fs: Arc::new(manifold_sftp::LocalFs::default()),
            label: "Local".into(),
            id: id.into(),
        };
        // One part each: "from/a.txt" joined on Windows is a name with a "/" in it.
        let path = |parts: &[&str]| {
            let p = parts.iter().fold(dir.path().to_path_buf(), |p, part| p.join(part));
            p.to_string_lossy().into_owned()
        };
        let (from, to) = (path(&["from", "a.txt"]), path(&["to"]));
        let id = transfers.start(end("a"), vec![from], end("b"), to, ask);
        let waiting = asked.recv_timeout(std::time::Duration::from_secs(20)).is_ok();
        assert!(waiting, "the copy never asked: {:?}", transfers.snapshot());
        let started = look(cx);
        assert!(started > quiet, "a started transfer did not reach the badge");
        answer.send(()).unwrap();
        assert!(transfers.wait(id).is_some_and(|s| s.state.finished()));
        assert!(look(cx) > started, "a finished transfer did not reach the badge");
    }

    #[gpui::test]
    fn the_title_bar_buttons_hide_and_show_both_side_columns(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let shown = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                (ws.sidebar.visible, ws.side.shown_width().is_some())
            })
        };
        assert_eq!(shown(cx), (true, false), "as a fresh config has them");
        click("sidebar-btn", cx);
        assert_eq!(shown(cx), (false, false));
        click("side-panel-btn", cx);
        assert_eq!(shown(cx), (false, true));
        // Still there with their column closed or open: the same button brings it back.
        click("sidebar-btn", cx);
        click("side-panel-btn", cx);
        assert_eq!(shown(cx), (true, false));
    }

    /// #532: a narrow window puts the sidebar out of the way and keeps its setting; the button
    /// still brings it back there, and a wide window shows the setting again.
    #[gpui::test]
    fn a_narrow_window_hides_the_sidebar_and_keeps_its_setting(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // Shown now, and as the config keeps it.
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let sidebar = &view.read(cx).sidebar;
                (sidebar.visible, sidebar.setting())
            })
        };
        let resize = |width: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(width), px(420.0)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        };
        resize(560.0, cx);
        assert_eq!(state(cx), (false, true), "out of the way, the setting kept");
        click("sidebar-btn", cx);
        assert_eq!(state(cx), (true, true), "the button brings it back");
        click("sidebar-btn", cx);
        resize(1200.0, cx);
        assert_eq!(state(cx), (true, true), "a wide window shows the setting");
        // Hidden while wide: the setting is off, and a toggle while narrow does not turn it on.
        click("sidebar-btn", cx);
        resize(560.0, cx);
        assert_eq!(state(cx), (false, false));
        click("sidebar-btn", cx);
        assert_eq!(state(cx), (true, false));
        resize(1200.0, cx);
        assert_eq!(state(cx), (false, false));
    }

    /// #532: the right panel steps aside in a narrow window as the sidebar does, and comes back.
    #[gpui::test]
    fn a_narrow_window_hides_the_right_panel_and_keeps_its_setting(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        // Shown now, and as the config keeps it.
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let side = &view.read(cx).side;
                (side.shown_width().is_some(), side.ui()[0].1.as_bool() == Some(true))
            })
        };
        let resize = |width: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(width), px(420.0)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        };
        resize(1200.0, cx);
        if !state(cx).0 {
            click("side-panel-btn", cx);
        }
        assert_eq!(state(cx), (true, true), "shown while wide");
        // Under 800, where the panel steps aside, with room for the whole header: narrower, the
        // button folds into the header's menu first (#940).
        resize(760.0, cx);
        assert_eq!(state(cx), (false, true), "out of the way, the setting kept");
        click("side-panel-btn", cx);
        assert_eq!(state(cx), (true, true), "the button brings it back");
        resize(1200.0, cx);
        assert_eq!(state(cx), (true, true), "a wide window shows the setting");
    }

    /// "Restart & update" quits past `should_close`: a document in Files with unsaved changes is
    /// named in its question, as "Quit Manifold?" names it (#414).
    #[gpui::test]
    fn restart_to_update_names_an_unsaved_document(cx: &mut TestAppContext) {
        let (view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|_, cx| crate::updates::staged_for_test(cx, "0.62.0"));
        let question = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).restart_question(cx).expect("an update is staged"))
        };
        assert!(!question(cx).contains("Unsaved"), "nothing is unsaved yet");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "one\n").unwrap();
        let file = manifold_core::workspace_files::read_file(dir.path(), "a.md").unwrap();
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update_in(cx, |doc, window, cx| {
            doc.show(dir.path().to_path_buf(), "a.md".into(), file, window, cx);
            doc.type_text("x", cx);
        });
        let lost = "Unsaved changes in \u{201c}a.md\u{201d} will be lost.";
        assert!(question(cx).contains(lost), "the restart drops the edit unasked");
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.restart_to_update(&RestartToUpdate, window, cx))
        });
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// A window as the update card tests need it: no fades, which would ask for frames.
    fn notice_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        use manifold_ui::motion::{Mode, Motion};
        let (view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        (view, cx)
    }

    /// An update staged as the updater says it: the window follows.
    fn stage(cx: &mut VisualTestContext) {
        cx.update(|_, cx| crate::updates::staged_for_test(cx, "0.63.0"));
        cx.run_until_parked();
        draw_twice(cx);
    }

    /// Two frames: the pill's probe learns its place in the first, the card follows in the second.
    fn draw_twice(cx: &mut VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }
    }

    fn press(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        draw_twice(cx);
    }

    /// #685: no card without a staged update; a staged one opens it under the pill, its ✕ closes
    /// it and leaves the pill, and the update found staged again opens nothing this start.
    #[gpui::test]
    fn a_staged_update_opens_its_card_once_under_the_pill(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        draw_twice(cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "a card without an update");
        stage(cx);
        let pill = cx.debug_bounds("update-btn").expect("the pill is drawn");
        let card = cx.debug_bounds("update-notice").expect("a staged update opens its card");
        // Its arrow above it, in the room the probe spans.
        let at = cx.update(|_, cx| view.read(cx).update_notice.at.get());
        assert_eq!(card.top() - at.top(), px(ARROW_H), "no room for the arrow above the card");
        assert!(card.top() > pill.bottom(), "the card does not hang under the pill");
        let middle = pill.center().x;
        assert!(card.left() < middle && middle < card.right(), "the card is not under the pill");
        press("update-notice-close", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the \u{2715} left the card up");
        assert!(cx.debug_bounds("update-btn").is_some(), "the pill went with the card");
        stage(cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the card opened again");
    }

    /// #685: an update staged before the window came (a slow start) opens the card too.
    #[gpui::test]
    fn an_update_staged_before_the_window_opens_its_card(cx: &mut TestAppContext) {
        cx.update(|cx| crate::updates::staged_for_test(cx, "0.63.0"));
        let (_view, cx) = notice_window(cx);
        draw_twice(cx);
        assert!(cx.debug_bounds("update-notice").is_some(), "no card for an early update");
    }

    /// #685: the card's "Restart & install" closes it and asks to restart, as the pill does.
    #[gpui::test]
    fn the_cards_button_asks_to_restart(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        stage(cx);
        press("update-notice-install", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the card stayed up");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// #685: the card ends just past the pill where the window has room, else keeps off the
    /// window's edges; its arrow points at the pill's middle within the card's straight edge.
    #[test]
    fn the_card_hangs_under_the_pill() {
        let pill = |x: f32| Bounds::new(point(px(x), px(4.0)), gpui::size(px(32.0), px(32.0)));
        // Near the bar's left end, where the native bar has it.
        assert_eq!(notice_place(pill(200.0), 1200.0), (12.0, 44.0, 204.0));
        assert_eq!(notice_place(pill(800.0), 1200.0), (568.0, 44.0, 248.0));
        // Past a narrow window's edge: the card stays in it, the arrow at the end of its edge.
        assert_eq!(notice_place(pill(900.0), 600.0), (320.0, 44.0, 250.0));
    }
}
