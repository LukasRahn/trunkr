//! Mods' overlays and the parts a layout puts a mod in place of (#1023).
//!
//! A mod opens another mod as a dialog (in the middle, over a dimmed window), a popup (at the
//! pointer) or a window of its own, which may hold a terminal under it. Each is a copy of that
//! mod in a slot of its own (`mods::set_slots`), told what the opener handed it as
//! `manifold.props()`. Esc closes the top dialog or popup; a press outside a popup closes it.
//! They lie over the panes and under every native card, dialog and menu.
//!
//! A layout's `parts` names mods for the notifications (every card and toast shows through it,
//! as `props().notifications`), the terminal's right-click menu (a popup at the pointer, acting
//! on the terminal clicked) and the links clicked in a terminal (each asked in order; when all
//! pass, the link opens as usual).

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Render, SharedString, WeakEntity, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, prelude::*, px, size,
};
use manifold_core::chrome::{ChromeTheme, tokens};
use manifold_core::layout::{self, PaneId};
use manifold_core::notice_place::NoticePlace;
use manifold_core::timers::ToastClock;
use manifold_pulse::activity_log::{AgentRow, sections};
use manifold_pulse::display::NoticeKind;
use manifold_ui::{OverlayHost, chrome, hsla, shadow};
use serde_json::{Value, json};

use super::Workspace;
use super::mods::Ids;
use crate::mods::{self, CopyAt, Said};
use crate::pane::{Shell, TerminalView};

/// How long a mod has to answer a link before it counts as passing.
const LINK_WAIT: Duration = Duration::from_secs(2);
/// A popup's and a dialog's widths, in pixels.
const POPUP_W: (f32, f32) = (160.0, 360.0);
const DIALOG_W: (f32, f32) = (320.0, 560.0);
/// The most dialogs and popups, and the most windows, the mods have open at once: a copy runs
/// its mod's whole `main.js` again, so a mod that opens itself would open without end.
const MAX_OVERLAYS: usize = 8;
const MAX_WINDOWS: usize = 4;
/// How many copies in a row open the next one by themselves, without a click: each takes the
/// place of the last (a popup) or closes itself, so the limits above never stop them.
const MAX_IN_A_ROW: usize = 3;
/// The slot of the layout's notification mod.
const NOTIFY_SLOT: &str = "notify";
/// The slot of the layout's Activity mod (#1064).
const ACTIVITY_SLOT: &str = "activity";

/// What an overlay of a mod is.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shape {
    Dialog,
    /// At this point of the window.
    Popup(Point<Pixels>),
}

/// A mod shown as a dialog or a popup.
#[derive(Clone, Debug)]
pub(super) struct Overlay {
    pub(super) slot: String,
    pub(super) mod_id: String,
    pub(super) props: Value,
    pub(super) shape: Shape,
    /// The terminal it acts on: the one right-clicked for the terminal's menu, and so for what
    /// that menu opens.
    terminal: Option<PaneId>,
    /// How many copies in a row opened the next by themselves up to this one ([`MAX_IN_A_ROW`]).
    row: usize,
}

/// A mod in a window of its own.
struct ModWindowAt {
    slot: String,
    mod_id: String,
    props: Value,
    /// As an [`Overlay`]'s.
    row: usize,
    /// It has a terminal under it.
    terminal: bool,
    handle: WindowHandle<ModWindow>,
}

/// A link the layout's handlers are asked about.
struct LinkAsk {
    ask: u64,
    url: String,
    /// The handler asked now: only its answer counts.
    asked: String,
    /// The handlers not asked yet, in order.
    rest: VecDeque<String>,
}

/// A toast that went to the notification mod.
struct Toast {
    id: u64,
    text: SharedString,
    refused: bool,
    /// Its reading time, held while the pointer is on the notifications (#1057), as the
    /// window's own toast.
    clock: ToastClock,
}

/// What the workspace keeps of the mods' overlays and parts.
#[derive(Default)]
pub(super) struct ModParts {
    pub(super) overlays: Vec<Overlay>,
    windows: Vec<ModWindowAt>,
    /// Numbers the slots, the links asked and the toasts.
    next: u64,
    link: Option<LinkAsk>,
    toasts: Vec<Toast>,
    /// Whether the pointer is on the notification mod's card.
    hovered: bool,
    /// The wait until the next toast's time is up.
    expiry: Option<gpui::Task<()>>,
    /// The layout's parts as last taken in: what the terminals and the toasts were told.
    told: Option<(mods::Replaced, Option<String>)>,
}

impl ModParts {
    fn next(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

impl Workspace {
    /// The layout's parts told to the terminals (right-click, links) and to the window's toasts,
    /// when they changed.
    pub(super) fn sync_mod_parts(&mut self, cx: &mut Context<Self>) {
        let parts = &self.layout.parts;
        let replaced = mods::Replaced {
            terminal_menu: parts.terminal_menu.is_some(),
            links: !parts.links.is_empty(),
        };
        let now = (replaced, parts.notifications.clone());
        if self.mod_parts.told.as_ref() == Some(&now) {
            return;
        }
        cx.set_global(replaced);
        let sink = now.1.clone().map(|id| {
            let ws = cx.weak_entity();
            // Most toasts come while the workspace itself is being updated: taken in after. While
            // the mod is off or its copy failed, the window shows the toast itself.
            Rc::new(move |text: SharedString, refused: bool, cx: &mut App| {
                if !notify_live(&id, cx) {
                    return false;
                }
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let _ = ws.update(cx, |ws, cx| ws.mod_toast(text, refused, cx));
                });
                true
            }) as manifold_ui::ToastSink
        });
        // The other windows' toasts (Office, SFTP, torn-off panes) go the same way.
        match &sink {
            Some(sink) => cx.set_global(manifold_ui::AppToastSink(sink.clone())),
            None if cx.has_global::<manifold_ui::AppToastSink>() => {
                cx.remove_global::<manifold_ui::AppToastSink>();
            }
            None => {}
        }
        self.overlay.update(cx, |host, _| host.set_toast_sink(sink));
        if now.1.is_none() {
            self.mod_parts.toasts.clear();
            self.mod_parts.hovered = false;
        }
        self.mod_parts.told = Some(now);
    }

    /// A toast of this window, shown through the layout's notification mod.
    fn mod_toast(&mut self, text: SharedString, refused: bool, cx: &mut Context<Self>) {
        let now = manifold_ui::mono_ms();
        let hovered = self.mod_parts.hovered;
        // A refusal that shows already stays, no new notification: a notification mod whose
        // `props` handler asks for what is refused would be told, and ask, without end.
        let mut same = self.mod_parts.toasts.iter_mut().filter(|t| refused && t.refused);
        if let Some(toast) = same.find(|t| t.text == text) {
            toast.clock.show(now, &text);
            toast.clock.hover(hovered, now);
        } else {
            let id = self.mod_parts.next();
            let mut clock = ToastClock::default();
            clock.show(now, &text);
            // Come while the pointer rests on the notifications: held with the rest.
            clock.hover(hovered, now);
            self.mod_parts.toasts.push(Toast { id, text, refused, clock });
        }
        self.expire_mod_toasts_later(cx);
        cx.notify();
    }

    /// The pointer came onto the notification mod's card or left it: its toasts stay while it
    /// is there, and get their reading time again once it leaves.
    fn hover_mod_notices(&mut self, inside: bool, cx: &mut Context<Self>) {
        self.mod_parts.hovered = inside;
        let now = manifold_ui::mono_ms();
        self.mod_parts.toasts.iter_mut().for_each(|t| t.clock.hover(inside, now));
        self.expire_mod_toasts_later(cx);
    }

