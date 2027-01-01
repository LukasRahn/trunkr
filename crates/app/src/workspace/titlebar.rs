//! The title bar: the toggle of the sidebar, the brand (Home), Ctrl+K's button, the overview's, the
//! free stretch that moves the window, the bell ([`super::messages`]), the update pill (#34), the tools and the
//! toggle of the side panel (#437); on Windows the window's own buttons, drawn here because the
//! window has no frame. Nothing folds: the free stretch gives way first, then the overview's button and
//! Ctrl+K's are icons. Being offline is the account button's line. The update pill opens and closes the
//! card under it, which installs the update (#685). The window's own title is told from here too.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, PathBuilder, Pixels,
    SharedString, StyleRefinement, Window, actions, canvas, div, point, prelude::*, px, relative,
};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::dialog::{Running, quit_question_with, unsaved_line};
use trunkr_core::flags::Flags;
use trunkr_core::header_fit;
use trunkr_core::keybindings::{Action as KeyAction, ResolvedBindings};
use trunkr_core::layout::PaneId;
use trunkr_core::projects;
use trunkr_pulse::bell::Target;
use trunkr_ui::motion::{self, Curve, Side};
use trunkr_ui::{
    Align, Button, ButtonVariant, HoverLook, IconButton, IconKind, MenuFamily, MenuItem, Tip,
    agree, confirm, hovering, hsla, menu_anchor, open_dropdown, shadow, ui_font,
};
use trunkr_update::status::Phase;

// The update pill's and Settings' "Restart & update".
actions!(workspace, [RestartToUpdate]);

use super::agent_asks::{note_on_device, noted_on_device};
use super::parts::Part;
use super::sidebar::item;
use super::{Message, OpenPrompts, Pane, ToggleSidePanel, ToggleSidebar, Workspace};
use crate::config::AppConfig;
use crate::icons;
use crate::window_chrome::{self, TITLE_BAR_HEIGHT};

/// How often the tools' badge looks at the transfers ([`Workspace::watch_sftp`]).
const SFTP_LOOK: Duration = Duration::from_secs(1);

/// The SFTP transfers not finished yet.
pub(super) fn sftp_running(cx: &App) -> usize {
    let engine = cx.try_global::<crate::sftp::SftpEngine>();
    engine.map_or(0, |e| e.0.snapshot().iter().filter(|s| !s.state.finished()).count())
}

/// The device's note (`ui`, never synced) of the version whose "New update available" the user has
/// answered, and the key of that message.
const UPDATE_TOLD: &str = "updateTold";

/// The update card: its width, the room it keeps from the window's edges, and how far below the
/// pill it hangs.
const NOTICE_WIDTH: f32 = 268.0;
const NOTICE_EDGE: f32 = 12.0;
const NOTICE_GAP: f32 = 8.0;
/// Its arrow (a 12 px square on its corner): half its base, and its height.
const ARROW_HALF: f32 = 9.0;
const ARROW_H: f32 = 9.0;
/// What the restart does, under the card's title.
const NOTICE_BODY: &str = "Trunkr ends every agent and terminal, installs it and reopens.";
/// The same while terminals run in their holders (#765): an update leaves them running.
const NOTICE_BODY_KEPT: &str =
    "Trunkr will install it and reopen. Terminals and agents at work run on.";

/// The card under the update pill (#685): it opens with the pill or the message that says so, and
/// goes with the pill, its × or its button.
#[derive(Default)]
pub(super) struct UpdateNotice {
    /// The version it was opened for: one that comes later does not open it by itself.
    open_for: Option<Option<String>>,
    /// Where the pill was drawn last ([`pill_probe`]).
    pill: Rc<Cell<Bounds<Pixels>>>,
    /// Where the card was drawn last: it covers the browser pages it reaches.
    pub(super) at: Rc<Cell<Bounds<Pixels>>>,
}

/// One of the title bar's items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarItem {
    /// The buttons that hide and show the sidebar and the side panel.
    Sidebar,
    Panel,
    Brand,
    /// The update's pill, while it shows.
    Update,
    Tools,
    Bell,
}

/// The items on each side of Ctrl+K's button, the overview's and the free stretch, from the left.
const LEFT: [BarItem; 2] = [BarItem::Sidebar, BarItem::Brand];
/// The bell first: a message is a line in the free stretch right beside it.
const RIGHT: [BarItem; 4] = [BarItem::Bell, BarItem::Update, BarItem::Tools, BarItem::Panel];