    /// Drops the toasts whose time is up at the next deadline, and goes on while any is left.
    /// One wait at a time: a new one replaces the last.
    fn expire_mod_toasts_later(&mut self, cx: &mut Context<Self>) {
        let next = self.mod_parts.toasts.iter().filter_map(|t| t.clock.deadline()).min();
        let Some(next) = next else {
            self.mod_parts.expiry = None;
            return;
        };
        let wait = next.saturating_sub(manifold_ui::mono_ms()) + 10;
        self.mod_parts.expiry = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let _ = ws.update(cx, |ws, cx| {
                let now = manifold_ui::mono_ms();
                let before = ws.mod_parts.toasts.len();
                ws.mod_parts.toasts.retain(|t| t.clock.visible(now));
                if ws.mod_parts.toasts.len() != before {
                    cx.notify();
                }
                ws.expire_mod_toasts_later(cx);
            });
        }));
    }

    /// Every notification as the layout's notification mod reads it (`props().notifications`):
    /// the cards, oldest first, then the toasts.
    fn notifications(&self) -> Value {
        let cards = self.notices.all().iter().map(|card| {
            let kind = card.notice.kind;
            let word = match kind {
                NoticeKind::Input => "input",
                NoticeKind::Approval => "approval",
                NoticeKind::Done => "done",
                NoticeKind::Message => "warning",
                NoticeKind::News => "news",
            };
            json!({ "id": format!("{word}:{}", card.pane), "kind": word, "title": card.title,
                "text": card.notice.body, "pane": (!kind.is_message()).then(|| card.pane.clone()) })
        });
        let toasts = self.mod_parts.toasts.iter().map(|t| {
            let kind = if t.refused { "refused" } else { "toast" };
            json!({ "id": format!("toast:{}", t.id), "kind": kind, "title": "",
                "text": t.text.to_string(), "pane": null })
        });
        Value::Array(cards.chain(toasts).collect())
    }

    /// The side panel's Activity as the layout's Activity mod reads it (`manifold.activity()`,
    /// #1064): every agent under its state's section, as the panel lists them (`rows`), and the
    /// newest entries of the log.
    fn activity(&self, rows: &[AgentRow], cx: &App) -> Value {
        let sections = sections(rows).map(|(group, of)| {
            let agents = of.iter().map(|row| {
                json!({ "id": row.leaf_id, "name": row.name, "tab": row.tab, "agent": row.agent,
                    "state": super::mods::state_word(row.status), "detail": row.detail,
                    "age": row.age })
            });
            json!({ "id": group.id(), "title": group.title(), "empty": group.empty(),
                "agents": agents.collect::<Vec<_>>() })
        });
        let today = chrono::Local::now().date_naive();
        let log = self.shown_log(super::activity_log::LOG_SHOWN, cx).into_iter().map(|e| {
            json!({ "time": super::activity_log::clock(e.at, today), "pane": e.leaf_id,
                "label": e.label, "text": e.text })
        });
        json!({ "sections": sections.to_vec(), "log": log.collect::<Vec<_>>() })
    }

    /// The slots the window wants now: each overlay's and window's, the notification mod's and
    /// the Activity mod's. Those two only for a mod that may stand in (#1136): the slot's props
    /// are the notifications and the log.
    pub(super) fn wanted_slots(&self, rows: &[AgentRow], cx: &App) -> Vec<(String, String, Value)> {
        let mut want: Vec<(String, String, Value)> = self
            .mod_parts
            .overlays
            .iter()
            .map(|o| (o.slot.clone(), o.mod_id.clone(), o.props.clone()))
            .collect();
        let windows = self.mod_parts.windows.iter();
        want.extend(windows.map(|w| (w.slot.clone(), w.mod_id.clone(), w.props.clone())));
        let parts = &self.layout.parts;
        if let Some(id) = parts.notifications.as_ref().filter(|id| mods::may_replace_part(cx, id)) {
            let props = json!({ "notifications": self.notifications() });
            want.push((NOTIFY_SLOT.to_owned(), id.clone(), props));
        }
        if let Some(id) = parts.activity.as_ref().filter(|id| mods::may_replace_part(cx, id)) {
            let props = json!({ "activity": self.activity(rows, cx) });
            want.push((ACTIVITY_SLOT.to_owned(), id.clone(), props));
        }
        want
    }

    /// The dialogs, popups and windows whose copy ended closed (#1023): their mod is off or
    /// failed, or the copy did. A window with a terminal stays: the user may be at work in it.
    pub(super) fn close_ended_overlays(&mut self, cx: &mut Context<Self>) {
        let live = |slot: &str, id: &str| mods::running(cx, id) && !mods::slot_failed(cx, slot);
        self.mod_parts.overlays.retain(|o| live(&o.slot, &o.mod_id));
        let windows = std::mem::take(&mut self.mod_parts.windows);
        let (stay, gone): (Vec<_>, Vec<_>) =
            windows.into_iter().partition(|w| w.terminal || live(&w.slot, &w.mod_id));
        self.mod_parts.windows = stay;
        for w in gone {
            // Not while its own frame asks: the window may be the one in use.
            cx.defer(move |cx| {
                let _ = w.handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    /// What the mods asked the window to do, done.
    pub(super) fn take_mod_said(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for said in mods::take_said(cx) {
            self.do_said(said, window, cx);
        }
    }

    fn do_said(&mut self, said: Said, window: &mut Window, cx: &mut Context<Self>) {
        let slot = match &said.at {
            Some(CopyAt::Slot(slot)) => Some(slot.clone()),
            _ => None,
        };
        let opener =
            slot.as_ref().and_then(|s| self.mod_parts.overlays.iter().find(|o| o.slot == *s));
        let terminal = opener.and_then(|o| o.terminal);
        let what = &said.what;
        // Its place in the row of copies that open one another; none once it is closed. A part's
        // copy (the notifications) starts a row, as the mod itself does.
        let row = match (opener, &slot) {
            (Some(o), _) => Some(o.row),
            (None, Some(s)) if s.starts_with("overlay-") || s.starts_with("window-") => {
                self.mod_parts.windows.iter().find(|w| w.slot == *s).map(|w| w.row)
            }
            _ => Some(0),
        };
        let text = |key: &str| what[key].as_str().unwrap_or_default().to_owned();
        match what["op"].as_str().unwrap_or_default() {
            "overlay" => {
                let (id, props) = (text("mod"), what["props"].clone());
                if !mods::running(cx, &id) {
                    let line = format!("{}: no mod \"{id}\" runs to open", said.from);
                    manifold_ui::toast_refused(window, cx, line);
                    return;
                }
                // A click starts a new row; a copy closed meanwhile opens nothing by itself.
                let row = match row {
                    _ if what["click"] == true => 1,
                    Some(row) => row + 1,
                    None => return,
                };
                let full = match text("as").as_str() {
                    "window" => self.mod_parts.windows.len() >= MAX_WINDOWS,
                    _ => self.mod_parts.overlays.len() >= MAX_OVERLAYS,
                };
                if full || row > MAX_IN_A_ROW {
                    let line = format!("{}: too many open, \"{id}\" not opened", said.from);
                    manifold_ui::toast_refused(window, cx, line);
                    return;
                }
                let shape = match text("as").as_str() {
                    "popup" => Shape::Popup(window.mouse_position()),
                    "window" => {
                        let terminal = what["terminal"] == true;
                        return self.open_mod_window(id, props, terminal, row, window, cx);
                    }
                    _ => Shape::Dialog,
                };
                self.open_overlay(id, props, shape, terminal, row, cx);
            }
            "close" => {
                let Some(slot) = slot else { return };
                self.mod_parts.overlays.retain(|o| o.slot != slot);
                if let Some(at) = self.mod_parts.windows.iter().position(|w| w.slot == slot) {
                    let handle = self.mod_parts.windows.remove(at).handle;
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                cx.notify();
            }
            "terminal" => {
                let Some(pane) = terminal.and_then(|p| self.panes.get(&p)) else { return };
                let view = pane.view.clone();
                let (act, typed) = (text("act"), text("text"));
                view.update(cx, |view, cx| view.mod_act(&act, &typed, window, cx));
            }
            "pane" => self.go_to_leaf(&text("leaf"), window, cx),
            "notice" => {
                // Only from the copy that shows the notifications: every other mod could take
                // away an agent's question.
                let shows = self.layout.parts.notifications.as_ref() == Some(&said.from);
                if shows && slot.as_deref() == Some(NOTIFY_SLOT) {
                    self.act_on_notice(&text("notice"), &text("act"), window, cx);
                }
            }
            "link" => {
                let ask = what["ask"].as_u64();
                // Only from the mod asked, its own instance.
                let asked = |l: &LinkAsk| Some(l.ask) == ask && l.asked == said.from;
                if said.at.is_none() && self.mod_parts.link.as_ref().is_some_and(asked) {
                    if what["handled"] == true {
                        self.mod_parts.link = None;
                    } else {
                        self.ask_next_link(cx);
                    }
                }
            }
            _ => {}
        }
    }

    /// Mod `id` opened over the window as `shape`, knowing `props`, as the `row`th of its row.
    pub(super) fn open_overlay(
        &mut self,
        id: String,
        props: Value,
        shape: Shape,
        terminal: Option<PaneId>,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        let slot = format!("overlay-{}", self.mod_parts.next());
        // A popup is one at a time: a new one takes the place of the last.
        if matches!(shape, Shape::Popup(_)) {
            self.mod_parts.overlays.retain(|o| !matches!(o.shape, Shape::Popup(_)));
        }
        self.mod_parts.overlays.push(Overlay { slot, mod_id: id, props, shape, terminal, row });
        cx.notify();
    }

    /// Esc: the top dialog or popup closes. Whether one did.
    pub(super) fn close_top_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.mod_parts.overlays.pop().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    /// A right-click in pane `pane` at `at`, while the layout names a terminal menu.
    pub(super) fn open_terminal_menu(
        &mut self,
        pane: PaneId,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.layout.parts.terminal_menu.clone() else { return };
        // Its mod is off or failed: the right-click pastes, as without it.
        if !mods::running(cx, &id) {
            if crate::config::setting(cx, "autoCopyPaste", true)
                && let Some(view) = self.panes.get(&pane).map(|p| p.view.clone())
            {
                view.update(cx, |v, cx| v.mod_act("paste", "", window, cx));
            }
            return;
        }
        // The press came in the pane's own coordinates when it is torn off; the menu opens in
        // the main window, at the pointer.
        let at =
            if window.window_handle() == self.main_window { at } else { point(px(0.), px(0.)) };
        let selection = self.panes.get(&pane).and_then(|p| p.view.read(cx).selection_text());
        let name = self.shown_pane_label(pane, cx).to_string();
        let props = json!({ "terminal": { "id": layout::leaf_id(pane), "name": name,
            "selection": selection.unwrap_or_default() } });
        self.open_overlay(id, props, Shape::Popup(at), Some(pane), 1, cx);
    }

    /// A link clicked in a terminal, while the layout names link handlers: each is asked in
    /// turn; when all pass, it opens as usual.
    pub(super) fn ask_links(&mut self, url: String, cx: &mut Context<Self>) {
        let ask = self.mod_parts.next();
        let rest = self.layout.parts.links.iter().cloned().collect();
        self.mod_parts.link = Some(LinkAsk { ask, url, asked: String::new(), rest });
        self.ask_next_link(cx);
    }

    /// The next handler asked, or the link opened as usual when none is left. A handler that
    /// does not run passes; one that does not answer within [`LINK_WAIT`] passes too.
    fn ask_next_link(&mut self, cx: &mut Context<Self>) {
        loop {
            let Some(link) = &mut self.mod_parts.link else { return };
            let Some(id) = link.rest.pop_front() else { break };
            let url = link.url.clone();
            // A new number for each asking: a late answer or the timer of the one before is not
            // this one's.
            let ask = self.mod_parts.next();
            if let Some(link) = &mut self.mod_parts.link {
                (link.ask, link.asked) = (ask, id.clone());
            }
            if mods::ask_link(cx, &id, ask, &url) {
                cx.spawn(async move |ws, cx| {
                    cx.background_executor().timer(LINK_WAIT).await;
                    let _ = ws.update(cx, |ws, cx| {
                        if ws.mod_parts.link.as_ref().is_some_and(|l| l.ask == ask) {
                            ws.ask_next_link(cx);
                        }
                    });
                })
                .detach();
                return;
            }
        }
        if let Some(link) = self.mod_parts.link.take() {
            crate::pane::open_link(&link.url, cx);
        }
    }

    /// The notification mod opened (`open`) or dismissed a notification.
    fn act_on_notice(&mut self, id: &str, act: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(n) = id.strip_prefix("toast:").and_then(|n| n.parse::<u64>().ok()) {
            self.mod_parts.toasts.retain(|t| t.id != n);
            cx.notify();
            return;
        }
        let Some((word, leaf)) = id.split_once(':') else { return };
        let kind = match word {
            "input" => NoticeKind::Input,
            "approval" => NoticeKind::Approval,
            "done" => NoticeKind::Done,
            "warning" => NoticeKind::Message,
            "news" => NoticeKind::News,
            _ => return,
        };
        if self.notices.take(leaf, kind).is_none() {
            return;
        }
        self.notice_gone();
        if act == "open" && !kind.is_message() {
            self.show_pane_of(leaf, window, cx);
        }
        cx.notify();
    }

    /// Mod `id` in a window of its own, with a terminal under it when `terminal`.
    fn open_mod_window(
        &mut self,
        id: String,
        props: Value,
        terminal: bool,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let slot = format!("window-{}", self.mod_parts.next());
        let shell = terminal.then(|| {
            let pane = self.tabs.next_pane_id();
            let mut launch =
                self.launcher.launch_in(pane, &self.launcher.fresh(), &Default::default());
            // A plain shell: no command typed, nothing kept apart from the app.
            (launch.lines, launch.held, launch.keep) = (Vec::new(), None, None);
            Shell::start(launch, crate::theme::palette(cx))
        });
        let shell = match shell.transpose() {
            Ok(shell) => shell,
            Err(e) => {
                log::error!("mod window {id}: the terminal did not start: {e:#}");
                None
            }
        };
        let origin = window.bounds().origin + point(px(80.0), px(80.0));
        let height = if shell.is_some() { 560.0 } else { 360.0 };
        let bounds = gpui::Bounds { origin, size: size(px(640.0), px(height)) };
        let title = format!("{id} — Manifold");
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(crate::window_chrome::titlebar(title)),
            app_id: crate::linux_app_id(),
            ..WindowOptions::default()
        };
        let (workspace, font) = (cx.weak_entity(), self.font_size);
        let (slot_at, mod_id) = (slot.clone(), id.clone());
        let terminal = shell.is_some();
        let build = move |window: &mut Window, cx: &mut App| {
            let terminal =
                shell.map(|shell| cx.new(|cx| TerminalView::new(shell, font, window, cx)));
            cx.new(|cx| ModWindow::new(workspace, slot_at, mod_id, terminal, window, cx))
        };
        match cx.open_window(options, build) {
            Ok(handle) => {
                let at = ModWindowAt { slot, mod_id: id, props, row, terminal, handle };
                self.mod_parts.windows.push(at);
                cx.notify();
            }
            Err(e) => {
                log::error!("mod window {id}: {e:#}");
                manifold_ui::toast_refused(window, cx, format!("Could not open a window for {id}"));
            }
        }
    }

    /// Every mod's window closed: the app quits.
    pub(super) fn close_mod_windows(&mut self, cx: &mut Context<Self>) {
        for w in std::mem::take(&mut self.mod_parts.windows) {
            let _ = w.handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// A mod's window closed: its copy ends.
    fn mod_window_gone(&mut self, slot: &str, cx: &mut Context<Self>) {
        self.mod_parts.windows.retain(|w| w.slot != slot);
        cx.notify();
    }

    /// The dialogs and popups over the window, the oldest first.
    pub(super) fn render_mod_overlays(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        self.mod_parts
            .overlays
            .iter()
            .map(|o| {
                let slot = o.slot.clone();
                let close = cx.listener(move |ws, _: &MouseDownEvent, _, cx| {
                    ws.mod_parts.overlays.retain(|o| o.slot != slot);
                    cx.notify();
                });
                let (min, max) = match o.shape {
                    Shape::Dialog => DIALOG_W,
                    Shape::Popup(_) => POPUP_W,
                };
                let card = mod_card(&o.slot, t, cx)
                    .min_w(px(min))
                    .max_w(px(max))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
                let selector = format!("mod-overlay-{}", o.slot);
                let under = div().absolute().inset_0().occlude();
                match o.shape {
                    Shape::Dialog => under
                        .debug_selector(move || selector)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(hsla(manifold_core::chrome::BACKDROP))
                        .on_mouse_down(MouseButton::Left, close)
                        .child(card)
                        .into_any_element(),
                    Shape::Popup(at) => {
                        // Inside the window: left of the pointer near the right edge, above it
                        // near the foot.
                        let x = f32::from(at.x).min(vw - max).max(0.0);
                        let y = f32::from(at.y).min(vh - 80.0).max(0.0);
                        let card = card.absolute().left(px(x)).top(px(y));
                        under
                            .debug_selector(move || selector)
                            .on_any_mouse_down(close)
                            .child(card)
                            .into_any_element()
                    }
                }
            })
            .collect()
    }

    /// The layout's notification mod where the cards would be, while it names one.
    pub(super) fn render_mod_notices(
        &self,
        t: &ChromeTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = self.layout.parts.notifications.as_ref()?;
        let live = notify_live(id, cx);
        let empty = self.notifications().as_array().is_none_or(|n| n.is_empty());
        // No card drawn: one that went away under the pointer told no leave, so nothing is
        // hovered.
        if (!live || empty) && self.mod_parts.hovered {
            let ws = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = ws.update(cx, |ws, cx| ws.hover_mod_notices(false, cx));
            });
        }
        // While it is off or its copy failed, Manifold's own cards show.
        if !live {
            return None;
        }
        if empty {
            return Some(div().into_any_element());
        }
        let card = mod_card(NOTIFY_SLOT, t, cx)
            .max_w(px(360.0))
            .id("mod-notices")
            .debug_selector(|| "mod-notices".into())
            .on_hover(cx.listener(|ws, inside: &bool, _, cx| ws.hover_mod_notices(*inside, cx)));
        // Where Settings puts the notices (#1057).
        let place = crate::config::settings(cx).and_then(NoticePlace::of).unwrap_or_default();
        Some(self.notices_place(place, window, cx).child(card).into_any_element())
    }
}

impl Workspace {
    /// The layout's Activity mod in the side panel's Activity, while it names one that runs
    /// (#1064); else Manifold's own list shows.
    pub(super) fn render_mod_activity(&self, t: &ChromeTheme, cx: &App) -> Option<AnyElement> {
        let id = self.layout.parts.activity.as_ref()?;
        if !part_live(id, ACTIVITY_SLOT, cx) {
            return None;
        }
        let body = match mods::slot_view(cx, ACTIVITY_SLOT) {
            Some((id, Some(view))) => super::mods::node(
                &view,
                &mut Ids::drawing(&id, Some(CopyAt::Slot(ACTIVITY_SLOT.to_owned())), &view, cx),
                t,
            ),
            _ => div().into_any_element(),
        };
        let panel = manifold_ui::ScrollArea::new("activity-mod", &self.side.activity_scroll)
            .padding(0.0, 8.0)
            .child(div().px(px(12.0)).pt(px(12.0)).child(body));
        Some(
            div()
                .debug_selector(|| "activity-mod".into())
                .size_full()
                .child(panel)
                .into_any_element(),
        )
    }
}

/// Whether the layout's notification mod `id` shows the notifications now.
fn notify_live(id: &str, cx: &App) -> bool {
    part_live(id, NOTIFY_SLOT, cx)
}

/// Whether mod `id` shows the part in `slot` in Manifold's place now: it may stand in (#1136), it
/// runs, and its copy has not failed.
fn part_live(id: &str, slot: &str, cx: &App) -> bool {
    mods::may_replace_part(cx, id) && mods::running(cx, id) && !mods::slot_failed(cx, slot)
}

/// The copy in `slot` drawn in a card of the theme's.
fn mod_card(slot: &str, t: &ChromeTheme, cx: &App) -> gpui::Div {
    let body = match mods::slot_view(cx, slot) {
        Some((id, Some(view))) => {
            let at = Some(CopyAt::Slot(slot.to_owned()));
            super::mods::node(&view, &mut Ids::drawing(&id, at, &view, cx), t)
        }
        _ => div().into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .p(px(10.0))
        .bg(hsla(t.bg_elev))
        .border_1()
        .border_color(hsla(t.border_active))
        .rounded(manifold_ui::rpx(tokens::RADIUS_SM))
        .shadow(vec![shadow(tokens::SHADOW_POPOVER)])
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(t.text))
        .child(body)
}

/// A mod in a window of its own (#1023), with a terminal under it when it asked for one.
pub(crate) struct ModWindow {
    slot: String,
    mod_id: String,
    terminal: Option<Entity<TerminalView>>,
    focus: FocusHandle,
    overlay: Entity<OverlayHost>,
}

impl ModWindow {
    fn new(
        workspace: WeakEntity<Workspace>,
        slot: String,
        mod_id: String,
        terminal: Option<Entity<TerminalView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModWindow {
        let focus = cx.focus_handle();
        // The keyboard is its terminal's, and goes back there from a dialog.
        let root = terminal.as_ref().map_or(focus.clone(), |t| t.read(cx).focus_handle().clone());
        let overlay = OverlayHost::install(window, cx);
        overlay.update(cx, |host, _| host.set_root_focus(root.clone()));
        window.focus(&root, cx);
        // Closed by the user: its copy ends with it.
        cx.on_release({
            let (workspace, slot) = (workspace.clone(), slot.clone());
            move |_, cx| {
                let slot = slot.clone();
                let workspace = workspace.clone();
                cx.defer(move |cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.mod_window_gone(&slot, cx));
                });
            }
        })
        .detach();
        // What its copy shows comes through the mods' global.
        cx.observe_global::<mods::Mods>(|_, cx| cx.notify()).detach();
        ModWindow { slot, mod_id, terminal, focus, overlay }
    }
}

impl Focusable for ModWindow {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.terminal {
            Some(terminal) => terminal.read(cx).focus_handle().clone(),
            None => self.focus.clone(),
        }
    }
}

impl Render for ModWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *chrome(cx);
        let body = match mods::slot_view(cx, &self.slot) {
            Some((id, Some(view))) => super::mods::node(
                &view,
                &mut Ids::drawing(&id, Some(CopyAt::Slot(self.slot.clone())), &view, cx),
                &t,
            ),
            _ => div().text_color(hsla(t.text_faint)).child(self.mod_id.clone()).into_any_element(),
        };
        let content = div()
            .debug_selector(|| "mod-window".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(hsla(t.bg))
            .text_color(hsla(t.text))
            .text_size(px(tokens::UI_FONT_SM))
            .child(div().p(px(12.0)).flex_none().max_h(px(320.0)).child(body))
            .children(self.terminal.clone().map(|t| div().flex_1().min_h(px(0.0)).child(t)));
        manifold_ui::window_root(content, &self.overlay)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Instant;

    use gpui::{TestAppContext, VisualTestContext};
    use manifold_mods::runner::Out;
    use manifold_mods::view::Node;

    use super::super::areas::tests::{draw, use_file, window};
    use super::*;

    /// The mods `(id, main.js)` in the data folder `data`, each switched on in this order.
    pub(in crate::workspace) fn mods_on(
        data: &Path,
        mods: &[(&str, &str)],
        cx: &mut VisualTestContext,
    ) -> mpsc::Receiver<Out> {
        let manifests: Vec<(&str, &str, &str)> =
            mods.iter().map(|(id, main)| (*id, r#"{ "name": "Mod" }"#, *main)).collect();
        cx.update(|_, cx| {
            let said = crate::mods::test_mods(cx, data, &manifests);
            for (id, _) in mods {
                crate::mods::switch(cx, id, true).unwrap();
            }
            said
        })
    }

    /// The mod `id` running `main`, come from `origin` (`gallery`, `link`, `sync`) and turned on
    /// by the user on its card.
    pub(in crate::workspace) fn foreign_mod_on(
        data: &Path,
        (id, main): (&str, &str),
        origin: &str,
        cx: &mut VisualTestContext,
    ) -> mpsc::Receiver<Out> {
        cx.update(|_, cx| {
            let mods = [(id, r#"{ "name": "Mod" }"#, main)];
            let said = crate::mods::test_mods_from(cx, data, &mods, origin);
            let card = crate::mods::cards(cx).into_iter().find(|c| c.id == id);
            crate::mods::allow(cx, &card.expect("no card asks about it")).unwrap();
            assert!(mods::running(cx, id), "{origin}: the user's yes does not run it");
            said
        })
    }

    /// What the mods say taken in as the app takes it, frame by frame, until `done`; at most 20
    /// seconds.
    pub(in crate::workspace) fn pump(
        said: &mpsc::Receiver<Out>,
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(cx) {
            assert!(Instant::now() < end, "{what}: not within 20 seconds");
            if let Ok(out) = said.recv_timeout(Duration::from_millis(20)) {
                cx.update(|_, cx| crate::mods::take_out(out, cx));
            }
            draw(cx);
        }
    }

    /// The text the copy in `slot` shows.
    pub(in crate::workspace) fn slot_text(slot: &str, cx: &mut VisualTestContext) -> String {
        match cx.update(|_, cx| mods::slot_view(cx, slot)) {
            Some((_, Some(Node::Text { text, .. }))) => text,
            other => format!("{other:?}"),
        }
    }

    /// Shows `props()[key]` and again when it changes.
    fn shows(key: &str) -> String {
        format!(
            "const draw = () => manifold.show(String(JSON.stringify(manifold.props().{key})));
            draw(); manifold.on('props', draw);"
        )
    }

    /// WHEN a mod opens a dialog, a popup or a window THEN it shows that mod there, and Esc
    /// closes the top dialog or popup.
    #[gpui::test]
    fn a_mod_opens_a_dialog_a_popup_and_a_window_and_esc_closes_the_top(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let opener = "manifold.dialog('pick', { n: 2 });
            manifold.popup('pick', { n: 3 });
            manifold.window('pick', { n: 4 });";
        let said = mods_on(tmp.path(), &[("pick", &shows("n")), ("opener", opener)], cx);
        let ready = |cx: &mut VisualTestContext| {
            ["overlay-1", "overlay-2", "window-3"]
                .iter()
                .zip(["2", "3", "4"])
                .all(|(slot, n)| slot_text(slot, cx) == n)
        };
        pump(&said, cx, "the three copies", ready);
        assert!(cx.debug_bounds("mod-overlay-overlay-1").is_some(), "no dialog drawn");
        assert!(cx.debug_bounds("mod-overlay-overlay-2").is_some(), "no popup drawn");
        let windows = cx.update(|_, cx| view.read(cx).mod_parts.windows.len());
        assert_eq!(windows, 1, "no window of its own");
        let shapes = |cx: &mut VisualTestContext| -> Vec<Shape> {
            cx.update(|_, cx| {
                view.read(cx).mod_parts.overlays.iter().map(|o| o.shape.clone()).collect()
            })
        };
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(shapes(cx), [Shape::Dialog], "Esc did not close the popup on top");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(shapes(cx).is_empty(), "Esc did not close the dialog");
        // Their copies end with them; the window's stays.
        pump(&said, cx, "the slots ending", |cx| {
            cx.update(|_, cx| mods::slot_view(cx, "overlay-1").is_none())
                && slot_text("window-3", cx) == "4"
        });
    }

    /// #1023: a mod switched off ends everywhere: its notification copy, its dialog and
    /// its window go, and it does not stay on screen with the user's full rights.
    #[gpui::test]
    fn a_mod_switched_off_leaves_no_copy_on_screen(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let opener = "manifold.dialog('x'); manifold.window('x');";
        let said = mods_on(tmp.path(), &[("x", "manifold.show('x');"), ("opener", opener)], cx);
        use_file(&view, r#"{"body": {"row": ["panes"]}, "parts": {"notifications": "mod:x"}}"#, cx);
        let slots = |cx: &mut VisualTestContext| -> Vec<String> {
            let want = cx.update(|_, cx| view.read(cx).wanted_slots(&[], cx));
            want.into_iter().map(|(slot, ..)| slot).collect()
        };
        pump(&said, cx, "the three copies", |cx| {
            let slots = slots(cx);
            slots.len() == 3 && slots.iter().all(|slot| slot_text(slot, cx) == "x")
        });
        let at = slots(cx);
        let handle = cx.update(|_, cx| view.read(cx).mod_parts.windows[0].handle);
        cx.update(|_, cx| mods::switch(cx, "x", false)).unwrap();
        draw(cx);
        assert!(cx.update(|_, cx| view.read(cx).mod_parts.overlays.is_empty()), "its dialog stays");
        assert!(cx.update(|_, cx| view.read(cx).mod_parts.windows.is_empty()));
        assert!(handle.update(cx, |_, _, _| ()).is_err(), "its window stays");
        for slot in &at {
            assert!(cx.update(|_, cx| mods::slot_view(cx, slot).is_none()), "{slot} runs on");
        }
        // On again, only the layout's part comes back.
        cx.update(|_, cx| mods::switch(cx, "x", true)).unwrap();
        pump(&said, cx, "the notification copy", |cx| slot_text(NOTIFY_SLOT, cx) == "x");
        assert_eq!(slots(cx), [NOTIFY_SLOT]);
    }

    /// Mod `me` of `main`, which opens itself at the top of every copy: it stops after a few. One
    /// window per test: two workspaces, which the app never has, would end each other's slots.
    fn opens_itself(main: &str, cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let said = mods_on(tmp.path(), &[("me", main)], cx);
        pump(&said, cx, main, |cx| {
            let toast = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
            toast.is_some_and(|t| t.contains("too many open"))
        });
        let opened = cx.update(|_, cx| view.read(cx).mod_parts.next);
        assert_eq!(opened, MAX_IN_A_ROW as u64, "{main}");
        let mut ask = |click: bool, at: Option<CopyAt>| {
            let what = json!({ "op": "overlay", "as": "dialog", "mod": "me", "click": click });
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.do_said(Said { from: "me".into(), at, what }, window, cx);
                    ws.mod_parts.next
                })
            })
        };
        // One closed meanwhile opens nothing by itself; a click in one does.
        let gone = || Some(CopyAt::Slot("overlay-1".into()));
        assert_eq!(ask(false, gone()), opened, "{main}");
        assert_eq!(ask(true, gone()), opened + 1, "{main}");
        // A part's copy opens one from what it is told, as the mod itself does.
        assert_eq!(ask(false, Some(CopyAt::Slot("a-part".into()))), opened + 2, "{main}");
    }

    /// #1023: a popup that opens a popup takes the place of the last, so no count of
    /// what is open stops it.
    #[gpui::test]
    fn a_popup_that_opens_itself_stops(cx: &mut TestAppContext) {
        opens_itself("manifold.popup('me');", cx);
    }

    /// #1023: nor one that closes itself.
    #[gpui::test]
    fn a_dialog_that_opens_itself_and_closes_stops(cx: &mut TestAppContext) {
        opens_itself("manifold.dialog('me'); manifold.close();", cx);
    }

    /// #1023: only the copy that shows the notifications acts on one, and only the mod
    /// asked about a link answers for it.
    #[gpui::test]
    fn another_mod_answers_for_neither_a_notification_nor_a_link(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let show = "manifold.show('x');";
        let _said = mods_on(tmp.path(), &[("toasts", show), ("a", show), ("b", show)], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]},
                "parts": {"notifications": "mod:toasts", "links": ["mod:a", "mod:b"]}}"#,
            cx,
        );
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx)));
        let mut does = |from: &str, at: Option<&str>, what: Value| {
            let at = at.map(|slot| CopyAt::Slot(slot.into()));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.do_said(Said { from: from.into(), at, what }, window, cx);
                    (ws.notices.all().len(), ws.mod_parts.link.as_ref().map(|l| l.ask))
                })
            })
        };
        let dismiss = json!({ "op": "notice", "act": "dismiss",
            "notice": "warning:message:Sync:Sync failed" });
        assert_eq!(does("a", None, dismiss.clone()).0, 1, "any mod takes a card away");
        assert_eq!(does("a", Some(NOTIFY_SLOT), dismiss.clone()).0, 1);
        assert_eq!(does("toasts", None, dismiss.clone()).0, 1, "its tab shows no notification");
        assert_eq!(does("toasts", Some(NOTIFY_SLOT), dismiss).0, 0, "its own copy cannot");
        cx.update(|_, cx| view.update(cx, |ws, cx| ws.ask_links("https://x.dev/".into(), cx)));
        let ask = cx.update(|_, cx| view.read(cx).mod_parts.link.as_ref().unwrap().ask);
        let mut does = |from: &str, at: Option<&str>, handled: bool| {
            let what = json!({ "op": "link", "ask": ask, "handled": handled });
            let at = at.map(|slot| CopyAt::Slot(slot.into()));
            cx.update(|window, cx| {
                view.update(cx, |ws, cx| {
                    ws.do_said(Said { from: from.into(), at, what }, window, cx);
                    ws.mod_parts.link.as_ref().map(|l| l.ask)
                })
            })
        };
        assert_eq!(does("b", None, true), Some(ask), "a mod not asked took the link");
        assert_eq!(does("a", Some("overlay-9"), true), Some(ask), "a copy took the link");
        assert_eq!(does("a", None, true), None, "the mod asked cannot answer");
    }

    /// #1023: a mod's window has its overlay layer: a toast of it shows there, and the
    /// keyboard goes back to it after a dialog.
    #[gpui::test]
    fn a_mods_window_shows_its_own_toasts(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let mods = [("x", "manifold.show('x');"), ("opener", "manifold.window('x');")];
        let said = mods_on(tmp.path(), &mods, cx);
        pump(&said, cx, "the window", |cx| slot_text("window-1", cx) == "x");
        let handle = cx.update(|_, cx| view.read(cx).mod_parts.windows[0].handle);
        let (toast, focused) = handle
            .update(cx, |_, window, cx| {
                manifold_ui::toast(window, cx, "Copied 3 chars");
                let host = OverlayHost::for_window(window, cx);
                let root = host.as_ref().and_then(|h| h.read(cx).root_focus());
                let toast = host.and_then(|h| h.read(cx).last_toast());
                (toast, root.is_some_and(|f| f.is_focused(window)))
            })
            .unwrap();
        assert_eq!(toast.as_deref(), Some("Copied 3 chars"), "its toast is dropped");
        assert!(focused, "it has no root focus");
    }

    /// WHEN a layout names its own notification mod THEN every notification shows through it:
    /// an agent's or the app's card and a toast, and none of Manifold's own.
    #[gpui::test]
    fn every_notification_shows_through_the_layouts_mod(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let main = "const draw = () => manifold.show((manifold.props().notifications || [])
                .map((n) => n.kind + ':' + n.text).join('|'));
            draw(); manifold.on('props', draw);";
        let said = mods_on(tmp.path(), &[("toasts", main)], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]}, "parts": {"notifications": "mod:toasts"}}"#,
            cx,
        );
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx));
            manifold_ui::toast(window, cx, "Copied 3 chars");
        });
        cx.run_until_parked();
        // Both are among what the mod reads, the toast taken from the window's own.
        let kinds = cx.update(|_, cx| view.read(cx).notifications());
        let kinds: Vec<String> = kinds
            .as_array()
            .unwrap()
            .iter()
            .map(|n| format!("{}:{}", n["kind"], n["text"]))
            .collect();
        assert_eq!(kinds, ["\"warning\":\"Sync failed\"", "\"toast\":\"Copied 3 chars\""]);
        pump(&said, cx, "the card through the mod", |cx| {
            slot_text(NOTIFY_SLOT, cx).contains("warning:Sync failed")
        });
        draw(cx);
        let state = cx.update(|_, cx| {
            let n = view.read(cx).notifications();
            let live = notify_live("toasts", cx);
            format!("live {live}, failed {}, notifications {n}", mods::slot_failed(cx, NOTIFY_SLOT))
        });
        assert!(cx.debug_bounds("mod-notices").is_some(), "no mod card: {state}");
        assert!(cx.debug_bounds("notice-0").is_none(), "Manifold's own card shows too");
        let host = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
        assert_eq!(host, None, "Manifold's own toast shows too");
        // The mod dismisses the card: it goes.
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| {
                let said = Said {
                    from: "toasts".into(),
                    at: Some(CopyAt::Slot(NOTIFY_SLOT.into())),
                    what: json!({ "op": "notice", "act": "dismiss",
                        "notice": "warning:message:Sync:Sync failed" }),
                };
                ws.do_said(said, window, cx);
            })
        });
        pump(&said, cx, "the dismissed card going", |cx| {
            !slot_text(NOTIFY_SLOT, cx).contains("warning")
        });
    }

    /// #1136: WHEN a layout names a mod from the gallery, a link or a sync for the notifications
    /// THEN it gets none of them, neither what shows already nor what comes later, and Manifold's
    /// own card and toast show.
    #[gpui::test]
    fn a_mod_from_elsewhere_gets_no_notification_and_manifolds_own_show(cx: &mut TestAppContext) {
        let (view, cx) = window(cx);
        view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx));
        for origin in ["gallery", "link", "sync"] {
            let tmp = tempfile::tempdir().unwrap();
            let main = shows("notifications");
            let _said = foreign_mod_on(tmp.path(), ("toasts", &main), origin, cx);
            let layout =
                r#"{"body": {"row": ["panes"]}, "parts": {"notifications": "mod:toasts"}}"#;
            use_file(&view, layout, cx);
            let copy = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| mods::slot_view(cx, NOTIFY_SLOT)).is_some()
            };
            assert!(!copy(cx), "{origin}: it was told the card that shows");
            let toast = format!("Copied from {origin}");
            cx.update(|window, cx| manifold_ui::toast(window, cx, toast.clone()));
            cx.run_until_parked();
            draw(cx);
            assert!(!copy(cx), "{origin}: it was told the toast");
            assert!(cx.debug_bounds("mod-notices").is_none(), "{origin}: its card shows");
            assert!(cx.debug_bounds("notice-0").is_some(), "{origin}: Manifold's card is gone");
            let host = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
            assert_eq!(host.map(|t| t.to_string()), Some(toast), "{origin}: no toast of its own");
        }
    }

    /// #1023: WHEN another window of the app (the Office,
    /// SFTP, a torn-off pane) shows a toast THEN it goes to the layout's notification mod too.
    #[gpui::test]
    fn another_windows_toast_goes_to_the_mod_too(cx: &mut TestAppContext) {
        struct Other(Entity<manifold_ui::OverlayHost>);
        impl Render for Other {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                manifold_ui::window_root(div(), &self.0)
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let other =
            cx.add_window(|window, cx| Other(manifold_ui::OverlayHost::install(window, cx)));
        let (view, cx) = window(cx);
        let main = "manifold.show('x');";
        let said = mods_on(tmp.path(), &[("toasts", main)], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]}, "parts": {"notifications": "mod:toasts"}}"#,
            cx,
        );
        pump(&said, cx, "the mod running", |cx| cx.update(|_, cx| notify_live("toasts", cx)));
        other
            .update(cx, |o, window, cx| {
                manifold_ui::toast(window, cx, "Uploaded");
                o.0.read(cx).last_toast()
            })
            .map(|own| assert_eq!(own, None, "the other window showed its own toast"))
            .unwrap();
        cx.run_until_parked();
        let all = cx.update(|_, cx| view.read(cx).notifications().to_string());
        assert!(all.contains("Uploaded"), "{all}");
    }

    /// A layout's notification mod that does not run (not installed, off, failed) swallows
    /// nothing: Manifold's own cards and toasts show.
    #[gpui::test]
    fn without_its_mod_running_the_notifications_are_manifolds_own(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let _said = mods_on(tmp.path(), &[], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]}, "parts": {"notifications": "mod:missing"}}"#,
            cx,
        );
        cx.update(|window, cx| {
            view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx));
            manifold_ui::toast(window, cx, "Copied 3 chars");
        });
        draw(cx);
        assert!(cx.debug_bounds("notice-0").is_some(), "Manifold's own card is gone");
        assert!(cx.debug_bounds("mod-notices").is_none());
        let toast = cx.update(|_, cx| view.read(cx).overlay.read(cx).last_toast());
        assert_eq!(toast.as_deref(), Some("Copied 3 chars"));
    }

    /// WHEN a link handler mod matches a clicked link THEN it gets the link, and when it
    /// passes, the next one or the usual opener does.
    #[gpui::test]
    fn link_handlers_are_asked_in_order_and_the_browser_last(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let handler = |word: &str| {
            format!(
                "manifold.on('link', (url) => {{
                    if (!url.includes('{word}')) return;
                    manifold.store.set('got', url);
                    manifold.show(url);
                    return 'handled';
                }});"
            )
        };
        let said =
            mods_on(tmp.path(), &[("jira", &handler("jira")), ("gh", &handler("github"))], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]}, "parts": {"links": ["mod:jira", "mod:gh"]}}"#,
            cx,
        );
        let ask = |url: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.update(cx, |ws, cx| ws.ask_links(url.into(), cx)));
        };
        let asking =
            |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).mod_parts.link.is_some());
        // The second handler takes it: the first passed.
        ask("https://github.com/x", cx);
        let gh_shows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                matches!(&cx.global::<mods::Mods>().mods["gh"].view,
                    Some(Node::Text { text, .. }) if text == "https://github.com/x")
            })
        };
        pump(&said, cx, "the github handler", |cx| !asking(cx) && gh_shows(cx));
        assert_eq!(cx.opened_url(), None, "a handled link opened in the browser");
        let jira = cx.update(|_, cx| cx.global::<mods::Mods>().mods["jira"].view.clone());
        assert_eq!(jira, None, "the first handler took a link it passes");
        // Neither takes it: the browser does.
        ask("https://example.com/", cx);
        pump(&said, cx, "both passing", |cx| !asking(cx));
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/"));
    }

    /// WHEN a layout names its own terminal menu THEN a right-click in a terminal opens that
    /// menu, acting on the terminal clicked.
    #[gpui::test]
    fn the_terminal_menu_opens_for_the_terminal_clicked_and_acts_on_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = super::super::quit::tests::two_panes(cx);
        let menu = "manifold.show('for ' + (manifold.props().terminal || {}).id);
            manifold.terminal.type('ls');";
        let said = mods_on(tmp.path(), &[("menu", menu)], cx);
        use_file(
            &view,
            r#"{"body": {"row": ["panes"]}, "parts": {"terminalMenu": "mod:menu"}}"#,
            cx,
        );
        let at = cx.debug_bounds("pane-terminal-2").expect("pane 2 is drawn").center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
        let leaf = layout::leaf_id(2);
        pump(&said, cx, "the menu", |cx| slot_text("overlay-1", cx) == format!("for {leaf}"));
        let sent = |id: PaneId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).panes[&id].view.read(cx).take_sent())
        };
        let typed = std::cell::RefCell::new(String::new());
        pump(&said, cx, "the typing", |cx| {
            typed.borrow_mut().push_str(&sent(2, cx));
            typed.borrow().contains("ls")
        });
        assert!(!sent(1, cx).contains("ls"), "the other terminal got it");
    }

    /// The shipped notification mod's `main.js` (#1057).
    fn shipped_main() -> &'static str {
        shipped_main_of(SHIPPED_NOTIFY)
    }

    /// Shipped mod `id`'s `main.js`.
    pub(in crate::workspace) fn shipped_main_of(id: &str) -> &'static str {
        let item = manifold_core::shipped::MODS.iter().find(|m| m.id == id).unwrap();
        item.files.iter().find(|(p, _)| *p == "main.js").unwrap().1
    }

    const SHIPPED_NOTIFY: &str = "manifold-notifications";

    /// The click of the button `label` in the copy in `slot`.
    pub(in crate::workspace) fn button(
        slot: &str,
        label: &str,
        cx: &mut VisualTestContext,
    ) -> Option<u32> {
        fn find(node: &Node, label: &str) -> Option<u32> {
            match node {
                Node::Button { label: l, click } if l == label => Some(*click),
                Node::Column(parts) | Node::Row(parts) => parts.iter().find_map(|p| find(p, label)),
                _ => None,
            }
        }
        let view = cx.update(|_, cx| mods::slot_view(cx, slot));
        view.and_then(|(_, view)| find(view.as_ref()?, label))
    }

    /// The layout naming `id` as its notification mod, which runs `main`.
    fn notify_through(
        view: &Entity<Workspace>,
        data: &Path,
        id: &str,
        main: &str,
        cx: &mut VisualTestContext,
    ) -> mpsc::Receiver<Out> {
        let said = mods_on(data, &[(id, main)], cx);
        let layout = format!(
            r#"{{"body": {{"row": ["panes"]}}, "parts": {{"notifications": "mod:{id}"}}}}"#
        );
        use_file(view, &layout, cx);
        pump(&said, cx, "the mod running", |cx| cx.update(|_, cx| notify_live(id, cx)));
        said
    }

    /// #1057: WHEN an agent wants the user while another pane has the user's eye THEN the shipped
    /// mod's card shows where Settings puts them, and its Open goes to its pane.
    #[gpui::test]
    fn the_shipped_mods_card_shows_where_settings_puts_it_and_opens_its_pane(
        cx: &mut TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = super::super::pulse::tests::setup(cx, 2);
        let said = notify_through(&view, tmp.path(), SHIPPED_NOTIFY, shipped_main(), cx);
        let active = cx.update(|_, cx| view.read(cx).active);
        let other = if active == 1 { 2 } else { 1 };
        let leaf = layout::leaf_id(other);
        cx.update(|_, cx| {
            crate::config::set_setting(cx, "noticePlace", json!("bottomLeft"));
            view.update(cx, |ws, cx| {
                let notice = manifold_pulse::display::Notice {
                    kind: NoticeKind::Input,
                    body: "Needs your input".into(),
                    color: 0,
                };
                ws.notices.show(&leaf, "build", notice, manifold_ui::mono_ms());
                cx.notify();
            })
        });
        pump(&said, cx, "the card's Open", |cx| button(NOTIFY_SLOT, "Open", cx).is_some());
        draw(cx);
        let card = cx.debug_bounds("mod-notices").expect("the mod's card is drawn");
        let size = cx.update(|window, _| window.viewport_size());
        assert!(
            card.left() < size.width / 2.0 && card.top() > size.height / 2.0,
            "not at the bottom left: {card:?}"
        );
        let open = button(NOTIFY_SLOT, "Open", cx).unwrap();
        cx.update(|_, cx| {
            mods::click(cx, SHIPPED_NOTIFY, Some(&CopyAt::Slot(NOTIFY_SLOT.into())), open)
        });
        pump(&said, cx, "its pane shown", |cx| {
            cx.update(|_, cx| {
                let ws = view.read(cx);
                ws.active == other && ws.notifications().as_array().is_some_and(|n| n.is_empty())
            })
        });
    }

    /// #1057: WHEN a toast comes THEN the shipped mod shows it for its reading time, longer while
    /// the pointer is on it.
    #[gpui::test]
    fn a_toast_through_the_mod_stays_its_reading_time_and_while_hovered(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let said = notify_through(&view, tmp.path(), SHIPPED_NOTIFY, shipped_main(), cx);
        // Long enough for the longest reading time: seconds above the old 4 s on a slow machine.
        let long = "Copied the whole of the build log of the last run to the clipboard, with \
            every line of every step, the warnings and the errors at the end";
        cx.update(|window, cx| manifold_ui::toast(window, cx, long));
        cx.run_until_parked();
        pump(&said, cx, "the toast through the mod", |cx| {
            format!("{:?}", cx.update(|_, cx| mods::slot_view(cx, NOTIFY_SLOT))).contains(long)
        });
        let left = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let t = &view.read(cx).mod_parts.toasts;
                t[0].clock.deadline().map(|d| d.saturating_sub(manifold_ui::mono_ms()))
            })
        };
        let stays = ToastClock::reading_ms(long);
        assert_eq!(stays, ToastClock::MAX_MS, "the text is too short to tell");
        assert!(left(cx).is_some_and(|ms| ms > 4000 && ms <= stays), "{:?}", left(cx));
        // The pointer on it holds it, and leaving gives it its reading time again.
        view.update(cx, |ws, cx| ws.hover_mod_notices(true, cx));
        assert_eq!(left(cx), None, "held while hovered");
        // One that comes while the pointer is on it is held too.
        cx.update(|window, cx| manifold_ui::toast(window, cx, "Saved"));
        cx.run_until_parked();
        let second = cx.update(|_, cx| {
            let t = &view.read(cx).mod_parts.toasts;
            (t.len(), t.last().and_then(|t| t.clock.deadline()))
        });
        assert_eq!(second, (2, None), "a toast come while hovered is not held");
        view.update(cx, |ws, cx| ws.hover_mod_notices(false, cx));
        assert!(left(cx).is_some_and(|ms| ms + 200 > stays), "{:?}", left(cx));
    }

    /// #1057: WHEN the user duplicates `manifold-notifications` and the layout names the copy
    /// THEN the copy's changes show in its place.
    #[gpui::test]
    fn a_copy_of_the_shipped_mod_shows_its_changes(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path().join("shipped");
        let mut written = std::collections::BTreeMap::new();
        let items = manifold_core::shipped::MODS;
        crate::shipped::install(crate::shipped::Kind::Mods, &mods_dir, items, &mut written);
        // A shipped mod has no `settings.modsFrom` entry to carry over (#1030).
        let copy =
            crate::shipped::duplicate_mod(&mods_dir, SHIPPED_NOTIFY, &mut |_, _| Ok(())).unwrap();
        assert_eq!(copy, "notifications-copy");
        let main = std::fs::read_to_string(mods_dir.join(&copy).join("main.js")).unwrap();
        assert_eq!(main, shipped_main(), "the copy is the shipped code");
        // The user changes the copy: its Dismiss says Close.
        let changed = main.replace("\"Dismiss\"", "\"Close\"");
        let (view, cx) = window(cx);
        let said = notify_through(&view, tmp.path(), &copy, &changed, cx);
        view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx));
        pump(&said, cx, "the copy's Close", |cx| button(NOTIFY_SLOT, "Close", cx).is_some());
        assert_eq!(button(NOTIFY_SLOT, "Dismiss", cx), None);
    }

    /// #1057 on #1072: WHEN no layout names `manifold-notifications` THEN it does not run, has no
    /// tab, and Manifold's own notifications show; WHEN the layout in use names it in `parts`
    /// THEN it runs and shows the notifications, and stops once the layout drops it; named as the
    /// panes' header it runs too.
    #[gpui::test]
    fn the_shipped_notification_mod_runs_only_where_a_layout_names_it(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().unwrap();
        let (view, cx) = window(cx);
        let item = manifold_core::shipped::MODS.iter().find(|m| m.id == SHIPPED_NOTIFY).unwrap();
        let file = |name: &str| item.files.iter().find(|(p, _)| *p == name).unwrap().1;
        let shipped = [(SHIPPED_NOTIFY, file("mod.json"), file("main.js"))];
        let said = cx.update(|_, cx| mods::test_mods(cx, tmp.path(), &shipped));
        let runs = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| mods::test_rights(cx, SHIPPED_NOTIFY)).is_some()
        };
        let unused = |cx: &mut VisualTestContext| {
            let list = cx.update(|_, cx| mods::list(cx));
            list.iter().find(|m| m.id == SHIPPED_NOTIFY).map(|m| m.unused)
        };
        let no_tab = |cx: &mut VisualTestContext| cx.update(|_, cx| mods::tabs(cx)).is_empty();
        view.update(cx, |ws, cx| ws.notice("Sync", "Sync failed", cx));
        draw(cx);
        assert!(!runs(cx), "it runs while no layout names it");
        assert_eq!(unused(cx), Some(true));
        assert!(no_tab(cx), "it has a tab");
        assert!(cx.debug_bounds("notice-0").is_some(), "Manifold's own card is gone");
        // Named in the notifications' place: it runs and shows them there.
        let parts = r#"{"body": {"row": ["panes"]},
            "parts": {"notifications": "mod:manifold-notifications"}}"#;
        use_file(&view, parts, cx);
        pump(&said, cx, "the mod's card", |cx| {
            format!("{:?}", cx.update(|_, cx| mods::slot_view(cx, NOTIFY_SLOT)))
                .contains("Sync failed")
        });
        assert!(runs(cx), "the layout names it in its parts and it does not run");
        assert_eq!(unused(cx), Some(false));
        assert!(no_tab(cx), "it has a tab");
        draw(cx);
        assert!(cx.debug_bounds("mod-notices").is_some(), "no mod card");
        assert!(cx.debug_bounds("notice-0").is_none(), "Manifold's own card shows too");
        // Dropped by the layout: it stops, and Manifold's own card is back.
        use_file(&view, r#"{"body": {"row": ["panes"]}}"#, cx);
        draw(cx);
        assert!(!runs(cx), "it runs on after the layout dropped it");
        assert!(cx.debug_bounds("notice-0").is_some(), "Manifold's own card stays away");
        // The panes' header names it too.
        let header = r#"{"body": {"row": [{"block": "panes",
            "frame": {"header": {"mod": "manifold-notifications"}}}]}}"#;
        use_file(&view, header, cx);
        draw(cx);
        assert!(runs(cx), "the layout names it as the panes' header and it does not run");
        assert!(no_tab(cx), "it has a tab");
    }
}