impl Workspace {
    /// The title bar in its place in the window: a cached part ([`super::parts`]) in the strip
    /// that moves the window. The strip lies outside the part: gpui drops a cached view's window
    /// control areas on every frame that reuses it (#248).
    pub(super) fn title_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let part = self.cached_part(Part::TitleBar, StyleRefinement::default().size_full(), cx);
        let strip = div().flex_none().w_full().h(px(TITLE_BAR_HEIGHT));
        window_chrome::moves_window(strip).child(part)
    }

    pub(super) fn render_title_bar(
        &self,
        t: &ChromeTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let style = crate::theme::style(cx);
        // A theme with light in its ground and no fill for the bar: the light goes on behind it.
        let lit = style.title_bar.is_none() && !style.light.is_empty();
        let t = &crate::theme::over_fill(t, lit || style.title_bar.is_some());
        // macOS keeps its traffic lights at the left; Windows gets our buttons at the right.
        let (left, right) = window_chrome::insets(10.0, window);
        let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        // Ctrl+K's button (#986) is the pill where the free stretch has room for that.
        let items = LEFT.into_iter().chain(RIGHT);
        let widths = items.map(|item| item_width(item, cx)).filter(|width| *width > 0.0);
        let overview = header_fit::OVERVIEW_LEFT + header_fit::OVERVIEW_ICON;
        let middle = [header_fit::SEARCH_ICON, overview];
        let widths: Vec<f32> = widths.chain(middle).collect();
        let avail = f32::from(window.viewport_size().width) - left - right;
        let space = header_fit::space(&widths, avail);
        let pill = header_fit::search_pill(space);
        let mut items: Vec<AnyElement> = Vec::new();
        for item in LEFT {
            items.extend(self.bar_item(item, t, &bindings, cx));
        }
        items.push(self.search_button(pill, t, &bindings, cx));
        // The introduction has the whole window, with nothing to step back from.
        if !self.on_first_steps() {
            items.push(self.overview_button(header_fit::overview_word(space), t, &bindings, cx));
        }
        items.push(self.cat_room_element());
        for item in RIGHT {
            items.extend(self.bar_item(item, t, &bindings, cx));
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
            .when(!lit, |bar| bar.bg(hsla(t.ground)))
            // A theme's fill (#997) under the items.
            .relative()
            .children(crate::theme::style(cx).title_bar.as_ref().map(|fill| {
                let square = gpui::Corners::all(px(0.0));
                trunkr_ui::fill_layer(fill, square).debug_selector(|| "title-bar-fill".into())
            }))
            .children(items)
    }

    /// Ctrl+K's button (#986): a pill that reads like a field, "Search…" and the chord, or in a
    /// narrow bar its icon with the chord in its tip. A click opens Ctrl+K; only its own box
    /// takes the mouse, the stretch around it still moves the window.
    fn search_button(
        &self,
        pill: bool,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "search-pill";
        let button = div()
            .id(id)
            .debug_selector(move || id.into())
            .occlude()
            .relative()
            .child(pill_probe(&self.open.picker_pill))
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.0))
            .rounded(trunkr_ui::rpx(7.0))
            .cursor_pointer()
            .text_color(hsla(t.text_faint))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_picker(&super::OpenPicker::default(), window, cx)
            }))
            .child(icons::icon(icons::SEARCH, 13.0).text_color(hsla(t.text_faint)));
        let button = if pill {
            let key = bindings.chord(KeyAction::Launcher).map(|chord| {
                div()
                    .flex_none()
                    .px(px(5.0))
                    .rounded(trunkr_ui::rpx(4.0))
                    .border_1()
                    .border_color(hsla(t.border))
                    .text_size(px(tokens::UI_FONT_XS))
                    .child(chord.to_owned())
            });
            button
                .w(px(header_fit::SEARCH_PILL))
                .gap(px(7.0))
                .px(px(9.0))
                .bg(hsla(t.bg))
                .border_1()
                .border_color(hsla(t.border))
                .text_size(px(tokens::UI_FONT_SM))
                .child(div().flex_1().min_w(px(0.0)).child("Search\u{2026}"))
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
        let tip = bindings.labeled("Search", KeyAction::Launcher);
        Tip::new("search-pill-tip", tip, button).flex_none().into_any_element()
    }

    /// The button of the overview: to all panes at once, and lit while they show, back from them.
    /// `word`: there is room for its name.
    fn overview_button(
        &self,
        word: bool,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = "overview-btn";
        let on = self.overview_lists();
        let text = if on { t.text } else { t.text_dim };
        let glyph = icons::icon(icons::OVERVIEW, 16.0)
            .text_color(hsla(text))
            .group_hover(id, |s| s.text_color(hsla(t.text)));
        let button = div()
            .id(id)
            .group(id)
            .debug_selector(|| id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(28.0))
            .rounded(trunkr_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle_overview(&super::ShowOverview, window, cx)
            }))
            .child(glyph);
        let button = if word {
            let name = div()
                .text_size(px(tokens::UI_FONT_SM))
                .text_color(hsla(text))
                .group_hover(id, |s| s.text_color(hsla(t.text)))
                .child("Overview");
            button.w(px(header_fit::OVERVIEW_WORD)).gap(px(7.0)).whitespace_nowrap().child(name)
        } else {
            button.w(px(header_fit::OVERVIEW_ICON))
        };
        let rest = if on { t.hover } else { Rgba::hexa(0, 0.0) };
        let button = hovering(id, button, HoverLook::bg(rest, t.hover));
        let what = if on { "Back to where you were" } else { "All agents and terminals at once" };
        let tip = bindings.labeled(what, KeyAction::Overview);
        let left = px(header_fit::OVERVIEW_LEFT);
        Tip::new("overview-btn-tip", tip, button).flex_none().ml(left).into_any_element()
    }

    /// The free middle of the bar: the cat's room (#748), which moves the window.
    fn cat_room_element(&self) -> AnyElement {
        let room = super::onboarding::probe(self.cat_room());
        // At least its least, so the window stays movable by its title bar (#940).
        let least = px(header_fit::SPACE_MIN);
        div().flex_1().min_w(least).h_full().relative().child(room).into_any_element()
    }

    /// What one item of the bar draws: none for the pill without an update.
    fn bar_item(
        &self,
        item: BarItem,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match item {
            // The introduction covers the sidebar, and the overview.
            BarItem::Sidebar if self.on_first_steps() || self.on_overview() => {
                vec![div().flex_none().w(px(item_width(item, cx))).into_any_element()]
            }
            BarItem::Sidebar => vec![self.toggle_button(item, t, bindings, cx)],
            // A page covers the panel too, so its toggle would do nothing to see: its place stays
            // empty, and nothing beside it moves.
            BarItem::Panel if self.page.is_some() => {
                vec![div().flex_none().w(px(item_width(item, cx))).into_any_element()]
            }
            BarItem::Panel => {
                // A thin line between the tools and the panel's toggle.
                let line = div().flex_none().w(px(1.0)).h(px(16.0)).mx(px(4.0));
                let line = line.bg(hsla(t.border)).into_any_element();
                vec![line, self.toggle_button(item, t, bindings, cx)]
            }
            BarItem::Brand => vec![self.brand(t, bindings, cx)],
            BarItem::Update => {
                let pill = update_pill(t, &self.update_notice.pill, cx);
                pill.map(IntoElement::into_any_element).into_iter().collect()
            }
            BarItem::Bell => vec![self.bell_button(t, cx)],
            BarItem::Tools => vec![self.tools_button(t, cx)],
        }
    }

    /// The tools used now and then, behind one button (SFTP, port forwards, the prompt library),
    /// and a small count while transfers or forwards run.
    fn tools_button(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = "tools-btn";
        let count = sftp_running(cx) + forwards_on(cx);
        let glyph = icons::icon(icons::WRENCH, 16.0)
            .text_color(hsla(t.text_dim))
            .group_hover(id, |s| s.text_color(hsla(t.text)));
        let badge = (count > 0).then(|| count_badge(id, count, t.text, t.bg));
        let button = div()
            .id(id)
            .group(id)
            .debug_selector(|| id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .relative()
            .child(menu_anchor(Align::Right))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(trunkr_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                let rows = this.tool_rows(cx);
                open_dropdown(window, cx, MenuFamily::Floating, e.position(), rows);
            }))
            .child(glyph)
            .children(badge);
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new("tools-btn-tip", "Tools", button).flex_none().into_any_element()
    }

    /// The menu of the tools, each with what runs in it.
    fn tool_rows(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let says = |row: MenuItem, says: Option<String>| match says {
            Some(says) => row.right(says),
            None => row,
        };
        let running = sftp_running(cx);
        let sftp = item(
            trunkr_core::sftp::OPEN,
            Box::new(|ws, window, cx| ws.open_sftp(&crate::sftp::OpenSftp, window, cx)),
            cx,
        )
        .icon(icons::TRANSFER);
        let mut rows = vec![says(sftp, (running > 0).then(|| format!("{running} running")))];
        if Flags::this_build().port_forwards {
            let on = forwards_on(cx);
            rows.push(says(self.forwards_item(cx), (on > 0).then(|| format!("{on} on"))));
        }
        let bindings = crate::resolved_bindings(cx.try_global::<AppConfig>().map(|c| &c.0.config));
        let prompts = item(
            "Prompts",
            Box::new(|ws, window, cx| ws.open_prompts(&OpenPrompts, window, cx)),
            cx,
        )
        .icon(icons::PROMPT);
        rows.push(says(prompts, bindings.chord(KeyAction::Prompts).map(str::to_owned)));
        rows
    }

    /// The window's own title, as the taskbar has it: where the user is, "shop · fix/header", a tab
    /// of no project by its title.
    pub(super) fn tell_window_title(&mut self, window: &mut Window, cx: &App) {
        let nowhere = self.tabs.count() == 0 && !self.on_empty_place();
        let title = match self.chosen_spot() {
            _ if self.page.is_some() || nowhere => "Trunkr".to_owned(),
            Some(spot) => projects::label(&self.projects.built, spot),
            None => self.tab_label(self.tabs.active_index(), cx).to_string(),
        };
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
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
            bindings.labeled("Home: projects & recent folders", KeyAction::Home),
            // The brand opens Home. Its fill eases in.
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
                    .rounded(trunkr_ui::rpx(7.0))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_size(px(tokens::UI_FONT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.text))
                    .child(icons::mark(18.0))
                    .child("Trunkr"),
                HoverLook::bg(Rgba::hexa(0, 0.0), t.hover),
            ),
        )
        .flex_none()
        .into_any_element()
    }

    /// `Hide sidebar`: what a click on the toggle of the sidebar or the panel does now.
    fn toggle_text(&self, item: BarItem) -> String {
        let (shown, name) = match item {
            BarItem::Sidebar => (self.sidebar.visible, "sidebar"),
            _ => (self.side.shown_width().is_some(), "right sidebar"),
        };
        format!("{} {name}", if shown { "Hide" } else { "Show" })
    }

    /// The toggle of the sidebar or the panel (#437): a click hides that column, or shows it
    /// again.
    fn toggle_button(
        &self,
        item: BarItem,
        t: &ChromeTheme,
        bindings: &ResolvedBindings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = item == BarItem::Panel;
        let (id, glyph, chord) = if panel {
            ("side-panel-btn", icons::PANEL_RIGHT, KeyAction::SidePanel)
        } else {
            ("sidebar-btn", icons::PANEL_LEFT, KeyAction::Sidebar)
        };
        let tip = bindings.labeled(&self.toggle_text(item), chord);
        let glyph = icons::icon(glyph, 16.0)
            .text_color(hsla(t.text_dim))
            .group_hover(id, |s| s.text_color(hsla(t.text)));
        let button = div()
            .id(id)
            .group(id)
            .debug_selector(move || id.into())
            // A button in the drag area must not move the window.
            .occlude()
            .relative()
            .when(panel, |d| d.child(pill_probe(&self.tour.panel)))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .rounded(trunkr_ui::rpx(7.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                if panel {
                    this.toggle_side_panel(&ToggleSidePanel, window, cx)
                } else {
                    this.toggle_sidebar(&ToggleSidebar, window, cx)
                }
            }))
            .child(glyph);
        let button = hovering(id, button, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
        Tip::new(SharedString::from(format!("{id}-tip")), tip, button)
            .flex_none()
            .into_any_element()
    }

    /// The tools' badge follows the transfers: they run on threads that tell no window, and the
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

    /// "Restart & update": asked first, since it ends every session; then the session is saved,
    /// the app quits, and the staged installer starts it again.
    pub(super) fn restart_to_update(
        &mut self,
        _: &RestartToUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(body) = self.restart_question(cx) else { return };
        self.update_answered(cx);
        let (this, named) = (cx.entity().downgrade(), self.unsaved_docs(cx));
        let answer = move |ok: bool, window: &mut Window, cx: &mut App| {
            if !ok {
                return;
            }
            let asked_again = this.update(cx, |ws, cx| {
                // Changed under the question, in the SFTP window: it was not named.
                let unnamed = ws.unsaved_docs(cx).iter().any(|doc| !named.contains(doc));
                if unnamed {
                    ws.restart_to_update(&RestartToUpdate, window, cx);
                }
                unnamed
            });
            if asked_again.unwrap_or(false) {
                return;
            }
            crate::updates::relaunch_after_quit(cx);
            let _ = this.update(cx, |ws, cx| {
                ws.quit.under_way = true;
                ws.flush(cx);
            });
            cx.quit();
        };
        let (title, yes) = ("Restart & update?", "Restart & update");
        match self.restart_ends_something(cx) {
            true => confirm(window, cx, title, body, yes, "Later", answer),
            false => agree(window, cx, title, body, yes, "Later", answer),
        }
    }

    /// Whether a terminal, typed text or an agent's answer is lost with an update's restart.
    fn restart_ends_something(&self, cx: &App) -> bool {
        let runs_on =
            self.launcher.holders().is_some() && self.live_outside_holders(cx).count() == 0;
        !runs_on || !self.unsaved_docs(cx).is_empty() || self.with_pending(None, cx).is_some()
    }

    /// What an update's restart does to the running sessions: with holders, agents and terminals run
    /// on.
    fn notice_body(&self) -> &'static str {
        if self.launcher.holders().is_some() { NOTICE_BODY_KEPT } else { NOTICE_BODY }
    }

    /// What "Restart & update?" says while an update is staged: the quit skips `should_close`, so
    /// an open document with unsaved changes is named here (#414), as "Quit Trunkr?" names it.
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
            Some(_) => {
                let (live, on) = (self.live_outside_holders(cx), self.how_many_go_on(false, cx));
                quit_question_with(live, on, &[]).map(|s| format!(" {s}"))
            }
            None => None,
        };
        let pending = self.with_pending(None, cx).map(|line| format!(" {line}"));
        let ending = ending.unwrap_or_default() + &pending.unwrap_or_default();
        Some(format!("Update{version} is ready. {body}{ending}{lost} Continue?"))
    }

    /// What runs that ends with the app: in no holder (#765).
    pub(super) fn live_outside_holders(&self, cx: &App) -> Running {
        let ends = |(id, p): &(&PaneId, &Pane)| {
            self.is_live(**id) && !p.view.read(cx).on_holder() && !self.rests_through(**id, cx)
        };
        let panes: Vec<PaneId> = self.panes.iter().filter(ends).map(|(id, _)| *id).collect();
        self.running_in(&panes, cx)
    }

    /// The card's title while it is up.
    fn update_notice_title(&self, cx: &App) -> Option<String> {
        let status = crate::updates::status(cx);
        let title = status.notice_title()?;
        (self.update_notice.open_for == Some(status.new_version)).then_some(title)
    }

    /// The card of the update that is ready, under its pill.
    pub(super) fn open_update_notice(&mut self, cx: &mut Context<Self>) {
        let status = crate::updates::status(cx);
        if status.phase != Phase::Downloaded {
            // The bell's row of one that is no longer: the card would come up with the next one.
            return;
        }
        self.leave_settings(cx);
        self.update_answered(cx);
        self.update_notice.open_for = Some(status.new_version);
        cx.notify();
    }

    /// The user has dealt with the message of the update that is ready: it goes, and is not said
    /// again for that version.
    fn update_answered(&mut self, cx: &mut Context<Self>) {
        self.unsay(UPDATE_TOLD, cx);
        let status = crate::updates::status(cx);
        let version = status.new_version.unwrap_or_default();
        if status.phase == Phase::Downloaded && !noted_on_device(UPDATE_TOLD, version.clone(), cx) {
            note_on_device(UPDATE_TOLD, version, cx);
        }
    }

    /// The message `key` was closed.
    pub(super) fn update_put_away(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == UPDATE_TOLD {
            self.update_answered(cx);
        }
    }

    fn close_update_notice(&mut self, cx: &mut Context<Self>) {
        self.update_notice.open_for = None;
        cx.notify();
    }

    /// Says that an update is ready until the user answers that, which goes for that version: one
    /// that went unanswered, with the app for instance, is said again.
    pub(super) fn tell_update(&mut self, cx: &mut Context<Self>) {
        let status = crate::updates::status(cx);
        if status.phase != Phase::Downloaded {
            // A newer one is on its way: what was ready no longer is.
            return self.unsay(UPDATE_TOLD, cx);
        }
        let version = status.new_version.unwrap_or_default();
        let line = format!("Trunkr {version}").trim_end().to_owned() + " is ready";
        let mut up = self.messages.stack.cards().iter();
        let says = up.any(|card| card.key.as_deref() == Some(UPDATE_TOLD) && card.line == line);
        if says || noted_on_device(UPDATE_TOLD, version, cx) {
            return;
        }
        let said = Message::news("New update available", line)
            .sign(icons::BRAND)
            .at(Target::Update)
            .asks(UPDATE_TOLD)
            .action("Restart & update", |ws, window, cx| {
                ws.restart_to_update(&RestartToUpdate, window, cx)
            })
            // The title bar's pill stays.
            .or("Later", |ws, _, cx| ws.update_answered(cx));
        self.say(said, cx);
    }

    /// Where the card lay in the last frame while it is up, for the browser pages under it.
    pub(super) fn update_notice_at(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.update_notice_title(cx).map(|_| self.update_notice.at.get())
    }

    /// The card under the update pill, with an arrow pointing at it. Not modal: it takes no focus,
    /// and the pill stays when it is gone.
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
        let (fill, line) = (hsla(t.bg_elev), hsla(t.border));
        let close = IconButton::close("update-notice-close", IconKind::Close)
            .on_press(cx.listener(|ws, _, _, cx| ws.close_update_notice(cx)));
        let install = Button::new("update-notice-install", "Restart & update")
            .variant(ButtonVariant::Primary)
            .on_press(cx.listener(|ws, _, window, cx| {
                ws.close_update_notice(cx);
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
            .rounded(trunkr_ui::rpx(tokens::RADIUS_LG))
            .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
            .child(title)
            .child(body)
            .child(div().mt(px(14.0)).flex().justify_end().child(install))
            .child(close);
        // The tip of a square on its corner, over the card's edge, so the edge runs on into the
        // arrow's two sides.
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
        // Where it lies, for the browser pages it covers: they are told in the next frame.
        let at = self.update_notice.at.clone();
        let probe = canvas(
            move |area, window, _| {
                if at.replace(area) != area {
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
            super::messages::MESSAGE_IN_MS,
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

/// Where the update card goes for a pill at `pill` in a window `width` wide: its left and top, and
/// its arrow's middle from the card's left. The card ends just past the pill where the window has
/// room; the arrow points at the pill's middle, within the card's straight edge.
fn notice_place(pill: Bounds<Pixels>, width: f32) -> (f32, f32, f32) {
    let (l, r) = (f32::from(pill.left()), f32::from(pill.right()));
    let max_left = (width - NOTICE_WIDTH - NOTICE_EDGE).max(NOTICE_EDGE);
    let left = (r + 4.0 - NOTICE_WIDTH).max(NOTICE_EDGE).min(max_left);
    let reach = NOTICE_EDGE + 6.0;
    let arrow = ((l + r) / 2.0 - left).clamp(reach, NOTICE_WIDTH - reach);
    (left, f32::from(pill.bottom()) + NOTICE_GAP, arrow)
}

/// Where a pill lies: the update's for its card, the search's for the picker; and what the tour
/// shows. A new place draws the
/// window again, so the card, built before the title bar is laid out, follows in the next frame.
pub(super) fn pill_probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> gpui::Canvas<()> {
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

/// The update pill, once an update is staged: a click opens its card and closes it. `at` learns
/// where it lies, for that card.
fn update_pill(
    t: &ChromeTheme,
    at: &Rc<Cell<Bounds<Pixels>>>,
    cx: &mut Context<Workspace>,
) -> Option<Tip> {
    let title = crate::updates::status(cx).notice_title()?;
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
        .rounded(trunkr_ui::rpx(8.0))
        .cursor_pointer()
        .text_size(px(19.0))
        .line_height(px(19.0))
        .text_color(hsla(t.text))
        .on_click(cx.listener(|ws, _: &ClickEvent, _, cx| match ws.update_notice_title(cx) {
            Some(_) => ws.close_update_notice(cx),
            None => ws.open_update_notice(cx),
        }))
        .child("\u{27f3}");
    let pill = hovering("update-btn", pill, HoverLook::bg(Rgba::hexa(0, 0.0), t.hover));
    Some(Tip::new("update-btn-tip", title, pill))
}

/// The small count at the top right of title bar tool `id`, in `fill` with its number in `text`.
pub(super) fn count_badge(id: &'static str, count: usize, fill: Rgba, text: Rgba) -> Div {
    div()
        .debug_selector(move || format!("{id}-count"))
        .absolute()
        .top(px(-1.0))
        .right(px(-3.0))
        .min_w(px(16.0))
        .h(px(16.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(hsla(fill))
        .text_color(hsla(text))
        .text_size(px(tokens::UI_FONT_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .child(count.to_string())
}

/// The port forwards that are on.
fn forwards_on(cx: &App) -> usize {
    cx.try_global::<crate::port_forward::PortForwards>().map_or(0, |forwards| forwards.on_count())
}

/// An item's width in the bar, about (#940): its buttons; the brand's mark, name and padding; the
/// update pill, as it shows.
fn item_width(item: BarItem, cx: &App) -> f32 {
    match item {
        BarItem::Brand => 125.0,
        // The pill with its margin.
        BarItem::Update => {
            if crate::updates::status(cx).notice_title().is_some() {
                36.0
            } else {
                0.0
            }
        }
        // With the line and the gap before it.
        BarItem::Panel => 39.0,
        _ => 28.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Shell;

    /// #765: the update's restart says agents and terminals run on only in a run with holders.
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
    use trunkr_core::layout::{PaneId, Tabs};
    use trunkr_core::palette::ThemeId;
    use trunkr_core::shell::PaneLaunch;

    /// One pane whose shell never started, in a drawn window.
    fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let file =
            trunkr_config::store::ConfigFile::detached(trunkr_config::repair::Platform::current());
        let launcher = crate::launch::Launcher::new(&file.config, None, None);
        cx.update(|cx| {
            trunkr_ui::init(cx);
            cx.set_global(AppConfig(file));
        });
        // The pane's pty has threads of its own, which wake its tasks from outside the test's
        // thread: gpui's check for that stands down.
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let ids: Vec<(PaneId, PaneLaunch)> = vec![(1, PaneLaunch::default())];
            let tabs = Tabs::new(&ids);
            let none = || "none".to_owned();
            let shell = Shell::start_pane(
                Err(none()),
                Some(none()),
                trunkr_core::theme_file::Palette::builtin(ThemeId::default()),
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
        for (id, name) in [("tools-btn", "tools"), ("tool-bell", "messages")] {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center();
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            cx.run_until_parked();
            // The tooltip's clock is the real one (`mono_ms`), its timer the test executor's.
            let delay =
                std::time::Duration::from_millis(trunkr_core::timers::TooltipClock::DELAY_MS + 20);
            std::thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
            let shown = tip(cx).unwrap_or_else(|| panic!("{id} shows no tooltip"));
            assert!(shown.to_lowercase().contains(name), "{id}: {shown}");
        }
        let at = cx.debug_bounds("tool-bell").unwrap().center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(tip(cx), None, "a press leaves the tooltip over what it opens");
    }

    /// #986: the title bar's search pill opens Ctrl+K and a second click closes it; in a narrow
    /// window it is the icon, which does the same.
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
            draw(cx);
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            cx.update(|_, cx| assert!(view.read(cx).open.picker.is_none(), "it stays at {width}"));
        }
        assert_eq!(widths, [header_fit::SEARCH_PILL, header_fit::SEARCH_ICON]);
    }

    /// WHEN the overview's button is clicked THEN all panes show at once, and a second click leads back;
    /// in a narrower window it is its icon and does the same, before the search is one.
    #[gpui::test]
    fn the_overviews_button_leads_there_and_back(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let mut widths = Vec::new();
        for width in [1400.0, 640.0] {
            cx.simulate_resize(gpui::size(px(width), px(600.0)));
            draw(cx);
            widths.push(f32::from(cx.debug_bounds("overview-btn").expect("no button").size.width));
            click("overview-btn", cx);
            cx.update(|_, cx| assert!(view.read(cx).on_overview(), "no overview at {width}"));
            click("overview-btn", cx);
            cx.update(|_, cx| assert!(!view.read(cx).on_overview(), "it stays at {width}"));
        }
        assert_eq!(widths, [header_fit::OVERVIEW_WORD, header_fit::OVERVIEW_ICON]);
    }

    /// The bar folds nothing: at the window's least width every button is there, the search is the
    /// icon, and the free stretch keeps its least, so the window still moves by its bar.
    #[gpui::test]
    fn the_narrowest_bar_has_every_button(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        cx.update(|_, cx| crate::updates::staged_for_test(cx, "0.62.0"));
        cx.simulate_resize(gpui::size(px(640.0), px(480.0)));
        draw(cx);
        let mut last = f32::NEG_INFINITY;
        for id in ORDER.into_iter().chain(["update-btn"]) {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
            assert!(at.right() <= px(640.0), "{id} runs out of the window: {at:?}");
            last = last.max(f32::from(at.right()));
        }
        let (_, right) = cx.update(|window, _| window_chrome::insets(10.0, window));
        assert!(last <= 640.0 - right + 0.5, "under the window's own buttons: {last}");
        let room = cx.update(|_, cx| view.read(cx).cat_room().get());
        assert!(room.size.width >= px(header_fit::SPACE_MIN - 0.5), "no free stretch: {room:?}");
    }

    /// One button has the tools: its menu opens each, and its badge counts what runs in them.
    #[gpui::test]
    fn the_tools_are_behind_one_button(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        draw(cx);
        assert!(cx.debug_bounds("tools-btn-count").is_none(), "nothing runs");
        let labels: Vec<String> = cx.update(|_, cx| {
            let rows = view.update(cx, |ws, cx| ws.tool_rows(cx));
            let label = |row| match row {
                MenuItem::Item { label, .. } | MenuItem::Submenu { label, .. } => {
                    Some(label.to_string())
                }
                _ => None,
            };
            rows.into_iter().filter_map(label).collect()
        });
        let forwards = Flags::this_build().port_forwards;
        let want = [trunkr_core::sftp::OPEN, "Port forwards", "Prompts"].into_iter();
        let want: Vec<&str> = want.filter(|row| forwards || *row != "Port forwards").collect();
        assert_eq!(labels, want);
        // The library is a folder beside the config.
        let dir = tempfile::tempdir().unwrap();
        cx.update(|_, cx| cx.set_global(AppConfig(crate::config::load_isolated(dir.path()))));
        click("tools-btn", cx);
        draw(cx);
        click(if forwards { "menu-row-2" } else { "menu-row-1" }, cx);
        cx.update(|_, cx| assert!(view.read(cx).open.prompts.is_some(), "no prompt library"));
    }

    /// The window's own title says where the user is.
    #[gpui::test]
    fn the_window_says_where_the_user_is(cx: &mut TestAppContext) {
        use crate::workspace::projects::tests::{folders, repository, tab, window};
        let root = tempfile::tempdir().unwrap();
        let all = folders(&root, ["shop", "fix"]);
        repository(&all, true, cx);
        let entries = serde_json::json!([{"id": "shop", "name": "Shop", "rootCwd": all[0],
            "grid": {"rows": 1, "cols": 1}}]);
        let tabs = vec![tab(1, "1", &all[1], None), tab(2, "Router", "/elsewhere", None)];
        let (view, cx) = window(entries, tabs, cx);
        let title = |cx: &mut VisualTestContext| {
            draw(cx);
            cx.update(|_, cx| view.read(cx).window_title.clone())
        };
        assert_eq!(title(cx), "Shop \u{b7} fix-1");
        let show = |pane: PaneId, cx: &mut VisualTestContext| {
            cx.update(|window, cx| view.update(cx, |ws, cx| ws.select_tab_of(pane, window, cx)));
        };
        show(2, cx);
        assert_eq!(title(cx), "Router");
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.show_home(window, cx)));
        assert_eq!(title(cx), "Trunkr");
    }

    const ORDER: [&str; 7] = [
        "sidebar-btn",
        "brand",
        "search-pill",
        "overview-btn",
        "tool-bell",
        "tools-btn",
        "side-panel-btn",
    ];

    /// The bar's buttons, in their order.
    #[gpui::test]
    fn the_title_bar_draws_its_buttons_in_order(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx);
        draw(cx);
        let mut last = f32::NEG_INFINITY;
        for id in ORDER {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} is not drawn"));
            let x = f32::from(at.origin.x);
            assert!(x > last, "{id} is not right of the one before");
            last = x;
        }
    }

    /// #612: the tools' badge follows the transfers with nothing else drawing the window: a
    /// started transfer and a finished one each draw the title bar again within a look, and a
    /// quiet look draws nothing.
    #[gpui::test]
    fn the_sftp_badge_follows_the_transfers(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex, mpsc};
        use trunkr_sftp::engine::{Ask, ConflictAction, Endpoint, Question};
        use trunkr_ui::motion::{self, Mode, Motion};
        let (view, cx) = setup(cx);
        // Nothing else draws it: the pane's exit is in, and no fade asks for frames (they run
        // on the real clock, the looks on the test's).
        super::super::ssh_exit::wait_until_ended(&view, cx);
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        let draws = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.update(|_, cx| view.read(cx).parts.views[&Part::TitleBar].read(cx).draws)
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
            fs: Arc::new(trunkr_sftp::LocalFs::default()),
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
            // The cat in the bar finds her place in it, off the button.
            cx.run_until_parked();
        };
        resize(1200.0, cx);
        if !state(cx).0 {
            click("side-panel-btn", cx);
        }
        assert_eq!(state(cx), (true, true), "shown while wide");
        // Under 800, where the panel steps aside.
        resize(760.0, cx);
        assert_eq!(state(cx), (false, true), "out of the way, the setting kept");
        click("side-panel-btn", cx);
        assert_eq!(state(cx), (true, true), "the button brings it back");
        resize(1200.0, cx);
        assert_eq!(state(cx), (true, true), "a wide window shows the setting");
    }

    /// "Restart & update" quits past `should_close`: a document in Files with unsaved changes is
    /// named in its question, as "Quit Trunkr?" names it (#414).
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
        let file = trunkr_core::workspace_files::read_file(dir.path(), "a.md").unwrap();
        let doc = cx.update(|_, cx| view.read(cx).files.as_ref().unwrap().read(cx).doc_for_test());
        doc.update(cx, |doc, cx| {
            doc.show(dir.path().to_path_buf(), "a.md".into(), file, cx);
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
        use trunkr_ui::motion::{Mode, Motion};
        let (view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|_, cx| motion::set(cx, Motion { mode: Mode::Off, ..Motion::default() }));
        (view, cx)
    }

    /// An update staged as the updater says it: the window follows.
    fn stage(version: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| crate::updates::staged_for_test(cx, version));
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

    /// WHEN an update is ready THEN no card opens by itself: the pill opens it under itself and
    /// closes it, and its ✕ closes it and leaves the pill. One that came for a version the card was
    /// not opened for stays closed.
    #[gpui::test]
    fn the_update_pill_opens_and_closes_its_card(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        draw_twice(cx);
        assert!(cx.debug_bounds("update-btn").is_none(), "a pill without an update");
        stage("0.63.0", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the card opened by itself");
        press("update-btn", cx);
        let pill = cx.debug_bounds("update-btn").expect("the pill is drawn");
        let card = cx.debug_bounds("update-notice").expect("the pill opens its card");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 0));
        // Its arrow above it, in the room the probe spans.
        let at = cx.update(|_, cx| view.read(cx).update_notice.at.get());
        assert_eq!(card.top() - at.top(), px(ARROW_H), "no room for the arrow above the card");
        assert!(card.top() > pill.bottom(), "the card does not hang under the pill");
        let middle = pill.center().x;
        assert!(card.left() < middle && middle < card.right(), "the card is not under the pill");
        press("update-btn", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "a second press left the card up");
        press("update-btn", cx);
        press("update-notice-close", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the \u{2715} left the card up");
        assert!(cx.debug_bounds("update-btn").is_some(), "the pill went with the card");
        press("update-btn", cx);
        stage("0.64.0", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the next one opened by itself");
    }

    /// WHEN an update is ready THEN one message says so, once per version on this device, and stays
    /// until it is answered: "Later" leaves the pill, a click on it or on its row in the bell opens
    /// the card.
    #[gpui::test]
    fn an_update_is_told_once_per_version(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        let told = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).messages.bell.news().len())
        };
        let said = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let now = trunkr_ui::mono_ms() + 3_600_000;
                view.update(cx, |ws, _| ws.messages.stack.expire(now));
                view.read(cx).messages()
            })
        };
        let ready = |version: &str| {
            ("New update available".to_owned(), format!("Trunkr {version} is ready"))
        };
        stage("0.63.0", cx);
        assert_eq!(said(cx), [ready("0.63.0")], "it went by itself");
        press(button("message-or", &view, cx), cx);
        assert!(said(cx).is_empty() && cx.debug_bounds("update-btn").is_some());
        assert!(cx.debug_bounds("update-notice").is_none());
        stage("0.63.0", cx);
        assert_eq!((told(cx), said(cx).len()), (1, 0), "told again");
        // As the next start does with an update that still waits.
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.tell_update(cx)));
        assert_eq!(told(cx), 1, "told again by the next start");
        stage("0.64.0", cx);
        assert_eq!((told(cx), said(cx)), (2, vec![ready("0.64.0")]), "the next one is not told");
        press("message-0", cx);
        assert!(cx.debug_bounds("update-notice").is_some(), "it leads nowhere");
        assert!(said(cx).is_empty(), "both are up");
    }

    /// The button `name` of the one message there is.
    fn button(name: &str, view: &Entity<Workspace>, cx: &mut VisualTestContext) -> &'static str {
        let id = cx.update(|_, cx| view.read(cx).messages.stack.visible()[0].id);
        format!("button:{name}-{id}").leak()
    }

    /// WHEN the message of an update goes unanswered, with the app for instance, THEN the next start
    /// says it again; once it was closed THEN not.
    #[gpui::test]
    fn an_unanswered_update_is_said_again(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        let tell = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.tell_update(cx)));
            draw_twice(cx);
            cx.update(|_, cx| view.read(cx).messages().len())
        };
        stage("0.63.0", cx);
        assert_eq!(tell(cx), 1, "every look says it again");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.unsay(UPDATE_TOLD, cx)));
        assert_eq!(tell(cx), 1, "it is not said again");
        press("message-close-0", cx);
        assert_eq!(tell(cx), 0, "the × is no answer");
    }

    /// WHEN that message was in the title bar for a while, as over the overview, THEN it is a card
    /// with both its buttons again.
    #[gpui::test]
    fn the_updates_message_leaves_the_title_bar_again(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        stage("0.63.0", cx);
        let later = button("message-or", &view, cx);
        let bar = |barred: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, _| ws.messages.barred = barred));
            draw_twice(cx);
            cx.debug_bounds(later).is_some()
        };
        assert!(!bar(true, cx), "the line has room for one button");
        assert!(bar(false, cx), "it stays a line for good");
    }

    /// WHEN the bell's row of an older update is pressed while the next one downloads THEN no card
    /// comes up with that one later.
    #[gpui::test]
    fn an_old_updates_row_opens_no_card_later(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        cx.update(|_, cx| crate::updates::phase_for_test(cx, Phase::Downloading, "0.64.0"));
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.open_update_notice(cx)));
        stage("0.64.0", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "it opened by itself");
        assert_eq!(cx.update(|_, cx| view.read(cx).messages().len()), 1);
    }

    /// WHEN the message's "Restart & update" is pressed, or the pill's card opens, THEN the message
    /// goes: the question, or the card, has the same button.
    #[gpui::test]
    fn the_updates_message_asks_to_restart(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        let said = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).messages().len());
        stage("0.63.0", cx);
        press("update-btn", cx);
        assert_eq!(said(cx), 0, "the message beside the card");
        stage("0.64.0", cx);
        assert_eq!(said(cx), 1);
        press(button("message-action", &view, cx), cx);
        let asks = cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_title(cx));
        assert_eq!(asks.as_deref(), Some("Restart & update?"));
        assert_eq!(said(cx), 0);
    }

    /// #685: the card's "Restart & update" closes it and asks to restart.
    #[gpui::test]
    fn the_cards_button_asks_to_restart(cx: &mut TestAppContext) {
        let (view, cx) = notice_window(cx);
        stage("0.63.0", cx);
        press("update-btn", cx);
        press("update-notice-install", cx);
        assert!(cx.debug_bounds("update-notice").is_none(), "the card stayed up");
        cx.update(|_, cx| assert_eq!(view.read(cx).overlay.read(cx).dialog_count(), 1));
    }

    /// #685: the card ends just past the pill where the window has room, else keeps off the
    /// window's edges; its arrow points at the pill's middle within the card's straight edge.
    #[test]
    fn the_card_hangs_under_the_pill() {
        let pill = |x: f32| Bounds::new(point(px(x), px(4.0)), gpui::size(px(32.0), px(32.0)));
        // Near the bar's left end, where the system's bar has it.
        assert_eq!(notice_place(pill(200.0), 1200.0), (12.0, 44.0, 204.0));
        assert_eq!(notice_place(pill(800.0), 1200.0), (568.0, 44.0, 248.0));
        // Past a narrow window's edge: the card stays in it, the arrow at the end of its edge.
        assert_eq!(notice_place(pill(900.0), 600.0), (320.0, 44.0, 250.0));
    }

    /// The SFTP window stays usable under the question of "Restart & update": a file changed there
    /// meanwhile is named in a new one before anything ends.
    #[gpui::test]
    fn restart_to_update_asks_about_what_was_typed_under_its_question(cx: &mut TestAppContext) {
        let (view, cx) = super::super::onboarding::bare_window(cx);
        cx.update(|_, cx| crate::updates::staged_for_test(cx, "0.62.0"));
        cx.update(|window, cx| view.update(cx, |ws, cx| ws.open_sftp_to(None, window, cx)));
        cx.run_until_parked();
        let sftp = cx.update(|_, cx| view.read(cx).sftp_window()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "one\n").unwrap();
        let notes = dir.path().join("notes.txt").to_string_lossy().into_owned();
        sftp.update(cx, |w, window, cx| w.edit_for_test(notes, window, cx)).unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.activate_window();
            view.update(cx, |ws, cx| ws.restart_to_update(&RestartToUpdate, window, cx))
        });
        cx.run_until_parked();
        let asked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).overlay.read(cx).top_dialog_body(cx))
        };
        assert!(asked(cx).is_some_and(|body| !body.contains("notes.txt")));
        sftp.update(cx, |w, _, cx| w.type_for_test("x", cx)).unwrap();
        // Its yes.
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let body = asked(cx).expect("the restart goes past what was typed");
        assert!(body.contains("notes.txt"), "{body}");
        cx.update(|_, cx| assert!(!view.read(cx).quit.under_way));
    }
}
